// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The MQTT (Message Queuing Telemetry Transport) agent: it publishes the clocks that it finds as a live stream that the broker never keeps.
//!
//! Why: the `apk-ptp` container (bin/apk-ptp.rs) runs `run_listen_agent`, through apk-plugin-runner. The agent puts
//! the clock table (clocks.rs) and the verdicts (diagnostics.rs) on the bus. The config.ini (configuration file) settings are in
//! agent/settings.rs.
//!
//! NOTHING THAT THIS AGENT PUBLISHES IS KEPT. Each publish goes out at QoS 0 with the retain flag clear. That is the
//! one MQTT combination that the broker does not store on the topic, does not queue for an absent subscriber, and
//! does not write to its persistence file. A PTP (Precision Time Protocol) fact is true only while a clock on the wire tells it. A retained copy
//! keeps its answer long after somebody unplugs the clock. That answer is false, and the bus cannot correct it,
//! because the agent that would correct it is also gone.
//!
//! This choice has a cost, and this module accepts it on purpose. An unkept message that nobody heard is gone. Thus
//! **the agent publishes everything again at each heartbeat**, not only the changes. A publish of only the delta is
//! correct when the broker holds the last value, and wrong when it does not: the agent would announce a stable clock
//! one time, and each subscriber that connected after that would not see it. Thus the full picture goes out at each
//! heartbeat (`heartbeat_s`), and a subscriber is never more than one heartbeat late. Consumers that read this tree
//! while the agent was down now read nothing. That is the purpose.
//!
//! The agent still does not publish for each packet. gPTP Sync runs at 8 messages per second on each port by
//! default. One heartbeat costs one sweep of the clock table, however many packets came between. The live view,
//! packet by packet, stays the job of the `ptp-monitor` binary: a tool that a person watches, not a state store.
//!
//! Two things are NOT in this policy, on purpose, because neither belongs to this crate: the presence document at
//! `Discovery/ptp/{id}` and the `config.ini` publication. `apk_plugin_runner` owns both, and shares them with each
//! other plugin. They stay retained.

use crate::diagnostics::{Diagnostics, Totals};
use crate::flow::FlowTracker;
use crate::message::{ClockQuality, format_clock_id, time_source_meaning};
use crate::monitor::{ClockTable, Observation, Transports};
use apk_plugin_runner::session::Session;
use apk_plugin_runner::unkept::{publications_of, report, restate, say};
use apkaudio_contracts::agent_counters::Sampler;
use apkaudio_contracts::agent_state::AgentReport;
use apkaudio_contracts::device_publish::Sighting;
use apkaudio_contracts::device_record::{
    DeviceRecordExtra, DeviceRecordExtraPtp, DeviceRecordStatus,
};
use apkaudio_contracts::presence;
use apkaudio_contracts::topics::sanitize_segment;
use std::time::{Duration, Instant};

mod settings;
use settings::Settings;

/// The attribute keys of each clock port. The order here is the column order of the UI (User Interface).
///
/// Why: `flush` publishes one topic for each key, and the clock console panel reads them.
///
/// `vendor` comes directly after `clock_id`, because it is a reading OF that column, not a fact beside it. The
/// identity is a MAC with `FF:FE` in the middle, and its first three bytes are the manufacturer's IEEE (Institute of Electrical and Electronics Engineers) block. A table
/// of four clocks called `00:07:F5:FF:FE:…` is complete but hard to read. The same table with *Bridgeco Co AG* under
/// each clock is the same data.
///
/// It is a separate key and not part of `clock_id`, because `clock_id` is an identity: the topic segment comes from
/// it, and the `grandmaster` column is compared with it. A change to it would break both.
pub const CLOCK_KEYS: [&str; 22] = [
    "clock_id",
    "vendor",
    "port",
    "variant",
    "domain",
    "role",
    "grandmaster",
    "gm_class",
    "gm_class_meaning",
    "gm_accuracy",
    "time_source",
    "steps_removed",
    "priority1",
    "priority2",
    "sync_interval_s",
    "two_step",
    "subdomain",
    "messages",
    // A VERDICT, not a measurement. Jitter, offset and drift change at each heartbeat, and five topics would tell
    // almost the same thing. One word that changes only when the health changes carries the finding without the
    // noise. The numbers behind the word are in `ptp-monitor --json`, a document that a reader asks for.
    "sync_health",
    "status",
    // `-1` while the clock sends Announce messages. See `apkaudio_contracts::presence`.
    "last_online",
    "online_since",
];

/// Gives the topic prefix of one clock port, from the contract's `protocols` builder (RP-07).
///
/// Why: the topics must come from the contract, not from text in this file. `segment` contains only the output of
/// `sanitize_segment`, digits and `-`. Thus the contract never refuses it.
fn device_prefix(segment: &str) -> String {
    apkaudio_contracts::topics::protocols(crate::self_test::MODULE, &["Device", segment])
        .expect("a clock's topic segment is sanitized, so always a segment")
}

/// Makes the presence sighting of one clock port. The identity is the clock identity with the port and the domain
/// (`topic_segment`, the key of the Device tree), never an address.
///
/// Why: the runner publishes the presence document of each clock from this sighting. `ptp` is the record's
/// `extra.ptp` (ROAD-3437 step 3): the engine makes its PTP table from `Discovery/ptp/{id}/record`. It reads the clock
/// identity, the domain, the port and the set of message types from it, not from the `clock_id` / `domain` / `port`
/// / `messages` leaves. Nothing in it changes at each heartbeat. Thus a steady clock never writes its record again.
fn clock_sighting(
    topic_segment: &str,
    clock_id: &str,
    vendor: &str,
    grandmaster: bool,
    notes: &str,
    ptp: DeviceRecordExtraPtp,
) -> Sighting {
    Sighting::new("ptp", topic_segment)
        .class("Clock")
        .made_by(
            vendor,
            if grandmaster {
                "PTP Grandmaster"
            } else {
                "PTP Clock"
            },
        )
        .serial(topic_segment)
        .raw_idn(clock_id)
        .notes(notes)
        .status(DeviceRecordStatus::Identified)
        .extra(DeviceRecordExtra {
            ptp: Some(ptp),
            ..Default::default()
        })
}

/// Makes the `extra.ptp` of one clock port: the exact `clock_id` leaf string, its domain, its port number (the `port`
/// leaf as an integer), and the sorted set of message types heard from it.
///
/// Why: `clock_sighting` puts it in the presence record, which the engine reads (see `clock_sighting`).
fn clock_extra(clock_id: &str, clock: &crate::monitor::ClockRecord) -> DeviceRecordExtraPtp {
    DeviceRecordExtraPtp {
        clock_identity: clock_id.to_string(),
        domain: clock.domain,
        port: Some(i64::from(clock.key.port_number)),
        message_types: clock.message_types(),
    }
}

// Each publish of this agent goes through `apk_plugin_runner::unkept`: `say` (QoS 0, never retained, never stored),
// `restate`, `report` and `publications_of`. There is one copy in the runner, not one in each plugin. Thus a later
// edit that forgets an argument cannot apply "unkept" only in part.

/// Runs the listen loop. It blocks: run it on its own thread.
///
/// Why: this is the agent. bin/apk-ptp.rs gives it to apk-plugin-runner (`run = [run_listen_agent]`). It opens the
/// transports, reports what opened, and publishes the clocks at each heartbeat. When no transport opens, it reports
/// `unavailable` and stops.
pub fn run_listen_agent(mqtt_host: &str, mqtt_port: u16) {
    let settings =
        match Settings::from_configuration_text(crate::self_test::CONFIGURATION_FILE_TEXT) {
            Ok(settings) => settings,
            Err(why) => {
                // The compiled-in file is wrong: a build defect. Tell it one time, as an error.
                apk_plugin_runner::elog!(error, "🛑 [PTP] {why}");
                apk_plugin_runner::loopback::fatal(why);
                return;
            }
        };
    // One session constructor for each plugin (credentials, a unique client id, the broker backoff on the drain
    // thread): apk_plugin_runner::session.
    let mqtt_client = Session::new(crate::self_test::MODULE, "listen")
        .to(mqtt_host, mqtt_port)
        .capacity(64)
        .spawn_drained();

    let transports = Transports::open();
    for problem in &transports.problems {
        apk_plugin_runner::elog!(warn, "⚠️  [PTP] {problem}");
    }
    if !transports.any_open() {
        apk_plugin_runner::elog!(
            error,
            "🛑 [PTP] no transport could be opened — agent not running"
        );
        report(
            &mqtt_client,
            "PTP",
            AgentReport::unavailable("ptp", &transports.problems.join(" | ")),
        );
        apk_plugin_runner::loopback::fatal(format!(
            "no transport could be opened: {}",
            transports.problems.join(" | ")
        ));
        return;
    }

    // A partial capture is still useful, but the bus must tell which half is missing. If not, "no gPTP clocks" and
    // "could not listen for gPTP" look the same downstream.
    let detail = if transports.problems.is_empty() {
        format!(
            "{} UDP port(s), L2 {}",
            transports.udp.len(),
            if transports.layer_2.is_some() {
                "yes"
            } else {
                "no"
            }
        )
    } else {
        transports.problems.join(" | ")
    };
    let account = if transports.problems.is_empty() {
        AgentReport::listening("ptp", &detail)
    } else {
        AgentReport::partial("ptp", &detail)
    };
    // The NIC (Network Interface Card), as a field and not as text. The detail line above tells how many transports opened. It cannot tell
    // WHERE, and "is the hunter up" really means "is it up on the NIC that I am interested in".
    let account =
        account.map(|report| report.on(transports.interfaces.iter().map(|(name, ..)| name)));
    println!(
        "🔎 [PTP] {}: {detail}",
        account
            .as_ref()
            .map(|report| report.state().as_str())
            .unwrap_or("?")
    );
    // Keep it, do not only send it. Without retain, this report is true for one heartbeat at a time. The agent must
    // send it again as long as it is true.
    let state_publications = publications_of("PTP", account);
    restate(&mqtt_client, &state_publications);

    // Started one time for each run: it owns a cache and one worker thread. The clocks on a bench usually come from
    // few manufacturers. Thus it becomes steady within one or two flushes and does not call out again.
    let vendors = apkaudio_maclookup::MacVendors::start();

    let mut tracker = FlowTracker::default();
    let mut table = ClockTable::default();
    let mut diagnostics = Diagnostics::default();
    // The totals at the last sample. Thus the agent can publish the increase, not the total: `Sampler` counters only
    // increase, and take increments.
    let mut reported = Totals::default();
    // The start of each clock's current period of Announce messages, with the topic segment as key. Before, the agent
    // read this back from the map of published values. With nothing retained, there is no such map. An arrival time is
    // the one thing that a clock cannot state for itself at each heartbeat.
    let mut spells: std::collections::HashMap<String, u64> = Default::default();
    // The clocks as one presence document each (PLAN-3318.01), through `apk_plugin_runner::presence`. That is the one
    // retained thing left here, on purpose: presence is the runner's contract, shared with each other plugin. It tells
    // that a clock is gone, not only that the agent stopped stating it.
    // Start the clock in the past, so that the first flush comes at first_flush_s.
    let mut last_flush = Instant::now()
        .checked_sub(settings.heartbeat - settings.first_flush)
        .unwrap_or_else(Instant::now);

    // The reception counters, split by transport, published as AgentCounters (PLAN-34.02) and not as two retained
    // values.
    //
    // The split is a diagnosis by itself. Raw AF_PACKET capture is BELOW netfilter, and UDP (User Datagram Protocol) is not. Thus "Layer 2 traffic,
    // UDP zero" is the clear sign of a host firewall that drops inbound UDP, not of a network without PTP.
    //
    // They are DECLARED at zero, so that the first sample carries both keys. If a counter appears only when it is not
    // zero, "no PTP on this network yet" looks the same as "this agent does not count that".
    let started_at_milliseconds = unix_milliseconds_now();
    let mut counters = Sampler::new(
        "apkaudio-ptp",
        started_at_milliseconds,
        settings.heartbeat.as_millis() as u64,
    )
    .expect("apkaudio-ptp is a valid topic segment");
    counters.declare("udpSeen");
    counters.declare("l2Seen");
    // The sync faults, as counts and not as levels. A lost Sync is an event that happened one time and stays true. The
    // jitter at that time is a level that has changed before anyone reads it. The two do not go in the same payload.
    counters.declare("syncLost");
    counters.declare("syncReordered");
    counters.declare("reelections");
    counters.declare("grandmasterClassChanges");

    // `run_paced`, not `run`: the heartbeat below must turn when all PTP packets have stopped. Its grandmaster sweep is
    // for that case (LOOSE-plugin-ptp-in-agentrs-the). `None` is the pulse of each pass, at least each 200 milliseconds; `Some`
    // is a packet.
    crate::monitor::run_paced(
        &transports,
        &mut tracker,
        |observation| {
            if let Some(observation) = &observation {
                // TRAFFIC, counted for the loopback telemetry (ROAD-3478): each PTP message taken off the wire (UDP
                // 319/320 or raw Ethernet), decodable or not, is one packet.
                apk_plugin_runner::loopback::packet_received();
                match observation {
                    Observation::V2(_, _, meta) | Observation::V1(_, meta) => {
                        if meta.port.is_some() {
                            counters.inc("udpSeen")
                        } else {
                            counters.inc("l2Seen")
                        }
                    }
                    Observation::Undecodable { .. } => {}
                }
                match observation {
                    Observation::V2(ptp_message, _, meta) => {
                        table.record(ptp_message, meta);
                        diagnostics.observe(ptp_message, meta);
                    }
                    // The agent records PTPv1 too, made wider to the same 64-bit identity with the EUI-64 convention.
                    // Before, it counted v1 but did not record it. A live v1 device was then not visible in the tab,
                    // while the agent reported that it was listening.
                    Observation::V1(version_1_message, meta) => {
                        table.record_v1(version_1_message, meta);
                    }
                    Observation::Undecodable { .. } => {}
                }
            }

            if last_flush.elapsed() >= settings.heartbeat {
                last_flush = Instant::now();
                // No packet tells that a grandmaster went silent. Without this sweep, the dead master stays elected,
                // and each clock under it keeps its healthy state.
                diagnostics.settle(last_flush);
                flush(
                    &mqtt_client,
                    &mut table,
                    &mut spells,
                    &vendors,
                    &diagnostics,
                    settings.clock_timeout,
                );
                diagnostics.retain_ports(|key| table.clocks.contains_key(key));
                count_faults(&mut counters, &mut reported, diagnostics.totals());
                report_reception(&mqtt_client, &counters, !transports.udp.is_empty());
                restate(&mqtt_client, &state_publications);
            }
        },
        // THE STALL WATCHDOG (LOOSE-plugins-playstation-printers-ptp). The loop asks it at each pass. On a silent
        // network, a pass turns at least each 200 milliseconds (the read timeout of each socket). Thus a loop that stops
        // without a return makes the process exit, and the container starts it again (APK_PLUGIN_STALL_SECS).
        || {
            apk_plugin_runner::tick();
            false
        },
    );
}

/// Publishes each known clock, and removes the clocks that went quiet.
///
/// Why: the loop calls it at each heartbeat. Nothing is retained, so each value must go out each time (see the
/// module comment). A clock silent for longer than `clock_timeout` leaves the table, and its presence goes inactive.
fn flush(
    mqtt_client: &rumqttc::Client,
    table: &mut ClockTable,
    spells: &mut std::collections::HashMap<String, u64>,
    vendors: &apkaudio_maclookup::MacVendors,
    diagnostics: &Diagnostics,
    clock_timeout: Duration,
) {
    let now = Instant::now();
    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since_epoch| since_epoch.as_secs())
        .unwrap_or(0);

    let mut live = std::collections::HashSet::new();

    for clock in table.clocks.values() {
        if now.saturating_duration_since(clock.last_seen) > clock_timeout {
            continue;
        }
        let identity_segment = sanitize_segment(&format_clock_id(&clock.key.clock_identity));
        let topic_segment = format!(
            "{identity_segment}-{}-d{}",
            clock.key.port_number, clock.domain
        );
        live.insert(topic_segment.clone());
        let prefix = device_prefix(&topic_segment);

        // The first heartbeat of this segment starts the period. The sweep below removes the entry. Thus a clock that
        // goes away and comes back gets a NEW period, and does not keep its old arrival time.
        let online_since = *spells.entry(topic_segment.clone()).or_insert(now_seconds);

        let quality = ClockQuality {
            class: clock.grandmaster_class.unwrap_or(0),
            accuracy: clock.grandmaster_accuracy.unwrap_or(0xFE),
            offset_scaled_log_variance: 0,
        };
        let dash = || "-".to_string();

        let clock_id = format_clock_id(&clock.key.clock_identity);
        let values = [
            clock_id.clone(),
            // This does not block. The vendor is unknown the first time that a manufacturer comes, and has a name
            // from the next heartbeat. This runs on the capture thread, where a blocking HTTP (Hypertext Transfer Protocol) call would drop Syncs.
            vendors.vendor(&clock_id).unwrap_or_else(dash),
            clock.key.port_number.to_string(),
            clock.variant.label().to_string(),
            clock.domain.to_string(),
            if clock.is_grandmaster() {
                "grandmaster"
            } else {
                "clock"
            }
            .to_string(),
            clock
                .grandmaster
                .map(|grandmaster| format_clock_id(&grandmaster))
                .unwrap_or_else(dash),
            clock
                .grandmaster_class
                .map(|class| class.to_string())
                .unwrap_or_else(dash),
            clock
                .grandmaster_class
                .map(|_| quality.class_meaning().to_string())
                .unwrap_or_else(dash),
            clock
                .grandmaster_accuracy
                .map(|_| quality.accuracy_meaning().to_string())
                .unwrap_or_else(dash),
            clock
                .time_source
                .map(|time_source| time_source_meaning(time_source).to_string())
                .unwrap_or_else(dash),
            clock
                .steps_removed
                .map(|steps| steps.to_string())
                .unwrap_or_else(dash),
            clock
                .priority1
                .map(|priority| priority.to_string())
                .unwrap_or_else(dash),
            clock
                .priority2
                .map(|priority| priority.to_string())
                .unwrap_or_else(dash),
            clock
                .sync_interval
                .map(|interval| format!("{interval:.4}"))
                .unwrap_or_else(dash),
            clock.two_step.to_string(),
            clock.subdomain.clone().unwrap_or_else(dash),
            clock.message_summary(),
            diagnostics
                .verdict_on(&clock.key, clock.grandmaster, Some(&clock.interface))
                .label()
                .to_string(),
            "identified".to_string(),
            presence::ONLINE_NOW.to_string(),
            online_since.to_string(),
        ];

        // The same clock as presence (PLAN-3318.01), active since the agent first heard it.
        //
        // THE IDENTITY IS THE CLOCK IDENTITY with the port and the domain: the same `topic_segment` that is the key of
        // the Device tree. The clock identity alone is not sufficient. A boundary clock has several ports, and two
        // domains on one grandmaster are two different time references that a controller must tell apart. One record
        // for them would put one row where the bench has three.
        //
        // The class is "Clock", because `element.rs::KEYWORDS` maps that word to a source. A grandmaster is a source,
        // and an ordinary clock that listens for Sync is not. That difference is the question of direction, and it
        // belongs to the bridge. This code states only what the device IS.
        let sighting = clock_sighting(
            &topic_segment,
            &clock_id,
            &vendors.vendor(&clock_id).unwrap_or_else(dash),
            clock.is_grandmaster(),
            &format!(
                "domain {}, port {}, {} steps removed",
                clock.domain,
                clock.key.port_number,
                clock
                    .steps_removed
                    .map(|steps| steps.to_string())
                    .unwrap_or_else(dash)
            ),
            clock_extra(&clock_id, clock),
        );
        // At each heartbeat (heartbeat_s), for each live clock: the new sighting keeps the engine's `…/verified`
        // proof fresh.
        apk_plugin_runner::presence::seen(&sighting, Some(&prefix));

        // EACH attribute, at EACH heartbeat. There is no dedupe here, and there must not be one. To skip a value that
        // did not change costs nothing only while the broker holds the last copy. Without retain, a skipped write is
        // a value that no later subscriber sees. A clock whose attributes stay the same for hours (the normal case)
        // would go out one time, and then go from the bus while it is still on the wire.
        for (key, value) in CLOCK_KEYS.iter().zip(values) {
            say(mqtt_client, format!("{prefix}/{key}"), value.into_bytes());
        }
    }

    // Clocks that stopped. There are no topics to clear: an unkept message removes itself when nobody sends it
    // again. Thus the 22 empty retained payloads that this code sent before for each departed clock have nothing to
    // remove. The presence document still needs a word: it is retained, and it belongs to the runner, not to this
    // policy.
    let stale: Vec<String> = spells
        .keys()
        .filter(|segment| !live.contains(*segment))
        .cloned()
        .collect();

    for segment in stale {
        println!("   ⌛ [PTP] {segment} stopped announcing — dropped");
        // `topic_segment` IS the serial, so the id comes from the stale segment.
        apk_plugin_runner::presence::gone(&format!("ptp:{segment}"));
        apk_plugin_runner::presence::unlink(&device_prefix(&segment));
        spells.remove(&segment);
    }

    table
        .clocks
        .retain(|_, clock| now.saturating_duration_since(clock.last_seen) <= clock_timeout);
}

/// Changes the running totals of the diagnostics into counter increments.
///
/// Why: `Sampler` only counts up and cannot decrease a counter. That is correct: a fault that happened stays. But
/// `retain_ports` removes the part of a departed clock from the totals. Thus the subtraction can be negative, and a
/// saturating subtraction is the only correct reading. In the flush where a clock left, it publishes no increase,
/// not a negative rate and not a very large wrapped value.
fn count_faults(counters: &mut Sampler, reported: &mut Totals, now: Totals) {
    counters.add("syncLost", now.sync_lost.saturating_sub(reported.sync_lost));
    counters.add(
        "syncReordered",
        now.sync_reordered.saturating_sub(reported.sync_reordered),
    );
    counters.add(
        "reelections",
        now.reelections.saturating_sub(reported.reelections),
    );
    counters.add(
        "grandmasterClassChanges",
        now.class_changes.saturating_sub(reported.class_changes),
    );
    *reported = now;
}

/// Publishes what came, for each transport, and the `udp_blocked` conclusion.
///
/// Why: the counts go out as `AgentCounters` on `System/Counters/apkaudio-ptp`. `startedAt` and `intervalMs` go with
/// them. Thus a consumer can subtract two samples to get a rate, and can tell a restart from a lost message. A count
/// must not be retained: a retained sample keeps its answer after the process that measured it stopped.
///
/// `udp_blocked` is the conclusion, not the raw split. Raw AF_PACKET capture is below netfilter, and UDP is not.
/// Thus "Layer 2 traffic, UDP zero" is a host firewall, not an empty network. Four consumers read the conclusion and do
/// not make it again (`launch.py`, `read-discovered-clocks.js`, the orchestrator's agent map and
/// `interfaces_reporter.py`).
///
/// IT WAS RETAINED BEFORE, so that it stayed readable while this agent was down. It is not retained now. Under the
/// unkept policy at the top of this file, a firewall conclusion from a dead agent is the stale answer that the policy
/// refuses. The agent states it again at each heartbeat. Thus the four consumers see it within one heartbeat after
/// they subscribe, and see nothing after the agent stops. That is the correct reading of "the firewall state of this
/// host is not known now".
fn report_reception(mqtt_client: &rumqttc::Client, counters: &Sampler, udp_open: bool) {
    match counters.publication(unix_milliseconds_now()) {
        // The contract's own retain flag is ignored here, as everywhere in this agent: `say` is the only way out.
        Ok((topic, payload, _retain)) => say(mqtt_client, topic, payload),
        // A bad sample is a defect in this agent, not a reason to stop the capture loop. Tell it one time for each
        // flush, and keep listening.
        Err(error) => apk_plugin_runner::elog!(warn, "⚠️  [PTP] counters not published: {error}"),
    }

    let udp = counters.get("udpSeen");
    let layer_2 = counters.get("l2Seen");
    let blocked = udp_open && udp == 0 && layer_2 > 0;
    match apkaudio_contracts::agent_state::agent_topic(crate::self_test::MODULE, "udp_blocked") {
        Ok(topic) => say(mqtt_client, topic, blocked.to_string().into_bytes()),
        Err(error) => {
            apk_plugin_runner::elog!(warn, "⚠️  [PTP] udp_blocked not published: {error}")
        }
    }
}

/// Gives the wall-clock time now, in Unix milliseconds.
///
/// Why: the `AgentCounters` time stamps are the x-axis of each rate. Thus they must be wall clock, not the `Instant`
/// of the flush cadence.
fn unix_milliseconds_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since_epoch| since_epoch.as_millis() as i64)
        .unwrap_or(0)
}

// The report of whether this agent can see the network: `AgentReport` through the runner's `report` /
// `publications_of`. The topics and the words come from `agent_state`. The retain flag does NOT: without retain, one
// publish at start is heard only by those that are subscribed at that instant. Thus the agent keeps the entries and
// states them again at each heartbeat (`restate`).

#[cfg(test)]
mod tests {
    use super::*;

    /// The manifest that the binary compiles in parses, declares the loopback port, and lists the keys of config.ini's
    /// [ptp] that it reads (ROAD-3478). No key is unread: apk-plugin-runner reads `enabled` (module_enabled).
    #[test]
    fn the_compiled_in_manifest_parses_and_reads_every_configuration_key() {
        let manifest = apkaudio_contracts::embedded_manifest!().expect("agent.toml parses");
        assert_eq!(manifest.name, "ptp");
        assert_eq!(manifest.telemetry_port, 8212);
        let configuration = apk_plugin_runner::ini_to_json(include_str!("../config.ini"));
        let keys: Vec<&str> = configuration["ptp"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            manifest.unread_config_keys(keys),
            Some(0),
            "every [ptp] key is read — `enabled` by the runner (module_enabled)"
        );
    }

    /// The unkept policy, enforced and not only documented.
    ///
    /// Each publish in this agent goes through `apk_plugin_runner::unkept`, the one place that sets the QoS and the
    /// retain flag (QoS 0, not retained). Each OTHER agent in this tree publishes retained at QoS 1. Thus a later edit
    /// can easily call the client directly. One such call would put a PTP fact back into the broker's store, where it
    /// keeps its answer after the device is off the network. This module must prevent that failure. Thus the test
    /// checks the source, and does not leave it to a review.
    ///
    /// The test makes the search strings at run time. Written as literals, they would be in this test and match
    /// themselves.
    #[test]
    fn nothing_this_agent_publishes_is_kept() {
        let source = include_str!("agent.rs");
        let call = format!(".{}(", "publish");
        assert_eq!(
            source.matches(&call).count(),
            0,
            "every publish must go through apk_plugin_runner::unkept; found a direct client call"
        );
        assert!(
            source.contains(&format!(
                "unkept::{{publications_of, report, restate, {}}}",
                "say"
            )),
            "say/restate/report are the runner's unkept helpers"
        );

        for kept in [format!("At{}Once", "Least"), format!("Exactly{}", "Once")] {
            assert!(
                !source.contains(&kept),
                "{kept} would queue this agent's messages for absent subscribers"
            );
        }
    }

    /// The clock's presence document is a contract `DeviceRecord`. It round-trips the generated type. In the monorepo,
    /// it carries each required key of `contracts/schemas/DeviceRecord.schema.json` and no undeclared key. The identity
    /// is the clock identity segment, never an IP (Internet Protocol) address.
    #[test]
    fn the_presence_document_is_a_contract_device_record() {
        use apkaudio_contracts::device_record::DeviceRecord;
        let segment = "00_07_F5_FF_FE_00_54_72-1-d0";
        let record = clock_sighting(
            segment,
            "00:07:F5:FF:FE:00:54:72",
            "Bridgeco Co AG",
            true,
            "domain 0, port 1, 0 steps removed",
            DeviceRecordExtraPtp {
                clock_identity: "00:07:F5:FF:FE:00:54:72".into(),
                domain: 0,
                port: Some(1),
                message_types: vec!["Announce".into(), "Sync".into()],
            },
        )
        .record(1_700_000_000_000)
        .expect("a clock sighting is a valid record");
        let document = serde_json::to_value(&record).unwrap();
        let back: DeviceRecord =
            serde_json::from_value(document.clone()).expect("round-trips the schema type");
        assert_eq!(serde_json::to_value(&back).unwrap(), document);
        assert_eq!(document["protocol"], "ptp");
        assert_eq!(
            document["serial"], segment,
            "identity = clock identity + port + domain"
        );

        let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../../contracts/schemas/DeviceRecord.schema.json");
        let Ok(text) = std::fs::read_to_string(&schema) else {
            eprintln!(
                "(standalone: {} absent — typed check only)",
                schema.display()
            );
            return;
        };
        let schema: serde_json::Value = serde_json::from_str(&text).unwrap();
        let fields = document.as_object().unwrap();
        for key in schema["required"].as_array().unwrap() {
            assert!(
                fields.contains_key(key.as_str().unwrap()),
                "missing required {key}"
            );
        }
        let declared = schema["properties"].as_object().unwrap();
        for key in fields.keys() {
            assert!(
                declared.contains_key(key),
                "{key} is not a DeviceRecord property"
            );
        }
    }

    /// ROAD-3437 step 3: the clock's record carries `extra.ptp`: the exact `clock_id` leaf, the domain, the port number
    /// and the SET of message types (no counts, so that the record of a steady clock never changes).
    #[test]
    fn the_clock_extra_is_what_the_engine_reads_instead_of_the_leaves() {
        use crate::message::{Variant, parse};
        use crate::monitor::{ClockTable, Meta};
        let clock = [0x00, 0x07, 0xF5, 0xFF, 0xFE, 0x00, 0x54, 0x72];
        let mut payload = vec![0u8; 34];
        payload[0] = 0xB; // Announce
        payload[1] = 0x02;
        payload[4] = 3; // domain
        payload[20..28].copy_from_slice(&clock);
        payload[28..30].copy_from_slice(&2u16.to_be_bytes()); // port number
        payload.extend_from_slice(&[0u8; 30]);
        let ptp_message = parse(&payload, Variant::V2Ethernet).unwrap();
        let meta = || Meta {
            source: "00:07:F5:00:54:72".into(),
            port: None,
            interface: "eth0".into(),
            at: Instant::now(),
            wall: std::time::SystemTime::now(),
        };
        let mut table = ClockTable::default();
        table.record(&ptp_message, &meta());
        table.record(&ptp_message, &meta());
        let record = table.clocks.values().next().expect("one clock port");
        let clock_id = format_clock_id(&record.key.clock_identity);
        let extra = clock_extra(&clock_id, record);
        assert_eq!(
            extra.clock_identity, clock_id,
            "the exact clock_id leaf string"
        );
        assert_eq!(extra.clock_identity, "00:07:F5:FF:FE:00:54:72");
        assert_eq!(extra.domain, 3);
        assert_eq!(extra.port, Some(2), "the port leaf, as an integer");
        assert_eq!(
            extra.message_types,
            vec!["Announce".to_string()],
            "the set, not the counts"
        );
        let record = clock_sighting("seg", &clock_id, "-", false, "n", extra.clone())
            .record(1)
            .unwrap();
        assert_eq!(
            record.extra.and_then(|record_extra| record_extra.ptp),
            Some(extra)
        );
    }

    /// RP-07: each topic here comes from a contract builder.
    #[test]
    fn device_and_agent_topics_are_the_contracts() {
        assert_eq!(
            device_prefix("x-1-d0"),
            "APK.audio/System/Protocols/ptp/Device/x-1-d0"
        );
        assert_eq!(
            device_prefix("00_07_F5_FF_FE_00_54_72-1-d0"),
            apkaudio_contracts::topics::protocols(
                "ptp",
                &["Device", "00_07_F5_FF_FE_00_54_72-1-d0"]
            )
            .unwrap()
        );
        assert_eq!(
            apkaudio_contracts::agent_state::agent_topic("ptp", "udp_blocked").unwrap(),
            "APK.audio/System/Protocols/ptp/Agent/udp_blocked"
        );
    }

    #[test]
    fn topic_segments_keep_clock_identities_readable() {
        // Clock identities use colons on the wire; topics use "_".
        assert_eq!(
            sanitize_segment("00:0A:92:FF:FE:01:56:A3"),
            "00_0A_92_FF_FE_01_56_A3"
        );
        assert_eq!(sanitize_segment("a/b+c#d"), "a_b_c_d");
    }

    /// One device can run several ports and domains. The topic segment must keep them apart, or they write over each
    /// other.
    #[test]
    fn segment_distinguishes_port_and_domain() {
        let id = sanitize_segment("00:0A:92:FF:FE:01:56:A3");
        let port_1_domain_0 = format!("{id}-{}-d{}", 1, 0);
        let port_1_domain_127 = format!("{id}-{}-d{}", 1, 127);
        let port_2_domain_0 = format!("{id}-{}-d{}", 2, 0);
        assert_ne!(
            port_1_domain_0, port_1_domain_127,
            "domains must not collide"
        );
        assert_ne!(port_1_domain_0, port_2_domain_0, "ports must not collide");
    }

    /// The panel and the readers expect 22 keys.
    #[test]
    fn key_count_is_stable() {
        assert_eq!(CLOCK_KEYS.len(), 22);
    }

    /// A departing clock makes a total smaller, but a total must only increase. The subtraction must stop at zero, and
    /// must not wrap to eighteen quintillion.
    #[test]
    fn a_total_that_fell_publishes_no_growth() {
        let mut counters = Sampler::new("apkaudio-ptp", 0, 1000).unwrap();
        counters.declare("syncLost");
        counters.declare("syncReordered");
        counters.declare("reelections");
        counters.declare("grandmasterClassChanges");
        let mut reported = Totals::default();

        count_faults(
            &mut counters,
            &mut reported,
            Totals {
                sync_lost: 9,
                ..Totals::default()
            },
        );
        assert_eq!(counters.get("syncLost"), 9);

        // The clock with those nine went away.
        count_faults(&mut counters, &mut reported, Totals::default());
        assert_eq!(
            counters.get("syncLost"),
            9,
            "the count holds, it does not wrap"
        );

        // The next fault after that is still counted.
        count_faults(
            &mut counters,
            &mut reported,
            Totals {
                sync_lost: 2,
                ..Totals::default()
            },
        );
        assert_eq!(counters.get("syncLost"), 11);
    }
}
