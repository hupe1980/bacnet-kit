+++
title = "Trend logs, alarms and files"
description = "Download BACnet trend logs, list active alarms and save file objects from the terminal."
weight = 4

[extra]
group = "At the device"
terms = "trend log alarm event file backup AtomicReadFile ReadRange life safety"
+++

Three commands read what a device has recorded: `trend`, `alarms` and `file`.

## Trend logs

```sh
bacnet-kit trend 192.0.2.10 trend-log:1 --last 3
```

```text
2026-12-18 09:15:00  20.8
2026-12-18 09:30:00  21.1
2026-12-18 09:45:00  21.4  [fault]
```

`inspect` shows which trend logs exist. A log also records when it was stopped or cleared, when a reading failed, and when the clock was changed. These lines stand in parentheses.

If the device adds records during the download, the tool warns that the result can overlap or have a gap.

## Alarms

```sh
bacnet-kit alarms 192.0.2.10
```

```text
analog-value:1  high-limit  off-normal 2026-12-18 09:41:12  unacknowledged: to-offnormal
```

The list has every active alarm, and alarms that are over but not yet acknowledged. The tool only shows them. Acknowledge an alarm where the responsible operator does it, because the device records who did.

## Files

```sh
bacnet-kit file 192.0.2.10 file:1 --output controller.bin
```

The tool saves the file only when it is complete, and never replaces an existing file. It stops above 16 MiB unless you raise `--max-bytes`. Records of a record file are joined in order, without separators.

## Life safety

`read` and `inspect --values` show the state of life safety points and zones by name. The tool has no command to silence or reset them.
