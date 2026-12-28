//! Results as text for people, or as one JSON object per line for programs.
use bacnet_kit::{
    ObjectType, PropertyIdentifier as Prop, StatusFlags, Value,
    client::{Alarm, Found, LogContent, Point, Reading, Record, Refusal, Timestamp},
    object_name,
};
use serde_json::{Map, Value as Json, json};
use std::{
    fmt::Display,
    io::{self, Write},
};

pub struct Output {
    json: bool,
}
impl Output {
    pub fn new(json: bool) -> Self {
        Self { json }
    }
    /// Print one result. Only the chosen form is built.
    pub fn row(
        &self,
        text: impl FnOnce() -> String,
        json: impl FnOnce() -> Json,
    ) -> io::Result<()> {
        let mut out = io::stdout().lock();
        if self.json {
            writeln!(out, "{}", json())?;
        } else {
            writeln!(out, "{}", text())?;
        }
        out.flush()
    }
    /// Print a line that only helps people.
    pub fn note(&self, text: impl Display) -> io::Result<()> {
        if self.json {
            return Ok(());
        }
        writeln!(io::stdout(), "{text}")
    }
}

/// Escape control characters in text from the device.
pub fn clean(text: &str) -> String {
    Value::CharacterString(text.into()).to_string()
}

fn standard_name(name: impl Display) -> String {
    name.to_string().to_ascii_lowercase().replace('_', "-")
}

pub fn value_json(value: &Value) -> Json {
    // Shortest decimal form, so 0.1 does not become 0.10000000149.
    let float = |text: String| {
        text.parse::<f64>().map_or(Json::Null, |v| match v {
            v if v.is_finite() => json!(v),
            _ => json!(text),
        })
    };
    match value {
        Value::Null => Json::Null,
        Value::Boolean(v) => json!(v),
        Value::Unsigned(v) => json!(v),
        Value::Signed(v) => json!(v),
        Value::Real(v) => float(v.to_string()),
        Value::Double(v) => float(v.to_string()),
        Value::Enumerated(v) => json!(v),
        Value::CharacterString(v) => json!(v),
        Value::List(items) => items.iter().map(value_json).collect(),
        other => json!(other.to_string()),
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Boolean(_) => "boolean",
        Value::Unsigned(_) => "unsigned",
        Value::Signed(_) => "signed",
        Value::Real(_) => "real",
        Value::Double(_) => "double",
        Value::OctetString(_) => "octet-string",
        Value::CharacterString(_) => "string",
        Value::BitString { .. } => "bit-string",
        Value::Enumerated(_) => "enumerated",
        Value::Date(_) => "date",
        Value::Time(_) => "time",
        Value::ObjectIdentifier(_) => "object",
        Value::List(_) => "list",
        _ => "raw",
    }
}

/// Adds `value`, `type` and, for named values, `name`; or `error`.
fn put_value(
    row: &mut Map<String, Json>,
    value: &Result<Value, Refusal>,
    object: ObjectType,
    property: Prop,
) {
    match value {
        Ok(value) => {
            row.insert("value".into(), value_json(value));
            row.insert("type".into(), type_name(value).into());
            if let Some(name) = value.enumerated_name(object, property) {
                row.insert("name".into(), name.into());
            }
        }
        Err(refusal) => {
            row.insert("error".into(), refusal.to_string().into());
        }
    }
}

fn flags_json(status: Option<StatusFlags>) -> Json {
    status.map_or(Json::Null, |s| {
        s.iter_names()
            .map(|(name, _)| standard_name(name))
            .collect()
    })
}

/// ` [fault, overridden]` for abnormal flags, otherwise nothing.
pub fn flags_text(status: Option<StatusFlags>) -> String {
    let names: Vec<_> = status
        .iter()
        .flat_map(StatusFlags::iter_names)
        .map(|(name, _)| standard_name(name))
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!("  [{}]", names.join(", "))
    }
}

pub fn point_text(p: &Point) -> String {
    let mut line = object_name(p.object);
    if let Some(name) = &p.name {
        line += &format!("  {}", clean(name));
    }
    match &p.value {
        Ok(value) => {
            line += &format!(
                "  {}",
                value.display(p.object.object_type(), Prop::PRESENT_VALUE)
            );
            if let Some(units) = &p.units {
                line += &format!(" {}", units.display(p.object.object_type(), Prop::UNITS));
            }
            if let Some(state) = &p.state {
                line += &format!(" ({})", clean(state));
            }
            line + &flags_text(p.status)
        }
        Err(refusal) => format!("{line}  {refusal}"),
    }
}

pub fn point_json(p: &Point) -> Json {
    let mut row = Map::new();
    row.insert("object".into(), object_name(p.object).into());
    row.insert("object_name".into(), json!(p.name));
    put_value(
        &mut row,
        &p.value,
        p.object.object_type(),
        Prop::PRESENT_VALUE,
    );
    let units = p
        .units
        .as_ref()
        .map(|u| u.display(p.object.object_type(), Prop::UNITS).to_string());
    row.insert("units".into(), json!(units));
    row.insert("state".into(), json!(p.state));
    row.insert("status".into(), flags_json(p.status));
    row.into()
}

pub fn reading_text(r: &Reading) -> String {
    match &r.result {
        Ok(value) => format!(
            "{}  {}",
            r.reference,
            value.display(r.reference.object.object_type(), r.reference.property)
        ),
        Err(refusal) => format!("{}  {refusal}", r.reference),
    }
}

pub fn reading_json(r: &Reading) -> Json {
    let mut row = Map::new();
    row.insert("reference".into(), r.reference.to_string().into());
    put_value(
        &mut row,
        &r.result,
        r.reference.object.object_type(),
        r.reference.property,
    );
    row.into()
}

/// The device in the form that every command accepts as a target.
pub fn found_target(f: &Found) -> String {
    let address = if f.address.port() == bacnet_kit::DEFAULT_UDP_PORT {
        f.address.ip().to_string()
    } else {
        f.address.to_string()
    };
    match f.station {
        Some(station) => format!("{station}@{address}"),
        None => address,
    }
}

pub fn found_json(f: &Found) -> Json {
    json!({
        "instance": f.instance,
        "target": found_target(f),
        "vendor_id": f.vendor_id,
        "max_apdu": f.max_apdu,
        "segmentation": standard_name(f.segmentation),
        "duplicate": f.duplicate,
    })
}

fn record_time(r: &Record) -> String {
    format!("{} {}", Value::Date(r.date), Value::Time(r.time))
}

pub fn record_text(r: &Record) -> String {
    let content = match &r.content {
        LogContent::Value(value) => value.to_string(),
        LogContent::Status(status) => {
            let names: Vec<_> = status.iter_names().map(|(n, _)| standard_name(n)).collect();
            if names.is_empty() {
                "(logging enabled)".into()
            } else {
                format!("({})", names.join(", "))
            }
        }
        LogContent::ClockChange(s) => format!("(clock changed by {s} s)"),
        LogContent::Failure { class, code } => {
            let (class, code) = (*class, *code);
            format!("({})", Refusal::Error { class, code })
        }
        _ => "(unknown record)".into(),
    };
    format!("{}  {content}{}", record_time(r), flags_text(r.status))
}

pub fn record_json(r: &Record) -> Json {
    let (kind, content) = match &r.content {
        LogContent::Value(value) => ("value", value_json(value)),
        LogContent::Status(status) => (
            "log_status",
            status.iter_names().map(|(n, _)| standard_name(n)).collect(),
        ),
        LogContent::ClockChange(s) => ("clock_change", value_json(&Value::Real(*s))),
        LogContent::Failure { class, code } => {
            let (class, code) = (*class, *code);
            ("error", json!(Refusal::Error { class, code }.to_string()))
        }
        _ => ("unknown", Json::Null),
    };
    json!({"time": record_time(r), kind: content, "status": flags_json(r.status)})
}

fn timestamp(t: &Timestamp) -> Option<String> {
    // A device writes a wildcard for a transition that never happened.
    let text = match t {
        Timestamp::Time(time) => Value::Time(*time).to_string(),
        Timestamp::SequenceNumber(n) => format!("sequence {n}"),
        Timestamp::DateTime { date, time } => {
            format!("{} {}", Value::Date(*date), Value::Time(*time))
        }
    };
    (!text.contains("*-*-*") && text != "*:*:*").then_some(text)
}

pub fn alarm_text(a: &Alarm) -> String {
    let [offnormal, fault, normal] = a.times.each_ref().map(timestamp);
    let mut line = format!("{}  {}", object_name(a.object), standard_name(a.state));
    for (label, time) in [
        ("off-normal", offnormal),
        ("fault", fault),
        ("normal", normal),
    ] {
        if let Some(time) = time {
            line += &format!("  {label} {time}");
        }
    }
    if !a.unacknowledged.is_empty() {
        let waiting: Vec<_> = a
            .unacknowledged
            .iter_names()
            .map(|(n, _)| standard_name(n))
            .collect();
        line += &format!("  unacknowledged: {}", waiting.join(", "));
    }
    line
}

pub fn alarm_json(a: &Alarm) -> Json {
    let [offnormal, fault, normal] = a.times.each_ref().map(timestamp);
    let waiting: Vec<_> = a
        .unacknowledged
        .iter_names()
        .map(|(n, _)| standard_name(n))
        .collect();
    json!({
        "object": object_name(a.object),
        "state": standard_name(a.state),
        "notify_type": standard_name(a.notify_type),
        "unacknowledged": waiting,
        "times": {"to_offnormal": offnormal, "to_fault": fault, "to_normal": normal},
        "priorities": a.priorities,
    })
}

pub fn change_json(
    source: &str,
    object: ObjectType,
    value: &Value,
    status: Option<StatusFlags>,
    seconds: f64,
) -> Json {
    let mut row = Map::new();
    row.insert("event".into(), source.into());
    row.insert("elapsed".into(), json!(seconds));
    put_value(&mut row, &Ok(value.clone()), object, Prop::PRESENT_VALUE);
    row.insert("status".into(), flags_json(status));
    row.into()
}
