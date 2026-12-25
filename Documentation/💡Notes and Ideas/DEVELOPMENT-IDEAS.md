# Development ideas in PLUGIN.PTP

← [Notes and Ideas](INDEX.md) · [Wiki home](../README.md) · [Repo README](../../README.md)

These are directions that the code and its history show. This page holds no to-do list. Roadmap items live only in the monorepo `roadmap.htm`.

## One reader for one wire format

PTPv2 parsing lives in PLUGIN.RAVENNA (`apkaudio_ravenna::ptp`). This monitor and the AES67 slave read it, so one correction reaches both.

## One capture loop, three users

The agent, `ptp-monitor` and the Ward-Beck Audio Tap share `monitor`. A monitor that showed a message that the agent did not publish would give false information.

## History

PLAN-3316.01 moved the thread into its own container. The 2026-10-30 audit removed the unused Python shims.

*Part of APK.audio. MIT Licence.*
