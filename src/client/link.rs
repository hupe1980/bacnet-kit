//! Directed delivery to a local device, or to one station behind a router.
use super::{Error, RemoteStation};
use bacnet_bip_codec::Bvll;
use bacnet_npdu::{MAX_NPDU, NetworkMessageType, Npdu};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    time::{Duration, Instant},
};

/// Room for any B/IP frame, and one octet more to notice oversized datagrams.
pub(super) const BUFFER: usize = 10 + MAX_NPDU + 1;

pub(super) fn unicast(peer: SocketAddrV4) -> bool {
    peer.port() != 0
        && !peer.ip().is_unspecified()
        && !peer.ip().is_broadcast()
        && !peer.ip().is_multicast()
}

pub(super) fn left(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
}

/// Errors that end one wait but say nothing about the peer.
pub(super) fn transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

pub(super) enum Received<'a> {
    Nothing,
    Apdu(&'a [u8]),
    /// The router reports that it cannot deliver to the station's network.
    NoRoute,
}

/// A connected socket: the operating system drops datagrams from other peers.
pub(super) struct Link {
    udp: UdpSocket,
    interface: Ipv4Addr,
    hop: SocketAddrV4,
    station: Option<RemoteStation>,
}
impl Link {
    pub fn open(
        interface: Ipv4Addr,
        hop: SocketAddrV4,
        station: Option<RemoteStation>,
    ) -> Result<Self, Error> {
        if !unicast(hop) {
            return Err(Error::Invalid(
                "expected the unicast IPv4 address of one device",
            ));
        }
        let udp = UdpSocket::bind((interface, 0))?;
        udp.connect(hop)?;
        Ok(Self {
            udp,
            interface,
            hop,
            station,
        })
    }
    /// The same destination from a new source port.
    pub fn reopen(&self) -> Result<Self, Error> {
        Self::open(self.interface, self.hop, self.station)
    }
    pub fn send(&self, apdu: &[u8], expecting_reply: bool) -> Result<(), Error> {
        let mut npdu = Npdu::apdu(apdu);
        npdu.expecting_reply = expecting_reply;
        npdu.destination = self.station.as_ref().map(RemoteStation::address);
        let mut inner = [0; MAX_NPDU];
        let mut frame = [0; BUFFER];
        let n = npdu.encode_into(&mut inner).ok().and_then(|n| {
            Bvll::OriginalUnicastNpdu(&inner[..n])
                .encode_into(&mut frame)
                .ok()
        });
        let n = n.ok_or(Error::Invalid("request does not fit in one datagram"))?;
        self.udp.send(&frame[..n])?;
        Ok(())
    }
    /// Wait for one datagram. Frames that are not for this exchange give `Nothing`.
    pub fn receive<'a>(
        &self,
        buf: &'a mut [u8; BUFFER],
        deadline: Instant,
    ) -> Result<Received<'a>, Error> {
        let Some(wait) = left(deadline) else {
            return Ok(Received::Nothing);
        };
        self.udp.set_read_timeout(Some(wait))?;
        let n = match self.udp.recv(buf) {
            Ok(n) => n,
            Err(e) if transient(&e) => return Ok(Received::Nothing),
            Err(e) => return Err(e.into()),
        };
        Ok(self.accept(&buf[..n]))
    }
    fn accept<'a>(&self, frame: &'a [u8]) -> Received<'a> {
        let Ok(Bvll::OriginalUnicastNpdu(raw)) = bacnet_bip_codec::decode(frame) else {
            return Received::Nothing;
        };
        let Ok(npdu) = Npdu::decode(raw) else {
            return Received::Nothing;
        };
        if let (Some(NetworkMessageType::REJECT_MESSAGE_TO_NETWORK), Some(station)) =
            (npdu.message_type, &self.station)
            && let [_, hi, lo, ..] = npdu.payload
            && u16::from_be_bytes([*hi, *lo]) == station.network()
        {
            return Received::NoRoute;
        }
        let expected = self.station.as_ref().map(RemoteStation::address);
        if npdu.message_type.is_some() || npdu.destination.is_some() || npdu.source != expected {
            return Received::Nothing;
        }
        Received::Apdu(npdu.payload)
    }
}
