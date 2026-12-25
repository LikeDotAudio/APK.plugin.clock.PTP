# PLUGIN.PTP contracts

← [Standards and Protocols](INDEX.md) · [Wiki home](../README.md) · [Repo README](../../README.md)

Every contract that this code keeps. The paths are under `SRC/`.

## MQTT topics

| Topic | Direction | Retained | Payload | Kept by |
|---|---|---|---|---|
| `APK.audio/System/Protocols/ptp/Device/{clock_id}-{port}-d{domain}/{key}` | publish | no (QoS 0) | one of 22 `CLOCK_KEYS` | `SRC/src/agent.rs:60` |
| `APK.audio/System/Protocols/ptp/Agent/udp_blocked` | publish | no | `true` or `false` | `SRC/src/agent.rs:548` |
| `APK.audio/System/Counters/apkaudio-ptp` | publish | no | `AgentCounters` (`udpSeen`, `l2Seen`, `syncLost`, `syncReordered`, `reelections`, `grandmasterClassChanges`) | `SRC/src/agent.rs:515` |

The presence record carries `extra.ptp` for the engine (`SRC/src/agent.rs:137`).

## Network input

| Variant | Transport | Address | Kept by |
|---|---|---|---|
| PTPv1 and PTPv2 | UDP 319 and 320 | `224.0.1.129` | `SRC/src/net.rs:41` |
| PTPv2 | Ethernet `0x88F7` | `01:1B:19:00:00:00` | `SRC/src/net.rs:15` |
| gPTP | Ethernet `0x88F7` | `01:80:C2:00:00:0E` | `SRC/src/net.rs:16` |

Standards: IEEE 1588-2002, IEEE 1588-2008 and IEEE 802.1AS.

## `ptp-monitor` command line

`--summary`, `--seconds N`, `--domain N`, `--json`. Exit code 1 when no transport opens (`src/bin/ptp-monitor.rs`). `--json` output is `report::snapshot_json` (`src/report.rs`).

## Configuration (`config.ini`, `[ptp]`)

`raise` = `always-on`, `enabled`, `heartbeat_s` 30, `first_flush_s` 10, `clock_timeout_s` 30, `presence_protocols` = `ptp`, `presence_inactive_after_s` 90, `panels_expire_after_s` 120. Each time value must be a whole number above zero (`SRC/src/agent/settings.rs:37`).

## Exported library

`apkaudio-ptp` builds without the `agent` feature for the Ward-Beck Audio Tap: `diagnostics`, `flow`, `message`, `monitor`, `net`, `report`, `version_1` (`SRC/src/lib.rs:28`).

## Shared runner contracts

The binary is built on `apk-plugin-runner` (the `APK.plugin.SDK` repository). The runner keeps these contracts for this module. The file paths are those of the monorepo engine tree.

| Contract | Value | Kept by |
|---|---|---|
| Broker | `MQTT_HOST`, `MQTT_PORT`, `APK_MQTT_USERNAME`, `APK_MQTT_PASSWORD` | `DISCOVERY.Engine/SRC/RUNNER/src/lib.rs:338`, `DISCOVERY.Engine/SRC/RUNNER/src/session.rs:27` |
| Config, retained | `APK.audio/System/Protocols/ptp/config` (`config.ini` as JSON), `/status` = `online`, `/host` on a broker that the bench owns | `DISCOVERY.Engine/SRC/RUNNER/src/wire.rs:181` |
| Last will, retained | `APK.audio/System/Protocols/ptp/incoming/state` = `unavailable` | `DISCOVERY.Engine/SRC/RUNNER/src/wire.rs:36` |
| Tick | `APK.audio/System/Protocols/ptp/incoming/telemetry` with `uptime_s`, `pid`, `last_tick_age_s` | `DISCOVERY.Engine/SRC/RUNNER/src/wire.rs:68` |
| API description, retained | `APK.audio/System/Protocols/ptp/incoming/api`; `APK.audio/System/Protocols/ptp/outgoing/api_get` asks for it again | `DISCOVERY.Engine/SRC/RUNNER/src/api.rs:5` |
| Self test | `APK.audio/System/Protocols/ptp/outgoing/selftest` and `/outgoing/selftest_run`; the result comes back in `incoming/` | `DISCOVERY.Engine/SRC/RUNNER/src/wire.rs:337` |
| Config override | `APK_PLUGIN_CONFIG` = a `config.ini` file that replaces the compiled-in one | `DISCOVERY.Engine/SRC/RUNNER/src/group.rs:34` |
| Watchdog and stop | `APK_PLUGIN_STALL_SECS` (default 120), `APK_PLUGIN_DRAIN_SECS` (default 8), `APK_POD` | `DISCOVERY.Engine/SRC/RUNNER/src/lib.rs:370` |
| Command line | no argument runs the agent; `--help` and `--version` print and exit | `DISCOVERY.Engine/SRC/RUNNER/src/lib.rs:365` |
| Disable | `enabled = false`: the process idles and reports "disabled in config" | `DISCOVERY.Engine/SRC/RUNNER/src/lib.rs:434` |
| Loopback telemetry | `GET /status` and `GET /telemetry` on `127.0.0.1:8212`; `APK_TELEMETRY_PORT` moves it, `0` turns it off | `agent.toml` `[telemetry]`, `DISCOVERY.Engine/SRC/RUNNER/src/loopback.rs:53` |
| Presence, retained | `APK.audio/Discovery/…/{deviceId}`: the status of each device | `DISCOVERY.Engine/SRC/RUNNER/src/presence/mod.rs:3` |
| Device panels, retained | `APK.audio/System/Gui/Panels/<key>`, built from `gui/manifest.json` and its template | `DISCOVERY.Engine/SRC/RUNNER/src/panels.rs:92` |

## Addition: agent state

| Contract | Direction | Retained | Detail | Kept at |
|---|---|---|---|---|
| `AgentReport` (module `ptp`) | publish | no (QoS 0, restated) | `listening`, `partial` or `unavailable`, with the text of the transports that opened or failed, and the interface names | `SRC/src/agent.rs:183-228` |

## Names in the source that are not contracts

The source holds these names. Each one is not a contract, for the reason given.

| Name | File and line | Why |
|---|---|---|
| `APK.audio/System/Protocols/ptp/Device/x-1-d0` | `SRC/src/agent.rs:756` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/ptp/Device/{clock_id}-{port}-d{domain}` |

*Part of APK.audio. MIT Licence.*
