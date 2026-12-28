//! Client side of the application layer header: one request, one answer.
use crate::{
    ObjectIdentifier, ObjectType, PropertyRef,
    client::{Error, Refusal},
};
use bacnet_encoding::primitives::{ApplicationValueRef, decode_application_value_ref};
use bacnet_services::read_property::{ReadPropertyAckRef, ReadPropertyRequest};
use bacnet_types::enums::{
    AbortReason, ConfirmedServiceChoice as Service, ErrorClass, ErrorCode, RejectReason,
};
use bytes::BytesMut;

/// Largest APDU on a B/IP or Secure Connect link.
pub(crate) const MAX_APDU: usize = 1476;
/// Reply segments the client accepts.
pub(crate) const MAX_SEGMENTS: u8 = 64;

pub(crate) fn request(invoke: u8, service: Service, body: &[u8], segmented_reply: bool) -> Vec<u8> {
    // Low nibble 5: replies of up to 1476 octets. High nibble 6: 64 segments.
    let [kind, limits] = if segmented_reply { [2, 0x65] } else { [0, 5] };
    let mut apdu = vec![kind, limits, invoke, service.to_raw()];
    apdu.extend_from_slice(body);
    apdu
}

pub(crate) enum Answer<'a> {
    Done,
    Body(&'a [u8]),
    Segment {
        number: u8,
        window: u8,
        more: bool,
        body: &'a [u8],
    },
    Refused(Refusal),
}

/// Interpret an APDU that answers `invoke` and `service`. Anything else is `None`.
pub(crate) fn answer(apdu: &[u8], invoke: u8, service: Service) -> Option<Answer<'_>> {
    let id = *apdu.get(1)?;
    if id != invoke {
        return None;
    }
    let service = service.to_raw();
    Some(match apdu {
        [0x20, _, s] if *s == service => Answer::Done,
        [0x30, _, s, body @ ..] if *s == service => Answer::Body(body),
        [kind @ (0x38 | 0x3c), _, number, window, s, body @ ..] if *s == service => {
            Answer::Segment {
                number: *number,
                window: *window,
                more: kind & 4 != 0,
                body,
            }
        }
        [0x50, _, s, body @ ..] if *s == service => {
            let (class, at) = enumerated(body, 0)?;
            let (code, _) = enumerated(body, at)?;
            Answer::Refused(Refusal::Error {
                class: ErrorClass::from_raw(class),
                code: ErrorCode::from_raw(code),
            })
        }
        [0x60, _, reason] => Answer::Refused(Refusal::Reject(RejectReason::from_raw(*reason))),
        [0x71, _, reason] => Answer::Refused(Refusal::Abort(AbortReason::from_raw(*reason))),
        _ => return None,
    })
}

fn enumerated(data: &[u8], at: usize) -> Option<(u16, usize)> {
    match decode_application_value_ref(data, at).ok()? {
        (ApplicationValueRef::Enumerated(v), end) => Some((v.try_into().ok()?, end)),
        _ => None,
    }
}

/// Whether `got` answers a request for `asked`. Any Device answers the Device
/// wildcard, including one that echoes the wildcard.
pub(crate) fn same_object(asked: ObjectIdentifier, got: ObjectIdentifier) -> bool {
    asked == got
        || (asked.object_type() == ObjectType::DEVICE
            && asked.instance_number() == ObjectIdentifier::WILDCARD_INSTANCE
            && got.object_type() == ObjectType::DEVICE)
}

pub(crate) fn encode_read(r: &PropertyRef) -> BytesMut {
    let mut body = BytesMut::new();
    ReadPropertyRequest {
        object_identifier: r.object,
        property_identifier: r.property,
        property_array_index: r.index,
    }
    .encode(&mut body);
    body
}

/// The value octets of a ReadProperty reply that answers `r`.
pub(crate) fn read_reply<'a>(body: &'a [u8], r: &PropertyRef) -> Result<&'a [u8], Error> {
    let ack = ReadPropertyAckRef::decode(body)
        .map_err(|_| Error::Invalid("the device sent a malformed ReadProperty reply"))?;
    if !same_object(r.object, ack.object_identifier)
        || (r.property, r.index) != (ack.property_identifier, ack.property_array_index)
    {
        return Err(Error::Invalid(
            "the device answered with a different property than requested",
        ));
    }
    Ok(ack.property_value)
}
