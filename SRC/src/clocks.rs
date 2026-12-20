// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The clock table: one record for each PTP (Precision Time Protocol) port heard, made from the stream of observations.
//!
//! Why a separate file: the table is one job, apart from the capture loop (monitor.rs). monitor.rs re-exports
//! `ClockRecord` and `ClockTable`, so that the path `apkaudio_ptp::monitor::ClockTable` stays the same. agent.rs,
//! report.rs, bin/ptp-monitor.rs and the Ward-Beck Audio Tap (apps/aoip/src/ptp_apk.rs) use the table.

use crate::flow::PortKey;
use crate::message::{self, PtpMessage, Variant};
use crate::monitor::Meta;
use crate::version_1::{self, V1Message};
use std::collections::HashMap;
use std::time::Instant;

/// One clock heard on the network, with the data of all its messages.
///
/// Why: the agent publishes one record for each clock, and the monitor shows one row for each.
#[derive(Debug, Clone)]
pub struct ClockRecord {
    pub key: PortKey,
    pub variant: Variant,
    pub domain: u8,
    /// From the Announce: the grandmaster that this clock follows.
    pub grandmaster: Option<[u8; 8]>,
    pub grandmaster_class: Option<u8>,
    pub grandmaster_accuracy: Option<u8>,
    pub time_source: Option<u8>,
    pub steps_removed: Option<u16>,
    pub priority1: Option<u8>,
    pub priority2: Option<u8>,
    pub utc_offset: Option<i16>,
    /// True after the table saw a two-step Sync from this port.
    pub two_step: bool,
    pub sync_interval: Option<f64>,
    pub announce_interval: Option<f64>,
    pub message_counts: HashMap<&'static str, u64>,
    /// PTPv1 only: the subdomain NAME (`_DFLT`, `_ALT1` …). v1 has no domain number. Thus the name is the true
    /// identifier, and the `domain` field is only a number for the display, made from the name.
    pub subdomain: Option<String>,
    pub source: String,
    pub interface: String,
    pub last_seen: Instant,
}

impl ClockRecord {
    /// Makes an empty record for `key`, from the first message's origin. Why: `ClockTable` makes one for each port.
    fn new(key: PortKey, meta: &Meta) -> Self {
        Self {
            key,
            variant: key.variant,
            domain: key.domain,
            grandmaster: None,
            grandmaster_class: None,
            grandmaster_accuracy: None,
            time_source: None,
            steps_removed: None,
            priority1: None,
            priority2: None,
            utc_offset: None,
            two_step: false,
            sync_interval: None,
            announce_interval: None,
            message_counts: HashMap::new(),
            subdomain: None,
            source: meta.source.clone(),
            interface: meta.interface.clone(),
            last_seen: meta.at,
        }
    }

    /// Tells if this port says that it is the grandmaster (stepsRemoved 0). Why: the agent's `role` and the monitor.
    pub fn is_grandmaster(&self) -> bool {
        self.steps_removed == Some(0)
    }

    /// Gives the message mix, for example `Sync ×15, Follow_Up ×14`.
    ///
    /// Why: the mix makes a row with no Announce data still useful. A port that sends only `Pdelay_Req` is very
    /// different from a port that sends Sync and Follow_Up. Without the mix, both show as a line of dashes that looks
    /// like a parser failure.
    pub fn message_summary(&self) -> String {
        let mut counts: Vec<(&&str, &u64)> = self.message_counts.iter().collect();
        counts.sort_by(|first, second| second.1.cmp(first.1).then(first.0.cmp(second.0)));
        counts
            .iter()
            .map(|(message_name, count)| format!("{message_name} ×{count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Gives the NAMES of the message types heard from this port, sorted: the set, not the counts.
    ///
    /// Why: the port's `DeviceRecord` carries this (`extra.ptp.messageTypes`). The counts change at each packet, and
    /// they would write the record again at each heartbeat. The set changes only when the port starts or stops a kind
    /// of message.
    pub fn message_types(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .message_counts
            .keys()
            .map(|message_name| message_name.to_string())
            .collect();
        names.sort();
        names
    }
}

/// The state of each port, made from the stream of observations.
///
/// Why: the agent, the monitor's summary and the report read the clocks from this table.
#[derive(Default)]
pub struct ClockTable {
    pub clocks: HashMap<PortKey, ClockRecord>,
}

impl ClockTable {
    /// Adds one v2 or gPTP message to the record of its port, and gives the record.
    /// Why: the capture loop's callback calls it for each `Observation::V2`.
    pub fn record(&mut self, ptp_message: &PtpMessage, meta: &Meta) -> &ClockRecord {
        let key = PortKey::of(ptp_message);
        let entry = self
            .clocks
            .entry(key)
            .or_insert_with(|| ClockRecord::new(key, meta));
        entry.last_seen = meta.at;
        entry.source = meta.source.clone();
        if meta.interface != "udp" {
            entry.interface = meta.interface.clone();
        }
        *entry
            .message_counts
            .entry(ptp_message.message_type.label())
            .or_insert(0) += 1;

        match ptp_message.message_type {
            message::MessageType::Sync => {
                entry.two_step = ptp_message.is_two_step();
                entry.sync_interval = Some(ptp_message.interval_secs());
            }
            message::MessageType::Announce => {
                entry.announce_interval = Some(ptp_message.interval_secs());
                if let Some(announce) = &ptp_message.announce {
                    entry.grandmaster = Some(announce.grandmaster_identity);
                    entry.grandmaster_class = Some(announce.grandmaster_quality.class);
                    entry.grandmaster_accuracy = Some(announce.grandmaster_quality.accuracy);
                    entry.time_source = Some(announce.time_source);
                    entry.steps_removed = Some(announce.steps_removed);
                    entry.priority1 = Some(announce.grandmaster_priority1);
                    entry.priority2 = Some(announce.grandmaster_priority2);
                    entry.utc_offset = Some(announce.current_utc_offset);
                }
            }
            _ => {}
        }
        &self.clocks[&key]
    }

    /// Adds one PTPv1 message to the table, and gives the record.
    ///
    /// Why: v1 identifies a clock by a 6-byte UUID (Universally Unique Identifier), not by a 64-bit clock identity. The table makes it wider with the
    /// same `FF:FE` that PTPv2 uses. Thus one device that runs both stacks shows as one device, not as two unrelated
    /// identifiers. That is the purpose of a watch of v1 and v2 on one NIC (Network Interface Card).
    pub fn record_v1(&mut self, message: &V1Message, meta: &Meta) -> &ClockRecord {
        let key = PortKey {
            clock_identity: version_1::uuid_as_clock_identity(&message.source_uuid),
            port_number: message.source_port_id,
            // v1 subdomains are names, not numbers. The map only makes the topic and the column agree with v2;
            // `subdomain` carries the true value.
            domain: version_1::subdomain_as_domain(&message.subdomain),
            variant: Variant::V1,
        };
        let entry = self
            .clocks
            .entry(key)
            .or_insert_with(|| ClockRecord::new(key, meta));
        entry.last_seen = meta.at;
        entry.source = meta.source.clone();
        entry.subdomain = Some(message.subdomain.clone());
        *entry
            .message_counts
            .entry(message.message_type.label())
            .or_insert(0) += 1;
        &self.clocks[&key]
    }

    /// Gives the different grandmasters that the clocks follow now, for each NIC, domain and variant.
    ///
    /// Why: more than one in the same domain means a BMCA (Best Master Clock Algorithm) election that did not end, or a split network. Devices that
    /// follow different grandmasters do not have the same time and cannot exchange audio. The NIC is in the key: two
    /// networks on one domain number are not a conflict.
    pub fn grandmasters_by_segment(&self) -> HashMap<(String, u8, Variant), Vec<[u8; 8]>> {
        let mut out: HashMap<(String, u8, Variant), Vec<[u8; 8]>> = HashMap::new();
        for clock in self.clocks.values() {
            if let Some(grandmaster) = clock.grandmaster {
                let list = out
                    .entry((clock.interface.clone(), clock.domain, clock.variant))
                    .or_default();
                if !list.contains(&grandmaster) {
                    list.push(grandmaster);
                }
            }
        }
        out
    }

    /// Gives the different grandmasters for each domain and variant, on any NIC.
    /// Why: the tests and the callers that do not separate NICs use it.
    pub fn grandmasters_by_domain(&self) -> HashMap<(u8, Variant), Vec<[u8; 8]>> {
        let mut out: HashMap<(u8, Variant), Vec<[u8; 8]>> = HashMap::new();
        for clock in self.clocks.values() {
            if let Some(grandmaster) = clock.grandmaster {
                let list = out.entry((clock.domain, clock.variant)).or_default();
                if !list.contains(&grandmaster) {
                    list.push(grandmaster);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::parse;
    use std::time::SystemTime;

    const GRANDMASTER: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
    const OTHER: [u8; 8] = [0xAA, 0xBB, 0xCC, 0xFF, 0xFE, 0x00, 0x00, 0x01];

    /// Makes capture data from an L2 source on `enp5s0f0`, now.
    fn meta() -> Meta {
        Meta {
            source: "00:0A:92:01:56:A3".into(),
            port: None,
            interface: "enp5s0f0".into(),
            at: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// Makes an Announce from `clock` that names `grandmaster`, with `steps` stepsRemoved, in `domain`.
    fn announce(clock: [u8; 8], grandmaster: [u8; 8], steps: u16, domain: u8) -> PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = (1 << 4) | 0xB;
        payload[1] = 0x02;
        payload[4] = domain;
        payload[20..28].copy_from_slice(&clock);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[33] = 0x00;
        let mut body = vec![0u8; 30];
        body[14] = 6; // clockClass
        body[19..27].copy_from_slice(&grandmaster);
        body[27..29].copy_from_slice(&steps.to_be_bytes());
        payload.extend_from_slice(&body);
        parse(&payload, Variant::V2Ethernet).unwrap()
    }

    #[test]
    fn announce_populates_the_grandmaster_record() {
        let mut table = ClockTable::default();
        let record = table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 0), &meta());
        assert_eq!(record.grandmaster, Some(GRANDMASTER));
        assert_eq!(record.grandmaster_class, Some(6));
        // stepsRemoved 0: this port IS the grandmaster.
        assert!(record.is_grandmaster());
    }

    /// Two grandmasters in one domain is the diagnosis that the user must see. Devices that follow different clocks
    /// cannot exchange audio.
    #[test]
    fn competing_grandmasters_in_one_domain_are_visible() {
        let mut table = ClockTable::default();
        table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 0), &meta());
        table.record(&announce(OTHER, OTHER, 0, 0), &meta());

        let by_domain = table.grandmasters_by_domain();
        // The helper sets transportSpecific = 1, so parse() makes these gPTP. The variant is part of the key. That
        // keeps a gPTP clock and an L2 PTPv2 clock in domain 0 apart.
        let grandmasters = &by_domain[&(0, Variant::Gptp)];
        assert_eq!(
            grandmasters.len(),
            2,
            "both grandmasters must be reported, not merged"
        );
    }

    /// The same clock in two domains is two records. The second does not write over the first.
    #[test]
    fn domains_are_tracked_separately() {
        let mut table = ClockTable::default();
        table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 0), &meta());
        table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 127), &meta());
        assert_eq!(table.clocks.len(), 2);
    }

    #[test]
    fn message_counts_accumulate_per_type() {
        let mut table = ClockTable::default();
        table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 0), &meta());
        let record = table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 0), &meta());
        assert_eq!(record.message_counts["Announce"], 2);
    }

    /// A live PTPv1 device must make a row, not only a count.
    ///
    /// The PTP tab showed this defect: the code classified and counted v1 messages, and then dropped them. Thus
    /// `44.44.44.154`, the PTP sender with the most traffic on the bench, was not visible, while the agent reported
    /// that it was healthy. A count of traffic that the table does not record is worse than no count.
    #[test]
    fn ptpv1_devices_become_rows() {
        let mut table = ClockTable::default();
        let mut payload = vec![0u8; 44];
        payload[0..2].copy_from_slice(&1u16.to_be_bytes());
        payload[4..9].copy_from_slice(b"_DFLT");
        payload[20] = 1; // event
        payload[22..28].copy_from_slice(&[0x00, 0x0A, 0x92, 0x02, 0x77, 0x5B]);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        payload[32] = 0; // control = Sync
        let version_1_message = version_1::parse(&payload).unwrap();

        let record = table.record_v1(&version_1_message, &meta());
        assert_eq!(record.variant, Variant::V1);
        assert_eq!(record.subdomain.as_deref(), Some("_DFLT"));
        // Made wider with the v2 identity convention, so that one device that runs both stacks is one device, not two
        // unrelated identifiers.
        assert_eq!(
            crate::message::format_clock_id(&record.key.clock_identity),
            "00:0A:92:FF:FE:02:77:5B"
        );
        assert_eq!(record.message_summary(), "Sync ×1");
        assert_eq!(table.clocks.len(), 1);
    }

    /// A row whose port sends only Pdelay_Req has no Announce data, so each quality column is empty. The message mix
    /// keeps that row useful, and stops it from looking like a parser failure.
    #[test]
    fn message_summary_orders_by_frequency() {
        let mut table = ClockTable::default();
        for _ in 0..3 {
            table.record(&announce(GRANDMASTER, GRANDMASTER, 0, 0), &meta());
        }
        let record = &table.clocks[&PortKey::of(&announce(GRANDMASTER, GRANDMASTER, 0, 0))];
        assert_eq!(record.message_summary(), "Announce ×3");
        assert_eq!(
            record.message_types(),
            vec!["Announce".to_string()],
            "the set, not the count"
        );
    }
}
