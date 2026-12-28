//! Device identity, object lists and point summaries.
use super::{Client, Error, Refusal, batch::this_device};
use crate::{
    ObjectIdentifier, ObjectType, PropertyIdentifier as Prop, PropertyRef, StatusFlags, Value,
};
use bacnet_services::who_is::IAmRequest;
use std::time::Instant;

/// What a device says about itself. Fields it refuses are `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub instance: u32,
    pub name: Option<String>,
    pub vendor_id: Option<u32>,
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub software: Option<String>,
    pub protocol_revision: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryEntry {
    pub object: ObjectIdentifier,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    pub device: u32,
    pub objects: Vec<InventoryEntry>,
}

/// One object with the context needed to judge its value.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub object: ObjectIdentifier,
    pub name: Option<String>,
    pub value: Result<Value, Refusal>,
    /// Engineering units of an analog point.
    pub units: Option<Value>,
    /// Text for the current state of a binary or multi-state point.
    pub state: Option<String>,
    /// `None` when the object has no readable Status_Flags. Check the flags
    /// before trusting the value.
    pub status: Option<StatusFlags>,
    /// When the reply with the value arrived.
    pub observed_at: Instant,
}

pub(super) fn status_flags(value: &Value) -> Option<StatusFlags> {
    match value {
        Value::BitString {
            unused_bits: 4,
            data,
        } if data.len() == 1 => Some(StatusFlags::from_bits_truncate(data[0] >> 4)),
        _ => None,
    }
}

fn text(value: Option<Value>) -> Option<String> {
    match value {
        Some(Value::CharacterString(text)) => Some(text),
        _ => None,
    }
}

const ANALOG: &[ObjectType] = &[
    ObjectType::ANALOG_INPUT,
    ObjectType::ANALOG_OUTPUT,
    ObjectType::ANALOG_VALUE,
];
const BINARY: &[ObjectType] = &[
    ObjectType::BINARY_INPUT,
    ObjectType::BINARY_OUTPUT,
    ObjectType::BINARY_VALUE,
];
const MULTI_STATE: &[ObjectType] = &[
    ObjectType::MULTI_STATE_INPUT,
    ObjectType::MULTI_STATE_OUTPUT,
    ObjectType::MULTI_STATE_VALUE,
];

impl Client {
    /// The Device object of the connected device.
    pub fn device(&mut self) -> Result<ObjectIdentifier, Error> {
        if let Some(device) = self.device {
            return Ok(device);
        }
        let reference = PropertyRef::new(this_device(), Prop::OBJECT_IDENTIFIER);
        let device = match self.read(reference) {
            Ok(Value::ObjectIdentifier(id)) if concrete_device(id) => id,
            Ok(_) | Err(Error::Refused(_) | Error::Invalid(_)) => self.ask_identity()?,
            Err(e) => return Err(e),
        };
        self.device = Some(device);
        Ok(device)
    }

    /// Directed Who-Is, for devices that do not know the Device wildcard.
    fn ask_identity(&mut self) -> Result<ObjectIdentifier, Error> {
        use super::link::{BUFFER, Received};
        let mut packet = [0; BUFFER];
        for _ in 0..=self.retries {
            self.link.send(&[0x10, 8], false)?;
            let due = Instant::now() + self.timeout;
            while Instant::now() < due {
                if let Received::Apdu([0x10, 0, body @ ..]) = self.link.receive(&mut packet, due)?
                    && let Ok(announced) = IAmRequest::decode(body)
                    && concrete_device(announced.object_identifier)
                {
                    return Ok(announced.object_identifier);
                }
            }
        }
        Err(Error::Invalid(
            "the device does not state its instance; read it by instance instead",
        ))
    }

    pub fn identity(&mut self) -> Result<Identity, Error> {
        let device = self.device()?;
        let refs = [
            Prop::OBJECT_NAME,
            Prop::VENDOR_IDENTIFIER,
            Prop::VENDOR_NAME,
            Prop::MODEL_NAME,
            Prop::FIRMWARE_REVISION,
            Prop::APPLICATION_SOFTWARE_VERSION,
            Prop::PROTOCOL_REVISION,
        ]
        .map(|property| PropertyRef::new(device, property));
        let mut rows = self.read_many(&refs)?.into_iter().map(|r| r.result.ok());
        let mut next = || rows.next().flatten();
        Ok(Identity {
            instance: device.instance_number(),
            name: text(next()),
            vendor_id: next().and_then(|v| v.as_u32()),
            vendor: text(next()),
            model: text(next()),
            firmware: text(next()),
            software: text(next()),
            protocol_revision: next().and_then(|v| v.as_u32()),
        })
    }

    /// Every object of the device with its name. Fails with [`Error::Limit`]
    /// if the device lists more than `max` objects.
    pub fn inventory(&mut self, max: usize) -> Result<Inventory, Error> {
        const LIST: Error = Error::Invalid("the device sent an invalid object list");
        let device = self.device()?;
        let list = PropertyRef::new(device, Prop::OBJECT_LIST);
        let count = match self.read(list.at(0))? {
            Value::Unsigned(n) => n,
            _ => return Err(LIST),
        };
        if count > max as u64 {
            return Err(Error::Limit(
                "the device has more objects than the limit allows",
            ));
        }
        let count = u32::try_from(count).map_err(|_| LIST)?;
        // The whole list takes one round trip if the device can segment.
        let items = match self.read(list) {
            Ok(Value::List(items)) => items,
            Ok(item @ Value::ObjectIdentifier(_)) => vec![item],
            Ok(_) => return Err(LIST),
            Err(Error::Refused(_)) => {
                let refs: Vec<_> = (1..=count).map(|i| list.at(i)).collect();
                self.read_many(&refs)?
                    .into_iter()
                    .map(|row| row.result.map_err(Error::Refused))
                    .collect::<Result<_, _>>()?
            }
            Err(e) => return Err(e),
        };
        if items.len() > max {
            return Err(Error::Limit(
                "the device has more objects than the limit allows",
            ));
        }
        let objects = items
            .into_iter()
            .map(|item| match item {
                Value::ObjectIdentifier(id) => Ok(id),
                _ => Err(LIST),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let refs: Vec<_> = objects
            .iter()
            .map(|id| PropertyRef::new(*id, Prop::OBJECT_NAME))
            .collect();
        let names = self.read_many(&refs)?;
        Ok(Inventory {
            device: device.instance_number(),
            objects: objects
                .into_iter()
                .zip(names)
                .map(|(object, row)| InventoryEntry {
                    object,
                    name: text(row.result.ok()),
                })
                .collect(),
        })
    }

    /// Value, unit or state text, and status of one object.
    pub fn point(&mut self, object: ObjectIdentifier) -> Result<Point, Error> {
        self.points(&[object])?
            .pop()
            .ok_or(Error::Invalid("the device sent no result"))
    }

    /// Like [`Client::point`] for many objects, sharing round trips.
    pub fn points(&mut self, objects: &[ObjectIdentifier]) -> Result<Vec<Point>, Error> {
        let mut points = Vec::with_capacity(objects.len());
        // Bounded groups keep `observed_at` close to the reply.
        for group in objects.chunks(8) {
            self.point_group(group, &mut points)?;
        }
        Ok(points)
    }

    fn point_group(
        &mut self,
        objects: &[ObjectIdentifier],
        points: &mut Vec<Point>,
    ) -> Result<(), Error> {
        let refs: Vec<_> = objects
            .iter()
            .flat_map(|object| {
                let kind = object.object_type();
                let context: &[Prop] = if ANALOG.contains(&kind) {
                    &[Prop::UNITS]
                } else if BINARY.contains(&kind) {
                    &[Prop::INACTIVE_TEXT, Prop::ACTIVE_TEXT]
                } else {
                    &[]
                };
                [Prop::PRESENT_VALUE, Prop::STATUS_FLAGS, Prop::OBJECT_NAME]
                    .iter()
                    .chain(context)
                    .map(|p| PropertyRef::new(*object, *p))
            })
            .collect();
        let mut rows = self.read_many(&refs)?.into_iter();
        let observed_at = Instant::now();
        let mut state_texts = Vec::new();
        for &object in objects {
            const ORDER: Error = Error::Invalid("the device sent too few results");
            let mut next = || rows.next().map(|row| row.result).ok_or(ORDER);
            let kind = object.object_type();
            let value = next()?;
            let status = next()?.ok().as_ref().and_then(status_flags);
            let name = text(next()?.ok());
            let mut units = None;
            let mut state = None;
            if ANALOG.contains(&kind) {
                units = next()?.ok();
            } else if BINARY.contains(&kind) {
                let [inactive, active] = [next()?, next()?];
                state = match value {
                    Ok(Value::Enumerated(0)) => text(inactive.ok()),
                    Ok(Value::Enumerated(1)) => text(active.ok()),
                    _ => None,
                };
            } else if MULTI_STATE.contains(&kind)
                && let Ok(Value::Unsigned(n)) = value
                && let Ok(n @ 1..) = u32::try_from(n)
            {
                let reference = PropertyRef::new(object, Prop::STATE_TEXT).at(n);
                state_texts.push((points.len(), reference));
            }
            points.push(Point {
                object,
                name,
                value,
                units,
                state,
                status,
                observed_at,
            });
        }
        let refs: Vec<_> = state_texts.iter().map(|(_, r)| *r).collect();
        for ((at, _), row) in state_texts.iter().zip(self.read_many(&refs)?) {
            points[*at].state = text(row.result.ok());
        }
        Ok(())
    }
}

fn concrete_device(id: ObjectIdentifier) -> bool {
    id.object_type() == ObjectType::DEVICE
        && id.instance_number() != ObjectIdentifier::WILDCARD_INSTANCE
}
