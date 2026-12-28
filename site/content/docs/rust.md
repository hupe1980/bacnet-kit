+++
title = "BACnet client in Rust"
description = "Read, command and watch BACnet/IP devices from Rust with a blocking client and no async runtime."
weight = 9

[extra]
group = "Rust and firmware"
terms = "client library API crate read_many inventory error"
+++

The `client` module talks to one BACnet/IP device. It blocks and needs no async runtime.

```toml
[dependencies]
bacnet-kit = { version = "0.2", default-features = false, features = ["std"] }
```

```rust
use bacnet_kit::{Value, client::{Client, Options}, parse_object};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = Client::connect("192.0.2.10:47808".parse()?, Options::default())?;

    let temperature = client.point(parse_object("ai:1")?)?;
    println!("{:?} {:?}", temperature.value, temperature.status);

    let setpoint = parse_object("av:1")?;
    let report = client.command(setpoint, 8, &Value::Real(23.5))?;
    println!("effective: {:?}", report.effective);
    client.command(setpoint, 8, &Value::Null)?;
    Ok(())
}
```

For several devices, use one client per thread. In an async program, use the blocking pool of your runtime.

| Method | Use |
| --- | --- |
| `read`, `read_many` | Properties. `read_many` packs any number into few requests |
| `point`, `points` | Name, value, unit and status together |
| `identity`, `inventory` | The device and its objects |
| `write`, `command` | A property, or a priority slot with a check afterwards |
| `watch` | Changes, as events |
| `trend`, `alarms`, `read_file` | Records of the device |

`discover` finds devices, and `sc_node` reads through a Secure Connect hub.

## Results and errors

`read_many` returns one result per property, because a device can refuse one and answer the rest. An `Err` for the whole call means that no usable answer came.

| Error | Meaning |
| --- | --- |
| `Refused` | The device said no, with its reason |
| `Timeout`, `NoRoute` | No answer, or the router cannot reach the network |
| `OutcomeUnknown` | A write left your computer and nothing came back. Read before you write again |
| `Limit` | A limit that you or the crate set was reached |
| `Invalid` | An unusable argument, or an answer that breaks the protocol |

The client repeats unanswered reads (`Options::retries`), never writes. If a controller answers small requests but not large ones, lower `Options::batch`.

[API reference](https://docs.rs/bacnet-kit)
