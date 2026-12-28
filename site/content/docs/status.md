+++
title = "Tested BACnet stacks and limits"
description = "Results of bacnet-kit against six independent BACnet implementations, and what has not been tested."
weight = 11
aliases = ["docs/verification"]

[extra]
group = "Rust and firmware"
terms = "verification interoperability limits tested peers conformance"
+++

bacnet-kit 0.2 is early software. Its interfaces can change with every minor version until 1.0.

## What is tested

The kit runs against independent BACnet implementations. The numbers are passed checks out of all checks, and – means that the check was not run, mostly because the peer does not have the function.

<!-- peers:begin -->
| | bacnet-stack 1.8.0 | BACnet4J 6.1.3 | System.IO.BACnet 4.0.0 | BACpypes3 0.2.2 | BACpypes 0.19.0 | bacnet-js 3.3.2 |
|---|---|---|---|---|---|---|
| Discovery and reading | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| Commands | 2/3 | 3/3 | 2/3 | 3/3 | 3/3 | 3/3 |
| Change of value | 2/2 | 2/2 | 2/2 | 2/2 | 2/2 | 2/2 |
| Large device | – | 2/2 | 2/2 | 2/2 | 2/2 | 1/1 |
| Trend logs | 2/2 | 2/2 | 2/2 | – | – | – |
| Alarms | 1/1 | 1/1 | 1/1 | – | – | – |
| Files | 2/2 | 2/2 | 2/2 | – | – | – |
| Life safety | 2/2 | 2/2 | – | – | – | – |
| Second interface | – | 1/1 | – | – | – | – |
| Broadcast manager | 1/1 | 1/1 | – | 1/1 | 1/1 | – |
| Behind a router | 2/2 | 1/2 | 2/2 | 2/2 | 2/2 | 2/2 |
| Our device, their client | 17/17 | 17/17 | – | 17/17 | 17/17 | 17/17 |

- **bacnet-stack 1.8.0, commands, priority slot:** its Analog Value has no Priority_Array, so the slot cannot be read. The kit then reports the slot as unknown (clause 12.4)
- **System.IO.BACnet 4.0.0, commands, priority slot:** its Priority_Array holds text; clause 21 requires BACnetPriorityValue, here a Real
- **BACnet4J 6.1.3, behind a router, discovery across networks:** the packaged device listens only to 255.255.255.255, while the router sends to the broadcast address of the subnet, as Annex J defines it
<!-- peers:end -->

The peers are the pinned images of [bacnet-interop 0.18.0](https://github.com/otfabric/bacnet-interop/releases/tag/v0.18.0). CI repeats the run on every change and fails if this table is no longer true. To repeat it yourself, run `just peers` with Docker.

Two hubs and a device of bacnet-stack 1.8.0 test Secure Connect: a read through the primary hub, and one through the failover hub after the primary stops. Scripted hubs add wrong certificates, a revoked hub, a duplicate address, refusals and silence.

The responder runs on an emulated Cortex-M4 without an allocator. MS/TP frames are compared with frames from the encoder of bacnet-stack.

Scripted peers send the client lost, late, duplicated, reordered, forged and damaged answers, and random octets.

## What is not tested

- **Real controllers.** All peers are software. Nothing here says how a certain product behaves.
- **Real hardware.** The firmware check is an emulation, and there is no serial driver.
- **Conformance.** The project has not run the test plan of ASHRAE 135.1 and claims no BTL listing.
- **BACnet/IPv6.** It is not supported.
- **Large sites.** Tests go up to 1,000 objects per device, with one device at a time.

## Limits by design

- The client does not acknowledge alarms, send life safety operations, restart devices or change their configuration.
- Secure Connect supports single reads. Commands and watching need BACnet/IP.
- `trend`, `alarms` and `file` have limits against endless answers. An option raises each of them.
