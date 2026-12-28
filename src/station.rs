//! Addresses behind a router.
#[cfg(feature = "std")]
use crate::client::Error;
use bacnet_npdu::{Address, Mac};
use core::fmt;

/// A station on another BACnet network: network number and link address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RemoteStation {
    network: u16,
    mac: Mac,
}
impl RemoteStation {
    /// The station address has 1 to 7 octets, which covers every standard link.
    #[cfg(feature = "std")]
    pub fn new(network: u16, mac: &[u8]) -> Result<Self, Error> {
        Self::from_address(Address { network, mac }).ok_or(Error::Invalid(
            "expected network 1-65534 and 1-7 station octets",
        ))
    }
    /// `None` for reserved networks and for address lengths no link uses.
    pub(crate) fn from_address(address: Address<'_>) -> Option<Self> {
        if !(1..=65534).contains(&address.network) || !(1..=7).contains(&address.mac.len()) {
            return None;
        }
        Some(Self {
            network: address.network,
            mac: Mac::from_slice(address.mac).ok()?,
        })
    }
    pub fn network(&self) -> u16 {
        self.network
    }
    pub fn mac(&self) -> &[u8] {
        self.mac.as_slice()
    }
    pub(crate) fn address(&self) -> Address<'_> {
        Address {
            network: self.network,
            mac: self.mac(),
        }
    }
}
/// `NETWORK:DECIMAL` for one-octet stations, `NETWORK:0xHEX` otherwise.
impl fmt::Display for RemoteStation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let [station] = self.mac() {
            return write!(f, "{}:{station}", self.network);
        }
        write!(f, "{}:0x", self.network)?;
        self.mac().iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}
#[cfg(feature = "std")]
impl core::str::FromStr for RemoteStation {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        const SHAPE: Error =
            Error::Invalid("expected NETWORK:STATION, for example 200:42 or 200:0x2a");
        let (network, station) = s.split_once(':').ok_or(SHAPE)?;
        let network = network.parse().map_err(|_| SHAPE)?;
        let Some(hex) = station.strip_prefix("0x") else {
            return Self::new(network, &[station.parse().map_err(|_| SHAPE)?]);
        };
        let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
        if !rest.is_empty() {
            return Err(SHAPE);
        }
        let digit = |b: u8| char::from(b).to_digit(16).ok_or(SHAPE);
        let mac = pairs
            .iter()
            .map(|[hi, lo]| Ok((digit(*hi)? << 4 | digit(*lo)?) as u8))
            .collect::<Result<Vec<_>, Error>>()?;
        Self::new(network, &mac)
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    #[test]
    fn stations_round_trip() {
        for (text, shown) in [
            ("200:42", "200:42"),
            ("200:0x2a", "200:42"),
            ("7:0x0a000005bac0", "7:0x0a000005bac0"),
        ] {
            let station: RemoteStation = text.parse().unwrap();
            assert_eq!(station.to_string(), shown);
            assert_eq!(shown.parse::<RemoteStation>().unwrap(), station);
        }
        for bad in [
            "",
            "200",
            "0:1",
            "65535:1",
            "1:256",
            "1:0x",
            "1:0x1",
            "1:0x+1",
            "1:0x0102030405060708",
        ] {
            assert!(bad.parse::<RemoteStation>().is_err(), "{bad}");
        }
    }
}
