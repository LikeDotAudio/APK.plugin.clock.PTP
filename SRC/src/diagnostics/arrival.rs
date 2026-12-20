// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Packet arrival timing: the rate, the jitter and the loss of each message stream.
//!
//! Why a separate file: the arrival reading is one of the three diagnostics. diagnostics.rs holds an `ArrivalWatch`
//! and uses its streams for the verdict. report.rs and bin/ptp-monitor.rs show the numbers.

use crate::flow::PortKey;
use crate::message::{MessageType, PtpMessage};
use std::collections::HashMap;
use std::time::Instant;

/// One stream of messages: one port that sends one message type.
///
/// Why: PTP (Precision Time Protocol) keeps a separate `sequenceId` counter for each message type on each port. Thus this key is the exact
/// scope in which a gap in the sequence means a lost message. With a wider key (for example, one for each port), a
/// Sync and an Announce share one counter, which they do not share on the wire. Then each second packet shows as a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StreamKey {
    pub port: PortKey,
    pub message_type: MessageType,
}

/// The arrival timing of one stream, added packet by packet.
///
/// Why: the verdict and the report need the rate, the spread and the loss of each stream.
///
/// WHAT THESE NUMBERS ARE, AND WHAT THEY ARE NOT
///
/// Each interval is the time between two arrivals at *this capture point*, with a user-space read between them. Thus
/// the spread is a MINIMUM of the network's packet delay variation, and never the network's value alone: our own
/// scheduling is in it. It is still the correct tool for the three questions that a dropout gives:
///
///   * does the master still send at the rate that it announces (`rate_error`),
///   * does the spacing become irregular (`jitter`, `variation_peak`),
///   * do messages go missing (`lost`, `loss_ratio`).
///
/// A *change* answers all three questions, and the constant part of our own overhead cancels out of a change. This
/// reading must not invite a user to show an absolute value in nanoseconds as "the network's jitter". For this
/// reason, no name in this file names the network.
///
/// The variance uses Welford's method, not a sum of squares. A Sync stream at 8 messages/s for one hour gives 28,800
/// samples of a value near 0.125. The simple method loses the spread into the mean long before that.
#[derive(Debug, Clone)]
pub struct Cadence {
    pub count: u64,
    /// The rate that this stream ANNOUNCES, from `logMessageInterval`, in seconds.
    ///
    /// This is set only for the message types whose interval field gives their own rate. On a Delay_Resp, the same
    /// byte carries `logMinDelayReqInterval`. That is an instruction to the requester, not the rate of this stream.
    /// If the watch read it as a rate, each correct master would show the wrong rate.
    pub expected_interval: Option<f64>,
    pub first_at: Instant,
    pub last_at: Instant,
    pub intervals: u64,
    running_mean: f64,
    squared_deviations: f64,
    pub shortest: f64,
    pub longest: f64,
    previous_interval: Option<f64>,
    pub variation_samples: u64,
    variation_total: f64,
    /// The largest swing from one arrival interval to the next, in seconds. This is the IPDV of RFC 3393, taken in
    /// pairs. A buffer must absorb this swing.
    pub variation_peak: f64,
    previous_sequence: Option<u16>,
    pub lost: u64,
    pub reordered: u64,
    pub duplicated: u64,
}

impl Cadence {
    /// Makes an empty record that starts at `at`. Why: `ArrivalWatch` makes one for each new stream.
    fn new(at: Instant) -> Self {
        Self {
            count: 0,
            expected_interval: None,
            first_at: at,
            last_at: at,
            intervals: 0,
            running_mean: 0.0,
            squared_deviations: 0.0,
            shortest: f64::INFINITY,
            longest: 0.0,
            previous_interval: None,
            variation_samples: 0,
            variation_total: 0.0,
            variation_peak: 0.0,
            previous_sequence: None,
            lost: 0,
            reordered: 0,
            duplicated: 0,
        }
    }

    /// Gives the mean time between arrivals, in seconds, after two arrivals. Why: `rate_error` and the report use it.
    pub fn mean_interval(&self) -> Option<f64> {
        (self.intervals > 0).then_some(self.running_mean)
    }

    /// Gives the standard deviation of the interval, in seconds: the spread for which a receiver sizes its buffer.
    ///
    /// Why it needs two intervals, not two packets: one interval has no spread, and the sample variance would divide
    /// by zero.
    pub fn jitter(&self) -> Option<f64> {
        (self.intervals > 1).then(|| (self.squared_deviations / (self.intervals - 1) as f64).sqrt())
    }

    /// Gives the mean size of the swing between two intervals in sequence. Why: the report shows it beside the peak.
    pub fn variation_mean(&self) -> Option<f64> {
        (self.variation_samples > 0).then(|| self.variation_total / self.variation_samples as f64)
    }

    /// Gives the difference between the measured rate and the announced rate, as a part of the announced rate.
    ///
    /// Why: `0.02` is a master 2 % slow. A master that no longer controls itself drifts here before a listener can
    /// hear it. That is the reason to watch it.
    pub fn rate_error(&self) -> Option<f64> {
        let expected = self.expected_interval?;
        let observed = self.mean_interval()?;
        (expected > 0.0).then(|| (observed - expected) / expected)
    }

    /// Gives the part of this stream's messages that never came.
    ///
    /// Why: the verdict is lossy above a limit. The watch counts gaps in the sequence. Thus a message that the capture
    /// dropped looks the same as a message that the network dropped. A listener after this NIC (Network Interface Card) loses both, and the
    /// watch makes up neither.
    pub fn loss_ratio(&self) -> Option<f64> {
        let expected = self.count + self.lost;
        (expected > 0).then(|| self.lost as f64 / expected as f64)
    }

    /// Adds one arrival: the interval, the spread, the announced rate and the sequence. Why: `ArrivalWatch::observe`.
    fn observe(&mut self, message: &PtpMessage, at: Instant) {
        if self.count > 0 {
            let interval = at.saturating_duration_since(self.last_at).as_secs_f64();
            self.intervals += 1;
            let deviation = interval - self.running_mean;
            self.running_mean += deviation / self.intervals as f64;
            self.squared_deviations += deviation * (interval - self.running_mean);
            self.shortest = self.shortest.min(interval);
            self.longest = self.longest.max(interval);
            if let Some(previous) = self.previous_interval {
                let swing = (interval - previous).abs();
                self.variation_samples += 1;
                self.variation_total += swing;
                self.variation_peak = self.variation_peak.max(swing);
            }
            self.previous_interval = Some(interval);
        }

        self.count += 1;
        self.last_at = at;
        if advertises_own_rate(message.message_type) {
            self.expected_interval = Some(message.interval_secs());
        }
        self.follow_sequence(message.sequence_id);
    }

    /// Counts one sequence number against the last one.
    ///
    /// Why the difference wraps and is not `>`: sequence IDs have 16 bits and wrap. The watch reads half of the space
    /// as forward and half as backward. Only that reading is correct at the wrap. At 65535 → 0, the simple form shows
    /// 65535 lost messages on a stream that lost none, one time each two hours on a gPTP Sync.
    fn follow_sequence(&mut self, sequence: u16) {
        let Some(previous) = self.previous_sequence else {
            self.previous_sequence = Some(sequence);
            return;
        };
        match sequence.wrapping_sub(previous) {
            0 => self.duplicated += 1,
            1 => self.previous_sequence = Some(sequence),
            forward if forward < 0x8000 => {
                self.lost += u64::from(forward) - 1;
                self.previous_sequence = Some(sequence);
            }
            // Before the highest sequence: a reorder, or a sender that started its counter again. The gap that it seems
            // to leave is not loss, and the highest mark must not go back.
            _ => self.reordered += 1,
        }
    }
}

/// Tells if the `logMessageInterval` of this message type gives its own rate (Sync, Announce, Pdelay_Req).
/// Why: see `Cadence::expected_interval`.
fn advertises_own_rate(message_type: MessageType) -> bool {
    matches!(
        message_type,
        MessageType::Sync | MessageType::Announce | MessageType::PdelayReq
    )
}

/// Each stream that the capture heard, with the port and the message type as the key.
///
/// Why: `Diagnostics` holds one, and the verdict reads the Sync stream of a port from it.
#[derive(Default)]
pub struct ArrivalWatch {
    pub streams: HashMap<StreamKey, Cadence>,
}

impl ArrivalWatch {
    /// Adds one message to its stream. Why: `Diagnostics::observe` calls it for each message.
    pub fn observe(&mut self, message: &PtpMessage, at: Instant) {
        let key = StreamKey {
            port: PortKey::of(message),
            message_type: message.message_type,
        };
        self.streams
            .entry(key)
            .or_insert_with(|| Cadence::new(at))
            .observe(message, at);
    }

    /// Gives the stream of one port and message type. Why: the verdict and the report read one stream at a time.
    pub fn stream(&self, port: &PortKey, message_type: MessageType) -> Option<&Cadence> {
        self.streams.get(&StreamKey {
            port: *port,
            message_type,
        })
    }

    /// Removes the streams of ports that are gone. Why: the memory must follow the clock table.
    pub fn retain_ports(&mut self, keep: impl Fn(&PortKey) -> bool) {
        self.streams.retain(|key, _| keep(&key.port));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Variant, parse};
    use std::time::Duration;

    const GRANDMASTER: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];

    /// A Sync with `logMessageInterval` -3, the standard gPTP rate of 125 milliseconds.
    fn sync(sequence: u16) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = 1 << 4;
        payload[1] = 0x02;
        payload[6] = 0x02;
        payload[20..28].copy_from_slice(&GRANDMASTER);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[30..32].copy_from_slice(&sequence.to_be_bytes());
        payload[33] = 0xFD;
        payload.extend_from_slice(&[0u8; 10]);
        parse(&payload, Variant::V2Ethernet).unwrap()
    }

    /// Feeds a Sync stream that starts at sequence `from`, with the given gaps in seconds.
    fn feed(watch: &mut ArrivalWatch, start: Instant, gaps: &[f64], from: u16) {
        let mut at = start;
        let mut sequence = from;
        watch.observe(&sync(sequence), at);
        for gap in gaps {
            at += Duration::from_secs_f64(*gap);
            sequence = sequence.wrapping_add(1);
            watch.observe(&sync(sequence), at);
        }
    }

    #[test]
    fn a_perfectly_spaced_stream_has_no_jitter() {
        let mut watch = ArrivalWatch::default();
        feed(&mut watch, Instant::now(), &[0.125; 8], 0);
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.count, 9);
        assert!((cadence.mean_interval().unwrap() - 0.125).abs() < 1e-9);
        assert!(
            cadence.jitter().unwrap() < 1e-9,
            "even spacing is zero spread"
        );
        assert_eq!(cadence.variation_peak, 0.0);
        assert_eq!(cadence.lost, 0);
    }

    /// The watch measures the rate against the announced rate. A master 20 % slow is a fault long before a listener
    /// hears a problem.
    #[test]
    fn rate_error_is_measured_against_the_advertised_interval() {
        let mut watch = ArrivalWatch::default();
        feed(&mut watch, Instant::now(), &[0.150; 8], 0);
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.expected_interval, Some(0.125));
        let error = cadence.rate_error().unwrap();
        assert!(
            (error - 0.2).abs() < 1e-6,
            "0.150 vs 0.125 is +20%, got {error}"
        );
    }

    /// One late packet in a regular stream is what a buffer must absorb. The peak swing is the value that sizes it.
    #[test]
    fn a_single_late_packet_shows_up_as_peak_variation() {
        let mut watch = ArrivalWatch::default();
        feed(
            &mut watch,
            Instant::now(),
            &[0.125, 0.125, 0.400, 0.125, 0.125],
            0,
        );
        let cadence = watch.streams.values().next().unwrap();
        // 0.400 - 0.125 when it comes, then 0.125 - 0.400 after it: both are 0.275.
        assert!((cadence.variation_peak - 0.275).abs() < 1e-9);
        assert!((cadence.longest - 0.400).abs() < 1e-9);
        assert!(cadence.jitter().unwrap() > 0.1);
    }

    #[test]
    fn a_sequence_gap_is_counted_as_loss() {
        let mut watch = ArrivalWatch::default();
        let at = Instant::now();
        watch.observe(&sync(10), at);
        watch.observe(&sync(14), at + Duration::from_millis(500));
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.lost, 3, "11, 12 and 13 never arrived");
        assert!((cadence.loss_ratio().unwrap() - 0.6).abs() < 1e-9);
    }

    /// The defect that the wrapped difference prevents: at 65535 -> 0, a simple `sequence - previous` shows 65535
    /// lost messages on a stream that lost none, one time each two hours at the standard gPTP Sync rate.
    #[test]
    fn the_sequence_wrap_is_not_sixty_five_thousand_lost_messages() {
        let mut watch = ArrivalWatch::default();
        let at = Instant::now();
        watch.observe(&sync(65534), at);
        watch.observe(&sync(65535), at + Duration::from_millis(125));
        watch.observe(&sync(0), at + Duration::from_millis(250));
        watch.observe(&sync(1), at + Duration::from_millis(375));
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.lost, 0);
        assert_eq!(cadence.count, 4);
    }

    #[test]
    fn a_repeated_sequence_is_a_duplicate_not_a_loss() {
        let mut watch = ArrivalWatch::default();
        let at = Instant::now();
        watch.observe(&sync(7), at);
        watch.observe(&sync(7), at + Duration::from_millis(1));
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.duplicated, 1);
        assert_eq!(cadence.lost, 0);
    }

    /// A reordered arrival must not move the highest mark back. If it did, the next message in order would show as
    /// thousands of lost messages.
    #[test]
    fn a_reordered_arrival_does_not_manufacture_loss() {
        let mut watch = ArrivalWatch::default();
        let at = Instant::now();
        watch.observe(&sync(20), at);
        watch.observe(&sync(21), at + Duration::from_millis(125));
        watch.observe(&sync(19), at + Duration::from_millis(130));
        watch.observe(&sync(22), at + Duration::from_millis(250));
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.reordered, 1);
        assert_eq!(cadence.lost, 0);
    }

    /// Sync and Announce have separate sequence counters on the wire. In one stream, they would show a gap at each
    /// second packet.
    #[test]
    fn message_types_are_separate_streams() {
        let mut watch = ArrivalWatch::default();
        let at = Instant::now();
        let mut announce = sync(1000);
        announce.message_type = MessageType::Announce;
        watch.observe(&sync(5), at);
        watch.observe(&announce, at);
        assert_eq!(watch.streams.len(), 2);
        for cadence in watch.streams.values() {
            assert_eq!(cadence.lost, 0);
        }
    }

    /// One packet is not a rate, and one interval is not a spread. The two functions must give nothing, not a zero.
    #[test]
    fn too_few_samples_report_nothing_rather_than_zero() {
        let mut watch = ArrivalWatch::default();
        let at = Instant::now();
        watch.observe(&sync(1), at);
        let cadence = watch.streams.values().next().unwrap();
        assert_eq!(cadence.mean_interval(), None);
        assert_eq!(cadence.jitter(), None);
        assert_eq!(cadence.rate_error(), None);

        watch.observe(&sync(2), at + Duration::from_millis(125));
        let cadence = watch.streams.values().next().unwrap();
        assert!(cadence.mean_interval().is_some());
        assert_eq!(cadence.jitter(), None, "one interval has no spread");
    }
}
