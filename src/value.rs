//! Property references and decoded property values.
use crate::{ObjectIdentifier, ObjectType, PropertyIdentifier, client::Error};
use bacnet_encoding::primitives::{decode_application_value, encode_property_value};
use bacnet_types::{
    enums::{BinaryPV, EngineeringUnits, LifeSafetyState, resolve_bits, resolve_enum},
    primitives::{Date, PropertyValue, Time},
};
use bytes::BytesMut;
use std::{
    fmt::{self, Write as _},
    str::FromStr,
};

const SHORT_TYPES: &[(&str, ObjectType)] = &[
    ("ai", ObjectType::ANALOG_INPUT),
    ("ao", ObjectType::ANALOG_OUTPUT),
    ("av", ObjectType::ANALOG_VALUE),
    ("bi", ObjectType::BINARY_INPUT),
    ("bo", ObjectType::BINARY_OUTPUT),
    ("bv", ObjectType::BINARY_VALUE),
    ("msi", ObjectType::MULTI_STATE_INPUT),
    ("mso", ObjectType::MULTI_STATE_OUTPUT),
    ("msv", ObjectType::MULTI_STATE_VALUE),
    ("dev", ObjectType::DEVICE),
];

/// Write a standard name such as `PRESENT_VALUE` as `present-value`.
pub(crate) fn kebab(name: impl fmt::Display) -> String {
    name.to_string().to_ascii_lowercase().replace('_', "-")
}

/// Replace characters that could move the cursor or reorder a terminal line.
pub(crate) fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // Bidirectional controls can make a terminal show text in another order.
        if c.is_control()
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            let _ = write!(out, "{}", c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// Text form of an object identifier, for example `analog-input:1`.
pub fn object_name(object: ObjectIdentifier) -> String {
    format!(
        "{}:{}",
        kebab(object.object_type()),
        object.instance_number()
    )
}

/// Parse `TYPE:INSTANCE`. The type is a standard name, a short name such as
/// `ai`, or a number. Instance 4194303 addresses "this device" and is accepted
/// for Device only.
pub fn parse_object(text: &str) -> Result<ObjectIdentifier, Error> {
    const SHAPE: Error = Error::Invalid("expected TYPE:INSTANCE, for example ai:1");
    let (kind, instance) = text.split_once(':').ok_or(SHAPE)?;
    let instance: u32 = instance.parse().map_err(|_| SHAPE)?;
    let kind = SHORT_TYPES
        .iter()
        .find(|(short, _)| short.eq_ignore_ascii_case(kind))
        .map(|(_, t)| *t)
        .or_else(|| kind.parse().ok())
        .or_else(|| kind.parse().ok().map(ObjectType::from_raw))
        .ok_or(Error::Invalid(
            "unknown object type; use a standard name, ai/ao/av/bi/bo/bv/msi/mso/msv/dev, or a number",
        ))?;
    let id = ObjectIdentifier::new(kind, instance)
        .map_err(|_| Error::Invalid("object instance must be at most 4194302"))?;
    if instance == ObjectIdentifier::WILDCARD_INSTANCE && kind != ObjectType::DEVICE {
        return Err(Error::Invalid("object instance must be at most 4194302"));
    }
    Ok(id)
}

/// One property of one object, optionally one array element.
///
/// ```
/// use bacnet_kit::PropertyRef;
/// let units: PropertyRef = "ai:1/units".parse()?;
/// assert_eq!(units.to_string(), "analog-input:1/units");
/// let second: PropertyRef = "dev:123/object-list/2".parse()?;
/// assert_eq!(second.index, Some(2));
/// # Ok::<(), bacnet_kit::client::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PropertyRef {
    pub object: ObjectIdentifier,
    pub property: PropertyIdentifier,
    pub index: Option<u32>,
}
impl PropertyRef {
    pub const fn new(object: ObjectIdentifier, property: PropertyIdentifier) -> Self {
        Self {
            object,
            property,
            index: None,
        }
    }
    /// Select one array element. Index 0 is the element count.
    pub const fn at(mut self, index: u32) -> Self {
        self.index = Some(index);
        self
    }
}
impl fmt::Display for PropertyRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", object_name(self.object), kebab(self.property))?;
        self.index.map_or(Ok(()), |i| write!(f, "/{i}"))
    }
}
impl FromStr for PropertyRef {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        let mut parts = text.split('/');
        let object = parse_object(parts.next().unwrap_or_default())?;
        let name = parts.next().ok_or(Error::Invalid(
            "expected TYPE:INSTANCE/PROPERTY, for example ai:1/present-value",
        ))?;
        let property = name
            .parse()
            .ok()
            .or_else(|| name.parse().ok().map(PropertyIdentifier::from_raw))
            .ok_or(Error::Invalid(
                "unknown property; use a standard name or a number",
            ))?;
        let index = parts
            .next()
            .map(|i| i.parse())
            .transpose()
            .map_err(|_| Error::Invalid("array index must be a number"))?;
        if parts.next().is_some() {
            return Err(Error::Invalid("a reference has at most three parts"));
        }
        Ok(Self {
            object,
            property,
            index,
        })
    }
}

/// A property value. Anything this crate cannot decode completely is kept as
/// [`Value::Raw`], with every octet the device sent.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Null,
    Boolean(bool),
    Unsigned(u64),
    Signed(i32),
    Real(f32),
    Double(f64),
    OctetString(Vec<u8>),
    CharacterString(String),
    BitString {
        unused_bits: u8,
        data: Vec<u8>,
    },
    Enumerated(u32),
    Date(Date),
    Time(Time),
    ObjectIdentifier(ObjectIdentifier),
    /// A list or array with any number of members except one.
    List(Vec<Value>),
    /// Tagged octets as received.
    Raw(Vec<u8>),
}
impl From<PropertyValue> for Value {
    fn from(value: PropertyValue) -> Self {
        match value {
            PropertyValue::Null => Self::Null,
            PropertyValue::Boolean(v) => Self::Boolean(v),
            PropertyValue::Unsigned(v) => Self::Unsigned(v),
            PropertyValue::Signed(v) => Self::Signed(v),
            PropertyValue::Real(v) => Self::Real(v),
            PropertyValue::Double(v) => Self::Double(v),
            PropertyValue::OctetString(v) => Self::OctetString(v),
            PropertyValue::CharacterString(v) => Self::CharacterString(v),
            PropertyValue::BitString { unused_bits, data } => Self::BitString { unused_bits, data },
            PropertyValue::Enumerated(v) => Self::Enumerated(v),
            PropertyValue::Date(v) => Self::Date(v),
            PropertyValue::Time(v) => Self::Time(v),
            PropertyValue::ObjectIdentifier(v) => Self::ObjectIdentifier(v),
            PropertyValue::List(v) => Self::List(v.into_iter().map(Into::into).collect()),
            PropertyValue::ApplicationData(octets) => Self::Raw(octets.to_vec()),
        }
    }
}
impl Value {
    /// Decode tagged octets.
    pub fn decode(octets: &[u8]) -> Self {
        let mut items = Vec::new();
        let mut at = 0;
        while at < octets.len() {
            match decode_application_value(octets, at) {
                Ok((value, end)) if end > at => {
                    items.push(value.into());
                    at = end;
                }
                _ => return Self::Raw(octets.to_vec()),
            }
        }
        if items.len() == 1 {
            items.remove(0)
        } else {
            Self::List(items)
        }
    }

    fn primitive(&self) -> Option<PropertyValue> {
        Some(match self {
            Self::Null => PropertyValue::Null,
            Self::Boolean(v) => PropertyValue::Boolean(*v),
            Self::Unsigned(v) => PropertyValue::Unsigned(*v),
            Self::Signed(v) => PropertyValue::Signed(*v),
            Self::Real(v) => PropertyValue::Real(*v),
            Self::Double(v) => PropertyValue::Double(*v),
            Self::OctetString(v) => PropertyValue::OctetString(v.clone()),
            Self::CharacterString(v) => PropertyValue::CharacterString(v.clone()),
            Self::BitString { unused_bits, data } => PropertyValue::BitString {
                unused_bits: *unused_bits,
                data: data.clone(),
            },
            Self::Enumerated(v) => PropertyValue::Enumerated(*v),
            Self::Date(v) => PropertyValue::Date(*v),
            Self::Time(v) => PropertyValue::Time(*v),
            Self::ObjectIdentifier(v) => PropertyValue::ObjectIdentifier(*v),
            Self::List(_) | Self::Raw(_) => return None,
        })
    }

    /// Encode as tagged octets.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        fn put(value: &Value, out: &mut BytesMut) -> Result<(), Error> {
            match value {
                Value::Raw(octets) => out.extend_from_slice(octets),
                Value::List(items) => {
                    for item in items {
                        put(item, out)?;
                    }
                }
                other => {
                    if let Some(value) = other.primitive() {
                        encode_property_value(out, &value)
                            .map_err(|_| Error::Invalid("value cannot be encoded"))?;
                    }
                }
            }
            Ok(())
        }
        let mut out = BytesMut::new();
        put(self, &mut out)?;
        Ok(out.to_vec())
    }

    /// The number in this value, if it is one.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Unsigned(v) => Some(*v as f64),
            Self::Signed(v) => Some(f64::from(*v)),
            Self::Real(v) => Some(f64::from(*v)),
            Self::Double(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::CharacterString(v) => Some(v),
            _ => None,
        }
    }
    pub(crate) fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Unsigned(v) => (*v).try_into().ok(),
            Self::Enumerated(v) => Some(*v),
            _ => None,
        }
    }

    /// Display this value with the names that belong to the property of this
    /// object type, for example `degrees-celsius` instead of 62 for Units.
    pub fn display(
        &self,
        object: ObjectType,
        property: PropertyIdentifier,
    ) -> impl fmt::Display + '_ {
        Named(self, Some((object, property)))
    }
    /// The standard name of an enumerated value.
    pub fn enumerated_name(
        &self,
        object: ObjectType,
        property: PropertyIdentifier,
    ) -> Option<String> {
        let Self::Enumerated(raw) = self else {
            return None;
        };
        // The meaning of these properties depends on the object type.
        if matches!(
            property,
            PropertyIdentifier::PRESENT_VALUE
                | PropertyIdentifier::RELINQUISH_DEFAULT
                | PropertyIdentifier::PRIORITY_ARRAY
        ) {
            let name = match object {
                ObjectType::BINARY_INPUT | ObjectType::BINARY_OUTPUT | ObjectType::BINARY_VALUE => {
                    BinaryPV::from_raw(*raw).name()
                }
                ObjectType::LIFE_SAFETY_POINT | ObjectType::LIFE_SAFETY_ZONE => {
                    LifeSafetyState::from_raw(*raw).name()
                }
                _ => None,
            };
            return name.map(kebab);
        }
        if property == PropertyIdentifier::UNITS {
            return EngineeringUnits::from_raw(*raw).name().map(kebab);
        }
        resolve_enum(property, &PropertyValue::Enumerated(*raw))
            .and_then(|e| e.name())
            .map(kebab)
    }
}

struct Named<'a>(&'a Value, Option<(ObjectType, PropertyIdentifier)>);
impl fmt::Display for Named<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let property = self.1;
        match self.0 {
            Value::Null => f.write_str("null"),
            Value::Boolean(v) => v.fmt(f),
            Value::Unsigned(v) => v.fmt(f),
            Value::Signed(v) => v.fmt(f),
            Value::Real(v) => v.fmt(f),
            Value::Double(v) => v.fmt(f),
            Value::OctetString(v) => hex(f, v),
            Value::CharacterString(v) => f.write_str(&printable(v)),
            Value::BitString { unused_bits, data } => {
                let named = property.and_then(|(_, p)| {
                    let raw = PropertyValue::BitString {
                        unused_bits: *unused_bits,
                        data: data.clone(),
                    };
                    resolve_bits(p, &raw)
                });
                if let Some(bits) = named {
                    // Upstream shows an empty set as `()`.
                    return f.write_str(&kebab(bits).replace("()", "none"));
                }
                let len = (data.len() * 8).saturating_sub((*unused_bits).into());
                for i in 0..len {
                    let set = data[i / 8] & (0x80 >> (i % 8)) != 0;
                    f.write_char(if set { '1' } else { '0' })?;
                }
                Ok(())
            }
            Value::Enumerated(v) => {
                match property.and_then(|(o, p)| self.0.enumerated_name(o, p)) {
                    Some(name) => f.write_str(&name),
                    None => v.fmt(f),
                }
            }
            Value::Date(d) => f.write_str(&date(d)),
            Value::Time(t) => f.write_str(&time(t)),
            Value::ObjectIdentifier(id) => f.write_str(&object_name(*id)),
            Value::List(items) => {
                f.write_char('[')?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    Named(item, property).fmt(f)?;
                }
                f.write_char(']')
            }
            Value::Raw(octets) => {
                f.write_str("raw ")?;
                hex(f, octets)
            }
        }
    }
}
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Named(self, None).fmt(f)
    }
}

fn hex(f: &mut fmt::Formatter<'_>, octets: &[u8]) -> fmt::Result {
    f.write_str("0x")?;
    octets.iter().try_for_each(|b| write!(f, "{b:02x}"))
}

/// ISO form of a date; `*` marks a field the device left unspecified.
pub(crate) fn date(d: &Date) -> String {
    let part = |v: u8| match v {
        Date::UNSPECIFIED => "*".into(),
        v => format!("{v:02}"),
    };
    let year = d.actual_year().map_or("*".into(), |y| y.to_string());
    format!("{year}-{}-{}", part(d.month), part(d.day))
}
pub(crate) fn time(t: &Time) -> String {
    let part = |v: u8| match v {
        Time::UNSPECIFIED => "*".into(),
        v => format!("{v:02}"),
    };
    let hundredths = match t.hundredths {
        Time::UNSPECIFIED | 0 => String::new(),
        h => format!(".{h:02}"),
    };
    format!(
        "{}:{}:{}{hundredths}",
        part(t.hour),
        part(t.minute),
        part(t.second)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_round_trip() {
        for (text, full) in [
            ("ai:1/present-value", "analog-input:1/present-value"),
            ("MSV:4/state-text/2", "multi-state-value:4/state-text/2"),
            ("dev:4194303/85", "device:4194303/present-value"),
            ("300:7/5000", "300:7/5000"),
        ] {
            let parsed: PropertyRef = text.parse().unwrap();
            assert_eq!(parsed.to_string(), full);
            assert_eq!(full.parse::<PropertyRef>().unwrap(), parsed);
        }
        for bad in [
            "",
            "ai",
            "ai:1",
            "ai:x/units",
            "zz:1/units",
            "ai:1/nope",
            "ai:4194303/units",
            "ai:4194304/units",
            "1024:1/units",
            "ai:1/units/x",
            "ai:1/units/1/2",
        ] {
            assert!(bad.parse::<PropertyRef>().is_err(), "{bad}");
        }
    }

    #[test]
    fn undecodable_octets_are_kept() {
        for raw in [
            &[0x44, 0x41][..],      // short REAL
            &[0x3e, 0x44],          // opening tag
            &[0x21, 5, 0x44, 0x41], // valid value, then a short one
        ] {
            assert_eq!(Value::decode(raw), Value::Raw(raw.to_vec()));
            assert_eq!(Value::decode(raw).encode().unwrap(), raw);
        }
        assert_eq!(Value::decode(&[]), Value::List(vec![]));
        let two = [0x21, 5, 0x21, 6];
        assert_eq!(Value::decode(&two).to_string(), "[5, 6]");
        assert_eq!(Value::decode(&two).encode().unwrap(), two);
    }

    #[test]
    fn device_text_cannot_control_the_terminal() {
        let hostile = Value::CharacterString("a\x1b[2J\r\n\u{202e}\u{9b}é".into());
        assert_eq!(
            hostile.to_string(),
            "a\\u{1b}[2J\\u{d}\\u{a}\\u{202e}\\u{9b}é"
        );
    }

    #[test]
    fn names_follow_the_property() {
        let units = Value::Enumerated(62);
        assert_eq!(
            units
                .display(ObjectType::ANALOG_INPUT, PropertyIdentifier::UNITS)
                .to_string(),
            "degrees-celsius"
        );
        assert_eq!(units.to_string(), "62");
        let flags = Value::BitString {
            unused_bits: 4,
            data: vec![0x40],
        };
        assert_eq!(
            flags
                .display(ObjectType::ANALOG_INPUT, PropertyIdentifier::STATUS_FLAGS)
                .to_string(),
            "fault"
        );
        assert_eq!(flags.to_string(), "0100");
    }
}
