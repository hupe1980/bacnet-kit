//! Reads of any number of properties in as few round trips as the device allows.
use super::{Client, Error, Refusal};
use crate::{
    ObjectIdentifier, ObjectType, PropertyIdentifier as Prop, PropertyRef, Value,
    apdu::{encode_read, read_reply, same_object},
};
use bacnet_services::rpm::{ReadPropertyMultipleACK, ReadPropertyMultipleRequest};
use bacnet_types::{
    constructed::{PropertyReference, ReadAccessSpecification},
    enums::{ConfirmedServiceChoice as Service, RejectReason},
};
use bytes::{Bytes, BytesMut};

/// The answer to one requested reference.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub reference: PropertyRef,
    pub result: Result<Value, Refusal>,
}

const MALFORMED: Error = Error::Invalid("the device sent a malformed ReadPropertyMultiple reply");

/// Smallest request size to assume when a device does not state its limit.
const CAUTIOUS_APDU: usize = 480;

impl Client {
    /// Read one property.
    pub fn read(&mut self, reference: PropertyRef) -> Result<Value, Error> {
        let body = self.request(Service::READ_PROPERTY, &encode_read(&reference))?;
        read_reply(&body, &reference).map(Value::decode)
    }

    /// Read any number of properties. Results keep the input order, and a
    /// refused property leaves the others available.
    ///
    /// Requests are split to fit the device. A device that refuses a batch gets
    /// smaller ones, down to single reads.
    pub fn read_many(&mut self, refs: &[PropertyRef]) -> Result<Vec<Reading>, Error> {
        if refs
            .iter()
            .any(|r| matches!(r.property, Prop::ALL | Prop::REQUIRED | Prop::OPTIONAL))
        {
            return Err(Error::Invalid(
                "name each property; all, required and optional are not supported",
            ));
        }
        let mut rows = Vec::with_capacity(refs.len());
        while rows.len() < refs.len() {
            let rest = &refs[rows.len()..];
            let mut size = rest.len().min(self.batch);
            if size > 1 {
                let max = self.max_apdu()?;
                while size > 1 && 4 + encode(&rest[..size])?.len() > max {
                    size -= size.div_ceil(4).min(size - 1);
                }
            }
            if size == 1 {
                let result = match self.read(rest[0]) {
                    Ok(value) => Ok(value),
                    Err(Error::Refused(refusal)) => Err(refusal),
                    Err(e) => return Err(e),
                };
                rows.push(Reading {
                    reference: rest[0],
                    result,
                });
                continue;
            }
            let part = &rest[..size];
            match self.request(Service::READ_PROPERTY_MULTIPLE, &encode(part)?) {
                Ok(body) => rows.extend(decode(&body.into(), part)?),
                Err(Error::Refused(Refusal::Reject(RejectReason::UNRECOGNIZED_SERVICE))) => {
                    self.batch = 1;
                }
                Err(Error::Refused(_)) => self.batch = size / 2,
                Err(e) => return Err(e),
            }
        }
        Ok(rows)
    }

    /// The largest request the device accepts, asked once.
    pub(super) fn max_apdu(&mut self) -> Result<usize, Error> {
        if let Some(max) = self.max_apdu {
            return Ok(max);
        }
        let reference = PropertyRef::new(this_device(), Prop::MAX_APDU_LENGTH_ACCEPTED);
        let max = match self.read(reference) {
            Ok(Value::Unsigned(n)) if n >= 50 => (n as usize).min(crate::apdu::MAX_APDU),
            Ok(_) | Err(Error::Refused(_) | Error::Invalid(_)) => CAUTIOUS_APDU,
            Err(e) => return Err(e),
        };
        self.max_apdu = Some(max);
        Ok(max)
    }
}

/// Device 4194303 addresses the device that receives the request.
pub(super) fn this_device() -> ObjectIdentifier {
    ObjectIdentifier::new(ObjectType::DEVICE, ObjectIdentifier::WILDCARD_INSTANCE)
        .expect("the wildcard is in range")
}

fn groups(refs: &[PropertyRef]) -> impl Iterator<Item = &[PropertyRef]> {
    refs.chunk_by(|a, b| a.object == b.object)
}

fn encode(refs: &[PropertyRef]) -> Result<BytesMut, Error> {
    let request = ReadPropertyMultipleRequest {
        list_of_read_access_specs: groups(refs)
            .map(|group| ReadAccessSpecification {
                object_identifier: group[0].object,
                list_of_property_references: group
                    .iter()
                    .map(|r| PropertyReference {
                        property_identifier: r.property,
                        property_array_index: r.index,
                    })
                    .collect(),
            })
            .collect(),
    };
    let mut body = BytesMut::new();
    request
        .encode(&mut body)
        .map_err(|_| Error::Invalid("the property references cannot be encoded"))?;
    Ok(body)
}

fn decode(body: &Bytes, refs: &[PropertyRef]) -> Result<Vec<Reading>, Error> {
    let ack = ReadPropertyMultipleACK::decode(body).map_err(|_| MALFORMED)?;
    let mut rows = Vec::with_capacity(refs.len());
    let mut objects = ack.list_of_read_access_results.into_iter();
    for group in groups(refs) {
        let object = objects.next().ok_or(MALFORMED)?;
        if !same_object(group[0].object, object.object_identifier)
            || object.list_of_results.len() != group.len()
        {
            return Err(MALFORMED);
        }
        for (reference, got) in group.iter().zip(object.list_of_results) {
            if (reference.property, reference.index)
                != (got.property_identifier, got.property_array_index)
            {
                return Err(MALFORMED);
            }
            let result = match (got.property_value, got.error) {
                (Some(value), None) => Ok(Value::decode(&value)),
                (None, Some((class, code))) => Err(Refusal::Error { class, code }),
                _ => return Err(MALFORMED),
            };
            rows.push(Reading {
                reference: *reference,
                result,
            });
        }
    }
    if objects.next().is_some() {
        return Err(MALFORMED);
    }
    Ok(rows)
}
