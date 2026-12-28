+++
title = "Watch BACnet values (COV)"
description = "Subscribe to change of value (COV) on a BACnet point from the terminal, with timed reads as a fallback."
weight = 3

[extra]
group = "At the device"
terms = "COV subscribe notification lease confirmed polling"
+++

`bacnet-kit watch` prints a line each time a point changes its value or status.

```sh
bacnet-kit watch 192.0.2.10 ai:1 --seconds 60
```

```text
    0.004s  21.5
   12.310s  21.7
   31.852s  22  [fault]
```

The tool subscribes to change of value (COV), so the device reports each change by itself. It also reads the point every 30 seconds (`--interval`), because a notification can get lost and a device can forget its subscriptions after a restart.

Some devices do not support subscriptions, or have no free place for one. The tool then says so and continues with timed reads. In this case choose a shorter interval:

```sh
bacnet-kit watch 192.0.2.10 ai:1 --interval 2
```

| Option | Use |
| --- | --- |
| `--seconds N` | Stop after this time. Otherwise press Ctrl-C |
| `--confirmed` | The device repeats each notification until it is acknowledged |
| `--lease N` | Lifetime of the subscription, 300 seconds by default. The tool renews it in time |

With `--seconds` the tool cancels its subscription at the end. After Ctrl-C it cannot, and the device drops the subscription when the lease ends.
