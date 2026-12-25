# The character of PLUGIN.PTP

← [Philosophy](INDEX.md) · [Wiki home](../README.md) · [Repo README](../../README.md)

## What it cares about

An audio network drops audio when its clocks disagree. The plugin watches the clocks and says one honest word about each port.

## Its voice

The writing is slow, plain and full of "Why". "NOTHING THAT THIS AGENT PUBLISHES IS KEPT" (`SRC/src/agent.rs:9`). The health key is "A VERDICT, not a measurement" (`SRC/src/agent.rs:79`).

## Odd choices, and the scars behind them

- **PTPv1 gets its own parser.** It shares the group and the ports with PTPv2, so a v1 device can hide on a network that all think is v2 (`SRC/src/version_1.rs:11`).
- **`control`, not `messageType`, names a v1 message.** Reading byte 20 shows each v1 Sync as a Delay_Req (`SRC/src/version_1.rs:36`).
- **The pairing key includes the port and the domain.** Two clocks can be on the same sequence number (`src/flow.rs`).
- **Elections are separate for each NIC**, so two networks on one domain are not "contested" (`src/diagnostics/election.rs`).
- **`udp_blocked` was retained once and is not now.** A firewall verdict from a dead agent is a stale answer (`SRC/src/agent.rs:543`).
- **JSON is written by hand** because one flat object does not justify a dependency (`SRC/src/report.rs:17`).

*Part of APK.audio. MIT Licence.*
