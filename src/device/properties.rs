//! Property values, and which properties each object has (Protocol_Revision 14).
use super::{Device, Failure, MAX_APDU, Point, PointValue, UNKNOWN_OBJECT, Writer, property_error};
use crate::{ObjectIdentifier, ObjectType, PropertyIdentifier as Prop};
use bacnet_encoding::{primitives::*, sink::SinkFull};
use bacnet_types::enums::{ErrorCode, Segmentation};

/// The last revision that requires no Network Port object.
const PROTOCOL_REVISION: u64 = 14;

const DEVICE: &[Prop] = &[
    Prop::OBJECT_IDENTIFIER,
    Prop::OBJECT_NAME,
    Prop::OBJECT_TYPE,
    Prop::SYSTEM_STATUS,
    Prop::VENDOR_NAME,
    Prop::VENDOR_IDENTIFIER,
    Prop::MODEL_NAME,
    Prop::FIRMWARE_REVISION,
    Prop::APPLICATION_SOFTWARE_VERSION,
    Prop::PROTOCOL_VERSION,
    Prop::PROTOCOL_REVISION,
    Prop::PROTOCOL_SERVICES_SUPPORTED,
    Prop::PROTOCOL_OBJECT_TYPES_SUPPORTED,
    Prop::OBJECT_LIST,
    Prop::MAX_APDU_LENGTH_ACCEPTED,
    Prop::SEGMENTATION_SUPPORTED,
    Prop::APDU_TIMEOUT,
    Prop::NUMBER_OF_APDU_RETRIES,
    Prop::DEVICE_ADDRESS_BINDING,
    Prop::DATABASE_REVISION,
];
macro_rules! point_properties {
    ($($more:ident),*) => {
        &[
            Prop::OBJECT_IDENTIFIER, Prop::OBJECT_NAME, Prop::OBJECT_TYPE, Prop::PRESENT_VALUE,
            Prop::STATUS_FLAGS, Prop::EVENT_STATE, Prop::OUT_OF_SERVICE, $(Prop::$more),*
        ]
    };
}
const ANALOG: &[Prop] = point_properties!(UNITS);
const ANALOG_OUTPUT: &[Prop] = point_properties!(UNITS, PRIORITY_ARRAY, RELINQUISH_DEFAULT);
const BINARY_VALUE: &[Prop] = point_properties!();
const BINARY_INPUT: &[Prop] = point_properties!(POLARITY);
const BINARY_OUTPUT: &[Prop] = point_properties!(POLARITY, PRIORITY_ARRAY, RELINQUISH_DEFAULT);
const MULTI_STATE: &[Prop] = point_properties!(NUMBER_OF_STATES);
const MULTI_STATE_OUTPUT: &[Prop] =
    point_properties!(NUMBER_OF_STATES, PRIORITY_ARRAY, RELINQUISH_DEFAULT);

fn required(kind: ObjectType) -> &'static [Prop] {
    match kind {
        ObjectType::DEVICE => DEVICE,
        ObjectType::ANALOG_OUTPUT => ANALOG_OUTPUT,
        ObjectType::BINARY_INPUT => BINARY_INPUT,
        ObjectType::BINARY_OUTPUT => BINARY_OUTPUT,
        ObjectType::BINARY_VALUE => BINARY_VALUE,
        ObjectType::MULTI_STATE_INPUT | ObjectType::MULTI_STATE_VALUE => MULTI_STATE,
        ObjectType::MULTI_STATE_OUTPUT => MULTI_STATE_OUTPUT,
        _ => ANALOG,
    }
}

fn optional(point: &Point<'_>) -> &'static [Prop] {
    let commandable_value = point.slots.is_some()
        && matches!(
            point.object.object_type(),
            ObjectType::ANALOG_VALUE | ObjectType::BINARY_VALUE | ObjectType::MULTI_STATE_VALUE
        );
    let texts = !point.texts.is_empty();
    match (point.value, commandable_value) {
        (PointValue::Binary(_), true) if texts => &[
            Prop::RELIABILITY,
            Prop::INACTIVE_TEXT,
            Prop::ACTIVE_TEXT,
            Prop::PRIORITY_ARRAY,
            Prop::RELINQUISH_DEFAULT,
        ],
        (PointValue::Binary(_), false) if texts => {
            &[Prop::RELIABILITY, Prop::INACTIVE_TEXT, Prop::ACTIVE_TEXT]
        }
        (PointValue::State(_), true) => &[
            Prop::RELIABILITY,
            Prop::STATE_TEXT,
            Prop::PRIORITY_ARRAY,
            Prop::RELINQUISH_DEFAULT,
        ],
        (PointValue::State(_), false) => &[Prop::RELIABILITY, Prop::STATE_TEXT],
        (_, true) => &[
            Prop::RELIABILITY,
            Prop::PRIORITY_ARRAY,
            Prop::RELINQUISH_DEFAULT,
        ],
        (_, false) => &[Prop::RELIABILITY],
    }
}

/// Encode a whole array, its count (index 0), or one element.
fn array<T>(
    mut items: impl Iterator<Item = T>,
    index: Option<u32>,
    w: &mut Writer<'_>,
    mut put: impl FnMut(&mut Writer<'_>, T) -> Result<usize, SinkFull>,
) -> Result<(), Failure> {
    match index {
        None => items.try_for_each(|item| put(w, item).map(drop))?,
        Some(0) => {
            encode_app_unsigned_to_sink(w, items.count() as u64)?;
        }
        Some(i) => {
            let item = items
                .nth(i as usize - 1)
                .ok_or(property_error(ErrorCode::INVALID_ARRAY_INDEX))?;
            put(w, item)?;
        }
    }
    Ok(())
}

fn put_value(w: &mut Writer<'_>, value: PointValue) -> Result<usize, SinkFull> {
    match value {
        PointValue::Analog(v) => encode_app_real_to_sink(w, v),
        PointValue::Binary(v) => encode_app_enumerated_to_sink(w, v.into()),
        PointValue::State(v) => encode_app_unsigned_to_sink(w, v.into()),
    }
}

/// Bit string with the given bits set, `len` bits long.
fn put_bits(
    w: &mut Writer<'_>,
    len: usize,
    set: impl Iterator<Item = usize>,
) -> Result<usize, SinkFull> {
    let mut octets = [0u8; 7];
    for bit in set.filter(|bit| *bit < len) {
        octets[bit / 8] |= 0x80 >> (bit % 8);
    }
    let used = len.div_ceil(8);
    encode_app_bit_string_to_sink(w, (used * 8 - len) as u8, &octets[..used])
}

impl Device<'_, '_> {
    fn lists(
        &self,
        object: ObjectIdentifier,
    ) -> Result<(&'static [Prop], &'static [Prop]), Failure> {
        if object == self.id {
            return Ok((DEVICE, &[]));
        }
        let point = self
            .points
            .iter()
            .find(|p| p.object == object)
            .ok_or(UNKNOWN_OBJECT)?;
        Ok((required(object.object_type()), optional(point)))
    }

    /// Whether the object has the property. Fails for an unknown object.
    pub(super) fn has(&self, object: ObjectIdentifier, property: Prop) -> Result<bool, Failure> {
        let (required, optional) = self.lists(object)?;
        Ok(property == Prop::PROPERTY_LIST
            || required.contains(&property)
            || optional.contains(&property))
    }

    /// The properties behind ALL, REQUIRED and OPTIONAL. Property_List is not
    /// part of any of them (clause 15.7.3.1.2).
    pub(super) fn selected(
        &self,
        object: ObjectIdentifier,
        property: Prop,
    ) -> Option<(&'static [Prop], &'static [Prop])> {
        let (required, optional) = self.lists(object).ok()?;
        match property {
            Prop::ALL => Some((required, optional)),
            Prop::REQUIRED => Some((required, &[])),
            Prop::OPTIONAL => Some((&[], optional)),
            _ => None,
        }
    }

    pub(super) fn property(
        &self,
        object: ObjectIdentifier,
        property: Prop,
        index: Option<u32>,
        w: &mut Writer<'_>,
    ) -> Result<(), Failure> {
        if !self.has(object, property)? {
            return Err(property_error(ErrorCode::UNKNOWN_PROPERTY));
        }
        let point = self.points.iter().find(|p| p.object == object);
        match property {
            Prop::PROPERTY_LIST => {
                let (required, optional) = self.lists(object)?;
                // The first three are the identifier, name and type, which
                // Property_List leaves out.
                let listed = required.iter().skip(3).chain(optional);
                return array(listed, index, w, |w, p| {
                    encode_app_enumerated_to_sink(w, p.to_raw())
                });
            }
            Prop::OBJECT_LIST => {
                let ids = core::iter::once(self.id).chain(self.points.iter().map(|p| p.object));
                return array(ids, index, w, |w, id| encode_app_object_id_to_sink(w, &id));
            }
            Prop::PRIORITY_ARRAY => {
                let slots = point
                    .and_then(|p| p.slots.as_deref())
                    .ok_or(UNKNOWN_OBJECT)?;
                return array(slots.0.iter(), index, w, |w, slot| match slot {
                    Some(value) => put_value(w, *value),
                    None => encode_app_null_to_sink(w),
                });
            }
            Prop::STATE_TEXT => {
                let texts = point.map_or(&[][..], |p| p.texts);
                return array(texts.iter(), index, w, |w, text| {
                    encode_app_character_string_to_sink(w, text)
                });
            }
            _ if index.is_some() => {
                return Err(property_error(ErrorCode::PROPERTY_IS_NOT_AN_ARRAY));
            }
            _ => {}
        }
        match point {
            Some(point) => point_property(point, property, w),
            None => self.device_property(property, w),
        }
    }

    fn device_property(&self, property: Prop, w: &mut Writer<'_>) -> Result<(), Failure> {
        let info = &self.info;
        let text = |w: &mut Writer<'_>, text| encode_app_character_string_to_sink(w, text);
        match property {
            Prop::OBJECT_IDENTIFIER => encode_app_object_id_to_sink(w, &self.id),
            Prop::OBJECT_NAME => text(w, info.name),
            Prop::OBJECT_TYPE => encode_app_enumerated_to_sink(w, ObjectType::DEVICE.to_raw()),
            // 0 is operational.
            Prop::SYSTEM_STATUS => encode_app_enumerated_to_sink(w, 0),
            Prop::VENDOR_NAME => text(w, info.vendor_name),
            Prop::VENDOR_IDENTIFIER => encode_app_unsigned_to_sink(w, info.vendor_id.into()),
            Prop::MODEL_NAME => text(w, info.model),
            Prop::FIRMWARE_REVISION => text(w, info.firmware),
            Prop::APPLICATION_SOFTWARE_VERSION => text(w, info.software),
            Prop::PROTOCOL_VERSION => encode_app_unsigned_to_sink(w, 1),
            Prop::PROTOCOL_REVISION => encode_app_unsigned_to_sink(w, PROTOCOL_REVISION),
            Prop::PROTOCOL_SERVICES_SUPPORTED => {
                // ReadProperty, ReadPropertyMultiple, Who-Is, WriteProperty.
                let writable = self.points.iter().any(|p| p.slots.is_some());
                let services = [12, 14, 34].into_iter().chain(writable.then_some(15));
                put_bits(w, 41, services)
            }
            Prop::PROTOCOL_OBJECT_TYPES_SUPPORTED => {
                let kinds = self.points.iter().map(|p| p.object.object_type());
                let kinds = kinds.chain([ObjectType::DEVICE]);
                put_bits(w, 55, kinds.map(|kind| kind.to_raw() as usize))
            }
            Prop::MAX_APDU_LENGTH_ACCEPTED => encode_app_unsigned_to_sink(w, MAX_APDU.into()),
            Prop::SEGMENTATION_SUPPORTED => {
                encode_app_enumerated_to_sink(w, Segmentation::NO_SEGMENTATION.to_raw().into())
            }
            // This device sends no confirmed requests; these are the usual values.
            Prop::APDU_TIMEOUT => encode_app_unsigned_to_sink(w, 3000),
            Prop::NUMBER_OF_APDU_RETRIES => encode_app_unsigned_to_sink(w, 3),
            // An empty list has no octets.
            Prop::DEVICE_ADDRESS_BINDING => Ok(0),
            Prop::DATABASE_REVISION => {
                encode_app_unsigned_to_sink(w, info.database_revision.into())
            }
            _ => return Err(property_error(ErrorCode::UNKNOWN_PROPERTY)),
        }?;
        Ok(())
    }
}

fn point_property(point: &Point<'_>, property: Prop, w: &mut Writer<'_>) -> Result<(), Failure> {
    let text = |w: &mut Writer<'_>, at: usize| {
        encode_app_character_string_to_sink(w, point.texts.get(at).copied().unwrap_or_default())
    };
    match property {
        Prop::OBJECT_IDENTIFIER => encode_app_object_id_to_sink(w, &point.object),
        Prop::OBJECT_NAME => encode_app_character_string_to_sink(w, point.name),
        Prop::OBJECT_TYPE => encode_app_enumerated_to_sink(w, point.object.object_type().to_raw()),
        Prop::PRESENT_VALUE => put_value(w, point.value()),
        Prop::RELINQUISH_DEFAULT => put_value(w, point.value),
        Prop::STATUS_FLAGS => encode_app_bit_string_to_sink(w, 4, &[point.status().bits() << 4]),
        // This device detects no alarms: always normal.
        Prop::EVENT_STATE => encode_app_enumerated_to_sink(w, 0),
        Prop::OUT_OF_SERVICE => encode_app_boolean_to_sink(w, point.out_of_service()),
        // no-fault-detected or unreliable-other.
        Prop::RELIABILITY => encode_app_enumerated_to_sink(w, if point.fault() { 7 } else { 0 }),
        Prop::UNITS => encode_app_enumerated_to_sink(w, point.units.to_raw()),
        Prop::POLARITY => encode_app_enumerated_to_sink(w, 0),
        Prop::NUMBER_OF_STATES => encode_app_unsigned_to_sink(w, point.texts.len() as u64),
        Prop::INACTIVE_TEXT => text(w, 0),
        Prop::ACTIVE_TEXT => text(w, 1),
        _ => return Err(property_error(ErrorCode::UNKNOWN_PROPERTY)),
    }?;
    Ok(())
}
