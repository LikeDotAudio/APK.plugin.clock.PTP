# PLUGIN.PTP operator manual

← [Manual and Artifacts](INDEX.md) · [Wiki home](../README.md) · [Repo README](../../README.md)

This manual is in ASD-STE100 Simplified Technical English.

## Purpose

This plugin listens to PTP version 1, PTP version 2 and gPTP. It shows each clock, the grandmaster and a health word for each port. It sends no PTP message.

## Before you start

- The broker must run on the node.
- The network interface must receive the PTP traffic.
- The container needs `NET_RAW` and `NET_BIND_SERVICE`.
- A host firewall must not block UDP ports 319 and 320.

## Start the plugin

1. Open a terminal in the APK.audio monorepo.
2. Start the container:

```sh
COMPOSE_PROFILES=l2 docker compose -f 'PODS/POD.THICK/PLUGINS/PLUGIN.PTP/Docker/docker-compose.yml' up -d --build
```

3. Subscribe to `APK.audio/System/Protocols/ptp/Device/#`.
4. Wait 10 seconds for the first values.

## Screen description

Each clock presents its own panel with two pages of fields.

![Shipped PTP clock panel template](../%F0%9F%93%B8Shots/panel.png)

The picture shows the shipped template with no clock. The Touch Panel Builder draws it.

## Operate

1. Read `role` and `grandmaster` to find the clock master.
2. Read `sync_health`: `stable`, `jittery`, `lossy`, `holdover`, `unstable`, `contested` or `unknown`.
3. Read `gm_class_meaning` to know the quality of the grandmaster.
4. For numbers, run the hand tool:

```sh
ptp-monitor --json --seconds 6
```

## Troubleshooting

| Problem | Cause | Action |
|---|---|---|
| `Agent/udp_blocked` is `true` | A firewall drops UDP 319 and 320 | Open the ports |
| The state is `partial` | One transport did not open | Read `detail` and add the capability |
| No clock shows | The port does not receive PTP | Check the switch and the interface |
| A clock disappears | It was silent for 30 seconds | Check the device |
| `sync_health` is `contested` | Two grandmasters claim one domain | Check the BMCA priorities |

## Limits

- The plugin is a passive listener. It cannot set a clock.
- The offset is an apparent offset. The listener is not synchronized.
- The messages are not retained. A new subscriber waits up to 30 seconds.

*Part of APK.audio. MIT Licence.*
