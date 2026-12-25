# APK:plugin:PTP

**Documentation:** [Manual](Documentation/%F0%9F%A7%A9Manual%20and%20Artifacts/MANUAL.md) · [Contracts](Documentation/%F0%9F%A4%9DStandards%20and%20Protocols/CONTRACTS.md) · [Character](Documentation/%F0%9F%8F%9BPhilosophy/CHARACTER.md) · [Development ideas](Documentation/%F0%9F%92%A1Notes%20and%20Ideas/DEVELOPMENT-IDEAS.md)

The PTP v1 + v2 + gPTP listener in one container, and `ptp-monitor`, the hand tool beside it.

**Wiki:** [Documentation/README.md](Documentation/README.md): the principles, the architecture and the delivery, each
checked against the code.

| | |
|---|---|
| **Recipe** | `Docker/docker-compose.yml`. There is no Dockerfile: the container runs a binary from the shared plugin image that `PODS/POD.THICK/DISCOVERY.Engine/Docker/Dockerfile` builds, and extends `plugin-host` in `DISCOVERY.Engine/Docker/plugin-base.yml` |
| **Source** | `SRC/` (this repository, https://github.com/LikeDotAudio/APK.plugin.clock.PTP.git): crate `apkaudio-ptp`, a member of the `DISCOVERY.Engine/SRC` workspace. Binaries: `apk-ptp` (the agent, `apk_plugin_runner::main!(token = "ptp", run = [run_listen_agent])`) and `ptp-monitor` (the hand tool) |
| **Container** | `Plugin-PTP`, command `apk-ptp` |
| **Profile** | `l2` |
| **Network** | host |
| **Capability** | `NET_RAW` (gPTP over raw Ethernet, AF_PACKET, EtherType 0x88F7) and `NET_BIND_SERVICE` (UDP 319/320): `cap_add` in compose and the file capabilities in the Dockerfile. Without the second, the agent reports `partial`: it still hears gPTP, but not the UDP clocks |
| **Talks to** | Only the broker. It listens to PTP and sends no PTP |
| **Bus token** | `ptp` |
| **Publishing** | **Nothing is kept.** Each topic goes out at QoS 0 with retain clear. The agent states the full picture again each 30 s |

It was a thread in `workers/discovery.rs`. PLAN-3316.01 moved it into its own container.

The Ward-Beck Audio Tap also uses this crate, as the submodule `PTP/`. The Tap takes the sniffer without the `agent`
feature (`default-features = false`): the parser, the capture, the diagnostics and the report, with no broker client.
That build also compiles on Windows and macOS (interface list from `if-addrs`; raw capture is Linux only).

## What it does

- It listens on UDP 319/320 and on raw Ethernet at the same time (`src/net.rs`).
- It decodes PTPv1 (`src/version_1.rs`), and PTPv2 and gPTP (`src/message.rs`, the shared `apkaudio_ravenna::ptp` reader).
- It pairs the messages into their exchanges: Sync ↔ Follow_Up, Delay_Req ↔ Delay_Resp, the peer-delay exchange
  (`src/flow.rs`).
- It makes three diagnostics: the offset from the master, the arrival jitter and the BMCA election
  (`src/diagnostics/`).
- It keeps a clock table (`src/clocks.rs`). The agent sends the table to the bus 10 s after start (`first_flush_s`),
  then each 30 s (`heartbeat_s`, `src/agent.rs`). The agent removes a clock that it did not hear for 30 s
  (`clock_timeout_s`), and the presence of that clock goes inactive.

```
APK.audio/System/Protocols/ptp/Device/{clock_id}-{port}-d{domain}/{key}   ← QoS 0, retain clear
  key ∈ clock_id vendor port variant domain role grandmaster gm_class gm_class_meaning
        gm_accuracy time_source steps_removed priority1 priority2 sync_interval_s
        two_step subdomain messages sync_health status last_online online_since
APK.audio/System/Protocols/ptp/Agent/udp_blocked                          ← QoS 0, retain clear
APK.audio/System/Counters/apkaudio-ptp                                    ← AgentCounters, QoS 0
```

- `sync_health` is a verdict word (`stable`, `jittery`, `lossy`, `holdover`, `unstable`, `contested`, `unknown`), not
  the numbers. The numbers are in `ptp-monitor --json`.
- `vendor` is the OUI in the clock identity, through `LIB.MAC_LOOKUP`.
- The counters are `udpSeen`, `l2Seen`, `syncLost`, `syncReordered`, `reelections` and `grandmasterClassChanges`.
- Elections and conflicts are separate for each NIC. Two PTP networks on one domain, on two NICs, are not contested.

## Nothing that this agent publishes is kept

Each publish goes out at **QoS 0 with the retain flag clear**. That is the one MQTT combination that the broker does
not store on the topic, does not queue for an absent subscriber, and does not write to its persistence file. A PTP
fact is true only while a clock on the wire tells it. A retained copy keeps its answer long after somebody unplugs the
clock. Nothing can correct that answer, because the agent that would correct it is also gone.

The cost is accepted on purpose: **the agent publishes everything again at each 30 s heartbeat, not only the
changes.** A publish of only the delta is correct while the broker holds the last value, and wrong when it does not.
A clock whose attributes stay the same for hours (the normal case) would go out one time, and each subscriber that
connected after that would not see it.

What this means for readers:

| | |
|---|---|
| A new subscriber | Has the full picture within one heartbeat (max. 30 s) |
| A clock that goes away | The agent stops stating it. Nothing is left to clear |
| While the agent is down | The PTP tree is **empty**, `Agent/udp_blocked` included |

`Agent/udp_blocked` was retained before, so that it stayed readable while this agent was down. Now the agent states it
again at each heartbeat. Its readers (`WEB.Frontend-Assets/SRC/launcher/launch.py` and `launch_host_tools.py`,
`OS/Clock/discovered-clocks/read-discovered-clocks.js`,
`NODE.BareMetal/SRC/Core/ORCHESTRATOR.hunter.VISA/src/discovered/`, `Baremetal.Manager/interfaces_report.py`) see it
within one heartbeat, and see nothing after the agent stops. That is the correct reading of "the firewall state of
this host is not known".

Two things stay retained, because neither belongs to this crate: the presence document at `Discovery/ptp/{id}` and
the `config.ini` publication. `apk-plugin-runner` owns both, and shares them with each plugin. Presence tells that a
clock is *gone*, not only that the agent stopped stating it.

The test `agent.rs::nothing_this_agent_publishes_is_kept` enforces this in the source: the agent has no direct
publish call. Each publish is the runner's `unkept::say` / `restate` / `report`.

## `ptp-monitor`

The live view of the same capture, packet by packet (`src/bin/ptp-monitor.rs`). It is a tool that a person watches,
not a state store. It needs the same two capabilities (`sudo`, or
`setcap cap_net_raw,cap_net_bind_service+eip ptp-monitor`).

```sh
ptp-monitor                     # live tail, each message linked to its partner
ptp-monitor --summary           # clock table, refreshed
ptp-monitor --seconds 30        # stop after 30 s and print the summary
ptp-monitor --domain 0          # one domain only
ptp-monitor --json --seconds 6  # one JSON object on stdout (report::snapshot_json), human lines on stderr
```

- `--json` is for the machine reporter (`APK:BareMetal/backend/interfaces_reporter.py`, Interfaces → Clock tab). Use
  it with `--seconds`.
- When no transport opens, `ptp-monitor` exits with code 1. With `--json`, it still prints the JSON first, with the
  reasons in `listening.problems`.
- When the UDP sockets are open but get nothing while Layer 2 traffic comes, the summary tells that a host firewall
  drops UDP 319/320, and gives the `ufw` and `tcpdump` commands to check it.

## Configuration

`SRC/config.ini`, section `[ptp]`:

| Key | Read by | What it sets |
|---|---|---|
| `raise` | the discovery engine | `always-on`: the engine keeps this listener up |
| `enabled` | apk-plugin-runner (`module_enabled`) | The agent runs or does not run |
| `heartbeat_s` | `Settings::from_ini` (`src/agent/settings.rs`) | The time between two flushes: 30 s. Also the `intervalMs` of each `AgentCounters` sample |
| `first_flush_s` | `Settings::from_ini` | The time from the start to the first flush: 10 s (max. `heartbeat_s`) |
| `clock_timeout_s` | `Settings::from_ini` | The time after which the agent removes a silent clock: 30 s |
| `presence_protocols`, `presence_inactive_after_s` | apk-plugin-runner (presence) | `ptp`, and 90 s (3 × the flush) |
| `panels_expire_after_s` | apk-plugin-runner (panels) | 120 s: the runner empties a clock's panel after this time of silence |

- `Settings::from_ini` needs each of its keys, in whole seconds above zero. A missing or wrong key stops the agent,
  and the error names the key.
- There is no `domain` key: the agent publishes each domain that it hears, and `ptp-monitor --domain N` is the only
  filter.
- There is no `topic` key: the runner's default module topic is `APK.audio/System/Protocols/ptp`. The runner
  publishes the retained config at `APK.audio/System/Protocols/ptp/config`.
- The broker is `MQTT_HOST` / `MQTT_PORT` from the runner. The runner also runs the self test (`src/self_test.rs`).
- `SRC/agent.toml` is the manifest, compiled in (ROAD-3478). The runner serves `GET /status` and `GET /telemetry` on
  127.0.0.1:8212: `running` until the first PTP message, `serving` after it.
- `SRC/gui/manifest.json` and `SRC/gui/ptp/ptp.json` are the clock console panel. Each clock has its own panel
  (PLAN-3413.01): `apk-ptp.rs` names `panels = [ptp]`. Thus apk-plugin-runner binds the template to each clock under
  `…/ptp/Device/<clock>` (`device_depth: 1`), and keeps it retained at `APK.audio/System/Gui/Panels/ptp-<clock>`. The
  runner empties it when `last_online` tells offline, or after `panels_expire_after_s` (120 s) of silence. The
  "Online since" field reads `online_since`.

There is no Python binding. The old pyo3 `clock` / `parser` shims had no consumer, and the 2026-10-30 audit removed
them.

## Files

| File | Job |
|---|---|
| `SRC/src/lib.rs` | The crate root: the modules and the features |
| `SRC/src/message.rs` | The path to the PTPv2 / gPTP parser (`apkaudio_ravenna::ptp`) |
| `SRC/src/version_1.rs` | The PTPv1 parser |
| `SRC/src/net.rs` | The sockets: UDP 319/320 with the NIC of each datagram, and raw Ethernet (Linux) |
| `SRC/src/flow.rs` | The pairing of messages into exchanges |
| `SRC/src/monitor.rs` | The capture loop that the agent, `ptp-monitor` and the Tap share |
| `SRC/src/clocks.rs` | The clock table: one record for each port (re-exported by `monitor`) |
| `SRC/src/diagnostics.rs` | The verdict of each port, from the three watches |
| `SRC/src/diagnostics/arrival.rs` | The arrival timing: rate, jitter and loss of each stream |
| `SRC/src/diagnostics/offset.rs` | The apparent offset, the drift and the path delays |
| `SRC/src/diagnostics/election.rs` | The BMCA election of each domain, and holdover |
| `SRC/src/report.rs` | The capture as one JSON object (`ptp-monitor --json`) |
| `SRC/src/agent.rs` | The MQTT agent: the listen loop and the unkept publication (feature `agent`) |
| `SRC/src/agent/settings.rs` | The agent's values from `config.ini` |
| `SRC/src/self_test.rs` | The self test of the crate (feature `agent`) |
| `SRC/src/bin/apk-ptp.rs` | The container entry point (apk-plugin-runner) |
| `SRC/src/bin/ptp-monitor.rs` | The hand tool: the live tail, the summary and `--json` |
| `SRC/tests/fmt.rs` | The `cargo fmt --check` test |
| `SRC/config.ini`, `SRC/agent.toml` | The configuration and the manifest, compiled in |
| `SRC/gui/` | The clock console panel |
| `Docker/docker-compose.yml` | The container recipe |
| `.github/workflows/ci.yml` | The CI (the SDK's `plugin-ci.yml`) |

## Build, run, test

See [TEST.md](TEST.md) for the tests.

```sh
# from PODS/POD.THICK/DISCOVERY.Engine/SRC
cargo test -p apkaudio-ptp                       # 87 unit tests and 1 `cargo fmt --check` test (2026-12-12)
cargo build -p apkaudio-ptp --bin ptp-monitor

COMPOSE_PROFILES=l2 docker compose -f PODS/POD.THICK/PLUGINS/PLUGIN.PTP/Docker/docker-compose.yml up -d --build
```

`apk-ptp` takes no arguments: `--help` starts the agent against the broker.

## Philosophy

- **A clock fact is true only while the clock tells it.** Nothing is kept, the full picture goes out again, and
  presence is the one retained sign that a clock left (`src/agent.rs` header, `unkept::say`,
  `nothing_this_agent_publishes_is_kept`).
- **Unreachable is dead.** A clock silent for 30 s leaves the table, and its presence goes inactive
  (`clock_timeout_s` in `config.ini`, `src/agent.rs`).
- **A verdict, not a flood.** `sync_health` is one word that changes when the health changes. The numbers are in a
  document that you ask for: `ptp-monitor --json` (`CLOCK_KEYS`).
- **Tell a partial result as partial.** A missing transport is `partial` with the reason, not silence and not a crash
  (`src/net.rs`, `AgentReport::partial` in `src/agent.rs`).
- **Send conclusions, not raw splits.** `udp_blocked` is the firewall conclusion (L2 traffic, UDP zero). Thus the
  readers do not make it again (`report_reception`).
- **Never change an identity.** `vendor` is its own key, so that `clock_id` stays the topic segment and the
  grandmaster match (`CLOCK_KEYS`).
- **Least privilege, with names.** Two capabilities, each for a named transport (compose, Dockerfile).

---

*© 2026 — Written & Maintained by Anthony P. Kuzub. MIT Licence.*

<!-- wiki:smoke -->
**Smoke test** — ✅ PASS 2/2 since 2026-10-30 12:51 EDT — [results](Documentation/%F0%9F%A7%A9Manual%20and%20Artifacts/SMOKE.md)
<!-- /wiki:smoke -->
