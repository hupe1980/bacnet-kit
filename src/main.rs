//! Command line interface.
mod cli {
    pub mod args;
    pub mod mstp;
    pub mod output;
    #[cfg(feature = "sc-pki")]
    pub mod sc;
    pub mod simulator;
}

use bacnet_kit::{
    ObjectIdentifier, PropertyIdentifier as Prop, PropertyRef, Value,
    client::{
        Client, Discovery, Error, FileContent, Found, Options, Point, Reading, Source, WatchEvent,
        WatchOptions, discover,
    },
    object_name, parse_object,
};
use clap::Parser;
use cli::{
    args::{Cli, Command, Common, Reference, Target, ValueKind},
    output::{self, Output, clean},
    simulator,
};
use serde_json::json;
use std::{
    fs::OpenOptions,
    io::{self, Write},
    net::{Ipv4Addr, UdpSocket},
    path::Path,
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// A failed command: exit status and message.
#[derive(Debug)]
pub struct Failure {
    status: u8,
    /// Empty if the output already shows the failure.
    text: String,
}
type Outcome<T> = Result<T, Failure>;
impl Failure {
    fn new(status: u8, text: impl Into<String>) -> Self {
        let text = text.into();
        Self { status, text }
    }
    fn local(text: impl Into<String>) -> Self {
        Self::new(1, text)
    }
    fn usage(text: impl Into<String>) -> Self {
        Self::new(2, text)
    }
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        let status = match &e {
            Error::Refused(_) => 3,
            Error::Timeout | Error::NoRoute => 4,
            Error::Io(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                return Self::new(4, "nothing listens at that address and port");
            }
            Error::OutcomeUnknown => 5,
            _ => 1,
        };
        Self::new(status, e.to_string())
    }
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::local(e.to_string())
    }
}
impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self::local(text)
    }
}
#[cfg(feature = "sc-node")]
impl From<bacnet_kit::sc_node::ReadError> for Failure {
    fn from(e: bacnet_kit::sc_node::ReadError) -> Self {
        use bacnet_kit::sc_node::{Failure as Hub, Stage};
        let status = match e.failover.as_ref().unwrap_or(&e.primary) {
            Hub::Link(Stage::Configuration) => 2,
            Hub::Application(Error::Refused(_)) => 3,
            Hub::Link(_) | Hub::Deadline(_) => 4,
            _ => 1,
        };
        Self::new(status, e.to_string())
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if !failure.text.is_empty() {
                let _ = writeln!(io::stderr(), "bacnet-kit: {}", failure.text);
            }
            failure.status.into()
        }
    }
}

fn run(cli: Cli) -> Outcome<()> {
    let common = &cli.common;
    let out = &Output::new(common.json);
    match cli.command {
        Command::Discover {
            address,
            range,
            wait,
            global,
            bbmd,
        } => find(
            &Discovery {
                interface: common.interface,
                target: address,
                bbmd,
                range,
                global,
                wait,
            },
            out,
        ),
        Command::Inspect {
            target,
            values,
            max,
        } => inspect(&mut connect(target, common)?, values, max, out),
        Command::Read { target, references } => {
            read(&mut connect(target, common)?, &references, out)
        }
        Command::Write {
            target,
            reference,
            value,
            priority,
            kind,
        } => write(
            &mut connect(target, common)?,
            reference,
            &value,
            priority,
            kind,
            out,
        ),
        Command::Watch {
            target,
            object,
            seconds,
            confirmed,
            lease,
            interval,
        } => {
            let options = WatchOptions {
                confirmed,
                lease,
                interval,
            };
            watch(connect(target, common)?, object, options, seconds, out)
        }
        Command::Trend { target, log, last } => {
            let trend = connect(target, common)?.trend(log, last)?;
            for record in &trend.records {
                out.row(
                    || output::record_text(record),
                    || output::record_json(record),
                )?;
            }
            if trend.moved {
                eprintln!("bacnet-kit: the device logged meanwhile; records may be missing");
            }
            Ok(())
        }
        Command::Alarms { target, max } => {
            let alarms = connect(target, common)?.alarms(max)?;
            for alarm in &alarms {
                out.row(|| output::alarm_text(alarm), || output::alarm_json(alarm))?;
            }
            if alarms.is_empty() {
                out.note("No active or unacknowledged alarms")?;
            }
            Ok(())
        }
        Command::File {
            target,
            file,
            output,
            max_bytes,
        } => download(target, common, file, &output, max_bytes, out),
        Command::Serve {
            bind,
            instance,
            writable,
            fault,
        } => {
            let socket = UdpSocket::bind(bind)
                .map_err(|e| Failure::local(format!("cannot listen on {bind}: {e}")))?;
            let address = socket.local_addr()?;
            out.row(
                || format!("Device {instance} listens on {address}. Stop with Ctrl-C."),
                || json!({"instance": instance, "address": address.to_string()}),
            )?;
            let settings = simulator::Settings { instance, fault };
            let allow = |command: &bacnet_kit::device::Command| {
                let object = object_name(command.object);
                let verdict = if writable { "accepted" } else { "refused" };
                eprintln!(
                    "{verdict} {:?} for {object} at priority {} from {}",
                    command.value, command.priority, command.sender
                );
                writable
            };
            simulator::run(&socket, &settings, allow, || false)
                .map_err(|e| Failure::local(e.to_string()))
        }
        Command::Demo => demo(out),
        Command::MstpFrame(input) => cli::mstp::run(input, out),
        #[cfg(feature = "sc-pki")]
        Command::ScCheck { files, min_days } => cli::sc::check_files(files, min_days, out),
        #[cfg(feature = "sc-node")]
        Command::ScRead(args) => cli::sc::read_property(args, common.timeout, out),
    }
}

fn connect(target: Target, common: &Common) -> Outcome<Client> {
    let (peer, station) = match target {
        Target::Address { peer, station } => (peer, station),
        Target::Instance(instance) => {
            let found = discover(&Discovery {
                interface: common.interface,
                range: Some((instance, instance)),
                wait: common.timeout.unwrap_or(Duration::from_secs(2)),
                ..Default::default()
            })?;
            let device = the_only(instance, &found.devices)?;
            (device.address, device.station)
        }
    };
    let defaults = Options::default();
    Ok(Client::connect(
        peer,
        Options {
            interface: common.interface,
            station,
            timeout: common.timeout.unwrap_or(defaults.timeout),
            retries: common.retries,
            ..defaults
        },
    )?)
}

/// The device that claims this instance, if exactly one does.
fn the_only(instance: u32, found: &[Found]) -> Outcome<&Found> {
    match found {
        [device] => Ok(device),
        [] => Err(Failure::new(
            4,
            format!(
                "device {instance} did not answer on the local network; give its address, or run: bacnet-kit discover --global"
            ),
        )),
        several => {
            let claims: Vec<_> = several.iter().map(output::found_target).collect();
            Err(Failure::local(format!(
                "device {instance} exists more than once ({}); give the address instead",
                claims.join(", ")
            )))
        }
    }
}

fn find(options: &Discovery, out: &Output) -> Outcome<()> {
    let found = discover(options)?;
    let targets: Vec<_> = found.devices.iter().map(output::found_target).collect();
    let width = targets.iter().map(String::len).max().unwrap_or(0).max(6);
    if !found.devices.is_empty() {
        out.note(format_args!("INSTANCE  {:width$}  VENDOR", "TARGET"))?;
    }
    for (device, target) in found.devices.iter().zip(&targets) {
        out.row(
            || {
                let mark = if device.duplicate {
                    "  duplicate instance"
                } else {
                    ""
                };
                format!(
                    "{:<8}  {target:width$}  {}{mark}",
                    device.instance, device.vendor_id
                )
            },
            || output::found_json(device),
        )?;
    }
    if !found.hears_broadcasts {
        eprintln!(
            "bacnet-kit: another program uses UDP port 47808; devices that only broadcast their answer are missing"
        );
    }
    if found.devices.is_empty() {
        return Err(Failure::new(4, "no device answered"));
    }
    Ok(())
}

fn inspect(client: &mut Client, values: bool, max: usize, out: &Output) -> Outcome<()> {
    let device = client.identity()?;
    out.row(
        || {
            let mut lines = vec![format!("Device    {}", device.instance)];
            for (label, text) in [
                ("Name", &device.name),
                ("Vendor", &device.vendor),
                ("Model", &device.model),
                ("Firmware", &device.firmware),
                ("Software", &device.software),
            ] {
                if let Some(text) = text {
                    lines.push(format!("{label:<9} {}", clean(text)));
                }
            }
            if let Some(revision) = device.protocol_revision {
                lines.push(format!("Protocol  revision {revision}"));
            }
            lines.join("\n")
        },
        || {
            json!({
                "device": device.instance,
                "name": device.name,
                "vendor_id": device.vendor_id,
                "vendor": device.vendor,
                "model": device.model,
                "firmware": device.firmware,
                "software": device.software,
                "protocol_revision": device.protocol_revision,
            })
        },
    )?;
    let inventory = client.inventory(max)?;
    out.note(format_args!("Objects   {}\n", inventory.objects.len()))?;
    if values {
        let objects: Vec<_> = inventory.objects.iter().map(|o| o.object).collect();
        // Not every object has a Present_Value, so a refusal is no failure here.
        for group in objects.chunks(8) {
            for point in client.points(group)? {
                out.row(
                    || match (&point.value, &point.name) {
                        (Err(_), Some(name)) => {
                            format!("{}  {}", object_name(point.object), clean(name))
                        }
                        _ => output::point_text(&point),
                    },
                    || output::point_json(&point),
                )?;
            }
        }
        return Ok(());
    }
    for entry in &inventory.objects {
        let object = object_name(entry.object);
        out.row(
            || match &entry.name {
                Some(name) => format!("{object}  {}", clean(name)),
                None => object.clone(),
            },
            || json!({"object": object, "object_name": entry.name}),
        )?;
    }
    Ok(())
}

fn read(client: &mut Client, references: &[Reference], out: &Output) -> Outcome<()> {
    let mut objects = Vec::new();
    let mut properties = Vec::new();
    for reference in references {
        match reference {
            Reference::Point(object) => objects.push(*object),
            Reference::Property(property) => properties.push(*property),
        }
    }
    let mut points = client.points(&objects)?.into_iter();
    let mut readings = client.read_many(&properties)?.into_iter();
    let mut refused = false;
    for reference in references {
        match reference {
            Reference::Point(_) => {
                let Some(point) = points.next() else { break };
                refused |= point.value.is_err();
                out.row(|| output::point_text(&point), || output::point_json(&point))?;
            }
            Reference::Property(_) => {
                let Some(reading) = readings.next() else {
                    break;
                };
                refused |= reading.result.is_err();
                out.row(
                    || output::reading_text(&reading),
                    || output::reading_json(&reading),
                )?;
            }
        }
    }
    if refused {
        return Err(Failure::new(3, "the device refused part of the request"));
    }
    Ok(())
}

fn parse_value(text: &str, kind: ValueKind, property: Prop) -> Outcome<Value> {
    let wrong = || Failure::usage(format!("{text:?} is not a valid {kind:?} value").to_lowercase());
    Ok(match kind {
        ValueKind::Boolean => Value::Boolean(text.parse().map_err(|_| wrong())?),
        ValueKind::Unsigned => Value::Unsigned(text.parse().map_err(|_| wrong())?),
        ValueKind::Signed => Value::Signed(text.parse().map_err(|_| wrong())?),
        ValueKind::Real => match text.parse::<f32>() {
            Ok(v) if v.is_finite() => Value::Real(v),
            _ => return Err(wrong()),
        },
        ValueKind::Double => match text.parse::<f64>() {
            Ok(v) if v.is_finite() => Value::Double(v),
            _ => return Err(wrong()),
        },
        ValueKind::String => Value::CharacterString(text.into()),
        ValueKind::Object => Value::ObjectIdentifier(parse_object(text).map_err(|_| wrong())?),
        ValueKind::Enumerated => match text {
            "active" | "on" if property == Prop::PRESENT_VALUE => Value::Enumerated(1),
            "inactive" | "off" if property == Prop::PRESENT_VALUE => Value::Enumerated(0),
            _ => Value::Enumerated(text.parse().map_err(|_| wrong())?),
        },
    })
}

fn kind_of(value: &Value) -> Option<ValueKind> {
    Some(match value {
        Value::Boolean(_) => ValueKind::Boolean,
        Value::Unsigned(_) => ValueKind::Unsigned,
        Value::Signed(_) => ValueKind::Signed,
        Value::Real(_) => ValueKind::Real,
        Value::Double(_) => ValueKind::Double,
        Value::CharacterString(_) => ValueKind::String,
        Value::Enumerated(_) => ValueKind::Enumerated,
        Value::ObjectIdentifier(_) => ValueKind::Object,
        _ => return None,
    })
}

fn write(
    client: &mut Client,
    reference: Reference,
    text: &str,
    priority: Option<u8>,
    kind: Option<ValueKind>,
    out: &Output,
) -> Outcome<()> {
    let reference = match reference {
        Reference::Point(object) => PropertyRef::new(object, Prop::PRESENT_VALUE),
        Reference::Property(reference) => reference,
    };
    let present_value = reference.property == Prop::PRESENT_VALUE && reference.index.is_none();
    if present_value && priority.is_none() && client.is_commandable(reference.object)? {
        return Err(Failure::usage(
            "this point has priorities; choose one with --priority (8 is the manual operator, 16 the lowest)",
        ));
    }
    let value = if text == "null" {
        if priority.is_none() {
            return Err(Failure::usage(
                "null releases a priority; name it with --priority",
            ));
        }
        Value::Null
    } else {
        let kind = match kind {
            Some(kind) => kind,
            None => kind_of(&client.read(reference)?).ok_or_else(|| {
                Failure::usage("the current value does not tell the data type; use --type")
            })?,
        };
        parse_value(text, kind, reference.property)?
    };
    let Some(priority) = priority.filter(|_| present_value) else {
        client.write(reference, &value, priority)?;
        let result = client.read(reference).map_err(|e| {
            let status = Failure::from(e);
            Failure::new(
                status.status,
                format!("written, but the check failed: {}", status.text),
            )
        })?;
        let reading = Reading {
            reference,
            result: Ok(result),
        };
        out.row(
            || output::reading_text(&reading),
            || output::reading_json(&reading),
        )?;
        return Ok(());
    };
    let report = client.command(reference.object, priority, &value)?;
    let shown = |v: &Option<Value>| match v {
        Some(Value::Null) => "released".to_owned(),
        Some(v) => v
            .display(reference.object.object_type(), Prop::PRESENT_VALUE)
            .to_string(),
        None => "unknown (cannot be read)".to_owned(),
    };
    out.row(
        || {
            let held = match (&value, &report.effective) {
                (Value::Null, _) | (_, None) => "",
                (sent, Some(now)) if sent == now => "",
                _ => "  (another priority or the device decides)",
            };
            format!(
                "{}\nAcknowledged  {}\nPriority {priority:<4} {}\nEffective     {}{held}",
                object_name(reference.object),
                if report.acknowledged { "yes" } else { "no" },
                shown(&report.slot),
                shown(&report.effective),
            )
        },
        || {
            json!({
                "object": object_name(reference.object),
                "acknowledged": report.acknowledged,
                "priority": priority,
                "slot": report.slot.as_ref().map(output::value_json),
                "slot_known": report.slot.is_some(),
                "effective": report.effective.as_ref().map(output::value_json),
            })
        },
    )?;
    if !report.acknowledged {
        return Err(Error::OutcomeUnknown.into());
    }
    Ok(())
}

fn watch(
    client: Client,
    object: ObjectIdentifier,
    options: WatchOptions,
    limit: Option<Duration>,
    out: &Output,
) -> Outcome<()> {
    let mut watch = client.watch(object, options)?;
    let started = Instant::now();
    let mut last = None;
    let mut reading_failed = None;
    loop {
        let end = match limit {
            Some(limit) => started + limit,
            None => Instant::now() + Duration::from_secs(3600),
        };
        let Some(event) = watch.next_until(end)? else {
            if limit.is_some() {
                break;
            }
            continue;
        };
        let elapsed = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
        match event {
            WatchEvent::Value {
                source,
                value,
                status,
            } => {
                reading_failed = None;
                let source = match source {
                    Source::Notification => "notification",
                    Source::Read => "read",
                };
                let current = Some((value.clone(), status));
                if current == last {
                    continue;
                }
                last = current;
                out.row(
                    || {
                        format!(
                            "{elapsed:>9.3}s  {}{}",
                            value.display(object.object_type(), Prop::PRESENT_VALUE),
                            output::flags_text(status)
                        )
                    },
                    || output::change_json(source, object.object_type(), &value, status, elapsed),
                )?;
            }
            WatchEvent::SubscriptionFailed(e) => {
                eprintln!(
                    "bacnet-kit: no change notifications ({e}); reading every {} s instead",
                    options.interval.as_secs_f64()
                );
            }
            WatchEvent::ReadFailed(e) => {
                let failure = Failure::from(e);
                // A point that was never readable will not become so.
                if last.is_none() {
                    watch.cancel();
                    return Err(failure);
                }
                out.row(
                    || format!("{elapsed:>9.3}s  read failed: {}", failure.text),
                    || json!({"event": "read_failed", "elapsed": elapsed, "error": failure.text}),
                )?;
                reading_failed = Some(failure);
            }
            _ => {}
        }
    }
    watch.cancel();
    reading_failed.map_or(Ok(()), |f| Err(Failure::new(f.status, "")))
}

fn download(
    target: Target,
    common: &Common,
    file: ObjectIdentifier,
    path: &Path,
    max: usize,
    out: &Output,
) -> Outcome<()> {
    let exists = || Failure::local(format!("{} already exists", path.display()));
    if path.symlink_metadata().is_ok() {
        return Err(exists());
    }
    let (data, records) = match connect(target, common)?.read_file(file, max)? {
        FileContent::Stream(data) => (data, None),
        FileContent::Records(records) => (records.concat(), Some(records.len())),
    };
    let mut created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => exists(),
            _ => Failure::local(format!("cannot create {}: {e}", path.display())),
        })?;
    if let Err(e) = created.write_all(&data).and_then(|()| created.sync_all()) {
        // This call created the file, so a partial one is ours to remove.
        let _ = std::fs::remove_file(path);
        return Err(Failure::local(format!(
            "cannot write {}: {e}",
            path.display()
        )));
    }
    out.row(
        || format!("{} octets saved to {}", data.len(), path.display()),
        || {
            json!({
                "object": object_name(file),
                "octets": data.len(),
                "records": records,
                "path": path.display().to_string(),
            })
        },
    )?;
    Ok(())
}

fn demo(out: &Output) -> Outcome<()> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    let std::net::SocketAddr::V4(peer) = socket.local_addr()? else {
        return Err(Failure::local("expected an IPv4 socket"));
    };
    let done = AtomicBool::new(false);
    let settings = simulator::Settings {
        instance: 1234,
        fault: false,
    };
    std::thread::scope(|scope| {
        let device = scope.spawn(|| {
            let stop = || done.load(Ordering::Relaxed);
            simulator::run(&socket, &settings, |_| true, stop).map_err(|e| e.to_string())
        });
        let result = demo_client(peer, out);
        done.store(true, Ordering::Relaxed);
        device
            .join()
            .map_err(|_| Failure::local("the simulated device stopped"))??;
        result
    })
}

fn demo_client(peer: std::net::SocketAddrV4, out: &Output) -> Outcome<()> {
    let mut client = Client::connect(peer, Options::default())?;
    let show = |point: &Point| out.row(|| output::point_text(point), || output::point_json(point));
    let setpoint = parse_object("av:1")?;
    out.note("A simulated device on this host:\n")?;
    let inventory = client.inventory(100)?;
    let objects: Vec<_> = inventory.objects.iter().skip(1).map(|o| o.object).collect();
    for point in client.points(&objects)? {
        show(&point)?;
    }
    out.note("\nCommand the setpoint to 23.5 at priority 8:\n")?;
    client.command(setpoint, 8, &Value::Real(23.5))?;
    show(&client.point(setpoint)?)?;
    out.note("\nRelease priority 8:\n")?;
    client.command(setpoint, 8, &Value::Null)?;
    show(&client.point(setpoint)?)?;
    out.note("\nTry it yourself: run `bacnet-kit serve --writable` and, in another terminal,\n`bacnet-kit inspect 127.0.0.1 --values`.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_claimed_twice_is_not_a_target() {
        let found = |address: &str| Found {
            instance: 7,
            address: address.parse().unwrap(),
            station: None,
            vendor_id: 0,
            max_apdu: 1476,
            segmentation: bacnet_kit::client::Segmentation::NO_SEGMENTATION,
            duplicate: true,
        };
        let two = [found("192.0.2.1:47808"), found("192.0.2.2:47809")];
        assert_eq!(the_only(7, &two[..1]).unwrap().address, two[0].address);
        let refused = the_only(7, &two).unwrap_err();
        assert_eq!(refused.status, 1);
        assert!(refused.text.contains("(192.0.2.1, 192.0.2.2:47809)"));
        assert_eq!(the_only(7, &[]).unwrap_err().status, 4);
    }
}
