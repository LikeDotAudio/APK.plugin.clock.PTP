# Test: APK:plugin:PTP

## Automated test

Run one of these commands:

```sh
# in this repository (its own workspace)
cd SRC && cargo test

# in the APK.audio monorepo, from PODS/POD.THICK/DISCOVERY.Engine/SRC
cargo test -p apkaudio-ptp
```

`cargo clippy --all-targets` in `SRC/` must give no new warning. The Ward-Beck Audio Tap excludes `PTP` from its
workspace. Thus `cargo test -p apkaudio-ptp` from the Tap does not work: use `cd PTP/SRC && cargo test`.

The tests check these items. None of them needs a network, a broker or a privilege.

| File | What it checks |
|---|---|
| `src/version_1.rs` | The PTPv1 parser: `control` (byte 32) names the message, not byte 20. The subdomain padding is removed. The version check is exact. The v1 UUID maps to the v2 clock identity. Short payloads are refused. |
| `src/flow.rs` | The pairing: Sync ↔ Follow_Up, Delay_Req ↔ Delay_Resp, the peer-delay exchange. The same sequence from two clocks, or in two domains, does not pair. A one-step Sync does not wait. Open exchanges expire. |
| `src/net.rs` | The Ethernet header with and without a VLAN tag. The destination MAC separates gPTP. Other EtherTypes are refused. The NIC list works without privileges. The PTPv1 subdomain groups. The permission error names both capabilities. |
| `src/monitor.rs` | A pass with no packet still gives the pulse. v1 and v2 from the same socket are told apart. |
| `src/clocks.rs` | The Announce fields in the record. Two grandmasters in one domain are both visible. Domains are separate. Message counts. A PTPv1 device becomes a row. The message mix and the message set. |
| `src/diagnostics/*.rs` | Arrival: jitter, rate error, peak swing, loss, the sequence wrap, duplicates, reorders, too few samples. Offset: one-step and two-step samples, the UTC offset, the correction field, the drift, the peer turnaround, zero time stamps. Election: priority1, two NICs, two live masters, the receipt timeout, holdover and recovery, an impossible interval, the history limit. Verdicts: stable, unknown, lossy, jittery, holdover, contested, the sweep of a silent master, the first election is not a re-election, retired ports. |
| `src/report.rs` | The JSON is valid when empty and when full. Unannounced fields are `null`. No `NaN` or infinity. Each row has a verdict. One election block for each domain. `udp_blocked`. |
| `src/agent.rs`, `src/agent/settings.rs` | The compiled-in manifest reads each config key. No direct publish call in the agent (the unkept policy). The presence document is a contract `DeviceRecord`. `extra.ptp`. The topics come from the contract. The settings come from `config.ini`, and bad values are named. The counters do not wrap when a total falls. |
| `src/self_test.rs` | The self test passes at depth `Own`, touches no hardware, and the JSON door gives the same answer. |
| `tests/fmt.rs` | `cargo fmt --check`: the crate is rustfmt-clean. |

The `agent.rs` and `self_test.rs` tests need the default feature `agent`.

## Test by hand

You need a NIC on a network with PTP clocks, and the two capabilities:
`sudo setcap cap_net_raw,cap_net_bind_service+eip ptp-monitor`.

1. Run `ptp-monitor`. Make sure that each Sync shows, followed by its Follow_Up with `↳ completes Sync`.
2. Run `ptp-monitor --seconds 30`. Make sure that the summary lists each clock, with its grandmaster, its quality and
   its `sync health`, and the GRANDMASTER ELECTIONS block.
3. Run `ptp-monitor --json --seconds 6 | python3 -m json.tool`. Make sure that the JSON parses and lists the clocks.
4. Block UDP 319/320 in the host firewall and run step 2 again. Make sure that the summary shows the warning
   "UDP sockets are open but received NOTHING" while Layer 2 traffic comes.
5. Start the container (see [README.md](README.md#build-run-test)). Make sure that
   `APK.audio/System/Protocols/ptp/Device/…` topics come within 10 s, and come again each 30 s.

Last test by hand: not recorded. The last smoke test passed 2/2 on 2026-10-30
([SMOKE.md](Documentation/%F0%9F%A7%A9Manual%20and%20Artifacts/SMOKE.md)).
