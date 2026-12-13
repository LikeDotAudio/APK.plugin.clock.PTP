// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The clock table: one record for each PTP port heard, made from the stream of observations.
//!
//! Why a separate file: the table is one job, apart from the capture loop (monitor.rs). monitor.rs re-exports
//! `ClockRecord` and `ClockTable`, so that the path `apkaudio_ptp::monitor::ClockTable` stays the same. agent.rs,
//! report.rs, bin/ptp-monitor.rs and the Ward-Beck Audio Tap (apps/aoip/src/ptp_apk.rs) use the table.

use crate::flow::PortKey;
use crate::message::{self, PtpMessage, Variant};
use crate::monitor::Meta;
use crate::v1::{self, V1Message};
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
        counts.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        counts
            .iter()
            .map(|(k, v)| format!("{k} ×{v}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Gives the NAMES of the message types heard from this port, sorted: the set, not the counts.
    ///
    /// Why: the port's `DeviceRecord` carries this (`extra.ptp.messageTypes`). The counts change at each packet, and
    /// they would write the record again at each heartbeat. The set changes only when the port starts or stops a kind
    /// of message.
    pub fn message_types(&self) -> Vec<String> {
        let mut names: Vec<String> = self.message_counts.keys().map(|k| k.to_string()).collect();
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
    pub fn record(&mut self, msg: &PtpMessage, meta: &Meta) -> &ClockRecord {
        let key = PortKey::of(msg);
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
            .entry(msg.message_type.label())
            .or_insert(0) += 1;

        match msg.message_type {
            message::MessageType::Sync => {
                entry.two_step = msg.is_two_step();
                entry.sync_interval = Some(msg.interval_secs());
            }
            message::MessageType::Announce => {
                entry.announce_interval = Some(msg.interval_secs());
                if let Some(a) = &msg.announce {
                    entry.grandmaster = Some(a.grandmaster_identity);
                    entry.grandmaster_class = Some(a.grandmaster_quality.class);
                    entry.grandmaster_accuracy = Some(a.grandmaster_quality.accuracy);
                    entry.time_source = Some(a.time_source);
                    entry.steps_removed = Some(a.steps_removed);
                    entry.priority1 = Some(a.grandmaster_priority1);
                    entry.priority2 = Some(a.grandmaster_priority2);
                    entry.utc_offset = Some(a.current_utc_offset);
                }
            }
            _ => {}
        }
        &self.clocks[&key]
    }

    /// Adds one PTPv1 message to the table, and gives the record.
    ///
    /// Why: v1 identifies a clock by a 6-byte UUID, not by a 64-bit clock identity. The table makes it wider with the
    /// same `FF:FE` that PTPv2 uses. Thus one device that runs both stacks shows as one device, not as two unrelated
    /// identifiers. That is the purpose of a watch of v1 and v2 on one NIC.
    pub fn record_v1(&mut self, msg: &V1Message, meta: &Meta) -> &ClockRecord {
        let key = PortKey {
            clock_identity: v1::uuid_as_clock_identity(&msg.source_uuid),
            port_number: msg.source_port_id,
            // v1 subdomains are names, not numbers. The map only makes the topic and the column agree with v2;
            // `subdomain` carries the true value.
            domain: v1::subdomain_as_domain(&msg.subdomain),
            variant: Variant::V1,
        };
        let entry = self
            .clocks
            .entry(key)
            .or_insert_with(|| ClockRecord::new(key, meta));
        entry.last_seen = meta.at;
        entry.source = meta.source.clone();
        entry.subdomain = Some(msg.subdomain.clone());
        *entry
            .message_counts
            .entry(msg.message_type.label())
            .or_insert(0) += 1;
        &self.clocks[&key]
    }

    /// Gives the different grandmasters that the clocks follow now, for each NIC, domain and variant.
    ///
    /// Why: more than one in the same domain means a BMCA election that did not end, or a split network. Devices that
    /// follow different grandmasters do not have the same time and cannot exchange audio. The NIC is in the key: two
    /// networks on one domain number are not a conflict.
    pub fn grandmasters_by_segment(&self) -> HashMap<(String, u8, Variant), Vec<[u8; 8]>> {
        let mut out: HashMap<(String, u8, Variant), Vec<[u8; 8]>> = HashMap::new();
        for c in self.clocks.values() {
            if let Some(gm) = c.grandmaster {
                let list = out
                    .entry((c.interface.clone(), c.domain, c.variant))
                    .or_default();
                if !list.contains(&gm) {
                    list.push(gm);
                }
            }
        }
        out
    }

    /// Gives the different grandmasters for each domain and variant, on any NIC.
    /// Why: the tests and the callers that do not separate NICs use it.
    pub fn grandmasters_by_domain(&self) -> HashMap<(u8, Variant), Vec<[u8; 8]>> {
        let mut out: HashMap<(u8, Variant), Vec<[u8; 8]>> = HashMap::new();
        for c in self.clocks.values() {
            if let Some(gm) = c.grandmaster {
                let list = out.entry((c.domain, c.variant)).or_default();
                if !list.contains(&gm) {
                    list.push(gm);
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

    const GM: [u8; 8] = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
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

    /// Makes an Announce from `clock` that names `gm`, with `steps` stepsRemoved, in `domain`.
    fn announce(clock: [u8; 8], gm: [u8; 8], steps: u16, domain: u8) -> PtpMessage {
        let mut p = vec![0u8; 34];
        p[0] = (1 << 4) | 0xB;
        p[1] = 0x02;
        p[4] = domain;
        p[20..28].copy_from_slice(&clock);
        p[28..30].copy_from_slice(&1u16.to_be_bytes());
        p[33] = 0x00;
        let mut body = vec![0u8; 30];
        body[14] = 6; // clockClass
        body[19..27].copy_from_slice(&gm);
        body[27..29].copy_from_slice(&steps.to_be_bytes());
        p.extend_from_slice(&body);
        parse(&p, Variant::V2Ethernet).unwrap()
    }

    #[test]
    fn announce_populates_the_grandmaster_record() {
        let mut table = ClockTable::default();
        let rec = table.record(&announce(GM, GM, 0, 0), &meta());
        assert_eq!(rec.grandmaster, Some(GM));
        assert_eq!(rec.grandmaster_class, Some(6));
        // stepsRemoved 0: this port IS the grandmaster.
        assert!(rec.is_grandmaster());
    }

    /// Two grandmasters in one domain is the diagnosis that the user must see. Devices that follow different clocks
    /// cannot exchange audio.
    #[test]
    fn competing_grandmasters_in_one_domain_are_visible() {
        let mut table = ClockTable::default();
        table.record(&announce(GM, GM, 0, 0), &meta());
        table.record(&announce(OTHER, OTHER, 0, 0), &meta());

        let by_domain = table.grandmasters_by_domain();
        // The helper sets transportSpecific = 1, so parse() makes these gPTP. The variant is part of the key. That
        // keeps a gPTP clock and an L2 PTPv2 clock in domain 0 apart.
        let gms = &by_domain[&(0, Variant::Gptp)];
        assert_eq!(
            gms.len(),
            2,
            "both grandmasters must be reported, not merged"
        );
    }

    /// The same clock in two domains is two records. The second does not write over the first.
    #[test]
    fn domains_are_tracked_separately() {
        let mut table = ClockTable::default();
        table.record(&announce(GM, GM, 0, 0), &meta());
        table.record(&announce(GM, GM, 0, 127), &meta());
        assert_eq!(table.clocks.len(), 2);
    }

    #[test]
    fn message_counts_accumulate_per_type() {
        let mut table = ClockTable::default();
        table.record(&announce(GM, GM, 0, 0), &meta());
        let rec = table.record(&announce(GM, GM, 0, 0), &meta());
        assert_eq!(rec.message_counts["Announce"], 2);
    }

    /// A live PTPv1 device must make a row, not only a count.
    ///
    /// The PTP tab showed this defect: the code classified and counted v1 messages, and then dropped them. Thus
    /// `44.44.44.154`, the PTP sender with the most traffic on the bench, was not visible, while the agent reported
    /// that it was healthy. A count of traffic that the table does not record is worse than no count.
    #[test]
    fn ptpv1_devices_become_rows() {
        let mut table = ClockTable::default();
        let mut p = vec![0u8; 44];
        p[0..2].copy_from_slice(&1u16.to_be_bytes());
        p[4..9].copy_from_slice(b"_DFLT");
        p[20] = 1; // event
        p[22..28].copy_from_slice(&[0x00, 0x0A, 0x92, 0x02, 0x77, 0x5B]);
        p[28..30].copy_from_slice(&1u16.to_be_bytes());
        p[32] = 0; // control = Sync
        let msg = v1::parse(&p).unwrap();

        let rec = table.record_v1(&msg, &meta());
        assert_eq!(rec.variant, Variant::V1);
        assert_eq!(rec.subdomain.as_deref(), Some("_DFLT"));
        // Made wider with the v2 identity convention, so that one device that runs both stacks is one device, not two
        // unrelated identifiers.
        assert_eq!(
            crate::message::format_clock_id(&rec.key.clock_identity),
            "00:0A:92:FF:FE:02:77:5B"
        );
        assert_eq!(rec.message_summary(), "Sync ×1");
        assert_eq!(table.clocks.len(), 1);
    }

    /// A row whose port sends only Pdelay_Req has no Announce data, so each quality column is empty. The message mix
    /// keeps that row useful, and stops it from looking like a parser failure.
    #[test]
    fn message_summary_orders_by_frequency() {
        let mut table = ClockTable::default();
        for _ in 0..3 {
            table.record(&announce(GM, GM, 0, 0), &meta());
        }
        let rec = &table.clocks[&PortKey::of(&announce(GM, GM, 0, 0))];
        assert_eq!(rec.message_summary(), "Announce ×3");
        assert_eq!(
            rec.message_types(),
            vec!["Announce".to_string()],
            "the set, not the count"
        );
    }
}
