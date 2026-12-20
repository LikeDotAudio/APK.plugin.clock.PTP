// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Flow tracking: the monitor makes exchanges from a stream of packets.
//!
//! Why a separate file: the pairing of messages is one job. It is apart from the capture (net.rs) and from the
//! readings (diagnostics/). monitor.rs, the diagnostics, agent.rs and bin/ptp-monitor.rs use `FlowTracker` and
//! `PortKey`.
//!
//! A PTP (Precision Time Protocol) capture read one message at a time has little use. The important fact is which messages go together.
//! Three exchanges carry the full protocol:
//!
//! ```text
//! Two-step sync        master ──Sync(sequence N)──▶ slave
//!                      master ──Follow_Up(sequence N, precise t1)──▶ slave
//!
//! Delay request        slave  ──Delay_Req(sequence M)──▶ master   (E2E, end to end)
//!                      master ──Delay_Resp(sequence M, t4)──▶ slave
//!
//! Peer delay           A ──Pdelay_Req(sequence K)──▶ B            (P2P, peer to peer / gPTP)
//!                      B ──Pdelay_Resp(sequence K, t2)──▶ A
//!                      B ──Pdelay_Resp_Follow_Up(sequence K, t3)──▶ A
//! ```
//!
//! The tracker pairs messages by `sequenceId` **in the scope of the sender's port identity and domain**. Each port
//! has its own sequence counter. Thus two clocks can both be on sequence 4521 at the same time. A map with only the
//! sequence as its key can pair a Follow_Up from one grandmaster with a Sync from a different grandmaster. The result
//! is a delta that looks correct but is false.
//!
//! The tracker files a response under the identity of the *requester*, not of the sender. Thus a Delay_Resp finds
//! the Delay_Req that it answers.

use crate::message::{MessageType, PtpMessage, Variant};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Identifies one PTP port: the clock, the port number, the domain and the variant.
///
/// Why: the tracker and the clock table use it as a key. The variant is part of the key: a device that runs v2 and
/// gPTP on the same NIC (Network Interface Card) is *two* logical clocks that can disagree. If the two were one key, the monitor would hide
/// the disagreement that the user must see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PortKey {
    pub clock_identity: [u8; 8],
    pub port_number: u16,
    pub domain: u8,
    pub variant: Variant,
}

impl PortKey {
    /// Gives the key of the sender of `ptp_message`. Why: each opener and each Follow_Up is filed under its sender.
    pub fn of(ptp_message: &PtpMessage) -> Self {
        Self {
            clock_identity: ptp_message.source_clock_identity,
            port_number: ptp_message.source_port_number,
            domain: ptp_message.domain,
            variant: ptp_message.variant,
        }
    }

    /// Gives the key under which a response is filed: the requester's port. Why: see the module comment.
    fn of_requester(ptp_message: &PtpMessage) -> Option<Self> {
        Some(Self {
            clock_identity: ptp_message.requesting_clock_identity?,
            port_number: ptp_message.requesting_port_number?,
            domain: ptp_message.domain,
            variant: ptp_message.variant,
        })
    }

    /// Writes the key as `<clock id>/<port>`. Why: the monitor's lines and the clock table show it.
    pub fn label(&self) -> String {
        format!(
            "{}/{}",
            crate::message::format_clock_id(&self.clock_identity),
            self.port_number
        )
    }
}

/// A message that completed an exchange that an earlier message started.
///
/// Why: the monitor shows each pair, and the diagnostics use the pair to read the offset.
#[derive(Debug, Clone, PartialEq)]
pub struct Correlation {
    /// The kind of the earlier message.
    pub responds_to: MessageType,
    /// The sequence ID of the two messages.
    pub sequence_id: u16,
    /// The wall-clock time between the two messages, as this capture point sees it.
    ///
    /// This is not a protocol measurement. It is the time from arrival to arrival on our NIC, and our own
    /// scheduling makes it larger. Use it to find a Follow_Up that came 40 milliseconds late. Do not use it to calculate the
    /// offset. The protocol's own values are in the time stamp fields.
    pub observed_gap: Duration,
}

/// A message that waits for its partner. Why: `FlowTracker` keeps one for each open exchange.
struct Pending {
    seen_at: Instant,
    message_type: MessageType,
}

/// Keeps the open exchanges and tells when one completes.
///
/// Why: the monitor and the agent feed each message to one tracker, and show or count each pair that it finds.
pub struct FlowTracker {
    pending: HashMap<(PortKey, MessageType, u16), Pending>,
    /// The tracker removes an exchange that has no answer after this time. Sequence IDs have 16 bits and wrap.
    /// Without this limit, a lost Follow_Up leaves an entry, and a wrapped sequence 65536 messages later completes it
    /// in error.
    timeout: Duration,
}

impl Default for FlowTracker {
    /// Makes a tracker with a 10 s limit. Why: 10 s is much longer than each exchange and much shorter than a wrap.
    fn default() -> Self {
        Self::new(Duration::from_secs(10))
    }
}

impl FlowTracker {
    /// Makes a tracker that removes an open exchange after `timeout`. Why: the tests set a known limit.
    pub fn new(timeout: Duration) -> Self {
        Self {
            pending: HashMap::new(),
            timeout,
        }
    }

    /// Feeds one message to the tracker. Returns the exchange that it completed, if any.
    ///
    /// Why: this is the one entry point. The capture loop calls it for each v2 or gPTP message.
    pub fn observe(&mut self, ptp_message: &PtpMessage, now: Instant) -> Option<Correlation> {
        self.expire(now);

        match ptp_message.message_type {
            // Openers: the tracker records them, and they wait for their partner.
            MessageType::Sync => {
                // A one-step Sync carries its own time stamp, and no Follow_Up comes. Do not record it: the entry
                // could only expire, and it would tell a reader that a message is missing when none is.
                if ptp_message.is_two_step() {
                    self.remember(ptp_message, now);
                }
                None
            }
            MessageType::DelayReq | MessageType::PdelayReq => {
                self.remember(ptp_message, now);
                None
            }

            // A Follow_Up answers the Sync of the same port.
            MessageType::FollowUp => self.complete(
                PortKey::of(ptp_message),
                MessageType::Sync,
                ptp_message.sequence_id,
                now,
            ),

            // The tracker files a response under the requester's port, not under the sender's port.
            MessageType::DelayResp => {
                let key = PortKey::of_requester(ptp_message)?;
                self.complete(key, MessageType::DelayReq, ptp_message.sequence_id, now)
            }
            MessageType::PdelayResp => {
                let key = PortKey::of_requester(ptp_message)?;
                let done = self.complete(key, MessageType::PdelayReq, ptp_message.sequence_id, now);
                // The responder can send a Pdelay_Resp_Follow_Up after this. Record this response, so that the
                // tracker can also pair the third message.
                if ptp_message.is_two_step() {
                    self.remember_as(
                        PortKey::of(ptp_message),
                        MessageType::PdelayResp,
                        ptp_message.sequence_id,
                        now,
                    );
                }
                done
            }
            MessageType::PdelayRespFollowUp => self.complete(
                PortKey::of(ptp_message),
                MessageType::PdelayResp,
                ptp_message.sequence_id,
                now,
            ),

            _ => None,
        }
    }

    /// Records `ptp_message` as an opener under its sender. Why: Sync, Delay_Req and Pdelay_Req wait for a partner.
    fn remember(&mut self, ptp_message: &PtpMessage, now: Instant) {
        self.remember_as(
            PortKey::of(ptp_message),
            ptp_message.message_type,
            ptp_message.sequence_id,
            now,
        );
    }

    /// Records an opener under a given key and kind. Why: a two-step Pdelay_Resp is filed as an opener too.
    fn remember_as(
        &mut self,
        key: PortKey,
        message_type: MessageType,
        sequence_number: u16,
        now: Instant,
    ) {
        self.pending.insert(
            (key, message_type, sequence_number),
            Pending {
                seen_at: now,
                message_type: message_type,
            },
        );
    }

    /// Removes the opener that a message answers, and gives the pair. Why: `observe` calls it for each answer.
    fn complete(
        &mut self,
        key: PortKey,
        opener: MessageType,
        sequence_number: u16,
        now: Instant,
    ) -> Option<Correlation> {
        let pending = self.pending.remove(&(key, opener, sequence_number))?;
        Some(Correlation {
            responds_to: pending.message_type,
            sequence_id: sequence_number,
            observed_gap: now.saturating_duration_since(pending.seen_at),
        })
    }

    /// Removes each open exchange older than the limit. Why: see the `timeout` field.
    fn expire(&mut self, now: Instant) {
        let timeout = self.timeout;
        self.pending
            .retain(|_, pending| now.saturating_duration_since(pending.seen_at) < timeout);
    }

    /// Gives the number of exchanges that have no answer now. Why: the monitor shows it, and the tests check it.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Variant, parse};

    const GRANDMASTER: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
    const OTHER: [u8; 8] = [0xAA, 0xBB, 0xCC, 0xFF, 0xFE, 0x00, 0x00, 0x01];

    /// Makes a v2 message of kind `message_type` from clock `clock`, with a body of the correct length.
    fn test_message(
        message_type: u8,
        sequence_number: u16,
        clock: [u8; 8],
        two_step: bool,
        domain: u8,
    ) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = (1 << 4) | message_type;
        payload[1] = 0x02;
        payload[4] = domain;
        payload[6] = if two_step { 0x02 } else { 0x00 };
        payload[20..28].copy_from_slice(&clock);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[30..32].copy_from_slice(&sequence_number.to_be_bytes());
        match message_type {
            0x9 | 0x3 | 0xA => {
                let mut body = vec![0u8; 20];
                body[10..18].copy_from_slice(&OTHER);
                body[18..20].copy_from_slice(&1u16.to_be_bytes());
                payload.extend_from_slice(&body);
            }
            0xB => payload.extend_from_slice(&[0u8; 30]),
            _ => payload.extend_from_slice(&[0u8; 10]),
        }
        parse(&payload, Variant::V2Ethernet).unwrap()
    }

    #[test]
    fn sync_is_matched_by_its_follow_up() {
        let mut tracker = FlowTracker::default();
        let now = Instant::now();
        assert!(
            tracker
                .observe(&test_message(0x0, 4521, GRANDMASTER, true, 0), now)
                .is_none()
        );

        let later = now + Duration::from_millis(3);
        let correlation = tracker
            .observe(&test_message(0x8, 4521, GRANDMASTER, true, 0), later)
            .expect("correlated");
        assert_eq!(correlation.responds_to, MessageType::Sync);
        assert_eq!(correlation.sequence_id, 4521);
        assert_eq!(correlation.observed_gap, Duration::from_millis(3));
        assert_eq!(tracker.pending_count(), 0);
    }

    /// The defect that this design prevents: two grandmasters both on sequence 4521. A tracker that used only the
    /// sequence as its key would pair the wrong Sync with the wrong Follow_Up and give a false delta.
    #[test]
    fn identical_sequence_ids_from_different_clocks_do_not_cross_match() {
        let mut tracker = FlowTracker::default();
        let now = Instant::now();
        tracker.observe(&test_message(0x0, 4521, GRANDMASTER, true, 0), now);
        tracker.observe(&test_message(0x0, 4521, OTHER, true, 0), now);
        assert_eq!(tracker.pending_count(), 2);

        // GRANDMASTER's Follow_Up must complete GRANDMASTER's Sync and must not touch the Sync of OTHER.
        let correlation = tracker
            .observe(&test_message(0x8, 4521, GRANDMASTER, true, 0), now)
            .unwrap();
        assert_eq!(correlation.sequence_id, 4521);
        assert_eq!(
            tracker.pending_count(),
            1,
            "the other clock's Sync must survive"
        );
    }

    /// The same clock in two domains has two independent exchanges.
    #[test]
    fn domains_do_not_cross_match() {
        let mut tracker = FlowTracker::default();
        let now = Instant::now();
        tracker.observe(&test_message(0x0, 7, GRANDMASTER, true, 0), now);
        tracker.observe(&test_message(0x0, 7, GRANDMASTER, true, 127), now);
        tracker.observe(&test_message(0x8, 7, GRANDMASTER, true, 0), now);
        assert_eq!(tracker.pending_count(), 1, "domain 127's Sync must survive");
    }

    /// No Follow_Up comes for a one-step Sync. If the tracker recorded the Sync, the entry could only expire, and it
    /// would tell a reader that a message is missing.
    #[test]
    fn one_step_sync_is_not_left_pending() {
        let mut tracker = FlowTracker::default();
        assert!(
            tracker
                .observe(&test_message(0x0, 1, GRANDMASTER, false, 0), Instant::now())
                .is_none()
        );
        assert_eq!(tracker.pending_count(), 0);
    }

    /// The tracker files a Delay_Resp under the requester. Thus it finds the Delay_Req that it answers, not a message
    /// from the responder.
    #[test]
    fn delay_response_matches_the_requesters_delay_request() {
        let mut tracker = FlowTracker::default();
        let now = Instant::now();
        // OTHER asks, and GRANDMASTER answers.
        tracker.observe(&test_message(0x1, 55, OTHER, false, 0), now);
        let correlation = tracker
            .observe(&test_message(0x9, 55, GRANDMASTER, false, 0), now)
            .expect("correlated");
        assert_eq!(correlation.responds_to, MessageType::DelayReq);
    }

    /// The gPTP peer-delay exchange of three messages, from start to end.
    #[test]
    fn peer_delay_chain_correlates_both_legs() {
        let mut tracker = FlowTracker::default();
        let now = Instant::now();

        tracker.observe(&test_message(0x2, 12, OTHER, false, 0), now); // Pdelay_Req from OTHER
        let response = tracker
            .observe(&test_message(0x3, 12, GRANDMASTER, true, 0), now)
            .expect("response matches request");
        assert_eq!(response.responds_to, MessageType::PdelayReq);

        // The third message pairs with the response.
        let follow_up = tracker
            .observe(&test_message(0xA, 12, GRANDMASTER, true, 0), now)
            .expect("follow-up matches resp");
        assert_eq!(follow_up.responds_to, MessageType::PdelayResp);
        assert_eq!(tracker.pending_count(), 0);
    }

    /// Sequence IDs have 16 bits and wrap. Without the limit, a Sync with a lost Follow_Up would stay, and a message
    /// 65536 later would complete it in error.
    #[test]
    fn unanswered_exchanges_expire() {
        let mut tracker = FlowTracker::new(Duration::from_secs(10));
        let now = Instant::now();
        tracker.observe(&test_message(0x0, 1, GRANDMASTER, true, 0), now);
        assert_eq!(tracker.pending_count(), 1);

        // A later message starts the removal of old entries.
        tracker.observe(
            &test_message(0x0, 2, GRANDMASTER, true, 0),
            now + Duration::from_secs(11),
        );
        assert_eq!(tracker.pending_count(), 1, "only the fresh Sync remains");

        // The tracker must not complete the old Sync now.
        assert!(
            tracker
                .observe(
                    &test_message(0x8, 1, GRANDMASTER, true, 0),
                    now + Duration::from_secs(11)
                )
                .is_none()
        );
    }

    /// A Follow_Up with no Sync (the capture started during a stream) is not an error. It must not make a false pair.
    #[test]
    fn orphan_follow_up_correlates_to_nothing() {
        let mut tracker = FlowTracker::default();
        assert!(
            tracker
                .observe(&test_message(0x8, 99, GRANDMASTER, true, 0), Instant::now())
                .is_none()
        );
    }
}
