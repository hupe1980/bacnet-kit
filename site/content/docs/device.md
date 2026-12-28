+++
title = "BACnet device firmware in Rust"
description = "Make firmware a BACnet/IP device in no_std Rust, without an allocator, threads or a runtime."
weight = 10

[extra]
group = "Rust and firmware"
terms = "no_std embedded responder firmware cortex server simulator Slots"
+++

The `device` module answers BACnet/IP requests for your own points. It needs neither the standard library nor an allocator.

```toml
[dependencies]
bacnet-kit = { version = "0.2", default-features = false }
```

Declare your points, then hand every datagram to the device and send what it returns:

```rust
use bacnet_kit::EngineeringUnits as Units;
use bacnet_kit::device::{Command, Device, DeviceInfo, Point, REPLY_CAPACITY, Slots};

let mut slots = Slots::new();
let mut points = [
    Point::analog_input(1, "Supply temperature", 21.5, Units::DEGREES_CELSIUS),
    Point::analog_value(1, "Setpoint", 20.0, Units::DEGREES_CELSIUS).commandable(&mut slots),
];
let info = DeviceInfo {
    instance: 123, // unique on the whole site
    name: "Heating controller",
    vendor_id: 0, // yours, assigned by ASHRAE
    vendor_name: "Example",
    model: "HC-1",
    firmware: "1.0",
    software: "1.0",
    database_revision: 1,
};
let mut device = Device::new(info, &mut points)?;

let mut out = [0; REPLY_CAPACITY];
loop {
    let (len, from) = socket.recv_from(&mut input)?;
    let allow = |command: &Command| command.priority >= 8;
    if let Some(reply) = device.respond_with(&input[..len], from, &mut out, allow)? {
        socket.send_to(&out[..reply.len], reply.to)?;
    }
}
```

`socket` stands for the UDP socket of your network stack, and `from` is a `SocketAddrV4`.

Send to `reply.to`, not to the sender: an announcement goes to the broadcast address.

Your application stays in control:

- **Commands need consent.** `respond` refuses every write. `respond_with` asks your function after all checks have passed. BACnet/IP does not prove who sent a command.
- **You own the slots.** Store `Slots` if commands must survive a restart.
- **You own the socket.** The device only turns one datagram into at most one reply, in the buffer that you provide.

Update a value with `Point::set` between requests, and report a broken sensor with `Point::set_fault`.

The device supports analog, binary and multi-state inputs, outputs and values, and the services Who-Is, Who-Has, ReadProperty, ReadPropertyMultiple and WriteProperty. It has no COV, alarms, trend logs or segmentation, and it is not certified. The [status page](@/docs/status.md) shows how it was tested.
