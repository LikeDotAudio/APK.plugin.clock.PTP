// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The Best Master Clock (BMCA) election in each domain, and if the winner is still locked.
//!
//! Why a separate file: the election reading is one of the three diagnostics. diagnostics.rs holds an
//! `ElectionWatch`; the verdicts contested, unstable and holdover come from it. monitor.rs, report.rs, agent.rs and
//! bin/ptp-monitor.rs show the winner and the claims.

use crate::flow::PortKey;
use crate::message::{ClockQuality, MessageType, PtpMessage, Variant};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// The number of Announce intervals without a message before a master is gone (§9.2.6.11,
/// `announceReceiptTimeout`, default 3). Why: the watch uses the same limit as BMCA.
const ANNOUNCE_RECEIPT_TIMEOUT: f64 = 3.0;

/// The Announce interval that the watch uses when the announced interval is not usable: 2 s, the 1588 default.
/// Why: gPTP sends Announce messages faster. Thus a timeout from this value is longer than necessary, never shorter.
const DEFAULT_ANNOUNCE_INTERVAL: f64 = 2.0;

/// The range in which the watch accepts a `logAnnounceInterval`: 2^-5 s to 2^4 s.
/// Why: this range holds each profile in use here, with margin on the two sides.
const SHORTEST_ANNOUNCE_INTERVAL: f64 = 0.031_25;
/// The top of the accepted range of the Announce interval, in seconds. See `SHORTEST_ANNOUNCE_INTERVAL`.
const LONGEST_ANNOUNCE_INTERVAL: f64 = 16.0;

/// Gives the announced Announce interval, or the default when the value cannot be true.
///
/// Why: `logMessageInterval` is a signed power of two, and nothing on the wire stops a device that sends 127. That
/// value is one Announce each 5e30 years. The receipt timeout from it keeps a dead grandmaster elected for the life of
/// the process. That is the failure this module must find, and the module itself would cause it.
fn believable_announce_interval(advertised: f64) -> f64 {
    if advertised.is_finite()
        && (SHORTEST_ANNOUNCE_INTERVAL..=LONGEST_ANNOUNCE_INTERVAL).contains(&advertised)
    {
        advertised
    } else {
        DEFAULT_ANNOUNCE_INTERVAL
    }
}

/// The number of elections kept for each domain.
/// Why: it is enough to see a master that changes again and again. The limit stops a bad network from growing the
/// record with no end.
const HISTORY_DEPTH: usize = 32;

/// Tells if a `clockClass` value means that the reference no longer controls the master (§7.6.2.5).
///
/// Why: this change causes most drift complaints. Nothing on the wire stops, the Announce messages keep coming, and
/// the time in them is no longer traceable to a reference. The verdict holdover comes from this function.
pub fn is_holdover(class: u8) -> bool {
    matches!(class, 7 | 14 | 52 | 58 | 187 | 193 | 248)
}

/// Tells if a `clockClass` value means that the reference controls the master (6 or 13).
/// Why: a master that was locked and is now in holdover has fallen out of lock.
pub fn is_locked(class: u8) -> bool {
    matches!(class, 6 | 13)
}

/// One grandmaster as its Announce messages give it, and the changes of its quality since then.
///
/// Why: the election compares claims, and the report shows the winner's quality and holdover state.
#[derive(Debug, Clone)]
pub struct GrandmasterClaim {
    pub identity: [u8; 8],
    pub priority1: u8,
    pub quality: ClockQuality,
    pub priority2: u8,
    pub steps_removed: u16,
    pub time_source: u8,
    /// The port whose Announce carried this claim last.
    pub announced_by: PortKey,
    pub announce_interval: f64,
    pub first_at: Instant,
    pub last_at: Instant,
    /// The number of times that `clockClass` changed under this identity.
    pub class_changes: u64,
    /// Set at the time when the class first tells holdover. Cleared when the class tells locked again. A master
    /// that recovers must not keep its degraded state.
    pub holdover_since: Option<Instant>,
    /// The best class that this identity ever announced. A master at 248 now that was at 6 an hour ago is a fault. A
    /// master that was always at 248 is a device with no reference, which is a different problem.
    pub best_class: u8,
}

impl GrandmasterClaim {
    /// Gives the BMCA data set comparison (§9.3.4) as an order.
    ///
    /// Why: the lower value wins, field by field. The clock identity decides at the end. Thus the algorithm always
    /// gives the same result, and two devices with the same settings agree and do not change again and again.
    fn ranking(&self) -> (u8, u8, u8, u16, u8, [u8; 8]) {
        (
            self.priority1,
            self.quality.class,
            self.quality.accuracy,
            self.quality.offset_scaled_log_variance,
            self.priority2,
            self.identity,
        )
    }

    /// Tells if this claim wins over `other` in BMCA. Why: the election finds the winner with it.
    pub fn wins_over(&self, other: &Self) -> bool {
        self.ranking() < other.ranking()
    }

    /// Gives the time for which this claim can be silent before BMCA removes it. Why: `expire` uses it.
    fn silence_budget(&self) -> Duration {
        Duration::from_secs_f64(self.announce_interval * ANNOUNCE_RECEIPT_TIMEOUT)
    }

    /// Tells if this claim's class means holdover. Why: the verdict holdover and the report use it.
    pub fn in_holdover(&self) -> bool {
        is_holdover(self.quality.class)
    }

    /// Tells if this master was locked before and is not locked now. Why: that is a fault; a device that never had a
    /// reference is not.
    pub fn has_fallen_out_of_lock(&self) -> bool {
        self.in_holdover() && is_locked(self.best_class)
    }
}

/// The reason why the elected master changed. Why: the history and the report show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The first master heard in this domain.
    FirstHeard,
    /// A better data set came, and BMCA prefers it.
    BetterClock,
    /// The last winner stopped its Announce messages and timed out.
    MasterLost,
}

impl Reason {
    /// Gives the reason as short text. Why: the monitor and the report show it.
    pub fn label(&self) -> &'static str {
        match self {
            Self::FirstHeard => "first heard",
            Self::BetterClock => "better clock",
            Self::MasterLost => "master lost",
        }
    }
}

/// One recorded change of the elected master. Why: `DomainElection::history` keeps them for the report.
#[derive(Debug, Clone, Copy)]
pub struct ElectionChange {
    pub from: Option<[u8; 8]>,
    pub to: Option<[u8; 8]>,
    pub at: Instant,
    pub reason: Reason,
}

/// The election in one domain of one PTP (Precision Time Protocol) variant on one NIC (Network Interface Card).
///
/// Why: a domain is the scope of an election. The variant is part of it, because a device that runs PTPv2 and gPTP
/// on one NIC is two logical clocks that can elect differently. If the two were one, two healthy independent
/// elections would show as one domain that cannot decide.
pub struct DomainElection {
    /// The NIC that heard this election. Two segments on one domain are two elections.
    pub interface: String,
    pub domain: u8,
    pub variant: Variant,
    pub claims: HashMap<[u8; 8], GrandmasterClaim>,
    pub elected: Option<[u8; 8]>,
    pub elected_since: Instant,
    pub changes: u64,
    pub history: VecDeque<ElectionChange>,
}

impl DomainElection {
    /// Makes an empty election. Why: `ElectionWatch` makes one for each new domain.
    fn new(domain: u8, variant: Variant, at: Instant) -> Self {
        Self {
            interface: String::new(),
            domain,
            variant,
            claims: HashMap::new(),
            elected: None,
            elected_since: at,
            changes: 0,
            history: VecDeque::new(),
        }
    }

    /// Gives the winning claim, if the watch still hears it. Why: the summary of bin/ptp-monitor.rs shows the winner.
    pub fn winner(&self) -> Option<&GrandmasterClaim> {
        self.elected.and_then(|identity| self.claims.get(&identity))
    }

    /// Tells if more than one master still sends Announce messages in this domain.
    ///
    /// Why: BMCA must agree on one master. Two live claims are an election that still runs (for seconds, not
    /// minutes), or a network split where each half elected its own master. Devices on the two sides do not have the
    /// same time and cannot exchange audio. When this is true, it is the most useful line in the report.
    pub fn unresolved(&self) -> bool {
        self.claims.len() > 1
    }

    /// Gives the time for which the current winner has held the domain.
    /// Why: the summary of bin/ptp-monitor.rs shows it.
    pub fn held_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.elected_since)
    }

    /// Adds one Announce to its claim: the quality, the class changes and the holdover state.
    /// Why: `ElectionWatch::observe_on` calls it for each Announce in this domain. Other messages do nothing here.
    fn observe(&mut self, message: &PtpMessage, at: Instant) {
        let Some(announce) = &message.announce else {
            return;
        };
        let interval = believable_announce_interval(message.interval_secs());
        let entry = self
            .claims
            .entry(announce.grandmaster_identity)
            .or_insert_with(|| GrandmasterClaim {
                identity: announce.grandmaster_identity,
                priority1: announce.grandmaster_priority1,
                quality: announce.grandmaster_quality,
                priority2: announce.grandmaster_priority2,
                steps_removed: announce.steps_removed,
                time_source: announce.time_source,
                announced_by: PortKey::of(message),
                announce_interval: interval,
                first_at: at,
                last_at: at,
                class_changes: 0,
                holdover_since: None,
                best_class: announce.grandmaster_quality.class,
            });

        if entry.quality.class != announce.grandmaster_quality.class {
            entry.class_changes += 1;
        }
        // A lower class is better, and 0 is reserved (not excellent). Thus "best" is the smallest class that is not 0.
        if announce.grandmaster_quality.class != 0
            && (entry.best_class == 0 || announce.grandmaster_quality.class < entry.best_class)
        {
            entry.best_class = announce.grandmaster_quality.class;
        }
        entry.holdover_since = match (
            is_holdover(announce.grandmaster_quality.class),
            entry.holdover_since,
        ) {
            (true, Some(since)) => Some(since),
            (true, None) => Some(at),
            (false, _) => None,
        };
        entry.priority1 = announce.grandmaster_priority1;
        entry.quality = announce.grandmaster_quality;
        entry.priority2 = announce.grandmaster_priority2;
        entry.steps_removed = announce.steps_removed;
        entry.time_source = announce.time_source;
        entry.announced_by = PortKey::of(message);
        entry.announce_interval = interval;
        entry.last_at = at;
    }

    /// Removes the claims that are past their Announce receipt timeout. Returns true when it removed one.
    /// Why: a silent master must lose the domain.
    fn expire(&mut self, now: Instant) -> bool {
        let before = self.claims.len();
        self.claims.retain(|_, claim| {
            now.saturating_duration_since(claim.last_at) < claim.silence_budget()
        });
        before != self.claims.len()
    }

    /// Runs the election again, and records it when the winner changed. Why: each message and each sweep can change
    /// the winner.
    fn settle(&mut self, now: Instant, lost_a_claim: bool) {
        let winner = self
            .claims
            .values()
            .reduce(|best, claim| if claim.wins_over(best) { claim } else { best })
            .map(|claim| claim.identity);

        if winner == self.elected {
            return;
        }
        let reason = match (self.elected, winner) {
            (None, Some(_)) => Reason::FirstHeard,
            _ if lost_a_claim => Reason::MasterLost,
            _ => Reason::BetterClock,
        };
        let change = ElectionChange {
            from: self.elected,
            to: winner,
            at: now,
            reason,
        };
        self.elected = winner;
        self.elected_since = now;
        self.changes += 1;
        if self.history.len() == HISTORY_DEPTH {
            self.history.pop_front();
        }
        self.history.push_back(change);
    }
}

/// The election of each domain, for each variant on the wire and for each NIC.
///
/// Why the NIC is part of the key: a host on two networks can be on two PTP networks that use the same domain number.
/// Each network elects its own grandmaster, and that is correct. If the two were one, they would show as one election
/// that never agrees.
#[derive(Default)]
pub struct ElectionWatch {
    pub domains: HashMap<(String, u8, Variant), DomainElection>,
}

impl ElectionWatch {
    /// Feeds one message, with no NIC. Only an Announce carries an election. Each other message still starts the
    /// sweep, because no message tells that a master went silent. Why: the tests and single-NIC callers use it.
    pub fn observe(&mut self, message: &PtpMessage, at: Instant) {
        self.observe_on(message, "", at);
    }

    /// Feeds one message heard on `interface`. Why: `Diagnostics::observe` calls it for each message.
    pub fn observe_on(&mut self, message: &PtpMessage, interface: &str, at: Instant) {
        if message.message_type == MessageType::Announce {
            self.domains
                .entry((interface.to_string(), message.domain, message.variant))
                .or_insert_with(|| {
                    let mut election = DomainElection::new(message.domain, message.variant, at);
                    election.interface = interface.to_string();
                    election
                })
                .observe(message, at);
        }
        self.settle(at);
    }

    /// Runs the election of each domain again against the clock. Why: silence must also change the winner.
    pub fn settle(&mut self, now: Instant) {
        for election in self.domains.values_mut() {
            let lost = election.expire(now);
            election.settle(now, lost);
        }
    }

    /// Gives the election of a domain and variant on any NIC. Why: the tests and single-NIC callers use it.
    pub fn domain(&self, domain: u8, variant: Variant) -> Option<&DomainElection> {
        self.domain_on(None, domain, variant)
    }

    /// Gives the election on one NIC; `None` takes the domain on any NIC. Why: the verdict uses the NIC of the port.
    pub fn domain_on(
        &self,
        interface: Option<&str>,
        domain: u8,
        variant: Variant,
    ) -> Option<&DomainElection> {
        match interface {
            Some(interface_name) => {
                self.domains
                    .get(&(interface_name.to_string(), domain, variant))
            }
            None => self
                .domains
                .values()
                .find(|election| election.domain == domain && election.variant == variant),
        }
    }

    /// Gives the claim of a grandmaster identity in a domain, on any NIC.
    /// Why: the tests and single-NIC callers use it.
    pub fn claim(
        &self,
        domain: u8,
        variant: Variant,
        identity: &[u8; 8],
    ) -> Option<&GrandmasterClaim> {
        self.claim_on(None, domain, variant, identity)
    }

    /// Gives the claim of a grandmaster identity in a domain on one NIC; `None` takes the claim on any NIC.
    /// Why: the holdover verdict (diagnostics.rs) uses the NIC of the port, as the election does.
    pub fn claim_on(
        &self,
        interface: Option<&str>,
        domain: u8,
        variant: Variant,
        identity: &[u8; 8],
    ) -> Option<&GrandmasterClaim> {
        match interface {
            Some(_) => self
                .domain_on(interface, domain, variant)
                .and_then(|election| election.claims.get(identity)),
            None => self
                .domains
                .values()
                .filter(|election| election.domain == domain && election.variant == variant)
                .find_map(|election| election.claims.get(identity)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::parse;

    const BETTER: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
    const WORSE: [u8; 8] = [0xAA, 0xBB, 0xCC, 0xFF, 0xFE, 0x00, 0x00, 0x01];

    /// Makes an Announce from `announcer` that names `grandmaster`, with the given BMCA values and interval.
    #[allow(clippy::too_many_arguments)]
    fn announce(
        announcer: [u8; 8],
        grandmaster: [u8; 8],
        priority1: u8,
        class: u8,
        priority2: u8,
        domain: u8,
        log_interval: i8,
    ) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = 0xB;
        payload[1] = 0x02;
        payload[4] = domain;
        payload[20..28].copy_from_slice(&announcer);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[33] = log_interval as u8;
        let mut body = vec![0u8; 30];
        body[13] = priority1;
        body[14] = class;
        body[15] = 0x21;
        body[18] = priority2;
        body[19..27].copy_from_slice(&grandmaster);
        payload.extend_from_slice(&body);
        parse(&payload, Variant::V2Udp).unwrap()
    }

    #[test]
    fn the_first_master_heard_wins_the_domain() {
        let mut watch = ElectionWatch::default();
        let at = Instant::now();
        watch.observe(&announce(BETTER, BETTER, 128, 6, 128, 0, 1), at);
        let election = watch.domain(0, Variant::V2Udp).unwrap();
        assert_eq!(election.elected, Some(BETTER));
        assert_eq!(election.changes, 1);
        assert_eq!(election.history.back().unwrap().reason, Reason::FirstHeard);
    }

    /// The purpose of BMCA: priority1 wins over each value below it. Thus the configuration decides the election, not
    /// the first speaker.
    #[test]
    fn a_lower_priority1_takes_the_domain() {
        let mut watch = ElectionWatch::default();
        let at = Instant::now();
        watch.observe(&announce(WORSE, WORSE, 128, 6, 128, 0, 1), at);
        watch.observe(&announce(BETTER, BETTER, 100, 248, 128, 0, 1), at);
        let election = watch.domain(0, Variant::V2Udp).unwrap();
        assert_eq!(
            election.elected,
            Some(BETTER),
            "priority1 outranks clockClass, however bad the class"
        );
        assert_eq!(election.changes, 2);
        assert_eq!(election.history.back().unwrap().reason, Reason::BetterClock);
    }

    /// The same domain on two NICs is two networks, each with its own leader. Neither election is contested.
    #[test]
    fn one_domain_on_two_interfaces_is_two_elections() {
        let mut watch = ElectionWatch::default();
        let at = Instant::now();
        watch.observe_on(&announce(WORSE, WORSE, 128, 6, 128, 0, 1), "enp5s0f0", at);
        watch.observe_on(&announce(BETTER, BETTER, 128, 6, 128, 0, 1), "enp12s0", at);
        let election_on_first = watch
            .domain_on(Some("enp5s0f0"), 0, Variant::V2Udp)
            .unwrap();
        let election_on_second = watch.domain_on(Some("enp12s0"), 0, Variant::V2Udp).unwrap();
        assert!(!election_on_first.unresolved() && !election_on_second.unresolved());
        assert_eq!(election_on_first.elected, Some(WORSE));
        assert_eq!(election_on_second.elected, Some(BETTER));
    }

    /// Two masters that send Announce messages at the same time are an election in progress or a split network. The
    /// report must be able to tell that.
    #[test]
    fn two_live_masters_read_as_unresolved() {
        let mut watch = ElectionWatch::default();
        let at = Instant::now();
        watch.observe(&announce(WORSE, WORSE, 128, 6, 128, 0, 1), at);
        watch.observe(&announce(BETTER, BETTER, 128, 6, 128, 0, 1), at);
        let election = watch.domain(0, Variant::V2Udp).unwrap();
        assert!(election.unresolved());
        // The identity decides at the end, and BETTER sorts first.
        assert_eq!(election.elected, Some(BETTER));
    }

    /// A master that stops its Announce messages must lose the domain to the second master after its receipt timeout.
    /// The watch records the reason.
    #[test]
    fn a_silent_master_times_out_and_hands_over() {
        let mut watch = ElectionWatch::default();
        let start = Instant::now();
        // logMessageInterval 0 -> Announce each 1 s -> a receipt timeout of 3 s.
        watch.observe(&announce(BETTER, BETTER, 100, 6, 128, 0, 0), start);
        watch.observe(&announce(WORSE, WORSE, 128, 6, 128, 0, 0), start);
        assert_eq!(
            watch.domain(0, Variant::V2Udp).unwrap().elected,
            Some(BETTER)
        );

        // Only the second master keeps sending Announce messages.
        watch.observe(
            &announce(WORSE, WORSE, 128, 6, 128, 0, 0),
            start + Duration::from_secs(4),
        );
        let election = watch.domain(0, Variant::V2Udp).unwrap();
        assert_eq!(election.elected, Some(WORSE));
        assert_eq!(election.history.back().unwrap().reason, Reason::MasterLost);
        assert!(!election.unresolved());
    }

    /// Holdover is the failure that changes nothing visible. The Announce messages keep coming, and the time in them
    /// is no longer traceable.
    #[test]
    fn a_master_falling_into_holdover_is_recorded() {
        let mut watch = ElectionWatch::default();
        let start = Instant::now();
        watch.observe(&announce(BETTER, BETTER, 128, 6, 128, 0, 0), start);
        let claim = watch.claim(0, Variant::V2Udp, &BETTER).unwrap();
        assert!(!claim.in_holdover());

        watch.observe(
            &announce(BETTER, BETTER, 128, 7, 128, 0, 0),
            start + Duration::from_secs(1),
        );
        let claim = watch.claim(0, Variant::V2Udp, &BETTER).unwrap();
        assert!(claim.in_holdover());
        assert!(
            claim.has_fallen_out_of_lock(),
            "it was locked to GPS a second ago"
        );
        assert_eq!(claim.class_changes, 1);
        assert_eq!(claim.best_class, 6);
    }

    /// A device that never had a reference is not a device that lost one.
    #[test]
    fn a_permanently_free_running_clock_has_not_fallen_out_of_lock() {
        let mut watch = ElectionWatch::default();
        watch.observe(&announce(WORSE, WORSE, 128, 248, 128, 0, 0), Instant::now());
        let claim = watch.claim(0, Variant::V2Udp, &WORSE).unwrap();
        assert!(claim.in_holdover());
        assert!(!claim.has_fallen_out_of_lock());
    }

    /// Recovery must clear the flag. If not, a master that came back keeps its degraded state to the end of the
    /// capture.
    #[test]
    fn locking_again_clears_the_holdover_stamp() {
        let mut watch = ElectionWatch::default();
        let start = Instant::now();
        watch.observe(&announce(BETTER, BETTER, 128, 7, 128, 0, 0), start);
        assert!(
            watch
                .claim(0, Variant::V2Udp, &BETTER)
                .unwrap()
                .holdover_since
                .is_some()
        );
        watch.observe(
            &announce(BETTER, BETTER, 128, 6, 128, 0, 0),
            start + Duration::from_secs(1),
        );
        assert!(
            watch
                .claim(0, Variant::V2Udp, &BETTER)
                .unwrap()
                .holdover_since
                .is_none()
        );
    }

    /// Two domains are two elections. A master in one domain must not win the other.
    #[test]
    fn domains_elect_separately() {
        let mut watch = ElectionWatch::default();
        let at = Instant::now();
        watch.observe(&announce(BETTER, BETTER, 128, 6, 128, 0, 0), at);
        watch.observe(&announce(WORSE, WORSE, 128, 6, 128, 127, 0), at);
        assert_eq!(
            watch.domain(0, Variant::V2Udp).unwrap().elected,
            Some(BETTER)
        );
        assert_eq!(
            watch.domain(127, Variant::V2Udp).unwrap().elected,
            Some(WORSE)
        );
    }

    /// A `logAnnounceInterval` of 127 is one Announce each 5e30 years. Taken as it is, the receipt timeout is infinite,
    /// and a dead grandmaster stays elected for ever. This module must find that failure.
    #[test]
    fn an_impossible_announce_interval_falls_back_to_the_default() {
        let mut watch = ElectionWatch::default();
        let start = Instant::now();
        watch.observe(&announce(BETTER, BETTER, 128, 6, 128, 0, 127), start);
        assert_eq!(
            watch
                .claim(0, Variant::V2Udp, &BETTER)
                .unwrap()
                .announce_interval,
            DEFAULT_ANNOUNCE_INTERVAL
        );

        // 3 x 2 s: after 7 s of silence the master is gone.
        watch.settle(start + Duration::from_secs(7));
        assert_eq!(watch.domain(0, Variant::V2Udp).unwrap().elected, None);
    }

    /// A master that changes again and again must not grow the record with no limit.
    #[test]
    fn the_change_history_is_bounded() {
        let mut watch = ElectionWatch::default();
        let start = Instant::now();
        for step in 0..100u64 {
            let (announcer, grandmaster) = if step % 2 == 0 {
                (BETTER, BETTER)
            } else {
                (WORSE, WORSE)
            };
            // Each pass is so far from the last that the other master times out.
            watch.observe(
                &announce(announcer, grandmaster, 128, 6, 128, 0, 0),
                start + Duration::from_secs(step * 5),
            );
        }
        let election = watch.domain(0, Variant::V2Udp).unwrap();
        assert!(election.changes > 10, "it really did flap");
        assert_eq!(election.history.len(), HISTORY_DEPTH);
    }
}
