// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `ptp-monitor`: watch the PTP (Precision Time Protocol) traffic live, as it comes.
//!
//! Why: a person needs to see the packets and the clocks on a NIC (Network Interface Card), without a broker. This is the hand tool beside the
//! agent (README "`ptp-monitor`"). It uses the same capture loop (monitor.rs) as the agent, so that the two see the
//! same stream. The live tail and its summary are one tool, so they stay in one file.
//!
//! The tool shows each PTP message on the NIC with its partner in the exchange. A Sync comes, then its Follow_Up
//! shows linked to it, with the measured gap. A Pdelay_Req comes, then its response (Pdelay_Resp) and its Pdelay_Resp_Follow_Up. The tool
//! decodes all three kinds (PTPv1, PTPv2 and gPTP) from the same stream.
//!
//! ```text
//! sudo ./ptp-monitor                 # live tail of everything
//! sudo ./ptp-monitor --summary       # clock table, refreshed periodically
//! sudo ./ptp-monitor --seconds 30    # stop after 30s and print the summary
//! sudo ./ptp-monitor --domain 0      # only this PTP domain
//! sudo ./ptp-monitor --json --seconds 6   # one JSON (JavaScript Object Notation) object, nothing else
//! ```
//!
//! `--json` gives the same capture as data. It prints [`apkaudio_ptp::report::snapshot_json`] on stdout and each line
//! for a person on stderr. Thus the machine reporter can send it directly into the Interfaces → Clock tab. Use it with
//! `--seconds`: without an end time, it prints nothing until it is interrupted.
//!
//! It needs the privileged ports (319/320) and raw capture:
//! `sudo setcap cap_net_raw,cap_net_bind_service+eip ptp-monitor`

use apkaudio_ptp::diagnostics::Diagnostics;
use apkaudio_ptp::flow::FlowTracker;
use apkaudio_ptp::message::{MessageType, Variant, format_clock_id};
use apkaudio_ptp::monitor::{ClockTable, Observation, Transports};
use apkaudio_ptp::report::{Counters, snapshot_json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Reads the arguments, opens the transports, runs the capture until Ctrl-C or `--seconds`, then prints the summary
/// or the JSON. Why: the entry point of the tool. Exit code 1 when no transport opens.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let json_only = arguments.iter().any(|argument| argument == "--json");
    // --json includes --summary: the tail of each packet has no place in a document.
    let summary_only = json_only || arguments.iter().any(|argument| argument == "--summary");
    let seconds = argument_value(&arguments, "--seconds").and_then(|text| text.parse::<u64>().ok());
    let domain_filter =
        argument_value(&arguments, "--domain").and_then(|text| text.parse::<u8>().ok());

    // Under --json, stdout carries only the document. Thus each line for a person goes to stderr. A caller that
    // redirects stdout still sees the warnings. A caller that parses it never has to remove a banner.
    /// Prints a line for a person: on stderr under --json, else on stdout.
    macro_rules! say {
        ($($arg:tt)*) => {
            if json_only { eprintln!($($arg)*) } else { println!($($arg)*) }
        };
    }

    say!("╔═══════════════════════════════════════════════════════════════╗");
    say!("║  PTP monitor — PTPv1 + PTPv2 + gPTP on one NIC                ║");
    say!("╚═══════════════════════════════════════════════════════════════╝");

    let transports = Transports::open();
    for problem in &transports.problems {
        say!("⚠️  {problem}");
    }
    if !transports.any_open() {
        eprintln!("\n🛑 no PTP transport could be opened — nothing to listen to.");
        // Still write the document. "Could not listen" and "listened and heard nothing" are opposite diagnoses. Only
        // `listening.problems` keeps that difference. A caller that gets no JSON must guess which one it was. The exit
        // code still tells the failure.
        if json_only {
            println!(
                "{}",
                snapshot_json(
                    &ClockTable::default(),
                    &Diagnostics::default(),
                    &transports,
                    &Counters::default(),
                    0.0,
                )
            );
        }
        std::process::exit(1);
    }

    let interface_names: Vec<&str> = transports
        .interfaces
        .iter()
        .map(|(interface_name, _, _, _)| interface_name.as_str())
        .collect();
    say!(
        "\n👂 listening: {} UDP port(s), L2 {} — interfaces {interface_names:?}",
        transports.udp.len(),
        if transports.layer_2.is_some() {
            "yes"
        } else {
            "NO"
        }
    );
    if let Some(domain) = domain_filter {
        say!("   filtered to domain {domain}");
    }
    say!("");

    let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
    unsafe { install_sigint(|| stop.store(true, Ordering::SeqCst)) };

    let started = Instant::now();
    let deadline = seconds.map(|limit| started + Duration::from_secs(limit));

    let mut tracker = FlowTracker::default();
    let mut table = ClockTable::default();
    let mut diagnostics = Diagnostics::default();
    let mut total = 0u64;
    let mut undecodable = 0u64;
    // Split by transport. "The UDP sockets opened, but received nothing while Layer 2 works" is not an empty network.
    // It is the sign of a host firewall, because raw AF_PACKET capture is BELOW netfilter and UDP (User Datagram Protocol) is not. Found on
    // this bench: the uncomplicated firewall (`ufw`) with a default INPUT DROP removed each PTPv1/PTPv2 packet, and nothing told it, while gPTP came.
    let mut udp_seen = 0u64;
    let mut layer_2_seen = 0u64;
    let mut last_summary = Instant::now();

    apkaudio_ptp::monitor::run(
        &transports,
        &mut tracker,
        |observation| {
            total += 1;
            match &observation {
                Observation::V2(_, _, meta) | Observation::V1(_, meta) => {
                    if meta.port.is_some() {
                        udp_seen += 1
                    } else {
                        layer_2_seen += 1
                    }
                }
                Observation::Undecodable { .. } => {}
            }
            match observation {
                Observation::V2(message, correlation, meta) => {
                    if domain_filter.is_some_and(|domain| domain != message.domain) {
                        return;
                    }
                    table.record(&message, &meta);
                    diagnostics.observe(&message, &meta);
                    if summary_only {
                        return;
                    }

                    let elapsed = meta.at.saturating_duration_since(started);
                    let transport = match message.variant {
                        Variant::Gptp => "gPTP",
                        Variant::V2Ethernet => "v2/L2",
                        Variant::V2Udp => "v2/UDP",
                        Variant::V1 => "v1",
                    };
                    let port = meta
                        .port
                        .map(|port_number| port_number.to_string())
                        .unwrap_or_else(|| "L2".into());

                    let mut line = format!(
                        "{:>8.3}s {:6} {:>4} {:<21} seq {:5} dom {:3} from {}",
                        elapsed.as_secs_f64(),
                        transport,
                        port,
                        message.message_type.label(),
                        message.sequence_id,
                        message.domain,
                        message.source_id()
                    );

                    // The detail that makes each message type useful to read.
                    match message.message_type {
                        MessageType::Sync => {
                            line.push_str(if message.is_two_step() {
                                "  [twoStep — Follow_Up expected]"
                            } else {
                                "  [oneStep — no Follow_Up will come]"
                            });
                        }
                        MessageType::Announce => {
                            if let Some(announce) = &message.announce {
                                line.push_str(&format!(
                                    "\n           ↳ GM {} prio {}/{} class {} ({}) acc {} src {} steps {}",
                                    format_clock_id(&announce.grandmaster_identity),
                                    announce.grandmaster_priority1,
                                    announce.grandmaster_priority2,
                                    announce.grandmaster_quality.class,
                                    announce.grandmaster_quality.class_meaning(),
                                    announce.grandmaster_quality.accuracy_meaning(),
                                    announce.time_source_meaning(),
                                    announce.steps_removed,
                                ));
                            }
                        }
                        _ => {
                            if let Some(timestamp) = message.timestamp {
                                if !timestamp.is_zero() {
                                    line.push_str(&format!("  t={timestamp}"));
                                }
                            }
                        }
                    }
                    if message.correction_ns.abs() > 0.001 {
                        line.push_str(&format!("  corr {:.3}ns", message.correction_ns));
                    }
                    println!("{line}");

                    // The purpose of the tool: show what this message answered.
                    if let Some(correlation_found) = correlation {
                        println!(
                            "           ↳ completes {} seq {} — observed {:.3}ms after it",
                            correlation_found.responds_to.label(),
                            correlation_found.sequence_id,
                            correlation_found.observed_gap.as_secs_f64() * 1000.0
                        );
                    }
                }
                Observation::V1(version_1_message, meta) => {
                    // v1 has no domain number, only a subdomain name. The map lets one --domain filter cover both.
                    if domain_filter.is_some_and(|domain| {
                        domain
                            != apkaudio_ptp::version_1::subdomain_as_domain(
                                &version_1_message.subdomain,
                            )
                    }) {
                        return;
                    }
                    // Record it, do not only count it. If the tool counts v1 and then drops it, the busiest sender on a
                    // bench is not visible in a summary that tells that all is healthy. The MQTT (Message Queuing Telemetry Transport) agent had the same
                    // defect, and it was already corrected there.
                    table.record_v1(&version_1_message, &meta);
                    if summary_only {
                        return;
                    }
                    println!(
                        "{:>8.3}s {:6} {:>4} {:<21} seq {:5} sub {:8} from {}",
                        meta.at.saturating_duration_since(started).as_secs_f64(),
                        "v1",
                        meta.port
                            .map(|port_number| port_number.to_string())
                            .unwrap_or_else(|| "L2".into()),
                        version_1_message.message_type.label(),
                        version_1_message.sequence_id,
                        version_1_message.subdomain,
                        apkaudio_ptp::version_1::format_uuid(&version_1_message.source_uuid),
                    );
                }
                Observation::Undecodable { reason, meta } => {
                    undecodable += 1;
                    if !summary_only {
                        println!("           ⚠️  undecodable from {}: {reason}", meta.source);
                    }
                }
            }

            // Not under --json: there, stdout is the document, and a table in it would not parse.
            if summary_only && !json_only && last_summary.elapsed() > Duration::from_secs(5) {
                last_summary = Instant::now();
                print_summary(
                    &table,
                    &diagnostics,
                    total,
                    undecodable,
                    udp_seen,
                    layer_2_seen,
                    &transports,
                );
            }
        },
        || stop.load(Ordering::SeqCst) || deadline.is_some_and(|limit| Instant::now() > limit),
    );

    // No packet tells that a master went silent during the capture. Thus a sweep gives the last word on the
    // elections, not the last Announce heard.
    diagnostics.settle(Instant::now());

    if json_only {
        let counts = Counters {
            total,
            undecodable,
            udp: udp_seen,
            l2: layer_2_seen,
        };
        println!(
            "{}",
            snapshot_json(
                &table,
                &diagnostics,
                &transports,
                &counts,
                started.elapsed().as_secs_f64()
            )
        );
    } else {
        print_summary(
            &table,
            &diagnostics,
            total,
            undecodable,
            udp_seen,
            layer_2_seen,
            &transports,
        );
    }
}

/// Gives the value after `flag` in the arguments, if any. Why: `--seconds` and `--domain` take a value.
fn argument_value(arguments: &[String], flag: &str) -> Option<String> {
    arguments
        .windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

/// Prints the clock table, the firewall warning, the diagnostics of each clock and the elections.
///
/// Why: `--summary` prints it about each 5 seconds, and the tool prints it at the end of a capture that is not `--json`.
#[allow(clippy::too_many_arguments)]
fn print_summary(
    table: &ClockTable,
    diagnostics: &Diagnostics,
    total: u64,
    undecodable: u64,
    udp_seen: u64,
    layer_2_seen: u64,
    transports: &Transports,
) {
    println!("\n═══════════════════════ CLOCKS SEEN ═══════════════════════");
    println!(
        "{total} PTP messages ({undecodable} undecodable) — {udp_seen} UDP, {layer_2_seen} Layer 2\n"
    );

    // The firewall sign. Tell it clearly: each other symptom of it looks the same as "there is no PTP here".
    if udp_seen == 0 && !transports.udp.is_empty() {
        println!("⚠️  UDP sockets are open but received NOTHING.");
        if layer_2_seen > 0 {
            println!("   Layer 2 capture IS working, which narrows it sharply: raw AF_PACKET");
            println!("   sits below netfilter, UDP does not. A host firewall dropping inbound");
            println!("   UDP produces exactly this split.");
        }
        println!("   Check:  sudo ufw status   (or: sudo iptables -S | grep INPUT)");
        println!("   Allow:  sudo ufw allow in on <iface> to any port 319,320 proto udp");
        println!("   Verify the traffic exists with a tap below netfilter:");
        println!("     sudo tcpdump -i <iface> -nn -c 5 'udp port 319 or udp port 320'");
        println!();
    }

    if table.clocks.is_empty() {
        println!("No PTP clocks seen. If you expected some:");
        println!("  • gPTP is Layer 2 — it needs CAP_NET_RAW, check the warnings above");
        println!("  • PTP over UDP needs ports 319/320, which are privileged");
        println!("  • the switch may not be forwarding the multicast to this port");
        return;
    }

    let mut clocks: Vec<_> = table.clocks.values().collect();
    // Grandmasters first, then by identity, so that the important rows come first.
    clocks.sort_by_key(|clock| (clock.steps_removed.unwrap_or(u16::MAX), clock.key.label()));

    for clock in clocks {
        let role = if clock.is_grandmaster() {
            "GRANDMASTER"
        } else {
            "clock"
        };
        println!(
            "┌─ {} {} [{}] domain {}",
            role,
            clock.key.label(),
            clock.variant.label(),
            clock.domain
        );
        if let Some(grandmaster) = clock.grandmaster {
            println!("│  follows GM   {}", format_clock_id(&grandmaster));
        }
        if let Some(class) = clock.grandmaster_class {
            let quality = apkaudio_ptp::message::ClockQuality {
                class,
                accuracy: clock.grandmaster_accuracy.unwrap_or(0xFE),
                offset_scaled_log_variance: 0,
            };
            println!(
                "│  GM quality   class {class} ({}) / accuracy {}",
                quality.class_meaning(),
                quality.accuracy_meaning()
            );
        }
        if let Some(steps) = clock.steps_removed {
            println!("│  stepsRemoved {steps}");
        }
        if let (Some(priority_1), Some(priority_2)) = (clock.priority1, clock.priority2) {
            println!("│  priority     {priority_1} / {priority_2}");
        }
        if let Some(utc) = clock.utc_offset {
            println!("│  UTC offset   {utc}s");
        }
        if let Some(interval) = clock.sync_interval {
            println!(
                "│  Sync every   {:.3}s  ({})",
                interval,
                if clock.two_step {
                    "two-step"
                } else {
                    "one-step"
                }
            );
        }
        if let Some(interval) = clock.announce_interval {
            println!("│  Announce ev. {interval:.3}s");
        }
        let mut counts: Vec<_> = clock.message_counts.iter().collect();
        counts.sort();
        let counts: Vec<String> = counts
            .iter()
            .map(|(message_name, count)| format!("{message_name} ×{count}"))
            .collect();
        println!("│  messages     {}", counts.join(", "));
        println!("│  seen on      {} via {}", clock.interface, clock.source);
        print_clock_diagnostics(diagnostics, clock);
        println!("└─");
    }

    print_elections(diagnostics);
}

/// Prints the three measurements under the clock that they belong to.
///
/// Why lines and not a table: a clock heard for four seconds has only half of the measurements, and a table would
/// show the missing half as zeros.
fn print_clock_diagnostics(diagnostics: &Diagnostics, record: &apkaudio_ptp::monitor::ClockRecord) {
    let verdict = diagnostics.verdict_on(&record.key, record.grandmaster, Some(&record.interface));
    println!(
        "│  sync health  {} — {}",
        verdict.label(),
        verdict.meaning()
    );

    if let Some(sync) = diagnostics.arrival.stream(&record.key, MessageType::Sync) {
        let mut line = format!("│  arrival      Sync ×{}", sync.count);
        if let Some(mean) = sync.mean_interval() {
            line.push_str(&format!("  mean {:.3}ms", mean * 1000.0));
        }
        if let Some(jitter) = sync.jitter() {
            line.push_str(&format!("  jitter {:.3}ms", jitter * 1000.0));
        }
        if sync.variation_samples > 0 {
            line.push_str(&format!(
                "  peak swing {:.3}ms",
                sync.variation_peak * 1000.0
            ));
        }
        if let Some(error) = sync.rate_error() {
            line.push_str(&format!("  rate {:+.2}%", error * 100.0));
        }
        line.push_str(&format!("  lost {}", sync.lost));
        if sync.reordered > 0 {
            line.push_str(&format!("  reordered {}", sync.reordered));
        }
        println!("{line}");
    }

    if let Some(offset) = diagnostics.offset.master(&record.key) {
        // "apparent" is important here. A passive listener never sees the slave's receipt time stamp. Thus this is
        // the host's own clock error plus the path, not the offsetFromMaster that a slave calculates.
        let mut line = format!(
            "│  offset       apparent {:+.3}us over {} sample(s)",
            offset.latest_nanos() as f64 / 1000.0,
            offset.samples
        );
        if let Some(spread) = offset.spread_nanos() {
            line.push_str(&format!("  spread {spread:.0}ns"));
        }
        if let Some(drift) = offset.drift_per_second() {
            line.push_str(&format!("  drift {drift:+.2}ns/s"));
        }
        println!("{line}");
        if !offset.utc_offset_applied {
            println!(
                "│               ↳ no currentUtcOffset heard — the TAI/UTC gap is in that figure"
            );
        }
        if !offset.ptp_timescale {
            println!(
                "│               ↳ ptpTimescale is clear — only the spread and the drift mean anything"
            );
        }
    }

    if let Some(delay) = diagnostics.offset.delay(&record.key) {
        let mut parts = Vec::new();
        if let Some(mean) = delay.mean_correction() {
            parts.push(format!(
                "correction mean {mean:.0}ns peak {:.0}ns",
                delay.correction_peak
            ));
        }
        if let Some(mean) = delay.mean_turnaround() {
            parts.push(format!("peer turnaround mean {mean:.0}ns"));
        }
        if !parts.is_empty() {
            println!("│  path         {}", parts.join("  "));
        }
    }
}

/// Prints the elections, with the diagnosis when an election did not end.
/// Why: two live grandmasters in one domain is the most important finding of the summary.
fn print_elections(diagnostics: &Diagnostics) {
    let mut domains: Vec<_> = diagnostics.election.domains.values().collect();
    domains.sort_by_key(|election| (election.domain, election.variant.label()));
    if domains.is_empty() {
        return;
    }
    let now = Instant::now();

    println!("\n════════════════════ GRANDMASTER ELECTIONS ════════════════════");
    for election in domains {
        let held = election.held_for(now).as_secs_f64();
        match election.winner() {
            Some(claim) => println!(
                "domain {} ({}) — elected {} for {held:.1}s, {} change(s)",
                election.domain,
                election.variant.label(),
                format_clock_id(&claim.identity),
                election.changes
            ),
            None => println!(
                "domain {} ({}) — NO master is announcing, {} change(s)",
                election.domain,
                election.variant.label(),
                election.changes
            ),
        }

        for claim in election.claims.values() {
            if claim.has_fallen_out_of_lock() {
                println!(
                    "   ⚠️  {} was class {} and is now {} — free-running, its time is no longer traceable",
                    format_clock_id(&claim.identity),
                    claim.best_class,
                    claim.quality.class
                );
            }
        }

        if election.unresolved() {
            println!(
                "   ⚠️  {} masters are live in this domain:",
                election.claims.len()
            );
            let mut identities: Vec<String> = election.claims.keys().map(format_clock_id).collect();
            identities.sort();
            for identity in identities {
                println!("        {identity}");
            }
            println!("   Devices following different grandmasters are not on the same time.");
        }

        for change in election.history.iter().rev().take(5) {
            println!(
                "   ↳ {:.1}s ago: {} → {} ({})",
                now.saturating_duration_since(change.at).as_secs_f64(),
                change
                    .from
                    .map(|grandmaster| format_clock_id(&grandmaster))
                    .unwrap_or_else(|| "—".into()),
                change
                    .to
                    .map(|grandmaster| format_clock_id(&grandmaster))
                    .unwrap_or_else(|| "none".into()),
                change.reason.label(),
            );
        }
    }
}

/// Installs a small SIGINT (interrupt signal) handler, so that Ctrl-C prints the summary and does not lose it.
/// Why: a capture without `--seconds` ends with Ctrl-C.
unsafe fn install_sigint<Handler: Fn() + Send + Sync + 'static>(handler: Handler) {
    use std::sync::OnceLock;
    /// The handler that the signal calls. It is set one time.
    static HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    /// The C signal handler: it calls `HANDLER`.
    extern "C" fn trampoline(_signal_number: i32) {
        if let Some(installed) = HANDLER.get() {
            installed();
        }
    }
    let _ = HANDLER.set(Box::new(handler));
    unsafe { libc::signal(libc::SIGINT, trampoline as *const () as libc::sighandler_t) };
}
