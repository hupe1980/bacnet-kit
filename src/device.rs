//! An allocation-free BACnet/IP responder for the application's own points.
//!
//! The application owns the socket, the buffers and the points. For every
//! datagram it calls [`Device::respond`] and sends the reply it gets.
mod point;
mod properties;

pub use point::{Point, PointValue, Slots};

use crate::{ObjectIdentifier, ObjectType, PropertyIdentifier as Prop, RemoteStation};
use bacnet_bip_codec::{BvlcResultCode, Bvll};
use bacnet_encoding::{
    apdu::header::{ApduHeader, ConfirmedRequestHeader},
    constructed::tagged::{
        decode_ctx_object_id, decode_ctx_unsigned, decode_optional_ctx, expect_closing,
        expect_opening,
    },
    primitives::{
        ApplicationValueRef, decode_application_value_ref, encode_app_enumerated_to_sink,
    },
    primitives::{encode_ctx_object_id_to_sink, encode_ctx_unsigned_to_sink},
    sink::{EncodeSink, SinkFull},
    tags::{decode_tag, encode_closing_tag_to_sink, encode_opening_tag_to_sink},
};
use bacnet_npdu::{GLOBAL_NETWORK, Npdu};
use bacnet_services::who_is::{IAmRequest, WhoIsRequest};
use bacnet_types::enums::{
    AbortReason, ConfirmedServiceChoice as Service, ErrorClass, ErrorCode, RejectReason,
    Segmentation, UnconfirmedServiceChoice as Unconfirmed,
};
use core::{fmt, net::SocketAddrV4};

/// Largest reply to a request that names no smaller limit.
const MAX_APDU: u16 = 1476;
/// An output buffer of this size holds every reply.
pub const REPLY_CAPACITY: usize = 1518;

/// What the Device object says about the product.
#[derive(Debug, Clone, Copy)]
pub struct DeviceInfo<'a> {
    /// Unique on the whole BACnet network, 0 to 4194302.
    pub instance: u32,
    pub name: &'a str,
    /// Assigned by ASHRAE. Use your own; 0 belongs to ASHRAE.
    pub vendor_id: u16,
    pub vendor_name: &'a str,
    pub model: &'a str,
    pub firmware: &'a str,
    pub software: &'a str,
    /// Increase this whenever the points or their names change.
    pub database_revision: u32,
}

/// A command that passed every check and waits for the application's consent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Command {
    pub object: ObjectIdentifier,
    /// 1 to 16, never 6.
    pub priority: u8,
    /// `None` releases the slot.
    pub value: Option<PointValue>,
    /// UDP source, or the origin named by a broadcast manager. BACnet/IP does
    /// not authenticate it.
    pub sender: SocketAddrV4,
    /// Set if the sender is behind a router.
    pub station: Option<RemoteStation>,
}

/// Send the first `len` octets of the output buffer to `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    pub len: usize,
    pub to: SocketAddrV4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceError {
    /// An instance, name, value, state text or slot is not usable.
    InvalidPoint(ObjectIdentifier),
    /// Two points share an identifier or a name.
    DuplicatePoint(ObjectIdentifier),
    /// The device instance or name is not usable.
    InvalidDevice,
}
impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (text, id) = match self {
            Self::InvalidPoint(id) => ("invalid point", id),
            Self::DuplicatePoint(id) => ("identifier or name used twice", id),
            Self::InvalidDevice => return f.write_str("invalid device instance or name"),
        };
        write!(f, "{text}: {} {}", id.object_type(), id.instance_number())
    }
}
impl core::error::Error for DeviceError {}

/// The output buffer cannot hold the reply. [`REPLY_CAPACITY`] always can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferTooSmall;
impl fmt::Display for BufferTooSmall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the output buffer is too small for the reply")
    }
}
impl core::error::Error for BufferTooSmall {}

/// The responder.
///
/// ```
/// use bacnet_kit::{EngineeringUnits, device::{Device, DeviceInfo, Point, REPLY_CAPACITY}};
/// let mut points = [Point::analog_input(
///     1, "Supply temperature", 21.5, EngineeringUnits::DEGREES_CELSIUS,
/// )];
/// let info = DeviceInfo {
///     instance: 123, name: "AHU-1", vendor_id: 0, vendor_name: "Example",
///     model: "Sensor", firmware: "1.0", software: "1.0", database_revision: 1,
/// };
/// let mut device = Device::new(info, &mut points)?;
/// let who_is = [0x81, 0x0b, 0, 8, 1, 0, 0x10, 8];
/// let mut out = [0; REPLY_CAPACITY];
/// let reply = device.respond(&who_is, "192.0.2.7:47808".parse()?, &mut out)?.unwrap();
/// assert_eq!(&out[6..8], &[0x10, 0]); // I-Am
/// assert_eq!(reply.to, "192.0.2.7:47808".parse()?);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Device<'d, 'a> {
    id: ObjectIdentifier,
    info: DeviceInfo<'a>,
    points: &'d mut [Point<'a>],
}

/// Appends to a buffer and can go back.
struct Writer<'b> {
    buf: &'b mut [u8],
    at: usize,
}
impl EncodeSink for Writer<'_> {
    fn remaining_capacity(&self) -> Option<usize> {
        Some(self.buf.len() - self.at)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkFull> {
        let available = self.buf.len() - self.at;
        let end = self.at + bytes.len();
        self.buf
            .get_mut(self.at..end)
            .ok_or(SinkFull {
                needed: bytes.len(),
                available,
            })?
            .copy_from_slice(bytes);
        self.at = end;
        Ok(())
    }
}

/// Why a request gets something other than an acknowledgement.
enum Failure {
    /// The reply exceeds the buffer or what the requester accepts.
    Full,
    Error(ErrorClass, ErrorCode),
    Reject(RejectReason),
}
impl From<SinkFull> for Failure {
    fn from(_: SinkFull) -> Self {
        Self::Full
    }
}
impl From<bacnet_types::error::Error> for Failure {
    fn from(_: bacnet_types::error::Error) -> Self {
        Self::Reject(RejectReason::INVALID_TAG)
    }
}
fn property_error(code: ErrorCode) -> Failure {
    Failure::Error(ErrorClass::PROPERTY, code)
}
const UNKNOWN_OBJECT: Failure = Failure::Error(ErrorClass::OBJECT, ErrorCode::UNKNOWN_OBJECT);

struct Sender {
    address: SocketAddrV4,
    station: Option<RemoteStation>,
}

impl<'d, 'a> Device<'d, 'a> {
    /// Check the declaration. Points are looked up in the order given.
    pub fn new(info: DeviceInfo<'a>, points: &'d mut [Point<'a>]) -> Result<Self, DeviceError> {
        let id = ObjectIdentifier::new_addressable(ObjectType::DEVICE, info.instance)
            .map_err(|_| DeviceError::InvalidDevice)?;
        if info.name.is_empty() {
            return Err(DeviceError::InvalidDevice);
        }
        for (i, point) in points.iter().enumerate() {
            if !point.consistent() {
                return Err(DeviceError::InvalidPoint(point.object));
            }
            let taken = |p: &Point<'_>| p.object == point.object || p.name == point.name;
            if point.name == info.name || points[..i].iter().any(taken) {
                return Err(DeviceError::DuplicatePoint(point.object));
            }
        }
        Ok(Self { id, info, points })
    }

    /// Access a point, for example to publish a new measurement.
    pub fn point_mut(&mut self, object: ObjectIdentifier) -> Option<&mut Point<'a>> {
        self.points.iter_mut().find(|p| p.object == object)
    }

    /// Handle one received datagram and refuse every write. `None` means there
    /// is nothing to send.
    pub fn respond(
        &mut self,
        datagram: &[u8],
        from: SocketAddrV4,
        out: &mut [u8],
    ) -> Result<Option<Reply>, BufferTooSmall> {
        self.respond_with(datagram, from, out, |_| false)
    }

    /// Like [`Device::respond`], and ask `allow` about each valid command. A
    /// slot changes only after `allow` returned `true` and the reply fits.
    pub fn respond_with(
        &mut self,
        datagram: &[u8],
        from: SocketAddrV4,
        out: &mut [u8],
        allow: impl FnOnce(&Command) -> bool,
    ) -> Result<Option<Reply>, BufferTooSmall> {
        let Ok(frame) = bacnet_bip_codec::decode(datagram) else {
            return Ok(None);
        };
        let (raw, mut broadcast, address) = match frame {
            Bvll::OriginalUnicastNpdu(raw) => (raw, false, from),
            Bvll::OriginalBroadcastNpdu(raw) => (raw, true, from),
            Bvll::ForwardedNpdu { origin, npdu } => (npdu, true, origin),
            other => return refuse_management(&other, from, out),
        };
        let Ok(npdu) = Npdu::decode(raw) else {
            return Ok(None);
        };
        if npdu.message_type.is_some() {
            return Ok(None);
        }
        match npdu.destination {
            None => {}
            Some(d) if d.network == GLOBAL_NETWORK && d.mac.is_empty() => broadcast = true,
            // For another network. This device is not a router.
            Some(_) => return Ok(None),
        }
        let station = match npdu.source {
            None => None,
            // A length or network that no link uses would corrupt the reply.
            Some(source) => match RemoteStation::from_address(source) {
                Some(station) => Some(station),
                None => return Ok(None),
            },
        };
        if address.port() == 0 || address.ip().is_unspecified() || address.ip().is_broadcast() {
            return Ok(None);
        }
        let sender = Sender { address, station };
        let mut reply = Npdu::apdu(&[]);
        reply.destination = sender.station.as_ref().map(RemoteStation::address);
        let start = 4 + reply.encoded_len();
        let header = out.get_mut(4..start).ok_or(BufferTooSmall)?;
        reply.encode_into(header).map_err(|_| BufferTooSmall)?;
        let Some(len) = self.apdu(npdu.payload, broadcast, &sender, &mut out[start..], allow)?
        else {
            return Ok(None);
        };
        let len = start + len;
        let [hi, lo] = u16::try_from(len)
            .map_err(|_| BufferTooSmall)?
            .to_be_bytes();
        out[..4].copy_from_slice(&[0x81, 0x0a, hi, lo]);
        Ok(Some(Reply { len, to: address }))
    }

    fn apdu(
        &mut self,
        apdu: &[u8],
        broadcast: bool,
        sender: &Sender,
        out: &mut [u8],
        allow: impl FnOnce(&Command) -> bool,
    ) -> Result<Option<usize>, BufferTooSmall> {
        // Segmented requests are not supported. Say so, or the sender repeats them.
        if let [flags, _, invoke, _, _, _, ..] = apdu
            && flags & 0xf8 == 0x08
            && !broadcast
        {
            return abort(*invoke, AbortReason::SEGMENTATION_NOT_SUPPORTED, out).map(Some);
        }
        let Ok((header, body)) = ApduHeader::decode(apdu) else {
            return Ok(None);
        };
        match header {
            ApduHeader::UnconfirmedRequest(Unconfirmed::WHO_IS) => {
                let asked = WhoIsRequest::decode(body)
                    .is_ok_and(|q| q.range.is_none_or(|r| r.contains(self.info.instance)));
                if !asked {
                    return Ok(None);
                }
                let mut w = Writer { buf: out, at: 0 };
                w.write(&[0x10, 0])
                    .and_then(|()| {
                        IAmRequest {
                            object_identifier: self.id,
                            max_apdu_length: MAX_APDU.into(),
                            segmentation_supported: Segmentation::NO_SEGMENTATION,
                            vendor_id: self.info.vendor_id,
                        }
                        .encode_to_sink(&mut w)
                    })
                    .map_err(|_| BufferTooSmall)?;
                Ok(Some(w.at))
            }
            ApduHeader::ConfirmedRequest(h) if !broadcast => {
                self.confirmed(h, body, sender, out, allow).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn confirmed(
        &mut self,
        h: ConfirmedRequestHeader,
        body: &[u8],
        sender: &Sender,
        out: &mut [u8],
        allow: impl FnOnce(&Command) -> bool,
    ) -> Result<usize, BufferTooSmall> {
        let limit = usize::from(h.max_apdu.octets());
        let shortened = out.len() < limit;
        let end = out.len().min(limit);
        let service = h.service_choice.to_raw();
        let mut w = Writer {
            buf: &mut out[..end],
            at: 0,
        };
        let result = match h.service_choice {
            Service::READ_PROPERTY => w
                .write(&[0x30, h.invoke_id, service])
                .map_err(Into::into)
                .and_then(|()| self.read_property(body, &mut w)),
            Service::READ_PROPERTY_MULTIPLE => w
                .write(&[0x30, h.invoke_id, service])
                .map_err(Into::into)
                .and_then(|()| self.read_multiple(body, &mut w)),
            // Write the reply first: a slot must not change without one.
            Service::WRITE_PROPERTY => w
                .write(&[0x20, h.invoke_id, service])
                .map_err(Into::into)
                .and_then(|()| self.write_property(body, sender, allow)),
            _ => Err(Failure::Reject(RejectReason::UNRECOGNIZED_SERVICE)),
        };
        let failure = match result {
            Ok(()) => return Ok(w.at),
            Err(failure) => failure,
        };
        w.at = 0;
        match failure {
            Failure::Full if shortened => Err(BufferTooSmall),
            Failure::Full => abort(h.invoke_id, AbortReason::SEGMENTATION_NOT_SUPPORTED, out),
            Failure::Reject(reason) => w
                .write(&[0x60, h.invoke_id, reason.to_raw()])
                .map(|()| w.at)
                .map_err(|_| BufferTooSmall),
            Failure::Error(class, code) => w
                .write(&[0x50, h.invoke_id, service])
                .and_then(|()| put_error(&mut w, class, code))
                .map(|()| w.at)
                .map_err(|_| BufferTooSmall),
        }
    }

    /// Device 4194303 in a read means "whichever device receives this".
    fn resolve(&self, asked: ObjectIdentifier) -> ObjectIdentifier {
        let wildcard = asked.object_type() == ObjectType::DEVICE
            && asked.instance_number() == ObjectIdentifier::WILDCARD_INSTANCE;
        if wildcard { self.id } else { asked }
    }

    fn read_property(&self, body: &[u8], w: &mut Writer<'_>) -> Result<(), Failure> {
        const WHAT: &str = "ReadProperty";
        let (object, at) = decode_ctx_object_id(body, 0, 0, WHAT)?;
        let (property, index, at) = reference(body, at, 1)?;
        if at != body.len() {
            return Err(Failure::Reject(RejectReason::TOO_MANY_ARGUMENTS));
        }
        let object = self.resolve(object);
        encode_ctx_object_id_to_sink(w, 0, &object)?;
        put_reference(w, 1, property, index)?;
        encode_opening_tag_to_sink(w, 3)?;
        self.property(object, property, index, w)?;
        encode_closing_tag_to_sink(w, 3)?;
        Ok(())
    }

    fn read_multiple(&self, body: &[u8], w: &mut Writer<'_>) -> Result<(), Failure> {
        const WHAT: &str = "ReadPropertyMultiple";
        if body.is_empty() {
            return Err(Failure::Reject(RejectReason::MISSING_REQUIRED_PARAMETER));
        }
        // The reply grows with every reference, so its limit bounds the work.
        let mut at = 0;
        while at < body.len() {
            let (object, next) = decode_ctx_object_id(body, at, 0, WHAT)?;
            at = expect_opening(body, next, 1, WHAT)?;
            let object = self.resolve(object);
            encode_ctx_object_id_to_sink(w, 0, &object)?;
            encode_opening_tag_to_sink(w, 1)?;
            while !decode_tag(body, at)?.0.is_closing_tag(1) {
                let (property, index, next) = reference(body, at, 0)?;
                at = next;
                match self.selected(object, property) {
                    Some((first, second)) if index.is_none() => {
                        for property in first.iter().chain(second) {
                            self.result(object, *property, None, w)?;
                        }
                    }
                    _ => self.result(object, property, index, w)?,
                }
            }
            at = expect_closing(body, at, 1, WHAT)?;
            encode_closing_tag_to_sink(w, 1)?;
        }
        Ok(())
    }

    /// One ReadPropertyMultiple result: the value, or its own error.
    fn result(
        &self,
        object: ObjectIdentifier,
        property: Prop,
        index: Option<u32>,
        w: &mut Writer<'_>,
    ) -> Result<(), Failure> {
        put_reference(w, 2, property, index)?;
        let start = w.at;
        encode_opening_tag_to_sink(w, 4)?;
        match self.property(object, property, index, w) {
            Ok(()) => {
                encode_closing_tag_to_sink(w, 4)?;
            }
            Err(Failure::Error(class, code)) => {
                w.at = start;
                encode_opening_tag_to_sink(w, 5)?;
                put_error(w, class, code)?;
                encode_closing_tag_to_sink(w, 5)?;
            }
            Err(other) => return Err(other),
        }
        Ok(())
    }

    fn write_property(
        &mut self,
        body: &[u8],
        sender: &Sender,
        allow: impl FnOnce(&Command) -> bool,
    ) -> Result<(), Failure> {
        const WHAT: &str = "WriteProperty";
        let (object, at) = decode_ctx_object_id(body, 0, 0, WHAT)?;
        let (property, index, at) = reference(body, at, 1)?;
        let value_at = expect_opening(body, at, 3, WHAT)?;
        // A constructed value fails here; no writable property has one.
        let (value, at) = decode_application_value_ref(body, value_at)?;
        let at = expect_closing(body, at, 3, WHAT)?;
        let (priority, at) = decode_optional_ctx(body, at, 4, WHAT, decode_ctx_unsigned::<u32>)?;
        if at != body.len() {
            return Err(Failure::Reject(RejectReason::TOO_MANY_ARGUMENTS));
        }
        if !self.has(object, property)? {
            return Err(property_error(ErrorCode::UNKNOWN_PROPERTY));
        }
        let denied = property_error(ErrorCode::WRITE_ACCESS_DENIED);
        let Some(point) = self.points.iter_mut().find(|p| p.object == object) else {
            return Err(denied);
        };
        if property != Prop::PRESENT_VALUE || point.slots.is_none() {
            return Err(denied);
        }
        if index.is_some() {
            return Err(property_error(ErrorCode::PROPERTY_IS_NOT_AN_ARRAY));
        }
        let value = match (point.value, value) {
            (_, ApplicationValueRef::Null) => None,
            (PointValue::Analog(_), ApplicationValueRef::Real(v)) => Some(PointValue::Analog(v)),
            (PointValue::Binary(_), ApplicationValueRef::Enumerated(v @ (0 | 1))) => {
                Some(PointValue::Binary(v == 1))
            }
            (PointValue::Binary(_), ApplicationValueRef::Enumerated(_)) => {
                return Err(property_error(ErrorCode::VALUE_OUT_OF_RANGE));
            }
            (PointValue::State(_), ApplicationValueRef::Unsigned(v)) => {
                Some(PointValue::State(v.try_into().unwrap_or(u32::MAX)))
            }
            _ => return Err(property_error(ErrorCode::INVALID_DATA_TYPE)),
        };
        if value.is_some_and(|v| !point.accepts(v)) {
            return Err(property_error(ErrorCode::VALUE_OUT_OF_RANGE));
        }
        let priority = match priority.unwrap_or(16) {
            // Reserved for Minimum_On_Time and Minimum_Off_Time.
            6 => return Err(denied),
            p @ 1..=16 => p as u8,
            _ => {
                return Err(Failure::Error(
                    ErrorClass::SERVICES,
                    ErrorCode::PARAMETER_OUT_OF_RANGE,
                ));
            }
        };
        let command = Command {
            object,
            priority,
            value,
            sender: sender.address,
            station: sender.station,
        };
        if !allow(&command) {
            return Err(denied);
        }
        if let Some(slots) = point.slots.as_deref_mut() {
            slots.0[usize::from(priority - 1)] = value;
        }
        Ok(())
    }
}

/// `property [tag]`, then the optional `array index [tag + 1]`.
fn reference(
    body: &[u8],
    at: usize,
    tag: u8,
) -> Result<(Prop, Option<u32>, usize), bacnet_types::error::Error> {
    const WHAT: &str = "property reference";
    let (property, at) = decode_ctx_unsigned::<u32>(body, at, tag, WHAT)?;
    let (index, at) = decode_optional_ctx(body, at, tag + 1, WHAT, decode_ctx_unsigned::<u32>)?;
    Ok((Prop::from_raw(property), index, at))
}

fn put_reference(
    w: &mut Writer<'_>,
    tag: u8,
    property: Prop,
    index: Option<u32>,
) -> Result<(), SinkFull> {
    encode_ctx_unsigned_to_sink(w, tag, property.to_raw().into())?;
    if let Some(index) = index {
        encode_ctx_unsigned_to_sink(w, tag + 1, index.into())?;
    }
    Ok(())
}

fn put_error(w: &mut Writer<'_>, class: ErrorClass, code: ErrorCode) -> Result<(), SinkFull> {
    encode_app_enumerated_to_sink(w, class.to_raw().into())?;
    encode_app_enumerated_to_sink(w, code.to_raw().into()).map(drop)
}

fn abort(invoke: u8, reason: AbortReason, out: &mut [u8]) -> Result<usize, BufferTooSmall> {
    out.get_mut(..3)
        .ok_or(BufferTooSmall)?
        .copy_from_slice(&[0x71, invoke, reason.to_raw()]);
    Ok(3)
}

/// This device is not a broadcast manager and says so (Annex J.2).
fn refuse_management(
    request: &Bvll<'_>,
    from: SocketAddrV4,
    out: &mut [u8],
) -> Result<Option<Reply>, BufferTooSmall> {
    let code = match request {
        Bvll::WriteBroadcastDistributionTable(_) => {
            BvlcResultCode::WRITE_BROADCAST_DISTRIBUTION_TABLE_NAK
        }
        Bvll::ReadBroadcastDistributionTable => {
            BvlcResultCode::READ_BROADCAST_DISTRIBUTION_TABLE_NAK
        }
        Bvll::RegisterForeignDevice { .. } => BvlcResultCode::REGISTER_FOREIGN_DEVICE_NAK,
        Bvll::ReadForeignDeviceTable => BvlcResultCode::READ_FOREIGN_DEVICE_TABLE_NAK,
        Bvll::DeleteForeignDeviceTableEntry(_) => {
            BvlcResultCode::DELETE_FOREIGN_DEVICE_TABLE_ENTRY_NAK
        }
        Bvll::DistributeBroadcastToNetwork(_) => {
            BvlcResultCode::DISTRIBUTE_BROADCAST_TO_NETWORK_NAK
        }
        _ => return Ok(None),
    };
    let len = Bvll::BvlcResult(code)
        .encode_into(out)
        .map_err(|_| BufferTooSmall)?;
    Ok(Some(Reply { len, to: from }))
}
