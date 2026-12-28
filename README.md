# bacnet-kit

[![Crates.io](https://img.shields.io/crates/v/bacnet-kit)](https://crates.io/crates/bacnet-kit) [![Docs](https://img.shields.io/docsrs/bacnet-kit)](https://docs.rs/bacnet-kit)

BACnet command line tool and Rust library: find, read and command devices over BACnet/IP, or turn firmware into a BACnet device.

```sh
brew install hupe1980/tap/bacnet-kit
# or, with Rust 1.95 or later
cargo install bacnet-kit --locked --features sc-node

bacnet-kit demo
```

The demo needs no device. It simulates an air handler, reads it and commands its setpoint.

## At the device

```sh
bacnet-kit discover
bacnet-kit inspect 192.0.2.10 --values
bacnet-kit read 192.0.2.10 ai:1 av:1
bacnet-kit write 192.0.2.10 av:1 23.5 --priority 8
bacnet-kit write 192.0.2.10 av:1 null --priority 8
```

```text
analog-input:1  Supply temperature  21.5 degrees-celsius  [fault]
analog-value:1  Temperature setpoint  21 degrees-celsius
```

There are also commands to watch changes, to download trend logs, alarms and files, to reach devices behind routers and broadcast managers, to read through a Secure Connect hub, and to check an MS/TP frame. `--json` prints one object per line for scripts. The [field guide](https://hupe1980.github.io/bacnet-kit/docs/) explains each task.

## In Rust

```rust
use bacnet_kit::{Value, client::{Client, Options}, parse_object};

let mut client = Client::connect("192.0.2.10:47808".parse()?, Options::default())?;
let temperature = client.point(parse_object("ai:1")?)?;
let report = client.command(parse_object("av:1")?, 8, &Value::Real(23.5))?;
println!("{:?}, now {:?}", temperature.value, report.effective);
```

The client blocks and brings no async runtime. It repeats an unanswered read, but never a write: if the acknowledgement is lost, you get `OutcomeUnknown` and decide.

For firmware, turn off the default features. The [responder](https://hupe1980.github.io/bacnet-kit/docs/device/) serves your own points without an allocator, and asks your code before it accepts a command.

| Feature | Adds |
| --- | --- |
| none | Responder and MS/TP frame inspector, `no_std` |
| `std` | Client |
| `cli` (default) | The `bacnet-kit` program |
| `sc-pki` | Check Secure Connect credentials offline |
| `sc-node` | Read through a Secure Connect hub |

## Status

Early software: interfaces can change with every minor version until 1.0.

CI tests the kit against six independent BACnet implementations in C, Java, C#, Python and TypeScript, against real Secure Connect hubs, and on an emulated Cortex-M4. It has not been tested against commercial controllers, and it is not certified. The [status page](https://hupe1980.github.io/bacnet-kit/docs/status/) lists every peer, its version, the results and the limits.

BACnet/IP has no authentication. Read the [security policy](https://github.com/hupe1980/bacnet-kit/blob/main/SECURITY.md) before you connect networks.

## Development

`just check` runs the local checks, `just peers` the independent implementations (Docker), and `just firmware` the Cortex-M4 check (QEMU).

Licensed under [MIT](https://github.com/hupe1980/bacnet-kit/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/hupe1980/bacnet-kit/blob/main/LICENSE-APACHE).
