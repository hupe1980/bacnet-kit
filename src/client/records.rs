//! Trend logs, active events and files. Read only.
use super::{Client, Error};
use crate::{
    ObjectIdentifier, ObjectType, PropertyIdentifier as Prop, PropertyRef, StatusFlags, Value,
};
use bacnet_encoding::constructed::decode_log_record;
use bacnet_services::{
    alarm_event::{GetEventInformationAck, GetEventInformationRequest},
    file::{AtomicReadFileAck, AtomicReadFileRequest, FileAccessMethod, FileReadAckMethod},
    read_range::{RangeSpec, ReadRangeAck, ReadRangeRequest},
};
use bacnet_types::{
    bitstring::{EventTransitionBits, LogStatus},
    constructed::LogDatum,
    enums::{ConfirmedServiceChoice as Service, ErrorClass, ErrorCode, EventState, NotifyType},
    primitives::{BACnetTimeStamp, Date, Time},
};
use bytes::BytesMut;

const NO_PROGRESS: Error = Error::Invalid("the device repeats itself instead of continuing");

/// What a trend log stored at one time.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum LogContent {
    Value(Value),
    /// Logging itself changed. This is not a measurement.
    Status(LogStatus),
    /// The device clock moved by this many seconds; 0 if unknown.
    ClockChange(f32),
    /// The device could not read the logged property.
    Failure {
        class: ErrorClass,
        code: ErrorCode,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Local time of the device.
    pub date: Date,
    pub time: Time,
    pub content: LogContent,
    pub status: Option<StatusFlags>,
}

/// The newest records of a trend log, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    pub records: Vec<Record>,
    /// Records in the device's buffer when the retrieval began.
    pub available: u32,
    /// The device logged during the retrieval. If its buffer was full, records
    /// moved and some may be missing here.
    pub moved: bool,
}

/// An object that is not normal, or has transitions nobody acknowledged.
#[derive(Debug, Clone, PartialEq)]
pub struct Alarm {
    pub object: ObjectIdentifier,
    pub state: EventState,
    pub notify_type: NotifyType,
    /// Transitions to off-normal, fault and normal that wait for acknowledgement.
    pub unacknowledged: EventTransitionBits,
    /// When the object last went off-normal, to fault and to normal.
    pub times: [Timestamp; 3],
    /// Priorities for the same three transitions; 0 is the most urgent.
    pub priorities: [u32; 3],
}
/// A device timestamp: a time, a date and time, or a sequence number.
pub type Timestamp = BACnetTimeStamp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    Stream(Vec<u8>),
    Records(Vec<Vec<u8>>),
}

impl Client {
    /// Read the newest `last` records of a Trend Log.
    pub fn trend(&mut self, log: ObjectIdentifier, last: u32) -> Result<Trend, Error> {
        if log.object_type() != ObjectType::TREND_LOG {
            return Err(Error::Invalid("expected a trend-log object"));
        }
        let available = self.number(log, Prop::RECORD_COUNT)?;
        let logged_before = self.number(log, Prop::TOTAL_RECORD_COUNT).ok();
        let mut position = available.saturating_sub(last) + 1;
        let mut records = Vec::new();
        while position <= available {
            // Ask for a modest part; the device may return less.
            let count = (available - position + 1).min(100);
            let mut body = BytesMut::new();
            ReadRangeRequest {
                object_identifier: log,
                property_identifier: Prop::LOG_BUFFER,
                property_array_index: None,
                range: Some(RangeSpec::ByPosition {
                    reference_index: position.into(),
                    count: count as i32,
                }),
            }
            .encode(&mut body)
            .map_err(|_| Error::Invalid("the range cannot be encoded"))?;
            let reply = self.request(Service::READ_RANGE, &body)?;
            let part = decode_records(&reply, log)?;
            if part.is_empty() {
                // The buffer was cleared, or shrank, since the count was read.
                break;
            }
            if part.len() > count as usize {
                return Err(Error::Invalid(
                    "the device sent more records than requested",
                ));
            }
            position += part.len() as u32;
            records.extend(part);
        }
        let moved = logged_before != self.number(log, Prop::TOTAL_RECORD_COUNT).ok();
        Ok(Trend {
            records,
            available,
            moved,
        })
    }

    fn number(&mut self, object: ObjectIdentifier, property: Prop) -> Result<u32, Error> {
        self.read(PropertyRef::new(object, property))?
            .as_u32()
            .ok_or(Error::Invalid("the device sent a value of the wrong type"))
    }

    /// Every object with an active or unacknowledged event, up to `max`.
    pub fn alarms(&mut self, max: usize) -> Result<Vec<Alarm>, Error> {
        let mut alarms: Vec<Alarm> = Vec::new();
        loop {
            let mut body = BytesMut::new();
            GetEventInformationRequest {
                last_received_object_identifier: alarms.last().map(|a| a.object),
            }
            .encode(&mut body);
            let reply = self.request(Service::GET_EVENT_INFORMATION, &body)?;
            let ack = GetEventInformationAck::decode(&reply)
                .map_err(|_| Error::Invalid("the device sent a malformed event summary"))?;
            if ack.more_events && ack.list_of_event_summaries.is_empty() {
                return Err(NO_PROGRESS);
            }
            for summary in ack.list_of_event_summaries {
                let object = summary.object_identifier;
                if alarms.iter().any(|a| a.object == object) {
                    return Err(NO_PROGRESS);
                }
                if alarms.len() == max {
                    return Err(Error::Limit(
                        "the device has more events than the limit allows",
                    ));
                }
                alarms.push(Alarm {
                    object,
                    state: summary.event_state,
                    notify_type: summary.notify_type,
                    unacknowledged: !summary.acknowledged_transitions,
                    times: summary.event_timestamps,
                    priorities: summary.event_priorities,
                });
            }
            if !ack.more_events {
                return Ok(alarms);
            }
        }
    }

    /// Read a complete file of at most `max` octets.
    pub fn read_file(&mut self, file: ObjectIdentifier, max: usize) -> Result<FileContent, Error> {
        const METHOD: Error = Error::Invalid("the device sent a malformed file reply");
        const LONG: Error = Error::Limit("the file is larger than the limit allows");
        if file.object_type() != ObjectType::FILE {
            return Err(Error::Invalid("expected a file object"));
        }
        let by_record = PropertyRef::new(file, Prop::FILE_ACCESS_METHOD);
        // 0 is record access, 1 is stream access.
        let by_record = self.read(by_record)? == Value::Enumerated(0);
        // Leave room for headers in a reply that is not segmented.
        let chunk = self.max_apdu()?.saturating_sub(24).max(16) as u32;
        let (mut stream, mut records, mut size) = (Vec::new(), Vec::new(), 0);
        loop {
            let position = if by_record {
                records.len()
            } else {
                stream.len()
            };
            let position = i32::try_from(position).map_err(|_| LONG)?;
            let access = if by_record {
                FileAccessMethod::Record {
                    file_start_record: position,
                    requested_record_count: 1,
                }
            } else {
                FileAccessMethod::Stream {
                    file_start_position: position,
                    requested_octet_count: chunk,
                }
            };
            let mut body = BytesMut::new();
            AtomicReadFileRequest {
                file_identifier: file,
                access,
            }
            .encode(&mut body);
            let reply = self.request(Service::ATOMIC_READ_FILE, &body)?;
            let ack = AtomicReadFileAck::decode(&reply).map_err(|_| METHOD)?;
            let received = match ack.access {
                FileReadAckMethod::Stream {
                    file_start_position,
                    file_data,
                } if !by_record && file_start_position == position => {
                    let n = file_data.len();
                    stream.extend_from_slice(&file_data);
                    n
                }
                FileReadAckMethod::Record {
                    file_start_record,
                    file_record_data,
                    ..
                } if by_record && file_start_record == position => {
                    let n = file_record_data.iter().map(|r| r.len().max(1)).sum();
                    records.extend(file_record_data.iter().map(|r| r.to_vec()));
                    n
                }
                _ => return Err(METHOD),
            };
            size += received;
            if size > max {
                return Err(LONG);
            }
            if ack.end_of_file {
                return Ok(if by_record {
                    FileContent::Records(records)
                } else {
                    FileContent::Stream(stream)
                });
            }
            if received == 0 {
                return Err(NO_PROGRESS);
            }
        }
    }
}

fn decode_records(reply: &[u8], log: ObjectIdentifier) -> Result<Vec<Record>, Error> {
    const MALFORMED: Error = Error::Invalid("the device sent malformed log records");
    let ack = ReadRangeAck::decode(reply).map_err(|_| MALFORMED)?;
    if (ack.object_identifier, ack.property_identifier) != (log, Prop::LOG_BUFFER) {
        return Err(MALFORMED);
    }
    let mut records = Vec::new();
    let mut at = 0;
    while at < ack.item_data.len() {
        let (record, end) = decode_log_record(&ack.item_data, at).map_err(|_| MALFORMED)?;
        if end <= at {
            return Err(MALFORMED);
        }
        at = end;
        let content = match record.log_datum {
            LogDatum::LogStatus(status) => LogContent::Status(status),
            LogDatum::BooleanValue(v) => LogContent::Value(Value::Boolean(v)),
            LogDatum::RealValue(v) => LogContent::Value(Value::Real(v)),
            LogDatum::EnumValue(v) => LogContent::Value(match u32::try_from(v) {
                Ok(v) => Value::Enumerated(v),
                Err(_) => Value::Unsigned(v),
            }),
            LogDatum::UnsignedValue(v) => LogContent::Value(Value::Unsigned(v)),
            LogDatum::SignedValue(v) => {
                LogContent::Value(Value::Signed(v.try_into().map_err(|_| MALFORMED)?))
            }
            LogDatum::BitstringValue { unused_bits, data } => {
                LogContent::Value(Value::BitString { unused_bits, data })
            }
            LogDatum::NullValue => LogContent::Value(Value::Null),
            LogDatum::Failure {
                error_class: class,
                error_code: code,
            } => LogContent::Failure { class, code },
            LogDatum::TimeChange(seconds) => LogContent::ClockChange(seconds),
            LogDatum::AnyValue(octets) => LogContent::Value(Value::decode(&octets)),
            LogDatum::Opaque(_) => return Err(MALFORMED),
        };
        records.push(Record {
            date: record.date,
            time: record.time,
            content,
            status: record.status_flags,
        });
    }
    if records.len() != ack.item_count as usize {
        return Err(MALFORMED);
    }
    Ok(records)
}
