+++
title = "BACnet routers and BBMDs"
description = "Find BACnet devices behind routers and on other subnets, and what to check when no device answers."
weight = 6
aliases = ["docs/routing"]

[extra]
group = "Network and security"
terms = "router BBMD foreign device subnet broadcast firewall interface"
+++

## No device answers

1. **Is the port free?** Devices send their announcement to UDP port 47808. If another BACnet program on your computer holds that port, `discover` warns you. Close the program.
2. **Does the firewall allow it?** Allow incoming UDP on port 47808 for `bacnet-kit`.
3. **Do you know the address?** `bacnet-kit discover 192.0.2.10` asks one device directly and needs no broadcast.
4. **Is the device on another subnet?** Read on.

The tool asks on every interface, so a laptop with Wi-Fi for the office and a cable to the plant needs no further setting. `--interface 192.0.2.5` limits it to one.

## Behind a BACnet router

```sh
bacnet-kit discover --global
```

```text
INSTANCE  TARGET             VENDOR
19        192.0.2.1          999
77        200:42@192.0.2.1   999
```

Use the target as it is printed: station 42 on network 200, through the router 192.0.2.1. All commands accept it. On a large site `--global` makes many devices answer at the same time, so narrow it with `--range 100-199`.

A station with a longer address is written in hex: `2:0x0a000005bac0@192.0.2.1`.

## On another IP subnet

Broadcasts do not cross IP routers. A BACnet broadcast manager (BBMD) carries them. Give its address:

```sh
bacnet-kit discover --bbmd 198.51.100.4
```

The tool registers as a foreign device for the time of the search. Afterwards you can address the devices directly.
