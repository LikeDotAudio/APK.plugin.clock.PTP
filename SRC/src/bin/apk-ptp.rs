// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `apk-ptp`: the PTP (Precision Time Protocol) v1 + v2 + gPTP listener as its own container (PLAN-3316.01).
//!
//! Why: the agent must run alone, with only the capabilities that it needs. This is the other binary in the plugin
//! image with file capabilities: NET_RAW for gPTP over raw Ethernet, and NET_BIND_SERVICE for UDP (User Datagram Protocol) 319/320.
//! `ptp-monitor` beside it is the hand tool.
//!
//! `panels = [ptp]`: each clock has its own panel, retained at `APK.audio/System/Gui/Panels/ptp-<clock>`
//! (`device_depth: 1`).
//!
//! `manifest = "agent.toml"` (ROAD-3478): the manifest is compiled in. The runner serves `GET /status` and
//! `GET /telemetry` on 127.0.0.1:8212: `running` until the first PTP message, `serving` after it.

apk_plugin_runner::main!(
    token = "ptp",
    lib = apkaudio_ptp,
    run = [run_listen_agent],
    panels = [ptp],
    manifest = "agent.toml"
);
