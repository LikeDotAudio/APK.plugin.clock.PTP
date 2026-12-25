# PLUGIN.PTP contracts

← [Standards and Protocols](INDEX.md) · [Wiki home](../README.md) · [Repo README](../../README.md)

Every contract that this code keeps. The paths are under `SRC/`.

## MQTT topics

| Topic | Direction | Retained | Payload | Kept by |
|---|---|---|---|---|
| `APK.audio/System/Protocols/ptp/Device/{clock_id}-{port}-d{domain}/{key}` | publish | no (QoS 0) | one of 22 `CLOCK_KEYS` | `SRC/src/agent.rs:60` |
| `APK.audio/System/Protocols/ptp/Agent/udp_blocked` | publish | no | `true` or `false` | `SRC/src/agent.rs:548` |
| `APK.audio/System/Counters/apkaudio-ptp` | publish | no | `AgentCounters` (`udpSeen`, `l2Seen`, `syncLost`, `syncReordered`, `reelections`, `grandmasterClassChanges`) | `SRC/src/agent.rs:261`, `:515` |

The presence record carries `extra.ptp` for the engine (`SRC/src/agent.rs:137`).

## Network input

| Variant | Transport | Address | Kept by |
|---|---|---|---|
| PTPv1 and PTPv2 | UDP 319 and 320 | `224.0.1.129`, `224.0.0.107` (peer delay), `224.0.1.130` to `.132` | `SRC/src/net.rs:41-59` |
| PTPv2 | Ethernet `0x88F7` | `01:1B:19:00:00:00` | `SRC/src/net.rs:65` |
| gPTP | Ethernet `0x88F7` | `01:80:C2:00:00:0E` | `SRC/src/net.rs:67` |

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

## Payload details

| Item | Contract | Kept by |
|---|---|---|
| `CLOCK_KEYS` | `clock_id`, `vendor`, `port`, `variant`, `domain`, `role` (`grandmaster`, `clock`), `grandmaster`, `gm_class`, `gm_class_meaning`, `gm_accuracy`, `time_source`, `steps_removed`, `priority1`, `priority2`, `sync_interval_s`, `two_step`, `subdomain`, `messages`, `sync_health`, `status` (`identified`), `last_online`, `online_since`; `-` when unknown | `SRC/src/agent.rs:60`, `:385` |
| `sync_health` | `unknown`, `stable`, `jittery`, `lossy`, `holdover`, `unstable`, `contested` | `SRC/src/diagnostics.rs:67` |
| Verdict limits | fewer than 8 Sync = unknown; loss above 1 % = lossy; swing above 20 % of the interval = jittery; holdover classes 7, 14, 52, 58, 187, 193, 248; a claim expires after 3 announce intervals | `SRC/src/diagnostics.rs:27`, `diagnostics/election.rs:16`, `:53` |
| A silent clock | dropped after `clock_timeout_s`; presence `gone` and the retained links removed | `SRC/src/agent.rs:362`, `:496` |
| `--json` | `capture_seconds`, `listening{udp_ports, l2, interfaces, problems}`, `counts{total, undecodable, udp, l2, udp_blocked}`, `clocks[]`, `conflicts[]`, `elections[]`; a clock carries `diagnostics{...}` | `SRC/src/report.rs:238-366`, `:85` |
| Interfaces | `lo`, `br-*` and `docker*` are not used | `SRC/src/net.rs:111` |

`--json` also gives the summary mode; `Ctrl-C` ends the capture (`SRC/src/bin/ptp-monitor.rs:40`, `:104`). The message parser is `apkaudio_ravenna::ptp`, taken from the RAVENNA repository at tag `ravenna-v2.5.0` (`SRC/src/message.rs:10`, `SRC/Cargo.toml:16`). `apkaudio_maclookup` (tag `maclookup-v2.5.0`) names the vendor.

## Panel manifest

`gui/manifest.json`: family `ptp`, tab `6_PTP`, tree `7_Device_Consoles`, part `protocol/ptp`.

## Container and build

| Item | Contract | Kept by |
|---|---|---|
| Compose | project `apk-audio`, service `ptp`, container `Plugin-PTP`, profile `l2`, extends `plugin-host` | `Docker/docker-compose.yml` |
| Labels | `audio.apk.raise`, `audio.apk.serves`, `audio.apk.purpose` (with `.what`, `.why`), `audio.apk.endpoint.1`, `.2` | `Docker/docker-compose.yml` |
| From `plugin-host` | host network, all capabilities dropped, read-only root, `/tmp` tmpfs, volumes `apk-audio-logs` on `/logs` and `apk-audio-mac-lookup-cache` on `/var/lib/apkaudio/mac`, healthcheck `apk-plugin-health` | `DISCOVERY.Engine/Docker/plugin-base.yml` |
| Environment from `plugin-host` | `MQTT_HOST` (from `APK_BAREMETAL_MQTT_HOST`, default `127.0.0.1`), `MQTT_PORT` (from `APK_BAREMETAL_MQTT_PORT`, default `1883`), `APK_MQTT_USERNAME`, `APK_MQTT_PASSWORD`, `APK_NODE`, `APK_IMAGE_REV` | `DISCOVERY.Engine/Docker/plugin-base.yml` |
| CI | reusable workflow `APK.plugin.SDK/.github/workflows/plugin-ci.yml@sdk-v2.5` | `.github/workflows/ci.yml` |

`cap_add`: `NET_RAW`, `NET_BIND_SERVICE`; command `apk-ptp`.

## Self-test checks

Names in the report, kept by `SRC/src/self_test.rs`: `landing_spots_build`, `config_section_still_names_this_module`, `clock_id_renders`, `clock_id_maps_back_to_its_mac`, `the_parser_refuses_a_runt`. The exported entry is `self_test_json(depth_word)`.

## Log lines and problem records (shared runner)

| Topic | Retained | Content | Kept by (engine tree) |
|---|---|---|---|
| `APK.audio/System/Log/ptp/{level}` | no | contract `LogLine` | `DISCOVERY.Engine/SRC/RUNNER/src/report.rs:5`, `:273` |
| `APK.audio/System/Problems/ptp/{key}` | yes, cleared when the fault ends | contract `ProblemRecord` | `DISCOVERY.Engine/SRC/RUNNER/src/report.rs:177`, `:185` |

## Names in the source that are not contracts

The source holds these names. Each one is not a contract, for the reason given.

| Name | File and line | Why |
|---|---|---|
| `APK.audio/System/Protocols/ptp/Device/x-1-d0` | `SRC/src/agent.rs:756` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/ptp/Device/{clock_id}-{port}-d{domain}` |

## Audit coverage

Line-by-line contract audit. Blank lines, punctuation-only lines, comment lines, Rust `use` lines and `#[cfg(test)]` modules were filtered out before reading; their contents are not audited.

Read: `Docker/docker-compose.yml`, `.github/workflows/ci.yml`, `SRC/Cargo.toml`, `agent.toml`, `config.ini`, `gui/manifest.json`, `src/agent.rs`, `agent/settings.rs`, `bin/apk-ptp.rs`, `bin/ptp-monitor.rs`, `clocks.rs`, `diagnostics.rs`, `diagnostics/arrival.rs`, `election.rs`, `offset.rs`, `flow.rs`, `lib.rs`, `message.rs`, `monitor.rs`, `net.rs`, `report.rs`, `self_test.rs`, `version_1.rs`, `tests/fmt.rs`.

Not read: `SRC/gui/ptp/ptp.json` (panel template), `TEST.md`, any other test file, `README.md` and other `Documentation/` pages, lock files, pictures, binary and MIB fixtures, `.gitignore`.

The runner line references under `DISCOVERY.Engine/SRC/RUNNER/` belong to another repository. Only those lines and their neighbours were checked, not that whole source.

*Part of APK.audio. MIT Licence.*
