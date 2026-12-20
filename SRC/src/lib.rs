// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `apkaudio-ptp`: PTP (Precision Time Protocol, IEEE (Institute of Electrical and Electronics Engineers) 1588) discovery and live traffic monitoring.
//!
//! Why: an audio network drops audio when its clocks disagree, and three clock protocols can share one NIC (Network Interface Card) without
//! anyone seeing it. This crate watches PTPv1 (1588-2002), PTPv2 (1588-2008) and gPTP (802.1AS), decodes their
//! messages, and pairs them into the exchanges that they make (Sync ↔ Follow_Up, Delay_Req ↔ Delay_Resp, the peer
//! delay of three messages). It moved from a thread in `workers/discovery.rs` into its own container (PLAN-3316.01).
//! The Ward-Beck Audio Tap embeds the sniffer without the `agent` feature (submodule PTP/, apps/aoip/src/ptp_apk.rs).
//!
//! The modules:
//! * [`message`]: PTPv2 / gPTP parsing (the shared `apkaudio_ravenna::ptp`).
//! * [`version_1`]: PTPv1, which uses the same wire but a different header.
//! * [`net`]: the capture on UDP (User Datagram Protocol, ports 319/320) and raw Ethernet (0x88F7).
//! * [`flow`]: the pairing of messages into exchanges.
//! * [`diagnostics`]: the offset from the master, the arrival jitter and the BMCA (Best Master Clock Algorithm) election. These are the three
//!   readings that tell a network that carries audio from a network that drops it.
//! * [`monitor`]: the shared capture loop. `clocks` (re-exported by [`monitor`]): the clock table.
//! * [`report`]: a finished capture as one JSON (JavaScript Object Notation) object, for the Interfaces → Clock tab of the machine reporter.
//! * `agent` (feature `agent`): the MQTT (Message Queuing Telemetry Transport) agent, [`run_listen_agent`]. `agent/settings.rs`: its config.ini (configuration file) values.
//! * `self_test` (feature `agent`): the self test of the crate.
//!
//! The `ptp-monitor` binary is the live view. [`run_listen_agent`] is the MQTT agent. Both use the same stream.
//!
//! There is no Python binding. The old pyo3 shims (`clock`, `parser`, feature `python`) had no consumer, and the
//! 2026-10-30 audit removed them.
mod clocks;
pub mod diagnostics;
pub mod flow;
pub mod message;
pub mod monitor;
pub mod net;
pub mod report;
pub mod version_1;

#[cfg(feature = "agent")]
mod agent;
#[cfg(feature = "agent")]
pub use agent::run_listen_agent;

/// The self test of this crate: what it can prove about itself with nothing connected.
///
/// Why: the bus reaches it through `outgoing/selftest_run`. See `apkaudio_contracts::self_test` for the two inputs
/// and the withdrawal that the first input does. PLAN-459.01.
#[cfg(feature = "agent")]
pub mod self_test;
