//! The simulated device behind `serve` and `demo`.
use bacnet_kit::{
    EngineeringUnits as Units,
    device::{Command, Device, DeviceInfo, Point, REPLY_CAPACITY, Slots},
};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
};

const MODES: &[&str] = &["Off", "Heating", "Cooling"];

pub struct Settings {
    pub instance: u32,
    pub fault: bool,
}

/// Answer requests until `stop` returns true or the socket fails. `stop` is
/// checked after each datagram and each read timeout.
pub fn run(
    socket: &UdpSocket,
    settings: &Settings,
    mut allow: impl FnMut(&Command) -> bool,
    stop: impl Fn() -> bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut setpoint, mut valve, mut fan, mut mode) = Default::default();
    let mut points = points(settings, [&mut setpoint, &mut valve, &mut fan, &mut mode]);
    let info = DeviceInfo {
        instance: settings.instance,
        name: "Simulated air handler",
        vendor_id: 0,
        vendor_name: "bacnet-kit",
        model: "Simulator",
        firmware: env!("CARGO_PKG_VERSION"),
        software: env!("CARGO_PKG_VERSION"),
        database_revision: 1,
    };
    let mut device = Device::new(info, &mut points)?;
    let mut input = [0; 2048];
    let mut out = [0; REPLY_CAPACITY];
    while !stop() {
        let (n, from) = match socket.recv_from(&mut input) {
            Ok((n, SocketAddr::V4(from))) => (n, from),
            Ok(_) => continue,
            Err(e) => match e.kind() {
                // A closed client port says nothing about the next request.
                io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut
                | io::ErrorKind::Interrupted
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionRefused => continue,
                _ => return Err(e.into()),
            },
        };
        if let Some(reply) = device.respond_with(&input[..n], from, &mut out, &mut allow)? {
            // One unreachable client must not stop the device.
            let _ = socket.send_to(&out[..reply.len], reply.to);
        }
    }
    Ok(())
}

fn points<'a>(settings: &Settings, slots: [&'a mut Slots; 4]) -> [Point<'a>; 6] {
    let [setpoint, valve, fan, mode] = slots;
    let mut temperature =
        Point::analog_input(1, "Supply temperature", 21.5, Units::DEGREES_CELSIUS);
    temperature.set_fault(settings.fault);
    [
        temperature,
        Point::analog_value(1, "Temperature setpoint", 21.0, Units::DEGREES_CELSIUS)
            .commandable(setpoint),
        Point::analog_output(1, "Heating valve", 0.0, Units::PERCENT, valve),
        Point::binary_input(1, "Filter alarm", false).texts(&["Clean", "Dirty"]),
        Point::binary_output(1, "Supply fan", false, fan).texts(&["Off", "On"]),
        Point::multi_state_value(1, "Operating mode", 1, MODES).commandable(mode),
    ]
}
