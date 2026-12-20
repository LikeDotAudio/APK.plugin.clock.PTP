// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The offset from the master, the clock drift, and the delays that a passive listener can measure.
//!
//! Why a separate file: the offset reading is one of the three diagnostics. diagnostics.rs holds an `OffsetWatch`.
//! report.rs and bin/ptp-monitor.rs show its numbers.

use crate::flow::PortKey;
use crate::message::{FLAG_PTP_TIMESCALE, MessageType, PtpMessage, Timestamp, Variant};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The number of nanoseconds in one second, as the integer that the time stamp arithmetic uses.
const NANOS_PER_SECOND: i128 = 1_000_000_000;

/// The time for which the watch keeps half of an exchange that has no partner.
///
/// Why: the same reason as in `FlowTracker`. Sequence IDs wrap. Without the limit, a wrapped sequence 65536 messages
/// later can complete a Sync whose Follow_Up was lost, and give one very large false offset.
const PAIRING_TIMEOUT: Duration = Duration::from_secs(10);

/// The maximum number of open halves at one time. Why: a flood must not grow the map with no limit between sweeps.
const PAIRING_CAPACITY: usize = 4096;

/// A Sync that waits for the Follow_Up that carries its true departure time.
struct PendingSync {
    arrived_at: SystemTime,
    seen_at: Instant,
    correction_nanos: f64,
    ptp_timescale: bool,
}

/// A Pdelay_Resp that waits for the Follow_Up that carries `t3`.
struct PendingPeer {
    request_received: Timestamp,
    seen_at: Instant,
}

/// The offset samples of one master port, as this host sees them.
///
/// Why: the report and the monitor show the offset, its spread and the drift of each master.
///
/// WHAT THE ABSOLUTE VALUE CONTAINS
///
/// A passive listener never sees `t2` (the time stamp of the slave at receipt). Thus it cannot calculate the
/// `offsetFromMaster` that a slave calculates. It can calculate the difference between the master's own departure
/// time stamp and this host's clock at the arrival of the packet:
///
/// ```text
///   apparent offset = (arrival on this host, in TAI (International Atomic Time))
///                   - (t1 + every correctionField on the way)
/// ```
///
/// This is the sum of three values: this host's own clock error against the grandmaster, the one-way network delay
/// to this capture point, and the latency of our own capture stack. Thus the absolute value is a limit, not a
/// measurement. For this reason, its name is `apparent` everywhere.
///
/// WHY THE VALUE IS STILL USEFUL
///
/// Two of the three values are constant during a capture. Thus the variation is the grandmaster's stability at this
/// point on the network. The slope is the frequency error between this host and that grandmaster, in nanoseconds per
/// second. That value goes wrong first when a master falls out of lock, hours before a listener can hear a problem.
///
/// The record adds the samples relative to `base_nanos`, not as absolute nanoseconds since the epoch. An absolute
/// PTP (Precision Time Protocol) time stamp is about 1.8e18 nanoseconds, and an `f64` has 53 bits. Thus a sum of the absolute values loses the
/// nanoseconds that the measurement is about.
#[derive(Debug, Clone)]
pub struct MasterOffset {
    pub samples: u64,
    base_nanos: i128,
    running_mean: f64,
    squared_deviations: f64,
    relative_lowest: f64,
    relative_highest: f64,
    latest_relative: f64,
    /// The least-squares sums: seconds against relative nanoseconds.
    elapsed_total: f64,
    elapsed_squared_total: f64,
    relative_total: f64,
    product_total: f64,
    first_at: Instant,
    pub last_at: Instant,
    /// True after an Announce in this domain gave `currentUtcOffset`. Without it, the arrival time stamp is UTC (Coordinated Universal Time) and
    /// `t1` is TAI. The two are different by the leap-second count, which puts 37 false seconds in the answer.
    pub utc_offset_applied: bool,
    /// True when the master marks its time stamps as on the PTP timescale. When false, the epoch is arbitrary and the
    /// absolute value means nothing. Only the variation and the drift are then correct.
    pub ptp_timescale: bool,
}

impl MasterOffset {
    /// Makes an empty record with `nanos` as its base. Why: `OffsetWatch` makes one for each new master port.
    fn new(nanos: i128, at: Instant, utc_offset_applied: bool, ptp_timescale: bool) -> Self {
        Self {
            samples: 0,
            base_nanos: nanos,
            running_mean: 0.0,
            squared_deviations: 0.0,
            relative_lowest: f64::INFINITY,
            relative_highest: f64::NEG_INFINITY,
            latest_relative: 0.0,
            elapsed_total: 0.0,
            elapsed_squared_total: 0.0,
            relative_total: 0.0,
            product_total: 0.0,
            first_at: at,
            last_at: at,
            utc_offset_applied,
            ptp_timescale,
        }
    }

    /// Adds one offset sample at `at`: the mean, the spread, the range and the slope sums.
    /// Why: `OffsetWatch::sample_with` calls it for each paired Sync.
    fn push(&mut self, nanos: i128, at: Instant) {
        let relative = (nanos - self.base_nanos) as f64;
        self.samples += 1;
        let deviation = relative - self.running_mean;
        self.running_mean += deviation / self.samples as f64;
        self.squared_deviations += deviation * (relative - self.running_mean);
        self.relative_lowest = self.relative_lowest.min(relative);
        self.relative_highest = self.relative_highest.max(relative);
        self.latest_relative = relative;

        let elapsed = at.saturating_duration_since(self.first_at).as_secs_f64();
        self.elapsed_total += elapsed;
        self.elapsed_squared_total += elapsed * elapsed;
        self.relative_total += relative;
        self.product_total += elapsed * relative;
        self.last_at = at;
    }

    /// Gives the last apparent offset, in nanoseconds. Why: the report shows it.
    pub fn latest_nanos(&self) -> i128 {
        self.base_nanos + self.latest_relative as i128
    }

    /// Gives the mean apparent offset during the capture, in nanoseconds. Why: the report and the monitor show it.
    pub fn mean_nanos(&self) -> i128 {
        self.base_nanos + self.running_mean as i128
    }

    /// Gives the spread of the apparent offset, as a standard deviation in nanoseconds.
    ///
    /// Why: the spread is the part that is not constant. Thus it tells about the clock, not about the path.
    pub fn spread_nanos(&self) -> Option<f64> {
        (self.samples > 1).then(|| (self.squared_deviations / (self.samples - 1) as f64).sqrt())
    }

    /// Gives the range of the apparent offset, from the worst to the best sample, in nanoseconds.
    /// Why: the report shows it.
    pub fn peak_to_peak_nanos(&self) -> Option<f64> {
        (self.samples > 1).then_some(self.relative_highest - self.relative_lowest)
    }

    /// Gives the frequency error against this master, in nanoseconds per second.
    ///
    /// Why: a master that falls out of lock drifts first. This is the least-squares slope of the apparent offset
    /// against the time. Two samples 1 millisecond apart give a slope that is only noise. Thus the function gives no answer
    /// until there are 8 samples over at least 1 s.
    pub fn drift_per_second(&self) -> Option<f64> {
        if self.samples < 8 {
            return None;
        }
        let count = self.samples as f64;
        let span = self
            .last_at
            .saturating_duration_since(self.first_at)
            .as_secs_f64();
        if span < 1.0 {
            return None;
        }
        let denominator = count * self.elapsed_squared_total - self.elapsed_total.powi(2);
        (denominator.abs() > f64::EPSILON).then(|| {
            (count * self.product_total - self.elapsed_total * self.relative_total) / denominator
        })
    }

    /// Gives the wall time that the samples cover, in seconds. Why: the monitor shows the window of the drift.
    pub fn observed_seconds(&self) -> f64 {
        self.last_at
            .saturating_duration_since(self.first_at)
            .as_secs_f64()
    }
}

/// The delays that a passive listener CAN measure, for each port.
///
/// Why: the report and the monitor show the delay of the path. This is not `meanPathDelay`: that needs `t2` and `t3`,
/// which only the two end points have. On the wire, these two values are true delays:
///
/// * `correction`: the sum of `correctionField`. Each transparent clock between the grandmaster and this point adds
///   its own residence time to it. This IS the part of the path in the switches, as the switches give it.
/// * `turnaround`: `t3 - t2` from a peer-delay responder. The two time stamps are in its own two messages and on its
///   own clock. Thus the subtraction is correct without knowledge of the time of other clocks.
#[derive(Debug, Clone, Default)]
pub struct PathDelay {
    pub correction_samples: u64,
    pub correction_total: f64,
    pub correction_peak: f64,
    pub turnaround_samples: u64,
    pub turnaround_total: f64,
    pub turnaround_peak: f64,
}

impl PathDelay {
    /// Gives the mean transparent-clock residence time, in nanoseconds. Why: the report shows it.
    pub fn mean_correction(&self) -> Option<f64> {
        (self.correction_samples > 0)
            .then(|| self.correction_total / self.correction_samples as f64)
    }

    /// Gives the mean turnaround of a peer-delay responder, in nanoseconds. Why: the report and the monitor show it.
    pub fn mean_turnaround(&self) -> Option<f64> {
        (self.turnaround_samples > 0)
            .then(|| self.turnaround_total / self.turnaround_samples as f64)
    }
}

/// The offset and delay measurement of each master on the wire.
///
/// Why: `Diagnostics` holds one, and feeds it each message with the wall-clock time of its arrival.
#[derive(Default)]
pub struct OffsetWatch {
    pub masters: HashMap<PortKey, MasterOffset>,
    pub delays: HashMap<PortKey, PathDelay>,
    utc_offsets: HashMap<(u8, Variant), i16>,
    pending_sync: HashMap<(PortKey, u16), PendingSync>,
    pending_peer: HashMap<(PortKey, u16), PendingPeer>,
}

impl OffsetWatch {
    /// Feeds one message, with the wall-clock time at which it came to this host. Why: `Diagnostics::observe`.
    pub fn observe(&mut self, message: &PtpMessage, arrived_at: SystemTime, at: Instant) {
        let key = PortKey::of(message);
        match message.message_type {
            MessageType::Announce => {
                if let Some(announce) = &message.announce {
                    self.utc_offsets.insert(
                        (message.domain, message.variant),
                        announce.current_utc_offset,
                    );
                }
            }
            MessageType::Sync => {
                self.note_correction(key, message.correction_ns);
                if message.is_two_step() {
                    self.remember_sync(key, message, arrived_at, at);
                } else if let Some(timestamp) = live_timestamp(message) {
                    self.sample(
                        key,
                        message,
                        timestamp,
                        arrived_at,
                        at,
                        message.correction_ns,
                    );
                }
            }
            MessageType::FollowUp => {
                self.note_correction(key, message.correction_ns);
                let Some(pending) = self.pending_sync.remove(&(key, message.sequence_id)) else {
                    return;
                };
                let Some(timestamp) = live_timestamp(message) else {
                    return;
                };
                // The Sync is the packet that crossed the network. The Follow_Up only carries the value. If the watch
                // paired the t1 of the Follow_Up with the Follow_Up's OWN arrival, the gap between the two packets
                // would go into the offset. That gap is a property of the master's transmit path, not of the clock.
                let correction = pending.correction_nanos + message.correction_ns;
                let ptp_timescale = pending.ptp_timescale;
                self.sample_with(
                    key,
                    message.domain,
                    message.variant,
                    timestamp,
                    pending.arrived_at,
                    at,
                    correction,
                    ptp_timescale,
                );
            }
            MessageType::PdelayResp => {
                if message.is_two_step()
                    && let Some(timestamp) = live_timestamp(message)
                {
                    self.sweep_peer(at);
                    self.pending_peer.insert(
                        (key, message.sequence_id),
                        PendingPeer {
                            request_received: timestamp,
                            seen_at: at,
                        },
                    );
                }
            }
            MessageType::PdelayRespFollowUp => {
                let Some(pending) = self.pending_peer.remove(&(key, message.sequence_id)) else {
                    return;
                };
                let Some(response_origin) = live_timestamp(message) else {
                    return;
                };
                let turnaround = as_nanos(&response_origin) - as_nanos(&pending.request_received);
                // The two time stamps are the responder's own. Thus a negative result is not a clock disagreement: it
                // is a bad pair. If the watch added it to the mean, each value here would become smaller.
                if turnaround >= 0 {
                    let delay = self.delays.entry(key).or_default();
                    delay.turnaround_samples += 1;
                    delay.turnaround_total += turnaround as f64;
                    delay.turnaround_peak = delay.turnaround_peak.max(turnaround as f64);
                }
            }
            _ => {}
        }
    }

    /// Gives the offset record of one master port, if the watch paired a Sync. Why: the report and the monitor.
    pub fn master(&self, key: &PortKey) -> Option<&MasterOffset> {
        self.masters.get(key)
    }

    /// Gives the delay record of one port, if any. Why: the report and the monitor.
    pub fn delay(&self, key: &PortKey) -> Option<&PathDelay> {
        self.delays.get(key)
    }

    /// Removes the ports that are gone. Why: the memory must follow the clock table.
    pub fn retain_ports(&mut self, keep: impl Fn(&PortKey) -> bool) {
        self.masters.retain(|key, _| keep(key));
        self.delays.retain(|key, _| keep(key));
        self.pending_sync.retain(|(key, _), _| keep(key));
        self.pending_peer.retain(|(key, _), _| keep(key));
    }

    /// Adds the `correctionField` of a Sync or Follow_Up to the port's delay record. Why: see `PathDelay`.
    fn note_correction(&mut self, key: PortKey, correction: f64) {
        let delay = self.delays.entry(key).or_default();
        delay.correction_samples += 1;
        delay.correction_total += correction;
        delay.correction_peak = delay.correction_peak.max(correction.abs());
    }

    /// Keeps a two-step Sync until its Follow_Up comes. Why: the Follow_Up carries `t1`; the Sync gives the arrival.
    fn remember_sync(
        &mut self,
        key: PortKey,
        message: &PtpMessage,
        arrived_at: SystemTime,
        at: Instant,
    ) {
        self.sweep_sync(at);
        self.pending_sync.insert(
            (key, message.sequence_id),
            PendingSync {
                arrived_at,
                seen_at: at,
                correction_nanos: message.correction_ns,
                ptp_timescale: message.flags & FLAG_PTP_TIMESCALE != 0,
            },
        );
    }

    /// Takes one offset sample from a message's own time stamp (a one-step Sync). Why: `observe` uses it.
    fn sample(
        &mut self,
        key: PortKey,
        message: &PtpMessage,
        origin: Timestamp,
        arrived_at: SystemTime,
        at: Instant,
        correction: f64,
    ) {
        let ptp_timescale = message.flags & FLAG_PTP_TIMESCALE != 0;
        self.sample_with(
            key,
            message.domain,
            message.variant,
            origin,
            arrived_at,
            at,
            correction,
            ptp_timescale,
        );
    }

    /// Takes one offset sample: the arrival in TAI, minus `t1`, minus the correction. Why: the one-step and the
    /// two-step paths both end here.
    #[allow(clippy::too_many_arguments)]
    fn sample_with(
        &mut self,
        key: PortKey,
        domain: u8,
        variant: Variant,
        origin: Timestamp,
        arrived_at: SystemTime,
        at: Instant,
        correction: f64,
        ptp_timescale: bool,
    ) {
        let Ok(since_epoch) = arrived_at.duration_since(UNIX_EPOCH) else {
            return;
        };
        let utc_offset = self.utc_offsets.get(&(domain, variant)).copied();
        let arrival_nanos =
            since_epoch.as_nanos() as i128 + i128::from(utc_offset.unwrap_or(0)) * NANOS_PER_SECOND;
        let offset = arrival_nanos - as_nanos(&origin) - correction.round() as i128;

        let record = self
            .masters
            .entry(key)
            .or_insert_with(|| MasterOffset::new(offset, at, utc_offset.is_some(), ptp_timescale));
        record.utc_offset_applied = utc_offset.is_some();
        record.ptp_timescale = ptp_timescale;
        record.push(offset, at);
    }

    /// Removes old open Syncs, but only when the map is full. Why: see `PAIRING_CAPACITY`.
    fn sweep_sync(&mut self, now: Instant) {
        if self.pending_sync.len() < PAIRING_CAPACITY {
            return;
        }
        self.pending_sync
            .retain(|_, pending| now.saturating_duration_since(pending.seen_at) < PAIRING_TIMEOUT);
    }

    /// Removes old open Pdelay_Resp messages, but only when the map is full. Why: see `PAIRING_CAPACITY`.
    fn sweep_peer(&mut self, now: Instant) {
        if self.pending_peer.len() < PAIRING_CAPACITY {
            return;
        }
        self.pending_peer
            .retain(|_, pending| now.saturating_duration_since(pending.seen_at) < PAIRING_TIMEOUT);
    }
}

/// Gives the time stamp of a message, if it is set (not zero).
///
/// Why: a one-step transmitter that cannot stamp on the wire sends zeros. If the watch used that as an epoch time,
/// the offset would be the age of the universe.
fn live_timestamp(message: &PtpMessage) -> Option<Timestamp> {
    message.timestamp.filter(|timestamp| !timestamp.is_zero())
}

/// Gives a PTP time stamp as nanoseconds. Why: the offset and the turnaround subtract time stamps.
fn as_nanos(timestamp: &Timestamp) -> i128 {
    timestamp.seconds as i128 * NANOS_PER_SECOND + i128::from(timestamp.nanos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::parse;

    const GRANDMASTER: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];

    /// Makes a v2 message of type `message_type` with the given flags, time stamp and correction.
    fn message(
        message_type: u8,
        sequence: u16,
        two_step: bool,
        timestamp: Option<(u64, u32)>,
        correction_nanos: i64,
    ) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = message_type;
        payload[1] = 0x02;
        // twoStep is in octet 0 of flagField, ptpTimescale is in octet 1.
        payload[6] = if two_step { 0x02 } else { 0x00 };
        payload[7] = 0x08;
        payload[8..16].copy_from_slice(&(correction_nanos << 16).to_be_bytes());
        payload[20..28].copy_from_slice(&GRANDMASTER);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[30..32].copy_from_slice(&sequence.to_be_bytes());
        payload[33] = 0xFD;
        let (seconds, nanos) = timestamp.unwrap_or((0, 0));
        let mut body = vec![0u8; 10];
        body[0..6].copy_from_slice(&seconds.to_be_bytes()[2..8]);
        body[6..10].copy_from_slice(&nanos.to_be_bytes());
        if matches!(message_type & 0x0F, 0x3 | 0x9 | 0xA) {
            body.extend_from_slice(&[0u8; 10]);
        }
        payload.extend_from_slice(&body);
        parse(&payload, Variant::V2Udp).unwrap()
    }

    /// Makes an Announce from GRANDMASTER with `currentUtcOffset` = `utc_offset`.
    fn announce(utc_offset: i16) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = 0xB;
        payload[1] = 0x02;
        payload[20..28].copy_from_slice(&GRANDMASTER);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        let mut body = vec![0u8; 30];
        body[10..12].copy_from_slice(&utc_offset.to_be_bytes());
        body[14] = 6;
        body[19..27].copy_from_slice(&GRANDMASTER);
        payload.extend_from_slice(&body);
        parse(&payload, Variant::V2Udp).unwrap()
    }

    /// Gives a wall-clock time `seconds` and `nanos` after the Unix epoch.
    fn wall(seconds: u64, nanos: u32) -> SystemTime {
        UNIX_EPOCH + Duration::new(seconds, nanos)
    }

    /// The watch can measure a one-step Sync at its arrival: the departure time stamp is in the packet.
    #[test]
    fn a_one_step_sync_yields_an_offset_immediately() {
        let mut watch = OffsetWatch::default();
        let at = Instant::now();
        watch.observe(&announce(37), wall(1_000_000_000, 0), at);
        // Departure at TAI 1_000_000_037.0, arrival at UTC 1_000_000_000 plus 250 us. With currentUtcOffset 37 applied,
        // the two agree. The remainder is the 250 us by which this host is late, plus the path.
        watch.observe(
            &message(0x0, 1, false, Some((1_000_000_037, 0)), 0),
            wall(1_000_000_000, 250_000),
            at,
        );
        let record = watch.masters.values().next().unwrap();
        assert_eq!(record.samples, 1);
        assert!(record.utc_offset_applied);
        assert_eq!(record.latest_nanos(), 250_000);
    }

    /// Without an Announce, there is no `currentUtcOffset`, and the 37 s TAI-UTC difference goes into the answer. The
    /// record must tell which is true.
    #[test]
    fn an_unapplied_utc_offset_is_declared_not_hidden() {
        let mut watch = OffsetWatch::default();
        watch.observe(
            &message(0x0, 1, false, Some((1_000_000_037, 0)), 0),
            wall(1_000_000_000, 250_000),
            Instant::now(),
        );
        let record = watch.masters.values().next().unwrap();
        assert!(!record.utc_offset_applied);
        assert_eq!(record.latest_nanos(), 250_000 - 37 * 1_000_000_000);
    }

    /// The watch measures a two-step Sync against the SYNC's arrival and the FOLLOW_UP's time stamp. If it used the
    /// Follow_Up's own arrival, the master's transmit gap would go into the offset.
    #[test]
    fn a_two_step_pair_uses_the_syncs_arrival_and_the_follow_ups_stamp() {
        let mut watch = OffsetWatch::default();
        let at = Instant::now();
        watch.observe(&announce(37), wall(1_000_000_000, 0), at);
        watch.observe(
            &message(0x0, 9, true, None, 0),
            wall(1_000_000_000, 250_000),
            at,
        );
        assert!(watch.masters.is_empty(), "a Sync alone is not yet a sample");
        watch.observe(
            &message(0x8, 9, true, Some((1_000_000_037, 0)), 0),
            // 40 milliseconds later. This time must not show in the answer.
            wall(1_000_000_000, 40_250_000),
            at,
        );
        let record = watch.masters.values().next().unwrap();
        assert_eq!(record.latest_nanos(), 250_000);
    }

    /// The correctionField is the switches' own statement of how long they held the packet. Without it, the watch
    /// shows the latency of the switches as clock error.
    #[test]
    fn the_correction_field_is_subtracted_from_the_offset() {
        let mut watch = OffsetWatch::default();
        let at = Instant::now();
        watch.observe(&announce(37), wall(1_000_000_000, 0), at);
        watch.observe(
            &message(0x0, 1, false, Some((1_000_000_037, 0)), 50_000),
            wall(1_000_000_000, 250_000),
            at,
        );
        let record = watch.masters.values().next().unwrap();
        assert_eq!(
            record.latest_nanos(),
            200_000,
            "250us arrival less 50us residence"
        );
        let delay = watch.delays.values().next().unwrap();
        assert_eq!(delay.mean_correction(), Some(50_000.0));
    }

    /// A master that runs fast against this host gives a straight line. Its slope is the frequency error in ns/s.
    #[test]
    fn a_linear_walk_is_reported_as_drift() {
        let mut watch = OffsetWatch::default();
        let start = Instant::now();
        watch.observe(&announce(37), wall(1_000_000_000, 0), start);
        // Ten Syncs 1 s apart, each 1 us later than the last.
        for step in 0..20u64 {
            watch.observe(
                &message(0x0, step as u16, false, Some((1_000_000_037 + step, 0)), 0),
                wall(1_000_000_000 + step, 1_000 * step as u32),
                start + Duration::from_secs(step),
            );
        }
        let record = watch.masters.values().next().unwrap();
        let drift = record.drift_per_second().unwrap();
        assert!((drift - 1_000.0).abs() < 1.0, "1us per second, got {drift}");
        assert!(record.spread_nanos().unwrap() > 0.0);
    }

    /// Too few samples over too short a window are noise, not a drift rate.
    #[test]
    fn drift_refuses_to_answer_from_a_handful_of_samples() {
        let mut watch = OffsetWatch::default();
        let start = Instant::now();
        for step in 0..4u64 {
            watch.observe(
                &message(0x0, step as u16, false, Some((1_000_000_037 + step, 0)), 0),
                wall(1_000_000_000 + step, 0),
                start + Duration::from_secs(step),
            );
        }
        assert_eq!(
            watch.masters.values().next().unwrap().drift_per_second(),
            None
        );
    }

    /// The two time stamps of the peer-delay responder are its own. Thus the subtraction is correct with no shared
    /// time.
    #[test]
    fn peer_delay_turnaround_comes_from_the_responders_own_two_stamps() {
        let mut watch = OffsetWatch::default();
        let at = Instant::now();
        watch.observe(
            &message(0x3, 12, true, Some((500, 1_000)), 0),
            wall(1_000, 0),
            at,
        );
        watch.observe(
            &message(0xA, 12, true, Some((500, 6_000)), 0),
            wall(1_000, 0),
            at,
        );
        let delay = watch.delays.values().next().unwrap();
        assert_eq!(delay.turnaround_samples, 1);
        assert_eq!(delay.mean_turnaround(), Some(5_000.0));
    }

    /// A one-step transmitter that cannot stamp on the wire sends zeros. As an epoch time, that is 1970, and the
    /// offset becomes decades.
    #[test]
    fn a_zero_timestamp_is_not_a_measurement() {
        let mut watch = OffsetWatch::default();
        watch.observe(
            &message(0x0, 1, false, None, 0),
            wall(1_000_000_000, 0),
            Instant::now(),
        );
        assert!(watch.masters.is_empty());
    }

    /// A Follow_Up with no Sync (the capture started during a stream) must not make a sample, and must not panic.
    #[test]
    fn an_orphan_follow_up_produces_no_sample() {
        let mut watch = OffsetWatch::default();
        watch.observe(
            &message(0x8, 400, true, Some((1_000_000_037, 0)), 0),
            wall(1_000_000_000, 0),
            Instant::now(),
        );
        assert!(watch.masters.is_empty());
    }
}
