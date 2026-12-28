//! Blocking BACnet/IP client. No async runtime and no background threads:
//! every call sends, waits and returns within a bounded time.
mod batch;
mod discover;
mod inventory;
mod link;
mod records;
mod transaction;
mod watch;

pub use batch::Reading;
pub use discover::{Discovered, Discovery, Found, discover};
pub use inventory::{Identity, Inventory, InventoryEntry, Point};
pub use records::{Alarm, FileContent, LogContent, Record, Timestamp, Trend};
pub use watch::{Source, Watch, WatchEvent, WatchOptions};

pub use crate::station::RemoteStation;
use crate::{ObjectIdentifier, PropertyIdentifier as Prop, PropertyRef, Value, value::kebab};
use bacnet_services::write_property::WritePropertyRequest;
use bacnet_types::enums::{
    AbortReason, ConfirmedServiceChoice as Service, ErrorClass, ErrorCode, RejectReason,
};
/// Types in the results of this module.
pub use bacnet_types::{
    bitstring::{EventTransitionBits, LogStatus},
    enums::{EventState, NotifyType, Segmentation},
};
use bytes::BytesMut;
use link::Link;
use std::{
    fmt, io,
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};
use transaction::Exchange;

/// The device answered, and the answer is no.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The service ran and failed, for example with unknown-property.
    Error { class: ErrorClass, code: ErrorCode },
    /// The device could not interpret the request or lacks the service.
    Reject(RejectReason),
    /// The device gave up, for example because the reply was too long.
    Abort(AbortReason),
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error { class, code } => write!(f, "{} ({} error)", kebab(code), kebab(class)),
            Self::Reject(reason) => write!(f, "{} (rejected)", kebab(reason)),
            Self::Abort(reason) => write!(f, "{} (aborted)", kebab(reason)),
        }
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The local network stack failed, or reported the port as closed.
    Io(io::Error),
    /// No answer after every attempt.
    Timeout,
    /// The router reports that it cannot reach the station's network.
    NoRoute,
    /// A write left this host and no acknowledgement arrived. The device may
    /// or may not have carried it out. Read the point before writing again.
    OutcomeUnknown,
    Refused(Refusal),
    /// An unusable argument, or a reply that breaks the protocol.
    Invalid(&'static str),
    /// A limit set by the caller or by this crate was reached.
    Limit(&'static str),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Timeout => f.write_str("no answer from the device"),
            Self::NoRoute => f.write_str("the router cannot reach that network"),
            Self::OutcomeUnknown => f.write_str(
                "no acknowledgement; the device may or may not have carried out the write",
            ),
            Self::Refused(refusal) => write!(f, "the device refused: {refusal}"),
            Self::Invalid(text) | Self::Limit(text) => f.write_str(text),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}
impl From<std::net::AddrParseError> for Error {
    fn from(_: std::net::AddrParseError) -> Self {
        Self::Invalid("expected an address and port, as in 192.0.2.10:47808")
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// How to reach a device and how long to wait for it.
#[derive(Debug, Clone)]
pub struct Options {
    /// Local address to send from. The default lets the system choose.
    pub interface: Ipv4Addr,
    /// The station to address when the peer is a router.
    pub station: Option<RemoteStation>,
    /// Wait after each transmission.
    pub timeout: Duration,
    /// Further transmissions of an unanswered read. Writes are never repeated.
    pub retries: u8,
    /// Most properties to request at once. Lower it for a controller that
    /// stops answering large requests.
    pub batch: usize,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            interface: Ipv4Addr::UNSPECIFIED,
            station: None,
            timeout: Duration::from_secs(2),
            retries: 2,
            batch: 32,
        }
    }
}

/// What is known after a command.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandReport {
    /// The device confirmed the write. `false` means the outcome is unknown.
    pub acknowledged: bool,
    /// The commanded priority slot, read afterwards. `None` if unreadable.
    pub slot: Option<Value>,
    /// Present_Value, read afterwards. A higher priority may hold it.
    pub effective: Option<Value>,
}

/// A connection to one device.
///
/// ```no_run
/// use bacnet_kit::client::{Client, Options};
/// let mut client = Client::connect("192.0.2.10:47808".parse()?, Options::default())?;
/// println!("{}", client.read("ai:1/present-value".parse()?)?);
/// # Ok::<(), bacnet_kit::client::Error>(())
/// ```
pub struct Client {
    link: Link,
    timeout: Duration,
    retries: u8,
    batch: usize,
    max_apdu: Option<usize>,
    device: Option<ObjectIdentifier>,
    /// Next invoke ID; past 255 the socket is replaced first.
    next: u16,
}
impl Client {
    pub fn connect(peer: SocketAddrV4, options: Options) -> Result<Self, Error> {
        if options.timeout < Duration::from_millis(1) || options.timeout > Duration::from_secs(3600)
        {
            return Err(Error::Invalid(
                "the timeout must be between 1 ms and 1 hour",
            ));
        }
        if options.batch == 0 {
            return Err(Error::Invalid("the batch size must be at least 1"));
        }
        Ok(Self {
            link: Link::open(options.interface, peer, options.station)?,
            timeout: options.timeout,
            retries: options.retries,
            batch: options.batch,
            max_apdu: None,
            device: None,
            next: 0,
        })
    }

    fn exchange(&mut self, service: Service, body: &[u8], once: bool) -> Result<Vec<u8>, Error> {
        if 4 + body.len() > crate::apdu::MAX_APDU {
            return Err(Error::Invalid("the request does not fit in one datagram"));
        }
        if self.next > 255 {
            // A late reply to an old request cannot reach the new port, so
            // invoke IDs can start over.
            self.link = self.link.reopen()?;
            self.next = 0;
        }
        let invoke = self.next as u8;
        self.next += 1;
        Exchange {
            link: &self.link,
            timeout: self.timeout,
            retries: if once { 0 } else { self.retries },
            once,
            invoke,
            service,
        }
        .run(body)
    }

    /// A request without side effects, repeated until answered.
    fn request(&mut self, service: Service, body: &[u8]) -> Result<Vec<u8>, Error> {
        self.exchange(service, body, false)
    }

    /// Write one property. The request is sent once; without an
    /// acknowledgement the result is [`Error::OutcomeUnknown`].
    ///
    /// Commandable points need a priority. 1 is the highest and 16 the lowest.
    /// [`Value::Null`] releases the slot.
    pub fn write(
        &mut self,
        reference: PropertyRef,
        value: &Value,
        priority: Option<u8>,
    ) -> Result<(), Error> {
        if matches!(priority, Some(p) if !(1..=16).contains(&p) || p == 6) {
            return Err(Error::Invalid(
                "the priority must be 1-16; 6 is reserved for minimum on and off times",
            ));
        }
        let mut body = BytesMut::new();
        WritePropertyRequest {
            object_identifier: reference.object,
            property_identifier: reference.property,
            property_array_index: reference.index,
            property_value: value.encode()?,
            priority,
        }
        .encode(&mut body)
        .map_err(|_| Error::Invalid("the value cannot be written to this property"))?;
        self.exchange(Service::WRITE_PROPERTY, &body, true)
            .map(drop)
    }

    /// Command a point at a priority, or release it with [`Value::Null`],
    /// then read the slot and Present_Value.
    pub fn command(
        &mut self,
        object: ObjectIdentifier,
        priority: u8,
        value: &Value,
    ) -> Result<CommandReport, Error> {
        let present = PropertyRef::new(object, Prop::PRESENT_VALUE);
        let acknowledged = match self.write(present, value, Some(priority)) {
            Ok(()) => true,
            Err(Error::OutcomeUnknown) => false,
            Err(e) => return Err(e),
        };
        let slot = PropertyRef::new(object, Prop::PRIORITY_ARRAY).at(priority.into());
        let mut after = match self.read_many(&[slot, present]) {
            Ok(rows) => rows.into_iter().map(|row| row.result.ok()).collect(),
            Err(_) => vec![None, None],
        };
        Ok(CommandReport {
            acknowledged,
            effective: after.pop().flatten(),
            slot: after.pop().flatten(),
        })
    }

    /// Whether the object has priority slots.
    pub fn is_commandable(&mut self, object: ObjectIdentifier) -> Result<bool, Error> {
        match self.read(PropertyRef::new(object, Prop::PRIORITY_ARRAY).at(0)) {
            Ok(_) => Ok(true),
            Err(Error::Refused(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}
