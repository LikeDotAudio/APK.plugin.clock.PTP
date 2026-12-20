// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The capture as one JSON (JavaScript Object Notation) object.
//!
//! Why a separate file: `ptp-monitor` is a tool that a person watches. This file gives the same run as data for a
//! program. The machine reporter (`APK:BareMetal/backend/interfaces_reporter.py`) runs `ptp-monitor --json` and puts
//! the result directly into the *Clocks on the Wire* block of the Interfaces → Clock tab. Thus the shape here IS the
//! column order there. bin/ptp-monitor.rs calls `snapshot_json`.
//!
//! Two values are reported on purpose, not dropped:
//!
//! * `listening.problems`: a partial capture is a correct result, but only if it tells which half is missing.
//!   "No gPTP clocks" and "could not listen for gPTP" must never show the same.
//! * `counts.udp_blocked`: the conclusion, not only the raw split. Raw AF_PACKET capture is below netfilter, and UDP (User Datagram Protocol)
//!   is not. Thus UDP at zero while Layer 2 traffic flows is a host firewall, not an empty network.
//!
//! The JSON is written by hand, not with serde: this crate has no serialization dependency, and one flat object is
//! not a sufficient reason to add one.

use crate::diagnostics::Diagnostics;
use crate::message::{ClockQuality, MessageType, format_clock_id, time_source_meaning};
use crate::monitor::{ClockRecord, ClockTable, Transports};
use std::time::Instant;

/// The counts of the capture loop, split by transport.
///
/// Why: `udp_blocked` needs the UDP and Layer 2 counts. bin/ptp-monitor.rs counts and gives them to `snapshot_json`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Counters {
    pub total: u64,
    pub undecodable: u64,
    pub udp: u64,
    pub l2: u64,
}

/// Writes a JSON string literal, with escapes. Why: the JSON is written by hand.
fn json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for character in raw.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", character as u32))
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

/// Writes `Some(value)` as a JSON value, and `None` as `null`, never as `"-"`.
///
/// Why: the dash is for the display. A consumer that gets `null` knows that no device announced the field. A consumer
/// that gets `"-"` must guess if the value is missing, or if a device announced a dash.
fn json_or_null<Value: std::fmt::Display>(value: Option<Value>) -> String {
    value
        .map(|present| present.to_string())
        .unwrap_or_else(|| "null".to_string())
}

/// Writes `Some(text)` as a JSON string, and `None` as `null`. Why: as `json_or_null`, for text.
fn json_text_or_null(value: Option<&str>) -> String {
    value.map(json_string).unwrap_or_else(|| "null".to_string())
}

/// Writes a measurement as a JSON number with `places` decimals, or `null` when there was not enough data.
///
/// Why the rounding is here and not in the reader: the reader is a table. A table cannot round without a decision
/// about how many digits are significant. That is a question about the instrument, not about the layout.
fn number(value: Option<f64>, places: usize) -> String {
    value
        .filter(|value| value.is_finite())
        .map(|value| format!("{:.*}", places, value))
        .unwrap_or_else(|| "null".to_string())
}

/// Writes the diagnostics of one clock: its Sync stream, the offset of this host's clock from it, and the delay that
/// the switches added. Why: each clock row has this block.
fn clock_diagnostics_json(diagnostics: &Diagnostics, record: &ClockRecord) -> String {
    let verdict = diagnostics.verdict_on(&record.key, record.grandmaster, Some(&record.interface));
    let sync = diagnostics.arrival.stream(&record.key, MessageType::Sync);
    let announce = diagnostics
        .arrival
        .stream(&record.key, MessageType::Announce);
    let offset = diagnostics.offset.master(&record.key);
    let delay = diagnostics.offset.delay(&record.key);

    format!(
        concat!(
            "{{\"verdict\":{},\"verdict_meaning\":{},",
            "\"sync_interval_mean_ms\":{},\"sync_jitter_ms\":{},",
            "\"sync_variation_peak_ms\":{},\"sync_rate_error\":{},",
            "\"sync_lost\":{},\"sync_reordered\":{},\"sync_seen\":{},",
            "\"announce_lost\":{},",
            "\"apparent_offset_ns\":{},\"offset_spread_ns\":{},",
            "\"offset_peak_to_peak_ns\":{},\"drift_ns_per_s\":{},",
            "\"offset_samples\":{},\"utc_offset_applied\":{},\"ptp_timescale\":{},",
            "\"correction_mean_ns\":{},\"correction_peak_ns\":{},",
            "\"peer_turnaround_mean_ns\":{}}}"
        ),
        json_string(verdict.label()),
        json_string(verdict.meaning()),
        number(
            sync.and_then(|stream| stream.mean_interval())
                .map(|seconds| seconds * 1000.0),
            4
        ),
        number(
            sync.and_then(|stream| stream.jitter())
                .map(|seconds| seconds * 1000.0),
            4
        ),
        number(sync.map(|stream| stream.variation_peak * 1000.0), 4),
        number(sync.and_then(|stream| stream.rate_error()), 6),
        sync.map(|stream| stream.lost).unwrap_or(0),
        sync.map(|stream| stream.reordered).unwrap_or(0),
        sync.map(|stream| stream.count).unwrap_or(0),
        announce.map(|stream| stream.lost).unwrap_or(0),
        json_or_null(offset.map(|master| master.latest_nanos())),
        number(offset.and_then(|master| master.spread_nanos()), 1),
        number(offset.and_then(|master| master.peak_to_peak_nanos()), 1),
        number(offset.and_then(|master| master.drift_per_second()), 3),
        offset.map(|master| master.samples).unwrap_or(0),
        offset.is_some_and(|master| master.utc_offset_applied),
        offset.is_some_and(|master| master.ptp_timescale),
        number(
            delay.and_then(|delay_record| delay_record.mean_correction()),
            1
        ),
        number(delay.map(|delay_record| delay_record.correction_peak), 1),
        number(
            delay.and_then(|delay_record| delay_record.mean_turnaround()),
            1
        ),
    )
}

/// Writes the election of each domain, with its claims.
///
/// Why a separate block, not in the clock rows: an election is a property of a DOMAIN. If each of the twelve devices
/// in a domain repeated it, the one fact that two grandmasters are live would show as twelve separate problems.
fn elections_json(diagnostics: &Diagnostics, now: Instant) -> String {
    let mut domains: Vec<_> = diagnostics.election.domains.values().collect();
    domains.sort_by_key(|election| {
        (
            election.domain,
            election.variant.label(),
            election.interface.clone(),
        )
    });

    let blocks: Vec<String> = domains
        .iter()
        .map(|election| {
            let mut claims: Vec<_> = election.claims.values().collect();
            claims.sort_by_key(|claim| claim.identity);
            let claim_rows: Vec<String> = claims
                .iter()
                .map(|claim| {
                    let quality = claim.quality;
                    format!(
                        concat!(
                            "{{\"grandmaster\":{},\"priority1\":{},\"priority2\":{},",
                            "\"gm_class\":{},\"gm_class_meaning\":{},\"gm_accuracy\":{},",
                            "\"time_source\":{},\"steps_removed\":{},",
                            "\"announced_by\":{},\"announce_interval_s\":{},",
                            "\"in_holdover\":{},\"fell_out_of_lock\":{},",
                            "\"class_changes\":{},\"best_class\":{},\"heard_for_s\":{}}}"
                        ),
                        json_string(&format_clock_id(&claim.identity)),
                        claim.priority1,
                        claim.priority2,
                        quality.class,
                        json_string(quality.class_meaning()),
                        json_string(quality.accuracy_meaning()),
                        json_string(time_source_meaning(claim.time_source)),
                        claim.steps_removed,
                        json_string(&claim.announced_by.label()),
                        format!("{:.4}", claim.announce_interval),
                        claim.in_holdover(),
                        claim.has_fallen_out_of_lock(),
                        claim.class_changes,
                        claim.best_class,
                        format!(
                            "{:.3}",
                            claim
                                .last_at
                                .saturating_duration_since(claim.first_at)
                                .as_secs_f64()
                        ),
                    )
                })
                .collect();

            let history: Vec<String> = election
                .history
                .iter()
                .map(|change| {
                    format!(
                        "{{\"from\":{},\"to\":{},\"reason\":{},\"seconds_ago\":{:.3}}}",
                        json_text_or_null(change.from.map(|grandmaster| format_clock_id(&grandmaster)).as_deref()),
                        json_text_or_null(change.to.map(|grandmaster| format_clock_id(&grandmaster)).as_deref()),
                        json_string(change.reason.label()),
                        now.saturating_duration_since(change.at).as_secs_f64(),
                    )
                })
                .collect();

            format!(
                concat!(
                    "{{\"interface\":{},\"domain\":{},\"variant\":{},\"elected\":{},\"unresolved\":{},",
                    "\"changes\":{},\"held_for_s\":{:.3},\"claims\":[{}],\"history\":[{}]}}"
                ),
                json_string(&election.interface),
                election.domain,
                json_string(election.variant.label()),
                json_text_or_null(election.elected.map(|grandmaster| format_clock_id(&grandmaster)).as_deref()),
                election.unresolved(),
                election.changes,
                election.held_for(now).as_secs_f64(),
                claim_rows.join(","),
                history.join(","),
            )
        })
        .collect();
    blocks.join(",")
}

/// Writes one JSON object that describes all that this run saw.
///
/// Why: `ptp-monitor --json` prints it for the machine reporter (see the module comment).
pub fn snapshot_json(
    table: &ClockTable,
    diagnostics: &Diagnostics,
    transports: &Transports,
    counts: &Counters,
    capture_seconds: f64,
) -> String {
    let now = Instant::now();
    let interfaces: Vec<String> = transports
        .interfaces
        .iter()
        .map(|(interface_name, _, _, _)| json_string(interface_name))
        .collect();
    let problems: Vec<String> = transports
        .problems
        .iter()
        .map(|problem| json_string(problem))
        .collect();

    // The same conclusion as the MQTT (Message Queuing Telemetry Transport) agent publishes, made the same way.
    let udp_blocked = !transports.udp.is_empty() && counts.udp == 0 && counts.l2 > 0;

    let mut clocks: Vec<_> = table.clocks.values().collect();
    // Grandmasters first, then by identity. The important rows come first, and the order is the same in each run.
    // Thus a comparison of two snapshots means something.
    clocks.sort_by_key(|clock| (clock.steps_removed.unwrap_or(u16::MAX), clock.key.label()));

    let rows: Vec<String> = clocks
        .iter()
        .map(|clock| {
            let quality = ClockQuality {
                class: clock.grandmaster_class.unwrap_or(0),
                accuracy: clock.grandmaster_accuracy.unwrap_or(0xFE),
                offset_scaled_log_variance: 0,
            };
            format!(
                concat!(
                    "{{\"clock_id\":{},\"port\":{},\"role\":{},\"variant\":{},\"domain\":{},",
                    "\"interface\":{},\"source\":{},\"grandmaster\":{},\"gm_class\":{},",
                    "\"gm_class_meaning\":{},\"gm_accuracy\":{},\"time_source\":{},",
                    "\"steps_removed\":{},\"priority1\":{},\"priority2\":{},\"utc_offset\":{},",
                    "\"sync_interval_s\":{},\"announce_interval_s\":{},\"two_step\":{},",
                    "\"subdomain\":{},\"messages\":{},\"diagnostics\":{}}}"
                ),
                json_string(&format_clock_id(&clock.key.clock_identity)),
                clock.key.port_number,
                json_string(if clock.is_grandmaster() {
                    "grandmaster"
                } else {
                    "clock"
                }),
                json_string(clock.variant.label()),
                clock.domain,
                json_string(&clock.interface),
                json_string(&clock.source),
                json_text_or_null(
                    clock
                        .grandmaster
                        .map(|grandmaster| format_clock_id(&grandmaster))
                        .as_deref()
                ),
                json_or_null(clock.grandmaster_class),
                json_text_or_null(clock.grandmaster_class.map(|_| quality.class_meaning())),
                json_text_or_null(
                    clock
                        .grandmaster_accuracy
                        .map(|_| quality.accuracy_meaning())
                ),
                json_text_or_null(clock.time_source.map(time_source_meaning)),
                json_or_null(clock.steps_removed),
                json_or_null(clock.priority1),
                json_or_null(clock.priority2),
                json_or_null(clock.utc_offset),
                json_or_null(clock.sync_interval.map(|interval| format!("{interval:.6}"))),
                json_or_null(
                    clock
                        .announce_interval
                        .map(|interval| format!("{interval:.6}"))
                ),
                clock.two_step,
                json_text_or_null(clock.subdomain.as_deref()),
                json_string(&clock.message_summary()),
                clock_diagnostics_json(diagnostics, clock),
            )
        })
        .collect();

    // More than one grandmaster in a domain means a BMCA (Best Master Clock Algorithm) election that did not end, or a split network. It is a
    // separate list, so that a reader does not have to group the rows to find it again.
    let mut conflicts: Vec<String> = table
        .grandmasters_by_segment()
        .into_iter()
        .filter(|(_, grandmasters)| grandmasters.len() > 1)
        .map(|((interface, domain, variant), grandmasters)| {
            let mut identities: Vec<String> = grandmasters
                .iter()
                .map(|grandmaster| json_string(&format_clock_id(grandmaster)))
                .collect();
            identities.sort();
            format!(
                "{{\"interface\":{},\"domain\":{domain},\"variant\":{},\"grandmasters\":[{}]}}",
                json_string(&interface),
                json_string(variant.label()),
                identities.join(",")
            )
        })
        .collect();
    conflicts.sort();

    format!(
        concat!(
            "{{\"capture_seconds\":{:.3},",
            "\"listening\":{{\"udp_ports\":{},\"l2\":{},\"interfaces\":[{}],\"problems\":[{}]}},",
            "\"counts\":{{\"total\":{},\"undecodable\":{},\"udp\":{},\"l2\":{},\"udp_blocked\":{}}},",
            "\"clocks\":[{}],\"conflicts\":[{}],\"elections\":[{}]}}"
        ),
        capture_seconds,
        transports.udp.len(),
        transports.layer_2.is_some(),
        interfaces.join(","),
        problems.join(","),
        counts.total,
        counts.undecodable,
        counts.udp,
        counts.l2,
        udp_blocked,
        rows.join(","),
        conflicts.join(","),
        elections_json(diagnostics, now),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Variant, parse};
    use crate::monitor::Meta;
    use std::time::Instant;

    /// Makes capture data from a UDP source, now.
    fn meta() -> Meta {
        Meta {
            source: "00:0A:92:01:56:A3".into(),
            port: None,
            interface: "enp5s0f0".into(),
            at: Instant::now(),
            wall: std::time::SystemTime::now(),
        }
    }

    /// Makes an Announce from `clock` that names `grandmaster`, with `steps` stepsRemoved.
    fn announce(clock: [u8; 8], grandmaster: [u8; 8], steps: u16) -> crate::message::PtpMessage {
        let mut payload = vec![0u8; 34];
        payload[0] = (1 << 4) | 0xB;
        payload[1] = 0x02;
        payload[20..28].copy_from_slice(&clock);
        payload[28..30].copy_from_slice(&1u16.to_be_bytes());
        let mut body = vec![0u8; 30];
        body[14] = 6; // clockClass
        body[19..27].copy_from_slice(&grandmaster);
        body[27..29].copy_from_slice(&steps.to_be_bytes());
        payload.extend_from_slice(&body);
        parse(&payload, Variant::V2Ethernet).unwrap()
    }

    /// The reporter reads this with `json.loads`. Thus it must be JSON, also when there is nothing to report.
    #[test]
    fn an_empty_capture_is_still_valid_json() {
        let table = ClockTable::default();
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: vec!["nope \"quoted\"".into()],
        };
        let out = snapshot_json(
            &table,
            &Diagnostics::default(),
            &transports,
            &Counters::default(),
            5.0,
        );
        assert!(out.starts_with('{') && out.ends_with('}'));
        assert!(out.contains("\"clocks\":[]"));
        assert!(
            out.contains(r#"nope \"quoted\""#),
            "problems must be escaped: {out}"
        );
    }

    #[test]
    fn a_grandmaster_renders_its_announce_fields() {
        let grandmaster = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
        let mut table = ClockTable::default();
        table.record(&announce(grandmaster, grandmaster, 0), &meta());
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: Vec::new(),
        };
        let out = snapshot_json(
            &table,
            &Diagnostics::default(),
            &transports,
            &Counters::default(),
            5.0,
        );
        assert!(out.contains("\"role\":\"grandmaster\""));
        assert!(out.contains("\"gm_class\":6"));
        assert!(out.contains("\"interface\":\"enp5s0f0\""));
    }

    /// A field that no device announced must be `null`, not a dash. The display owns the dash; the capture owns the
    /// true value.
    #[test]
    fn unannounced_fields_are_null() {
        let grandmaster = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
        let mut table = ClockTable::default();
        table.record(&announce(grandmaster, grandmaster, 0), &meta());
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: Vec::new(),
        };
        let out = snapshot_json(
            &table,
            &Diagnostics::default(),
            &transports,
            &Counters::default(),
            5.0,
        );
        // No Sync came, so there is no Sync interval to report.
        assert!(out.contains("\"sync_interval_s\":null"));
    }

    /// Makes a capture with data, so that the test uses the diagnostics block with real numbers, not with the nulls
    /// of an empty capture.
    fn populated() -> (ClockTable, Diagnostics) {
        let grandmaster = [0x00, 0x0A, 0x92, 0xFF, 0xFE, 0x01, 0x56, 0xA3];
        let mut table = ClockTable::default();
        let mut diagnostics = Diagnostics::default();
        let start = Instant::now();
        for step in 0..40u16 {
            let at = start + std::time::Duration::from_secs_f64(0.125 * f64::from(step));
            let meta = Meta {
                source: "00:0A:92:01:56:A3".into(),
                port: None,
                interface: "enp5s0f0".into(),
                at,
                wall: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            };
            let message = announce(grandmaster, grandmaster, 0);
            table.record(&message, &meta);
            diagnostics.observe(&message, &meta);
        }
        (table, diagnostics)
    }

    /// The reporter reads this with `json.loads`, and one `NaN` stops the full Clock tab, not only one column. Each
    /// measurement here is a division that can have zero samples. Thus this is a real risk: an empty capture gives it
    /// if the guards are removed.
    #[test]
    fn no_measurement_ever_renders_as_nan_or_infinity() {
        let (table, diagnostics) = populated();
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: Vec::new(),
        };
        for out in [
            snapshot_json(&table, &diagnostics, &transports, &Counters::default(), 5.0),
            snapshot_json(
                &ClockTable::default(),
                &Diagnostics::default(),
                &transports,
                &Counters::default(),
                0.0,
            ),
        ] {
            for forbidden in ["NaN", "inf", "Infinity", ",,", ",}", ",]", "[,", "{,"] {
                assert!(!out.contains(forbidden), "{forbidden:?} in {out}");
            }
            assert_eq!(
                out.matches('{').count(),
                out.matches('}').count(),
                "unbalanced braces: {out}"
            );
            assert_eq!(out.matches('[').count(), out.matches(']').count());
        }
    }

    /// The verdict is the one field that a dashboard reads without knowledge of PTP (Precision Time Protocol). Thus it must be on each row, and
    /// never empty.
    #[test]
    fn every_clock_row_carries_a_verdict_and_its_meaning() {
        let (table, diagnostics) = populated();
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: Vec::new(),
        };
        let out = snapshot_json(&table, &diagnostics, &transports, &Counters::default(), 5.0);
        assert!(out.contains("\"diagnostics\":{\"verdict\":\""), "{out}");
        assert!(out.contains("\"verdict_meaning\":\""));
        assert!(out.contains("\"announce_lost\":0"));
    }

    /// An election is a property of a domain. If each clock in it repeated it, one split network would show as many
    /// separate problems.
    #[test]
    fn the_election_is_reported_once_per_domain_not_once_per_clock() {
        let (table, diagnostics) = populated();
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: Vec::new(),
        };
        let out = snapshot_json(&table, &diagnostics, &transports, &Counters::default(), 5.0);
        assert_eq!(out.matches("\"elected\":").count(), 1, "{out}");
        assert!(out.contains("\"unresolved\":false"));
        assert!(out.contains("\"reason\":\"first heard\""));
    }

    /// The firewall conclusion must be in the JSON. If not, the tab shows "no clocks" for a machine that is only not
    /// allowed to hear them.
    #[test]
    fn udp_blocked_is_concluded_not_left_to_the_reader() {
        let transports = Transports {
            udp: Vec::new(),
            layer_2: None,
            interfaces: Vec::new(),
            problems: Vec::new(),
        };
        let counts = Counters {
            total: 9,
            undecodable: 0,
            udp: 0,
            l2: 9,
        };
        // No UDP socket opened. Thus the silence on UDP already has a reason.
        let out = snapshot_json(
            &ClockTable::default(),
            &Diagnostics::default(),
            &transports,
            &counts,
            5.0,
        );
        assert!(out.contains("\"udp_blocked\":false"));
    }
}
