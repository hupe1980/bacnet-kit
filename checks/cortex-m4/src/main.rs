//! Runs the responder and the MS/TP inspector on a Cortex-M4 without an
//! allocator. The requests and replies are written out octet by octet.
#![no_std]
#![no_main]

use bacnet_kit::{
    EngineeringUnits as Units,
    device::{Device, DeviceInfo, Point, REPLY_CAPACITY, Slots},
    mstp,
};
use core::{
    hint::black_box,
    net::{Ipv4Addr, SocketAddrV4},
    panic::PanicInfo,
};
use cortex_m_rt::entry;
use cortex_m_semihosting::debug;

const CLIENT: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 7), 47808);

/// Send one request and compare the reply.
fn exchange(device: &mut Device, allow: bool, request: &[u8], expected: &[u8]) {
    let mut out = [0; REPLY_CAPACITY];
    let reply = device
        .respond_with(black_box(request), CLIENT, &mut out, |_| allow)
        .unwrap()
        .unwrap();
    assert_eq!(reply.to, CLIENT);
    assert_eq!(black_box(&out[..reply.len]), expected);
}

#[entry]
fn main() -> ! {
    // The whole declaration of a device with two points.
    let mut slots = Slots::new();
    let mut points = [
        Point::analog_input(1, "Supply temperature", 21.5, Units::DEGREES_CELSIUS),
        Point::analog_value(1, "Setpoint", 20.0, Units::DEGREES_CELSIUS).commandable(&mut slots),
    ];
    let info = DeviceInfo {
        instance: 123,
        name: "Heating controller",
        vendor_id: 0,
        vendor_name: "Example",
        model: "HC-1",
        firmware: "1.0",
        software: "1.0",
        database_revision: 1,
    };
    let mut device = Device::new(info, &mut points).unwrap();

    // ReadProperty, invoke 42: Analog Input 1, Present_Value.
    let mut read = [0x81, 10, 0, 17, 1, 4, 0, 5, 42, 12, 12, 0, 0, 0, 1, 25, 85];
    let mut value = [
        0x81, 10, 0, 23, 1, 0, 0x30, 42, 12, 12, 0, 0, 0, 1, 25, 85, 0x3e, 0x44, 0x41, 0xac, 0, 0,
        0x3f,
    ];
    exchange(&mut device, false, &read, &value);

    // WriteProperty: Analog Value 1 to 22 at priority 8, refused and accepted.
    let write = [
        0x81, 10, 0, 26, 1, 4, 0, 5, 42, 15, 12, 0, 0x80, 0, 1, 25, 85, 0x3e, 0x44, 0x41, 0xb0, 0,
        0, 0x3f, 0x49, 8,
    ];
    let denied = [0x81, 10, 0, 13, 1, 0, 0x50, 42, 15, 0x91, 2, 0x91, 40];
    exchange(&mut device, false, &write, &denied);
    exchange(
        &mut device,
        true,
        &write,
        &[0x81, 10, 0, 9, 1, 0, 0x20, 42, 15],
    );
    read[12] = 0x80;
    value[11] = 0x80;
    value[19] = 0xb0;
    exchange(&mut device, false, &read, &value);

    // ReadPropertyMultiple: Present_Value and an absent Description.
    let several = [
        0x81, 10, 0, 21, 1, 4, 0, 5, 42, 14, 12, 0, 0, 0, 1, 0x1e, 9, 85, 9, 28, 0x1f,
    ];
    let both = [
        0x81, 10, 0, 33, 1, 0, 0x30, 42, 14, 12, 0, 0, 0, 1, 0x1e, 0x29, 85, 0x4e, 0x44, 0x41,
        0xac, 0, 0, 0x4f, 0x29, 28, 0x5e, 0x91, 2, 0x91, 32, 0x5f, 0x1f,
    ];
    exchange(&mut device, false, &several, &both);

    // An extended frame from an independent encoder, decoded in place.
    let mut capture = *include_bytes!("../../../tests/fixtures/mstp/extended-502.bin");
    let seen = mstp::inspect(black_box(&mut capture)).unwrap();
    assert_eq!((seen.header.source, seen.header.destination), (2, 1));
    assert_eq!((seen.data_octets, seen.wire_octets), (502, 517));
    finish(debug::EXIT_SUCCESS)
}

fn finish(status: debug::ExitStatus) -> ! {
    debug::exit(status);
    loop {
        core::hint::spin_loop()
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    finish(debug::EXIT_FAILURE)
}
