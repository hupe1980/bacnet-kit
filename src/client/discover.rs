//! Finding devices with Who-Is.
use super::{
    Error, RemoteStation,
    link::{BUFFER, left, transient, unicast},
};
use crate::DEFAULT_UDP_PORT;
use bacnet_bip_codec::{BvlcResultCode, Bvll};
use bacnet_npdu::{Address, GLOBAL_NETWORK, Npdu};
use bacnet_services::who_is::{DeviceInstanceRange, IAmRequest, WhoIsRequest};
use bacnet_types::enums::{ObjectType, Segmentation};
use bytes::BytesMut;
use std::{
    collections::BTreeSet,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::{Duration, Instant},
};

/// Answers kept from one discovery, against a flood of invented devices.
const MAX_FOUND: usize = 10_000;

/// What to ask and where. The default asks the local network of every
/// interface for two seconds.
#[derive(Debug, Clone)]
pub struct Discovery {
    /// Ask only on the interface with this address.
    pub interface: Ipv4Addr,
    /// Ask this address instead of every local broadcast address.
    pub target: Option<SocketAddrV4>,
    /// Register as a foreign device with this broadcast manager (BBMD) and let
    /// it distribute the question.
    pub bbmd: Option<SocketAddrV4>,
    /// Lowest and highest instance that should answer.
    pub range: Option<(u32, u32)>,
    /// Also ask every network behind routers. On a large site this makes many
    /// devices answer at once.
    pub global: bool,
    /// How long to collect answers.
    pub wait: Duration,
}
impl Default for Discovery {
    fn default() -> Self {
        Self {
            interface: Ipv4Addr::UNSPECIFIED,
            target: None,
            bbmd: None,
            range: None,
            global: false,
            wait: Duration::from_secs(2),
        }
    }
}

/// One device announcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub instance: u32,
    /// The device, or the router in front of it.
    pub address: SocketAddrV4,
    /// Set for a device behind a router.
    pub station: Option<RemoteStation>,
    pub vendor_id: u16,
    pub max_apdu: u32,
    pub segmentation: Segmentation,
    /// Another address claims the same instance. One of them is misconfigured.
    pub duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    /// Sorted by instance, then address.
    pub devices: Vec<Found>,
    /// Whether answers broadcast to UDP port 47808 could be heard. `false`
    /// when another program on this host holds the port.
    pub hears_broadcasts: bool,
}

/// Ask for devices and collect the answers. The question is sent twice,
/// because broadcasts are lost like any other datagram.
pub fn discover(options: &Discovery) -> Result<Discovered, Error> {
    if options.wait.is_zero() || options.wait > Duration::from_secs(3600) {
        return Err(Error::Invalid("the wait must be between 1 ms and 1 hour"));
    }
    if options.target.is_some() && options.bbmd.is_some() {
        return Err(Error::Invalid(
            "choose either an address or a broadcast manager",
        ));
    }
    let question = who_is(options)?;
    let (socket, hears_broadcasts) = open()?;
    let mut own_links = Vec::new();
    let targets = match (options.target, options.bbmd) {
        (Some(target), _) => vec![target],
        (_, Some(bbmd)) => {
            register(&socket, bbmd, options.wait)?;
            vec![bbmd]
        }
        _ => {
            let interfaces = interfaces(options.interface)?;
            own_links.extend(interfaces.iter().filter_map(|v4| link_socket(v4.ip)));
            broadcast_targets(options.interface, &interfaces)?
        }
    };
    let frame = |target: SocketAddrV4| {
        let frame = if options.bbmd.is_some() {
            Bvll::DistributeBroadcastToNetwork(&question)
        } else if options.target.is_some() && unicast(target) {
            Bvll::OriginalUnicastNpdu(&question)
        } else {
            Bvll::OriginalBroadcastNpdu(&question)
        };
        encode(&frame)
    };
    let started = Instant::now();
    let mut sends = [started, started + options.wait / 2].into_iter().peekable();
    let end = started + options.wait;
    // Instance, address, network, station: the set removes repeated answers.
    let mut seen = BTreeSet::new();
    let mut devices = Vec::new();
    let mut packet = [0; BUFFER];
    while Instant::now() < end && devices.len() < MAX_FOUND {
        if sends.next_if(|at| *at <= Instant::now()).is_some() {
            let mut sent = Err(Error::Invalid("this host has no IPv4 network to ask"));
            for target in &targets {
                match socket.send_to(&frame(*target)?, target) {
                    Ok(_) => sent = Ok(()),
                    // An interface without a route must not hide the others.
                    Err(e) if sent.is_err() => sent = Err(e.into()),
                    Err(_) => {}
                }
            }
            let everyone = SocketAddrV4::new(Ipv4Addr::BROADCAST, DEFAULT_UDP_PORT);
            for link in &own_links {
                if link.send_to(&frame(everyone)?, everyone).is_ok() {
                    sent = Ok(());
                }
            }
            sent?;
        }
        let until = sends.peek().map_or(end, |at| (*at).min(end));
        let Some((frame, from)) = receive_any(&socket, &own_links, &mut packet, until)? else {
            continue;
        };
        if let Some(found) = announcement(frame, from)
            && options
                .range
                .is_none_or(|(low, high)| (low..=high).contains(&found.instance))
        {
            let station = found.station.map(|s| (s.network(), s.mac().to_vec()));
            if seen.insert((found.instance, found.address, station)) {
                devices.push(found);
            }
        }
    }
    devices.sort_by_key(|d| (d.instance, d.address));
    let instances: Vec<_> = devices.iter().map(|d| d.instance).collect();
    for (i, device) in devices.iter_mut().enumerate() {
        device.duplicate = i.checked_sub(1).and_then(|p| instances.get(p))
            == Some(&device.instance)
            || instances.get(i + 1) == Some(&device.instance);
    }
    Ok(Discovered {
        devices,
        hears_broadcasts,
    })
}

/// Bind the standard port if it is free: many devices broadcast their answer to it.
fn open() -> Result<(UdpSocket, bool), Error> {
    let (socket, standard) = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DEFAULT_UDP_PORT)) {
        Ok(socket) => (socket, true),
        Err(_) => (UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?, false),
    };
    socket.set_broadcast(true)?;
    Ok((socket, standard))
}

/// The interfaces to ask on, without loopback.
fn interfaces(only: Ipv4Addr) -> Result<Vec<if_addrs::Ifv4Addr>, Error> {
    let mut known = only.is_unspecified();
    let mut found = Vec::new();
    for interface in if_addrs::get_if_addrs()? {
        let if_addrs::IfAddr::V4(v4) = interface.addr else {
            continue;
        };
        if only.is_unspecified() || v4.ip == only {
            known = true;
            if !v4.ip.is_loopback() {
                found.push(v4);
            }
        }
    }
    if !known {
        return Err(Error::Invalid("no local interface has that address"));
    }
    Ok(found)
}

/// Subnet broadcast addresses and the limited broadcast address. Devices
/// differ in which form they hear.
fn broadcast_targets(
    only: Ipv4Addr,
    interfaces: &[if_addrs::Ifv4Addr],
) -> Result<Vec<SocketAddrV4>, Error> {
    let mut targets: BTreeSet<_> = interfaces.iter().filter_map(|v4| v4.broadcast).collect();
    if only.is_unspecified() {
        targets.insert(Ipv4Addr::BROADCAST);
    }
    if targets.is_empty() {
        return Err(Error::Invalid("that interface cannot broadcast"));
    }
    Ok(targets
        .into_iter()
        .map(|ip| SocketAddrV4::new(ip, DEFAULT_UDP_PORT))
        .collect())
}

/// A socket whose limited broadcast leaves through the interface that has this
/// address. From an unbound socket it follows the default route: to the wrong
/// network on a host with several, and nowhere on a host without a gateway.
fn link_socket(ip: Ipv4Addr) -> Option<UdpSocket> {
    let socket = UdpSocket::bind((ip, 0)).ok()?;
    socket.set_broadcast(true).ok()?;
    socket.set_nonblocking(true).ok()?;
    Some(socket)
}

/// Wait on the main socket and look at the others in between.
fn receive_any<'a>(
    socket: &UdpSocket,
    others: &[UdpSocket],
    packet: &'a mut [u8],
    until: Instant,
) -> Result<Option<(&'a [u8], SocketAddrV4)>, Error> {
    for other in others {
        if let Ok((n, SocketAddr::V4(from))) = other.recv_from(packet) {
            return Ok(Some((&packet[..n], from)));
        }
    }
    let until = if others.is_empty() {
        until
    } else {
        until.min(Instant::now() + Duration::from_millis(20))
    };
    receive(socket, packet, until)
}

fn who_is(options: &Discovery) -> Result<Vec<u8>, Error> {
    let range = options
        .range
        .map(|(low, high)| DeviceInstanceRange::new(low, high))
        .transpose()
        .map_err(|_| Error::Invalid("the range must be LOW-HIGH with instances up to 4194303"))?;
    let mut apdu = BytesMut::from(&[0x10, 8][..]);
    WhoIsRequest { range }.encode(&mut apdu);
    let mut npdu = Npdu::apdu(&apdu);
    npdu.destination = options.global.then_some(Address {
        network: GLOBAL_NETWORK,
        mac: &[],
    });
    let mut out = vec![0; npdu.encoded_len()];
    npdu.encode_into(&mut out)
        .map_err(|_| Error::Invalid("the question cannot be encoded"))?;
    Ok(out)
}

fn encode(frame: &Bvll<'_>) -> Result<Vec<u8>, Error> {
    const LONG: Error = Error::Invalid("the question does not fit in one datagram");
    let mut out = vec![0; frame.encoded_len().map_err(|_| LONG)?];
    frame.encode_into(&mut out).map_err(|_| LONG)?;
    Ok(out)
}

fn receive<'a>(
    socket: &UdpSocket,
    packet: &'a mut [u8],
    until: Instant,
) -> Result<Option<(&'a [u8], SocketAddrV4)>, Error> {
    let Some(wait) = left(until) else {
        return Ok(None);
    };
    socket.set_read_timeout(Some(wait))?;
    match socket.recv_from(packet) {
        Ok((n, SocketAddr::V4(from))) => Ok(Some((&packet[..n], from))),
        Ok(_) => Ok(None),
        // A closed port at one address says nothing about the others.
        Err(e) if transient(&e) || e.kind() == std::io::ErrorKind::ConnectionRefused => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn register(socket: &UdpSocket, bbmd: SocketAddrV4, wait: Duration) -> Result<(), Error> {
    if !unicast(bbmd) {
        return Err(Error::Invalid(
            "expected the unicast address of a broadcast manager",
        ));
    }
    // The registration ends by itself soon after the discovery.
    let ttl = u16::try_from(wait.as_secs() + 30).unwrap_or(u16::MAX);
    let request = encode(&Bvll::RegisterForeignDevice { ttl })?;
    let mut packet = [0; BUFFER];
    for _ in 0..3 {
        socket.send_to(&request, bbmd)?;
        let due = Instant::now() + Duration::from_secs(1);
        while Instant::now() < due {
            if let Some((frame, from)) = receive(socket, &mut packet, due)?
                && from == bbmd
                && let Ok(Bvll::BvlcResult(code)) = bacnet_bip_codec::decode(frame)
            {
                return if code == BvlcResultCode::SUCCESSFUL_COMPLETION {
                    Ok(())
                } else {
                    Err(Error::Invalid(
                        "the broadcast manager refused the registration",
                    ))
                };
            }
        }
    }
    Err(Error::Timeout)
}

fn announcement(frame: &[u8], from: SocketAddrV4) -> Option<Found> {
    let frame = bacnet_bip_codec::decode(frame).ok()?;
    let (raw, address) = match frame {
        Bvll::OriginalUnicastNpdu(raw) | Bvll::OriginalBroadcastNpdu(raw) => (raw, from),
        Bvll::ForwardedNpdu { origin, npdu } => (npdu, origin),
        _ => return None,
    };
    let npdu = Npdu::decode(raw).ok()?;
    if npdu.message_type.is_some() || !unicast(address) {
        return None;
    }
    let [0x10, 0, body @ ..] = npdu.payload else {
        return None;
    };
    let device = IAmRequest::decode(body).ok()?;
    let id = device.object_identifier;
    if id.object_type() != ObjectType::DEVICE
        || id.instance_number() == crate::ObjectIdentifier::WILDCARD_INSTANCE
    {
        return None;
    }
    let station = npdu
        .source
        .map(|s| RemoteStation::new(s.network, s.mac))
        .transpose()
        .ok()?;
    Some(Found {
        instance: id.instance_number(),
        address,
        station,
        vendor_id: device.vendor_id,
        max_apdu: device.max_apdu_length,
        segmentation: device.segmentation_supported,
        duplicate: false,
    })
}
