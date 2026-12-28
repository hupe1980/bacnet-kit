//! Scripted peers on loopback.
#![allow(dead_code)]
use bacnet_kit::{
    EngineeringUnits, ObjectIdentifier, ObjectType,
    client::{Client, Options},
    device::{Device, DeviceInfo, Point, REPLY_CAPACITY},
};
use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

pub struct Peer {
    pub address: SocketAddrV4,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let result = self.thread.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

/// Answers each datagram with whatever `script` returns.
pub fn peer(mut script: impl FnMut(&[u8]) -> Vec<Vec<u8>> + Send + 'static) -> Peer {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let SocketAddr::V4(address) = socket.local_addr().unwrap() else {
        unreachable!()
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut buf = [0; 2048];
        while !stopped.load(Ordering::Relaxed) {
            if let Ok((n, from)) = socket.recv_from(&mut buf) {
                for reply in script(&buf[..n]) {
                    let _ = socket.send_to(&reply, from);
                }
            }
        }
    });
    Peer {
        address,
        stop,
        thread: Some(thread),
    }
}

/// A local-link frame around an APDU.
pub fn frame(apdu: &[u8]) -> Vec<u8> {
    let len = (6 + apdu.len()) as u16;
    let [hi, lo] = len.to_be_bytes();
    [&[0x81, 10, hi, lo, 1, 0], apdu].concat()
}

/// The APDU of a local-link frame.
pub fn apdu(datagram: &[u8]) -> &[u8] {
    assert_eq!(&datagram[..2], [0x81, 10]);
    assert_eq!(datagram[4], 1);
    &datagram[6..]
}

pub fn options() -> Options {
    Options {
        timeout: Duration::from_millis(150),
        ..Default::default()
    }
}

pub fn client(peer: &Peer) -> Client {
    Client::connect(peer.address, options()).unwrap()
}

pub fn info() -> DeviceInfo<'static> {
    DeviceInfo {
        instance: 77,
        name: "Test device",
        vendor_id: 0,
        vendor_name: "Test",
        model: "Test",
        firmware: "1",
        software: "1",
        database_revision: 1,
    }
}

/// A real responder with `count` analog inputs, behind `filter`: it sees each
/// request first and can answer in place of the device.
pub fn device(
    count: u32,
    mut filter: impl FnMut(&[u8]) -> Option<Vec<Vec<u8>>> + Send + 'static,
) -> Peer {
    let names: Vec<String> = (1..=count).map(|i| format!("Input {i}")).collect();
    peer(move |datagram| {
        if let Some(replies) = filter(datagram) {
            return replies;
        }
        let mut points: Vec<_> = names
            .iter()
            .zip(1..)
            .map(|(name, i)| Point::analog_input(i, name, i as f32, EngineeringUnits::PERCENT))
            .collect();
        respond(datagram, &mut points)
    })
}

pub fn respond(datagram: &[u8], points: &mut [Point<'_>]) -> Vec<Vec<u8>> {
    let mut out = [0; REPLY_CAPACITY];
    let mut device = Device::new(info(), points).unwrap();
    let from = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1);
    let reply = device.respond(datagram, from, &mut out).unwrap();
    reply.map(|r| out[..r.len].to_vec()).into_iter().collect()
}

pub fn ai(instance: u32) -> ObjectIdentifier {
    ObjectIdentifier::new(ObjectType::ANALOG_INPUT, instance).unwrap()
}
