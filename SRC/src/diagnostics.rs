// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Clock and sync diagnostics: the three readings that tell a network that carries audio from a network that drops
//! it. This file joins the three watches and gives one verdict for each port.
//!
//! Why a separate file: the verdict needs all three watches (arrival.rs, election.rs, offset.rs). Each watch reads
//! one thing; this file decides what the readings mean together. monitor.rs, agent.rs, report.rs and
//! bin/ptp-monitor.rs use `Diagnostics` and `Verdict`.

pub mod arrival;
pub mod election;
pub mod offset;

use crate::flow::PortKey;
use crate::message::{MessageType, PtpMessage};
use crate::monitor::Meta;
use std::time::Instant;

pub use arrival::{ArrivalWatch, Cadence, StreamKey};
pub use election::{DomainElection, ElectionWatch, GrandmasterClaim};
pub use offset::{MasterOffset, OffsetWatch, PathDelay};

/// The part of a stream that can go missing before the verdict is lossy: 1 %.
///
/// Why: a Sync stream at 8 messages/s that loses 1 % loses one message each 12 s. A servo can ignore that. With much
/// more loss, a slave starts to extrapolate, and on a long cable run the drift becomes audible.
const LOSS_LIMIT: f64 = 0.01;

/// The largest swing of the arrival times, as a part of the stream's own announced interval, before the verdict is
/// jittery: 20 %.
///
/// Why: the limit is a part of the interval, not a time in nanoseconds. The same swing is nothing at a 1 s Announce
/// rate and severe at a 125 milliseconds gPTP Sync rate. A fixed time limit is wrong at one end or the other.
const VARIATION_LIMIT: f64 = 0.20;

/// The number of messages that must come before a verdict other than `Unknown`.
///
/// Why: a verdict from three packets is a guess. The value of this reading is that the user can trust a green verdict.
const MINIMUM_SAMPLES: u64 = 8;

/// The conclusion of the diagnostics about one port.
///
/// Why: the agent publishes it as `sync_health`, and the monitor shows it. The variants are in the order of how much
/// they must worry the reader, not in the order of the measurements. A domain with two grandmasters is a worse
/// problem than a jittery Sync, but the jitter is the value that moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not enough messages came to make a decision.
    Unknown,
    /// The rate, the spacing and the loss are all in their limits, and the master is locked.
    Stable,
    /// The spacing of the arrivals is not regular.
    Jittery,
    /// Messages go missing.
    Lossy,
    /// The grandmaster sends Announce messages, but its reference no longer controls it.
    Holdover,
    /// The elected grandmaster changed during this capture.
    Unstable,
    /// More than one grandmaster is live in this domain. Devices on the two sides of the split do not have the same
    /// time.
    Contested,
}

impl Verdict {
    /// Gives the verdict as one lower-case word. Why: `sync_health` on the bus and the monitor's table use it.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Stable => "stable",
            Self::Jittery => "jittery",
            Self::Lossy => "lossy",
            Self::Holdover => "holdover",
            Self::Unstable => "unstable",
            Self::Contested => "contested",
        }
    }

    /// Gives one line that tells what this verdict means for audio on this network. Why: the monitor and the panel
    /// show it beside the word.
    pub fn meaning(&self) -> &'static str {
        match self {
            Self::Unknown => "not enough traffic heard to judge",
            Self::Stable => "locked, on rate, nothing lost",
            Self::Jittery => "arrival spacing is coming apart",
            Self::Lossy => "sync messages are going missing",
            Self::Holdover => "grandmaster is free-running, time is no longer traceable",
            Self::Unstable => "the grandmaster changed during this capture",
            Self::Contested => "two grandmasters in one domain — devices are not on the same time",
        }
    }
}

/// Sums that only increase while their ports are live.
///
/// Why: the agent's counter publisher subtracts two samples. When a port is retired, its part goes out of the sum.
/// Thus a consumer must set a negative difference to zero, and must not trust the subtraction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub sync_lost: u64,
    pub sync_reordered: u64,
    pub reelections: u64,
    pub class_changes: u64,
}

/// The three watches, fed from one stream of messages.
///
/// Why: each verdict needs more than one watch. A jittery Sync during an election is an election, not a jittery
/// Sync. Only a reader that holds both watches can tell.
#[derive(Default)]
pub struct Diagnostics {
    pub arrival: ArrivalWatch,
    pub offset: OffsetWatch,
    pub election: ElectionWatch,
}

impl Diagnostics {
    /// Feeds one message, with its capture data, to the three watches. Why: the capture loop calls it for each message.
    pub fn observe(&mut self, message: &PtpMessage, meta: &Meta) {
        self.arrival.observe(message, meta.at);
        self.offset.observe(message, meta.wall, meta.at);
        self.election.observe_on(message, &meta.interface, meta.at);
    }

    /// Runs the elections again against the clock, with no message.
    ///
    /// Why: no packet tells that a master went silent. A capture that became quiet must still be swept. If not, it
    /// shows the dead master as the winner for ever.
    pub fn settle(&mut self, now: Instant) {
        self.election.settle(now);
    }

    /// Removes each port that the caller no longer keeps live. Why: a long capture must not keep a stream for each
    /// clock that ever came.
    pub fn retain_ports(&mut self, keep: impl Fn(&PortKey) -> bool + Copy) {
        self.arrival.retain_ports(keep);
        self.offset.retain_ports(keep);
    }

    /// Gives the totals that only increase. A counter publisher subtracts two samples of them.
    ///
    /// Why the totals are here and not in the agent: each is a sum over the structures of this module. The two
    /// special points are properties of the measurement, not of the publisher:
    /// - The FIRST election in a domain is not a re-election.
    /// - A retired port makes a total smaller, which a total must not do.
    pub fn totals(&self) -> Totals {
        let mut totals = Totals::default();
        for (key, cadence) in &self.arrival.streams {
            if key.message_type == MessageType::Sync {
                totals.sync_lost += cadence.lost;
                totals.sync_reordered += cadence.reordered;
            }
        }
        for election in self.election.domains.values() {
            // The first election in a domain is the start of the domain, not a change of master. If the sum counted
            // it, a clean network would show one re-election for each domain at start.
            totals.reelections += election.changes.saturating_sub(1);
            for claim in election.claims.values() {
                totals.class_changes += claim.class_changes;
            }
        }
        totals
    }

    /// Gives the verdict against the election of the domain on any NIC (Network Interface Card). For the tests only.
    ///
    /// Why test-only: a caller with a clock must give the clock's NIC (`verdict_on`). With no NIC, a master change on
    /// one NIC can show as `unstable` on a clock of an other NIC (issue #1).
    #[cfg(test)]
    pub fn verdict(&self, key: &PortKey, grandmaster: Option<[u8; 8]>) -> Verdict {
        self.verdict_on(key, grandmaster, None)
    }

    /// Gives the sync state of this port as one word, against the election on the NIC that heard the port.
    ///
    /// Why: the agent, the monitor and the report show one word for each port. The checks go from the worst to the
    /// best, and the first condition that is true is the answer. Thus a contested domain never shows as only jittery.
    /// Two PTP (Precision Time Protocol) networks on one domain, on two NICs, are not contested. Thus the callers give the clock's NIC. With
    /// `interface` = None, it uses the domain on any NIC.
    pub fn verdict_on(
        &self,
        key: &PortKey,
        grandmaster: Option<[u8; 8]>,
        interface: Option<&str>,
    ) -> Verdict {
        if let Some(domain) = self.election.domain_on(interface, key.domain, key.variant) {
            if domain.unresolved() {
                return Verdict::Contested;
            }
            if domain.changes > 1 {
                return Verdict::Unstable;
            }
        }
        if let Some(identity) = grandmaster
            && self
                .election
                .claim_on(interface, key.domain, key.variant, &identity)
                .is_some_and(|claim| claim.in_holdover())
        {
            return Verdict::Holdover;
        }

        let Some(sync) = self.arrival.stream(key, MessageType::Sync) else {
            return Verdict::Unknown;
        };
        if sync.count < MINIMUM_SAMPLES {
            return Verdict::Unknown;
        }
        if sync.loss_ratio().is_some_and(|ratio| ratio > LOSS_LIMIT) {
            return Verdict::Lossy;
        }
        if let Some(interval) = sync.expected_interval
            && interval > 0.0
            && sync.variation_peak / interval > VARIATION_LIMIT
        {
            return Verdict::Jittery;
        }
        Verdict::Stable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Variant, parse};
    use crate::monitor::Meta;
    use std::time::{Duration, UNIX_EPOCH};

    const GRANDMASTER: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
    const OTHER: [u8; 8] = [0xAA, 0xBB, 0xCC, 0xFF, 0xFE, 0x00, 0x00, 0x01];

    /// Makes capture data at `at`, from a UDP (User Datagram Protocol) source on port 319.
    fn meta(at: Instant) -> Meta {
        Meta {
            source: "44.44.44.154".into(),
            port: Some(319),
            interface: "udp".into(),
            at,
            wall: UNIX_EPOCH + Duration::from_secs(1_000_000_000),
        }
    }

    /// Makes a Sync from `clock` with sequence `sequence` and a 125 milliseconds interval.
    fn sync(clock: [u8; 8], sequence: u16) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = 0x0;
        payload[1] = 0x02;
        payload[20..28].copy_from_slice(&clock);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[30..32].copy_from_slice(&sequence.to_be_bytes());
        payload[33] = 0xFD; // 125ms
        payload.extend_from_slice(&[0u8; 10]);
        parse(&payload, Variant::V2Udp).unwrap()
    }

    /// Makes an Announce from `clock` that names `grandmaster` with clock class `class`.
    fn announce(clock: [u8; 8], grandmaster: [u8; 8], class: u8) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = 0xB;
        payload[1] = 0x02;
        payload[20..28].copy_from_slice(&clock);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        let mut body = vec![0u8; 30];
        body[13] = 128;
        body[14] = class;
        body[18] = 128;
        body[19..27].copy_from_slice(&grandmaster);
        payload.extend_from_slice(&body);
        parse(&payload, Variant::V2Udp).unwrap()
    }

    /// Feeds `count` Syncs from GRANDMASTER, `gap` seconds apart.
    fn steady(diagnostics: &mut Diagnostics, start: Instant, count: u16, gap: f64) {
        for step in 0..count {
            let at = start + Duration::from_secs_f64(gap * f64::from(step));
            diagnostics.observe(&sync(GRANDMASTER, step), &meta(at));
        }
    }

    /// Feeds a clean Sync stream with an Announce once each second, as a real master sends. Without the Announce
    /// messages, the masters time out during the test and each verdict becomes `Unstable`. That is correct, and it is
    /// the reason why the fixture must send Announce messages.
    fn steady_announced(
        diagnostics: &mut Diagnostics,
        start: Instant,
        count: u16,
        masters: &[([u8; 8], u8)],
    ) {
        for step in 0..count {
            let at = start + Duration::from_secs_f64(0.125 * f64::from(step));
            if step % 8 == 0 {
                for (grandmaster, class) in masters {
                    diagnostics.observe(&announce(*grandmaster, *grandmaster, *class), &meta(at));
                }
            }
            diagnostics.observe(&sync(GRANDMASTER, step), &meta(at));
        }
    }

    #[test]
    fn a_clean_stream_reads_as_stable() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        steady(&mut diagnostics, start, 40, 0.125);
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        assert_eq!(diagnostics.verdict(&key, None), Verdict::Stable);
    }

    #[test]
    fn too_little_traffic_is_unknown_not_stable() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        steady(&mut diagnostics, start, 3, 0.125);
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        assert_eq!(diagnostics.verdict(&key, None), Verdict::Unknown);
    }

    #[test]
    fn a_gapped_stream_reads_as_lossy() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        let mut at = start;
        // Each fourth Sync is missing.
        for step in 0..40u16 {
            if step % 4 != 0 {
                diagnostics.observe(&sync(GRANDMASTER, step), &meta(at));
            }
            at += Duration::from_secs_f64(0.125);
        }
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        assert_eq!(diagnostics.verdict(&key, None), Verdict::Lossy);
    }

    #[test]
    fn a_stream_that_stops_and_starts_reads_as_jittery() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        let mut at = start;
        for step in 0..40u16 {
            diagnostics.observe(&sync(GRANDMASTER, step), &meta(at));
            at += Duration::from_secs_f64(if step == 20 { 0.400 } else { 0.125 });
        }
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        assert_eq!(diagnostics.verdict(&key, None), Verdict::Jittery);
    }

    /// Holdover is worse than jitter: a free-running grandmaster is the diagnosis, even when the packets arrive well.
    #[test]
    fn holdover_outranks_a_clean_stream() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        steady_announced(&mut diagnostics, start, 40, &[(GRANDMASTER, 6)]);
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        assert_eq!(
            diagnostics.verdict(&key, Some(GRANDMASTER)),
            Verdict::Stable
        );

        // The same master still sends Announce messages, but it is no longer locked to its reference.
        diagnostics.observe(
            &announce(GRANDMASTER, GRANDMASTER, 7),
            &meta(start + Duration::from_secs_f64(5.0)),
        );
        assert_eq!(
            diagnostics.verdict(&key, Some(GRANDMASTER)),
            Verdict::Holdover
        );
    }

    /// Two grandmasters in one domain is worse than each other verdict. Nothing else on the list stops two halves of a
    /// network from exchanging audio.
    #[test]
    fn a_contested_domain_outranks_every_other_verdict() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        steady_announced(&mut diagnostics, start, 40, &[(GRANDMASTER, 6), (OTHER, 6)]);
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        let election = diagnostics.election.domain(0, Variant::V2Udp).unwrap();
        assert_eq!(
            election.elected,
            Some(GRANDMASTER),
            "identity is the final tiebreak"
        );
        assert_eq!(
            diagnostics.verdict(&key, Some(GRANDMASTER)),
            Verdict::Contested
        );
    }

    /// A dead master must not stay elected only because no message comes. The sweep makes silence a change of state.
    #[test]
    fn settling_expires_a_master_that_stopped_announcing() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        diagnostics.observe(&announce(GRANDMASTER, GRANDMASTER, 6), &meta(start));
        assert!(
            diagnostics
                .election
                .domain(0, Variant::V2Udp)
                .unwrap()
                .elected
                .is_some()
        );

        diagnostics.settle(start + Duration::from_secs(30));
        let domain = diagnostics.election.domain(0, Variant::V2Udp).unwrap();
        assert_eq!(domain.elected, None);
        assert_eq!(
            domain.history.back().unwrap().reason,
            election::Reason::MasterLost
        );
    }

    /// The start of a domain is not a change of master. If the sum counted it, a healthy network would show one
    /// re-election for each domain at start.
    #[test]
    fn the_first_election_in_a_domain_is_not_a_reelection() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        steady_announced(&mut diagnostics, start, 40, &[(GRANDMASTER, 6)]);
        assert_eq!(diagnostics.totals().reelections, 0);
        assert_eq!(diagnostics.totals().class_changes, 0);

        // The master goes into holdover, then a second master takes the domain.
        diagnostics.observe(
            &announce(GRANDMASTER, GRANDMASTER, 248),
            &meta(start + Duration::from_secs_f64(5.0)),
        );
        assert_eq!(diagnostics.totals().class_changes, 1);
        diagnostics.observe(
            &announce(OTHER, OTHER, 6),
            &meta(start + Duration::from_secs_f64(5.1)),
        );
        assert_eq!(diagnostics.totals().reelections, 1);
    }

    /// A port that goes away must take its measurements with it. If not, a long capture keeps a stream for each clock
    /// that ever came.
    #[test]
    fn retiring_a_port_forgets_its_measurements() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        steady(&mut diagnostics, start, 10, 0.125);
        assert!(!diagnostics.arrival.streams.is_empty());
        diagnostics.retain_ports(|_| false);
        assert!(diagnostics.arrival.streams.is_empty());
        assert!(diagnostics.offset.masters.is_empty());
    }

    /// Makes capture data at `at`, heard on the NIC `interface`.
    /// Why: the two-NIC tests give each packet its NIC, as IP_PKTINFO does.
    fn meta_on(at: Instant, interface: &str) -> Meta {
        Meta {
            interface: interface.into(),
            ..meta(at)
        }
    }

    /// Feeds two PTP networks on domain 0, one on each NIC. On `eth-b`, GRANDMASTER announces with `class_on_second_network` and sends Sync.
    /// On `eth-a`, OTHER announces once at the start, and GRANDMASTER (class `class_on_first_network`) announces each second.
    /// Why: the two-NIC tests show that a change on one NIC does not change the verdict of a clock on the other NIC.
    fn two_networks(
        diagnostics: &mut Diagnostics,
        start: Instant,
        class_on_first_network: u8,
        class_on_second_network: u8,
    ) {
        for step in 0..40u16 {
            let at = start + Duration::from_secs_f64(0.125 * f64::from(step));
            if step == 0 {
                diagnostics.observe(&announce(OTHER, OTHER, 6), &meta_on(at, "eth-a"));
            }
            if step % 8 == 0 {
                diagnostics.observe(
                    &announce(GRANDMASTER, GRANDMASTER, class_on_first_network),
                    &meta_on(at, "eth-a"),
                );
                diagnostics.observe(
                    &announce(GRANDMASTER, GRANDMASTER, class_on_second_network),
                    &meta_on(at, "eth-b"),
                );
            }
            diagnostics.observe(&sync(GRANDMASTER, step), &meta_on(at, "eth-b"));
        }
    }

    /// A change of master on NIC A must not make a clock on NIC B unstable (issue #1). Before the fix, the agent and
    /// the monitor took the election of any NIC, in HashMap order.
    #[test]
    fn a_master_change_on_one_nic_does_not_touch_the_other_nic() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        two_networks(&mut diagnostics, start, 6, 6);
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        // On eth-a: OTHER is elected first, GRANDMASTER wins, then OTHER times out. Two changes and one claim: unstable.
        let election_on_a = diagnostics
            .election
            .domain_on(Some("eth-a"), 0, Variant::V2Udp)
            .unwrap();
        assert_eq!(election_on_a.changes, 2);
        assert!(!election_on_a.unresolved());
        assert_eq!(
            diagnostics.verdict_on(&key, Some(GRANDMASTER), Some("eth-a")),
            Verdict::Unstable
        );
        assert_eq!(
            diagnostics.verdict_on(&key, Some(GRANDMASTER), Some("eth-b")),
            Verdict::Stable
        );
    }

    /// A grandmaster in holdover on NIC A must not put the same identity on NIC B in holdover.
    /// Why: the holdover check uses the claim on the clock's NIC, as the election check does.
    #[test]
    fn holdover_on_one_nic_does_not_touch_the_other_nic() {
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        two_networks(&mut diagnostics, start, 7, 6);
        let key = PortKey::of(&sync(GRANDMASTER, 0));
        assert_eq!(
            diagnostics.verdict_on(&key, Some(GRANDMASTER), Some("eth-b")),
            Verdict::Stable
        );
        let claim_on_a = diagnostics
            .election
            .claim_on(Some("eth-a"), 0, Variant::V2Udp, &GRANDMASTER)
            .unwrap();
        assert!(claim_on_a.in_holdover());
    }
}
