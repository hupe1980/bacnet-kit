+++
title = "Read a BACnet device"
description = "Install bacnet-kit, find BACnet devices on the network, list their objects and read values with unit and status."
weight = 1
aliases = ["docs/commissioning", "docs/batch"]

[extra]
group = "At the device"
terms = "install demo discover inspect read inventory units status who-is"
+++

`bacnet-kit discover` finds the BACnet devices on your network, `inspect` lists the objects of one, and `read` shows their values.

## Install

```sh
brew install hupe1980/tap/bacnet-kit
# or, with Rust 1.95 or later
cargo install bacnet-kit --locked --features sc-node
```

The feature `sc-node` adds the Secure Connect commands. Homebrew includes them.

## Try it without a device

```sh
bacnet-kit demo
```

The demo runs a simulated air handler on your computer, reads it, commands a setpoint and releases it again. To explore further, leave the simulator running in a second terminal and use `127.0.0.1` as the device:

```sh
bacnet-kit serve --writable
```

## Find devices

```sh
bacnet-kit discover
```

```text
INSTANCE  TARGET        VENDOR
1234      192.0.2.10    260
```

The tool asks on every network interface and listens for two seconds. Slow or busy networks may need `--wait 5`. Two devices with the same instance are marked, because one of them is set up wrongly.

No answer? See [Reach other networks](@/docs/networks.md).

## See what a device has

```sh
bacnet-kit inspect 192.0.2.10 --values
```

```text
Device    1234
Name      Simulated air handler
Vendor    bacnet-kit
Model     Simulator
Firmware  0.2.0
Software  0.2.0
Protocol  revision 14
Objects   7

device:1234  Simulated air handler
analog-input:1  Supply temperature  21.5 degrees-celsius
analog-value:1  Temperature setpoint  21 degrees-celsius
analog-output:1  Heating valve  0 percent
binary-input:1  Filter alarm  inactive (Clean)
binary-output:1  Supply fan  inactive (Off)
multi-state-value:1  Operating mode  1 (Off)
```

Without `--values` you get the names only, which is faster on a large controller.

## Read points

```sh
bacnet-kit read 192.0.2.10 ai:1 av:1/priority-array dev:1234/object-list/2
```

| You write | You get |
| --- | --- |
| `ai:1` | The point: name, value, unit, and status if it is not normal |
| `ai:1/units` | One property |
| `dev:1234/object-list/2` | One element of an array. Element 0 is the length |
| `ai:1/512` | A property by number, for example a proprietary one |

Short names are `ai ao av bi bo bv msi mso msv dev`. Every other object type is written in full, as in `trend-log:1`, or by number.

Look at the status before you trust a value. This sensor reports a fault, and 21.5 may be an old reading:

```text
analog-input:1  Supply temperature  21.5 degrees-celsius  [fault]
```

If a device refuses one item, the others are still shown, and the tool exits with status 3.

## Name the device

| Target | Meaning |
| --- | --- |
| `192.0.2.10` | A device at this address, UDP port 47808 |
| `192.0.2.10:47809` | Another port |
| `1234` | The device with this instance. The tool looks it up first |
| `200:42@192.0.2.1` | Station 42 on network 200, behind the router 192.0.2.1 |
