// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The capture loop that the live monitor and the MQTT agent share.
//!
//! The loop polls each transport in turn, parses each payload that comes, pairs the messages into exchanges, and
//! gives each observation to a callback.
//!
//! Why a separate file: the loop is here and not in a binary, so that the agent and the CLI see the same stream,
//! byte for byte. A monitor that showed a message that the agent did not publish would be a debugging tool that
//! gives false information. bin/ptp-monitor.rs, agent.rs and the Ward-Beck Audio Tap (apps/aoip/src/ptp_apk.rs)
//! call `run_paced` or `run`. The clock table is in clocks.rs; this file re-exports it.

pub use crate::clocks::{ClockRecord, ClockTable};
use crate::flow::{Correlation, FlowTracker};
use crate::message::{self, PtpMessage};
use crate::net::{self, Captured, L2Capture, UdpCapture};
use crate::v1::{self, V1Message};
use std::time::{Instant, SystemTime};

/// One parsed observation from the wire.
///
/// Why: the callback of the loop gets v2, v1 and undecodable payloads as one type.
pub enum Observation {
    /// A PTPv2 or gPTP message, with the exchange that it completed (if any).
    V2(Box<PtpMessage>, Option<Correlation>, Meta),
    /// A PTPv1 message. It is separate because it has no structure in common with v2.
    V1(Box<V1Message>, Meta),
    /// A payload came on a PTP transport, but it is not PTP that the parser knows.
    Undecodable { reason: String, meta: Meta },
}

/// The origin of an observation: the source, the port, the NIC and the arrival time.
///
/// Why: the clock table, the diagnostics and the monitor's lines need to know where and when a message came.
#[derive(Debug, Clone)]
pub struct Meta {
    pub source: String,
    pub port: Option<u16>,
    pub interface: String,
    pub at: Instant,
    /// The same arrival as `at`, on the wall clock.
    ///
    /// Why both: `Instant` is monotonic, and intervals must use it. But it has no epoch, and a comparison of an
    /// arrival against a master's `originTimestamp` needs one. A diagnostic that measured intervals on the wall clock
    /// would show an NTP step as a Sync that came one second early.
    pub wall: SystemTime,
}

/// The transports that opened, the NICs, and the reasons for the transports that did not open.
///
/// Why: the loop polls the sockets in this set, and the agent reports `partial` from `problems`.
pub struct Transports {
    pub udp: Vec<UdpCapture>,
    pub l2: Option<L2Capture>,
    pub interfaces: Vec<(String, u32, [u8; 6], std::net::Ipv4Addr)>,
    /// Notes for a person: what did not open, and why. They are reported, not hidden. Only gPTP because the UDP bind
    /// was refused is a correct partial result, *if it tells so*.
    pub problems: Vec<String>,
}

impl Transports {
    /// Opens each transport that opens. It never fails as a whole. Why: a partial capture is still useful, and the
    /// caller decides if it is sufficient.
    pub fn open() -> Self {
        let interfaces = net::list_interfaces().unwrap_or_default();
        let mut problems = Vec::new();
        let mut udp = Vec::new();

        for port in [net::PORT_EVENT, net::PORT_GENERAL] {
            match UdpCapture::open(port, &interfaces) {
                Ok(c) => udp.push(c),
                Err(e) => problems.push(format!(
                    "UDP port {port} unavailable ({}) — PTPv1 and PTPv2-over-UDP will not be seen",
                    net::explain_error(&e)
                )),
            }
        }

        let l2 = match L2Capture::open(&interfaces) {
            Ok(c) => Some(c),
            Err(e) => {
                problems.push(format!(
                    "raw capture unavailable ({}) — gPTP and PTPv2-over-Ethernet will not be seen",
                    net::explain_error(&e)
                ));
                None
            }
        };

        Self {
            udp,
            l2,
            interfaces,
            problems,
        }
    }

    /// Tells if at least one transport opened. Why: a caller with no transport reports the failure and stops.
    pub fn any_open(&self) -> bool {
        !self.udp.is_empty() || self.l2.is_some()
    }

    /// Gives the name of the NIC with index `index`, or "?". Why: the L2 socket gives only the index.
    fn interface_name(&self, index: u32) -> String {
        self.interfaces
            .iter()
            .find(|(_, i, _, _)| *i == index)
            .map(|(n, _, _, _)| n.clone())
            .unwrap_or_else(|| "?".to_string())
    }
}

/// Parses one captured payload into an observation, and feeds a v2 message to the flow tracker.
///
/// Why the version check is here: it is the main problem of a mixed network. v1 and v2 come on the same socket, from
/// the same group, on the same port. Only the first bytes tell them apart.
pub fn classify(
    cap: &Captured,
    tracker: &mut FlowTracker,
    at: Instant,
    wall: SystemTime,
) -> Observation {
    let meta = Meta {
        source: cap.source.clone(),
        port: cap.port,
        interface: cap.interface.clone(),
        at,
        wall,
    };

    if v1::is_v1(&cap.payload) {
        return match v1::parse(&cap.payload) {
            Ok(m) => Observation::V1(Box::new(m), meta),
            Err(e) => Observation::Undecodable {
                reason: format!("PTPv1: {e:?}"),
                meta,
            },
        };
    }

    match message::parse(&cap.payload, cap.variant) {
        Ok(m) => {
            let correlation = tracker.observe(&m, at);
            Observation::V2(Box::new(m), correlation, meta)
        }
        Err(e) => Observation::Undecodable {
            reason: format!("{e:?}"),
            meta,
        },
    }
}

/// Runs the capture loop until `should_stop` returns true. It calls `on` for each observation.
///
/// Why: a caller that needs no pulse (see `run_paced`) uses this simpler form.
pub fn run<F, S>(transports: &Transports, tracker: &mut FlowTracker, mut on: F, should_stop: S)
where
    F: FnMut(Observation),
    S: Fn() -> bool,
{
    run_paced(
        transports,
        tracker,
        |obs| {
            if let Some(obs) = obs {
                on(obs)
            }
        },
        should_stop,
    )
}

/// Runs the capture loop with a pulse: `on(Some(obs))` for each observation, and `on(None)` one time at the end of
/// each pass, with or without packets.
///
/// Why: a pass turns at least each 200 ms (the read timeout of each socket). Thus the `None` call is the one place for
/// periodic work that still runs when all PTP packets stop. Work that only `Some` starts stops with the traffic. But
/// when all traffic stops, the agent must retire a silent grandmaster (LOOSE-plugin-ptp-in-agentrs-the).
pub fn run_paced<F, S>(
    transports: &Transports,
    tracker: &mut FlowTracker,
    mut on: F,
    should_stop: S,
) where
    F: FnMut(Option<Observation>),
    S: Fn() -> bool,
{
    let mut buf = vec![0u8; 2048];
    let name_of = |i: u32| transports.interface_name(i);

    while !should_stop() {
        let mut idle = true;

        for sock in &transports.udp {
            if let Ok(Some(cap)) = sock.recv(&mut buf) {
                idle = false;
                on(Some(classify(
                    &cap,
                    tracker,
                    Instant::now(),
                    SystemTime::now(),
                )));
            }
        }

        if let Some(l2) = &transports.l2 {
            if let Ok(Some(cap)) = l2.recv(&mut buf, &name_of) {
                idle = false;
                on(Some(classify(
                    &cap,
                    tracker,
                    Instant::now(),
                    SystemTime::now(),
                )));
            }
        }

        on(None);

        if idle {
            // Each socket has a 200 ms read timeout, so an idle pass has already slept. This sleep only prevents a
            // hot loop if all sockets return at once for some reason.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Variant;

    /// A pass with no packets still gives the pulse.
    #[test]
    fn a_pass_with_no_packets_still_pulses() {
        // No transport: nothing can come. The pulse must still come, one time for each pass. If not, a heartbeat that
        // hangs off it stops with the traffic.
        let transports = Transports {
            udp: vec![],
            l2: None,
            interfaces: vec![],
            problems: vec![],
        };
        let mut tracker = FlowTracker::default();
        let passes = std::cell::Cell::new(0);
        let (mut pulses, mut observations) = (0, 0);
        run_paced(
            &transports,
            &mut tracker,
            |obs| match obs {
                None => pulses += 1,
                Some(_) => observations += 1,
            },
            || {
                passes.set(passes.get() + 1);
                passes.get() > 3
            },
        );
        assert_eq!((pulses, observations), (3, 0));
    }

    /// v1 and v2 that come on the same socket must be told apart by their content.
    #[test]
    fn classify_routes_v1_and_v2_from_the_same_transport() {
        let mut tracker = FlowTracker::default();

        let mut v1_payload = vec![0u8; 44];
        v1_payload[0..2].copy_from_slice(&1u16.to_be_bytes());
        v1_payload[22..28].copy_from_slice(&[0x00, 0x0A, 0x92, 0x01, 0x56, 0xA3]);
        let cap = Captured {
            payload: v1_payload,
            variant: Variant::V2Udp, // what the transport guessed
            source: "44.44.44.1".into(),
            port: Some(319),
            interface: "udp".into(),
        };
        assert!(matches!(
            classify(&cap, &mut tracker, Instant::now(), SystemTime::now()),
            Observation::V1(..)
        ));

        let mut v2_payload = vec![0u8; 34];
        v2_payload[1] = 0x02;
        v2_payload.extend_from_slice(&[0u8; 10]);
        let cap2 = Captured {
            payload: v2_payload,
            variant: Variant::V2Udp,
            source: "44.44.44.1".into(),
            port: Some(319),
            interface: "udp".into(),
        };
        assert!(matches!(
            classify(&cap2, &mut tracker, Instant::now(), SystemTime::now()),
            Observation::V2(..)
        ));
    }
}
