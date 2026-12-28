use bacnet_kit::{
    EngineeringUnits as Units, ObjectIdentifier, ObjectType,
    device::{
        BufferTooSmall, Command, Device, DeviceError, DeviceInfo, Point, PointValue,
        REPLY_CAPACITY, Slots,
    },
};
use std::net::SocketAddrV4;

const FROM: &str = "192.0.2.7:47809";

fn info() -> DeviceInfo<'static> {
    DeviceInfo {
        instance: 77,
        name: "Test device",
        vendor_id: 0,
        vendor_name: "Test",
        model: "Test",
        firmware: "1",
        software: "1",
        database_revision: 1,
    }
}
fn frame(npdu: &[u8]) -> Vec<u8> {
    let [hi, lo] = ((npdu.len() + 4) as u16).to_be_bytes();
    [&[0x81, 10, hi, lo], npdu].concat()
}
fn ask(device: &mut Device<'_, '_>, datagram: &[u8]) -> Option<(Vec<u8>, SocketAddrV4)> {
    let mut out = [0; REPLY_CAPACITY];
    let reply = device
        .respond_with(datagram, FROM.parse().unwrap(), &mut out, |_| true)
        .unwrap()?;
    Some((out[..reply.len].to_vec(), reply.to))
}
/// The answer APDU to a local confirmed request.
fn confirmed(device: &mut Device<'_, '_>, service: u8, body: &[u8]) -> Vec<u8> {
    let request = [&[1, 4, 0, 5, 9, service], body].concat();
    let (reply, to) = ask(device, &frame(&request)).unwrap();
    assert_eq!(to, FROM.parse().unwrap());
    assert_eq!(&reply[4..6], [1, 0]);
    reply[6..].to_vec()
}
fn id(kind: ObjectType, instance: u32) -> [u8; 4] {
    ObjectIdentifier::new(kind, instance).unwrap().encode()
}
fn read(device: &mut Device<'_, '_>, kind: ObjectType, property: u8) -> Vec<u8> {
    let object = id(kind, if kind == ObjectType::DEVICE { 77 } else { 1 });
    confirmed(
        device,
        12,
        &[&[0x0c][..], &object, &[0x19, property]].concat(),
    )
}

struct Backing([Slots; 4]);
impl Backing {
    fn new() -> Self {
        Self([const { Slots::new() }; 4])
    }
    fn points(&mut self) -> [Point<'_>; 9] {
        let [ao, av, bo, mso] = &mut self.0;
        const MODES: &[&str] = &["Off", "Heat", "Cool"];
        [
            Point::analog_input(1, "AI", 21.5, Units::DEGREES_CELSIUS),
            Point::analog_output(1, "AO", 0.0, Units::PERCENT, ao),
            Point::analog_value(1, "AV", 20.0, Units::DEGREES_CELSIUS).commandable(av),
            Point::binary_input(1, "BI", true),
            Point::binary_output(1, "BO", false, bo).texts(&["Off", "On"]),
            Point::binary_value(1, "BV", false),
            Point::multi_state_input(1, "MSI", 2, MODES),
            Point::multi_state_output(1, "MSO", 1, MODES, mso),
            Point::multi_state_value(1, "MSV", 3, MODES),
        ]
    }
}

#[test]
fn every_object_lists_and_serves_its_required_properties() {
    // Clause 12, Protocol_Revision 14, without the identifier, name and type.
    const COMMON: &[u8] = &[85, 111, 36, 81];
    const DEVICE: &[u8] = &[
        112, 121, 120, 70, 44, 12, 98, 139, 97, 96, 76, 62, 107, 11, 73, 30, 155,
    ];
    let cases: &[(ObjectType, &[u8])] = &[
        (ObjectType::ANALOG_INPUT, &[117]),
        (ObjectType::ANALOG_OUTPUT, &[117, 87, 104]),
        (ObjectType::ANALOG_VALUE, &[117, 87, 104]),
        (ObjectType::BINARY_INPUT, &[84]),
        (ObjectType::BINARY_OUTPUT, &[84, 87, 104, 4, 46]),
        (ObjectType::BINARY_VALUE, &[]),
        (ObjectType::MULTI_STATE_INPUT, &[74, 110]),
        (ObjectType::MULTI_STATE_OUTPUT, &[74, 87, 104]),
        (ObjectType::MULTI_STATE_VALUE, &[74]),
    ];
    let mut backing = Backing::new();
    let mut points = backing.points();
    let mut device = Device::new(info(), &mut points).unwrap();
    let all = cases
        .iter()
        .map(|(kind, extra)| (*kind, [COMMON, extra].concat()))
        .chain([(ObjectType::DEVICE, DEVICE.to_vec())]);
    for (kind, expected) in all {
        let list = read(&mut device, kind, 0);
        // Index 0 is not requested, so the reply holds the whole array.
        assert_eq!(list[0], 0x50, "property 0 does not exist");
        let object = id(kind, if kind == ObjectType::DEVICE { 77 } else { 1 });
        let body = [&[0x0c][..], &object, &[0x1a, 1, 115]].concat();
        let list = confirmed(&mut device, 12, &body);
        assert_eq!(list[0], 0x30, "{kind} Property_List");
        for property in expected.iter().chain(&[75, 77, 79]) {
            assert_eq!(
                read(&mut device, kind, *property)[0],
                0x30,
                "{kind} property {property}"
            );
            let listed = list.windows(2).any(|w| w == [0x91, *property]);
            assert_eq!(
                listed,
                ![75, 77, 79].contains(property),
                "{kind} {property}"
            );
        }
    }
}

#[test]
fn the_device_states_what_it_supports() {
    let mut backing = Backing::new();
    let mut points = backing.points();
    let mut device = Device::new(info(), &mut points).unwrap();
    let types = read(&mut device, ObjectType::DEVICE, 96);
    // 55 bits: types 0-5, 8, 13, 14, 19.
    assert!(
        types
            .windows(10)
            .any(|w| w == [0x85, 8, 1, 0xfc, 0x86, 0x10, 0, 0, 0, 0])
    );
    let services = read(&mut device, ObjectType::DEVICE, 97);
    // 41 bits: ReadProperty, ReadPropertyMultiple, WriteProperty, Who-Is.
    assert!(
        services
            .windows(9)
            .any(|w| w == [0x85, 7, 7, 0, 0x0b, 0, 0, 0x20, 0])
    );
}

#[test]
fn values_have_the_right_type() {
    let mut backing = Backing::new();
    let mut points = backing.points();
    points[0].set_fault(true);
    let mut device = Device::new(info(), &mut points).unwrap();
    for (kind, tagged) in [
        (ObjectType::ANALOG_INPUT, &[0x44, 0x41, 0xac, 0, 0][..]),
        (ObjectType::BINARY_INPUT, &[0x91, 1]),
        (ObjectType::MULTI_STATE_INPUT, &[0x21, 2]),
    ] {
        let reply = read(&mut device, kind, 85);
        let value = [&[0x3e][..], tagged, &[0x3f]].concat();
        assert!(reply.ends_with(&value), "{kind}: {reply:02x?}");
    }
    let flags = read(&mut device, ObjectType::ANALOG_INPUT, 111);
    assert!(flags.ends_with(&[0x3e, 0x82, 4, 0x40, 0x3f]));
    let reliability = read(&mut device, ObjectType::ANALOG_INPUT, 103);
    assert!(reliability.ends_with(&[0x3e, 0x91, 7, 0x3f]));
}

/// WriteProperty of Present_Value.
fn write(object: [u8; 4], value: &[u8], priority: Option<u8>) -> Vec<u8> {
    let mut body = [&[0x0c][..], &object, &[0x19, 85, 0x3e], value, &[0x3f]].concat();
    if let Some(priority) = priority {
        body.extend([0x49, priority]);
    }
    body
}

#[test]
fn commands_follow_the_priorities() {
    let mut backing = Backing::new();
    let mut points = backing.points();
    let mut device = Device::new(info(), &mut points).unwrap();
    let av = id(ObjectType::ANALOG_VALUE, 1);
    let real = |v: f32| [&[0x44][..], &v.to_be_bytes()].concat();
    let object = ObjectIdentifier::new(ObjectType::ANALOG_VALUE, 1).unwrap();
    for (value, priority, effective) in [
        (real(22.0), None, 22.0),
        (real(25.0), Some(8), 25.0),
        (real(23.0), Some(10), 25.0),
        (vec![0], Some(8), 23.0),
        (vec![0], Some(10), 22.0),
        (vec![0], Some(16), 20.0),
    ] {
        let reply = confirmed(&mut device, 15, &write(av, &value, priority));
        assert_eq!(reply, [0x20, 9, 15]);
        let point = device.point_mut(object).unwrap();
        assert_eq!(point.value(), PointValue::Analog(effective));
    }
}

#[test]
fn unsuitable_commands_change_nothing() {
    let mut backing = Backing::new();
    let mut points = backing.points();
    let mut device = Device::new(info(), &mut points).unwrap();
    let av = id(ObjectType::ANALOG_VALUE, 1);
    let real = &[0x44, 0x41, 0xb0, 0, 0][..];
    let nan = &[0x44, 0x7f, 0xc0, 0, 0][..];
    for (object, value, priority, class, code) in [
        (av, real, Some(6), 2, 40),
        (av, real, Some(17), 5, 80),
        (av, real, Some(0), 5, 80),
        (av, nan, Some(8), 2, 37),
        (av, &[0x91, 1], Some(8), 2, 9),
        (id(ObjectType::ANALOG_INPUT, 1), real, Some(8), 2, 40),
        (id(ObjectType::BINARY_OUTPUT, 1), &[0x91, 2], Some(8), 2, 37),
        (
            id(ObjectType::MULTI_STATE_OUTPUT, 1),
            &[0x21, 0],
            Some(8),
            2,
            37,
        ),
        (
            id(ObjectType::MULTI_STATE_OUTPUT, 1),
            &[0x21, 4],
            Some(8),
            2,
            37,
        ),
        (id(ObjectType::ANALOG_VALUE, 9), real, Some(8), 1, 31),
    ] {
        let reply = confirmed(&mut device, 15, &write(object, value, priority));
        assert_eq!(reply, [0x50, 9, 15, 0x91, class, 0x91, code]);
    }
    // Constructed and trailing content.
    let mut long = write(av, real, Some(8));
    long.push(0);
    assert_eq!(confirmed(&mut device, 15, &long)[0], 0x60);
    assert!(backing.0.iter().all(|s| *s == Slots::new()));
}

#[test]
fn the_application_decides_about_each_command() {
    let mut backing = Backing::new();
    let mut points = backing.points();
    let mut device = Device::new(info(), &mut points).unwrap();
    let object = ObjectIdentifier::new(ObjectType::ANALOG_VALUE, 1).unwrap();
    let body = write(object.encode(), &[0x44, 0x41, 0xb0, 0, 0], Some(8));
    let from = FROM.parse().unwrap();
    let mut out = [0; REPLY_CAPACITY];
    // Routed from station 42 on network 200.
    let npdu = [&[1, 0x0c, 0, 200, 1, 42, 0, 5, 9, 15], &body[..]].concat();
    let denied = [0x50, 9, 15, 0x91, 2, 0x91, 40];

    let reply = device
        .respond(&frame(&npdu), from, &mut out)
        .unwrap()
        .unwrap();
    assert!(out[..reply.len].ends_with(&denied));
    let mut asked = None;
    let reply = device
        .respond_with(&frame(&npdu), from, &mut out, |c| {
            asked = Some(*c);
            false
        })
        .unwrap()
        .unwrap();
    assert!(out[..reply.len].ends_with(&denied));
    let Some(Command {
        priority,
        value,
        sender,
        station,
        ..
    }) = asked
    else {
        panic!("the application was not asked")
    };
    assert_eq!((priority, value), (8, Some(PointValue::Analog(22.0))));
    assert_eq!(sender, from);
    assert_eq!(station.unwrap().to_string(), "200:42");
    assert_eq!(
        device.point_mut(object).unwrap().value(),
        PointValue::Analog(20.0)
    );

    // A policy for one priority: 9 is refused and changes nothing, 8 passes.
    for (priority, expected) in [(9, 20.0), (8, 22.0)] {
        let body = write(object.encode(), &[0x44, 0x41, 0xb0, 0, 0], Some(priority));
        let npdu = [&[1, 4, 0, 5, 9, 15], &body[..]].concat();
        let reply = device
            .respond_with(&frame(&npdu), from, &mut out, |c| c.priority == 8)
            .unwrap()
            .unwrap();
        assert_eq!(out[..reply.len].ends_with(&denied), priority == 9);
        assert_eq!(
            device.point_mut(object).unwrap().value(),
            PointValue::Analog(expected)
        );
    }

    // Without room for the reply, the application is not even asked.
    let result = device.respond_with(&frame(&npdu), from, &mut out[..13], |_| panic!());
    assert_eq!(result, Err(BufferTooSmall));
}

#[test]
fn who_is_is_answered_through_every_path() {
    let mut points = [Point::analog_input(1, "AI", 0.0, Units::NO_UNITS)];
    let mut device = Device::new(info(), &mut points).unwrap();
    let who_is = |low: u8, high: u8| [0x10, 8, 0x09, low, 0x19, high];
    // Local broadcast, in and out of range.
    let mut local = frame(&[&[1, 0][..], &who_is(70, 80)].concat());
    local[1] = 11;
    let (reply, to) = ask(&mut device, &local).unwrap();
    assert_eq!(&reply[..8], [0x81, 10, 0, 20, 1, 0, 0x10, 0]);
    assert_eq!(to, FROM.parse().unwrap());
    let mut other = frame(&[&[1, 0][..], &who_is(1, 2)].concat());
    other[1] = 11;
    assert!(ask(&mut device, &other).is_none());

    // Forwarded by a broadcast manager for 198.51.100.9:47808, global, from
    // station 0a0b on network 300.
    let npdu = [
        &[1, 0x28, 0xff, 0xff, 0, 1, 44, 2, 10, 11, 254][..],
        &who_is(70, 80),
    ]
    .concat();
    let origin = [198, 51, 100, 9, 0xba, 0xc0];
    let mut forwarded = frame(&[&origin[..], &npdu].concat());
    forwarded[1] = 4;
    let (reply, to) = ask(&mut device, &forwarded).unwrap();
    assert_eq!(to, "198.51.100.9:47808".parse().unwrap());
    assert_eq!(&reply[4..12], [1, 0x20, 1, 44, 2, 10, 11, 255]);
    assert_eq!(&reply[12..14], [0x10, 0]);
}

#[test]
fn a_confirmed_broadcast_gets_no_answer() {
    let mut points = [Point::analog_input(1, "AI", 0.0, Units::NO_UNITS)];
    let mut device = Device::new(info(), &mut points).unwrap();
    let body = [
        &[1, 4, 0, 5, 9, 12, 0x0c][..],
        &id(ObjectType::ANALOG_INPUT, 1),
        &[0x19, 85],
    ];
    let mut request = frame(&body.concat());
    assert!(ask(&mut device, &request).is_some());
    request[1] = 11;
    assert!(ask(&mut device, &request).is_none());
}

#[test]
fn batches_expand_selectors_and_keep_errors_apart() {
    let mut points = [Point::analog_input(1, "AI", 21.5, Units::NO_UNITS)];
    let mut device = Device::new(info(), &mut points).unwrap();
    let ai = id(ObjectType::ANALOG_INPUT, 1);
    // Present_Value, Description (absent), array index on a scalar.
    let body = [
        &[0x0c][..],
        &ai,
        &[0x1e, 9, 85, 9, 28, 9, 85, 0x19, 1, 0x1f],
    ]
    .concat();
    let reply = confirmed(&mut device, 14, &body);
    let expected = [
        &[0x30, 9, 14, 0x0c][..],
        &ai,
        &[0x1e, 0x29, 85, 0x4e, 0x44, 0x41, 0xac, 0, 0, 0x4f],
        &[0x29, 28, 0x5e, 0x91, 2, 0x91, 32, 0x5f],
        &[0x29, 85, 0x39, 1, 0x5e, 0x91, 2, 0x91, 50, 0x5f, 0x1f],
    ]
    .concat();
    assert_eq!(reply, expected);
    // ALL has the 8 required and 1 optional property, REQUIRED and OPTIONAL divide them.
    let count = |device: &mut Device<'_, '_>, selector| {
        let body = [&[0x0c][..], &ai, &[0x1e, 9, selector, 0x1f]].concat();
        let reply = confirmed(device, 14, &body);
        reply.iter().filter(|b| **b == 0x4e).count()
    };
    assert_eq!(count(&mut device, 8), 9);
    assert_eq!(count(&mut device, 105), 8);
    assert_eq!(count(&mut device, 80), 1);
    // ALL of an unknown object is one error.
    let nine = id(ObjectType::ANALOG_INPUT, 9);
    let body = [&[0x0c][..], &nine, &[0x1e, 9, 8, 0x1f]].concat();
    let reply = confirmed(&mut device, 14, &body);
    assert!(reply.ends_with(&[0x1e, 0x29, 8, 0x5e, 0x91, 1, 0x91, 31, 0x5f, 0x1f]));
}

#[test]
fn a_reply_that_does_not_fit_is_an_abort() {
    let mut points = [Point::analog_input(1, "AI", 21.5, Units::NO_UNITS)];
    let mut device = Device::new(info(), &mut points).unwrap();
    let all = [
        &[0x0c][..],
        &id(ObjectType::DEVICE, 77),
        &[0x1e, 9, 8, 0x1f],
    ]
    .concat();
    // The requester accepts 50 octets.
    let request = [&[1, 4, 0, 0, 9, 14], &all[..]].concat();
    let (reply, _) = ask(&mut device, &frame(&request)).unwrap();
    assert_eq!(&reply[6..], [0x71, 9, 4]);
    // The buffer is the limit: tell the application instead.
    let request = [&[1, 4, 0, 5, 9, 14], &all[..]].concat();
    let mut out = [0; 100];
    let result = device.respond(&frame(&request), FROM.parse().unwrap(), &mut out);
    assert_eq!(result, Err(BufferTooSmall));
}

#[test]
fn other_services_get_a_clear_answer() {
    let mut points = [Point::analog_input(1, "AI", 21.5, Units::NO_UNITS)];
    let mut device = Device::new(info(), &mut points).unwrap();
    assert_eq!(confirmed(&mut device, 26, &[]), [0x60, 9, 9]);
    // A segmented request.
    let request = [1, 4, 0x0c, 5, 9, 0, 4, 14, 0];
    let (reply, _) = ask(&mut device, &frame(&request)).unwrap();
    assert_eq!(&reply[6..], [0x71, 9, 4]);
    // Register-Foreign-Device: this is no broadcast manager.
    let (reply, _) = ask(&mut device, &[0x81, 5, 0, 6, 0, 60]).unwrap();
    assert_eq!(reply, [0x81, 0, 0, 6, 0, 0x30]);
}

#[test]
fn faulty_declarations_are_refused() {
    let ok = |i| Point::analog_input(i, "AI", 0.0, Units::NO_UNITS);
    let try_points = |mut points: Vec<Point<'_>>| Device::new(info(), &mut points).err();
    let mut slots = Slots::new();
    for bad in [
        Point::analog_input(4_194_303, "AI", 0.0, Units::NO_UNITS),
        Point::analog_input(u32::MAX, "AI", 0.0, Units::NO_UNITS),
        Point::analog_input(1, "", 0.0, Units::NO_UNITS),
        Point::analog_input(1, "AI", f32::NAN, Units::NO_UNITS),
        ok(1).commandable(&mut slots),
        Point::binary_input(1, "BI", true).texts(&["one"]),
        Point::multi_state_input(1, "MSI", 1, &[]),
        Point::multi_state_input(1, "MSI", 3, &["a", "b"]),
    ] {
        let error = try_points(vec![bad]);
        assert!(matches!(error, Some(DeviceError::InvalidPoint(_))));
    }
    let twice = Some(DeviceError::DuplicatePoint(ok(1).object()));
    assert_eq!(try_points(vec![ok(1), ok(1)]), twice);
    assert!(try_points(vec![ok(1), ok(2)]).is_some(), "same name");
    let named = Point::analog_input(1, "Test device", 0.0, Units::NO_UNITS);
    assert_eq!(try_points(vec![named]), twice);
    let wildcard = DeviceInfo {
        instance: 4_194_303,
        ..info()
    };
    assert_eq!(
        Device::new(wildcard, &mut []).err(),
        Some(DeviceError::InvalidDevice)
    );
}
