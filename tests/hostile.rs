//! The responder against every header value the standard leaves undefined.
//!
//! After Zhang et al., "BACnet or BADnet? On the (In)Security of Implicitly
//! Reserved Fields in BACnet", NDSS 2026.
use bacnet_kit::{
    EngineeringUnits as Units,
    device::{Device, DeviceInfo, Point, REPLY_CAPACITY, Slots},
};

const FROM: &str = "192.0.2.7:47808";

fn frame(function: u8, body: &[u8]) -> Vec<u8> {
    let [hi, lo] = ((body.len() + 4) as u16).to_be_bytes();
    [&[0x81, function, hi, lo], body].concat()
}

/// Valid requests: local and routed read, batch, write, forwarded Who-Is.
fn requests() -> Vec<Vec<u8>> {
    let read = [0, 5, 9, 12, 0x0c, 0, 0, 0, 1, 0x19, 85];
    let batch = [
        0, 5, 9, 14, 0x0c, 2, 0, 0, 77, 0x1e, 9, 8, 9, 76, 0x19, 1, 0x1f,
    ];
    let write = [
        0, 5, 9, 15, 0x0c, 0, 0x80, 0, 1, 0x19, 85, 0x3e, 0x44, 0x41, 0xb0, 0, 0, 0x3f, 0x49, 8,
    ];
    let routed = [1, 0x2c, 0xff, 0xff, 0, 0, 200, 6, 1, 2, 3, 4, 5, 6, 255];
    let origin = [192, 0, 2, 9, 0xba, 0xc0];
    vec![
        frame(10, &[&[1, 4][..], &read].concat()),
        frame(10, &[&[1, 0x0c, 0, 200, 1, 42][..], &read].concat()),
        frame(10, &[&[1, 4][..], &batch].concat()),
        frame(10, &[&[1, 4][..], &write].concat()),
        frame(
            4,
            &[&origin[..], &routed, &[0x10, 8, 0x09, 1, 0x19, 99]].concat(),
        ),
        vec![0x81, 5, 0, 6, 0, 60],
    ]
}

fn check(device: &mut Device<'_, '_>, datagram: &[u8]) {
    let from = FROM.parse().unwrap();
    let mut out = [0xaa; REPLY_CAPACITY];
    let Some(reply) = device
        .respond_with(datagram, from, &mut out, |_| true)
        .unwrap()
    else {
        return;
    };
    // A reply goes to the sender, or to the origin of a forwarded frame.
    if datagram[1] == 4 {
        assert_eq!(reply.to.ip().octets(), datagram[4..8]);
    } else {
        assert_eq!(reply.to, from);
    }
    let out = &out[..reply.len];
    assert_eq!(u16::from_be_bytes([out[2], out[3]]) as usize, out.len());
    if out[1] == 0 {
        return;
    }
    // Whatever arrived, the reply is a well-formed local or routed NPDU. An
    // address length outside 1 to 7 must not reach the network again.
    assert_eq!((out[1], out[4]), (10, 1));
    match out[5] {
        0 => {}
        0x20 => {
            let network = u16::from_be_bytes([out[6], out[7]]);
            assert!((1..=65534).contains(&network));
            assert!((1..=7).contains(&out[8]), "address length {}", out[8]);
            assert_eq!(out[9 + usize::from(out[8])], 255);
        }
        other => panic!("control octet {other:#x}"),
    }
}

fn with_device(test: impl FnOnce(&mut Device<'_, '_>)) {
    let mut slots = Slots::new();
    let mut points = [
        Point::analog_input(1, "AI", 21.5, Units::PERCENT),
        Point::analog_value(1, "AV", 21.5, Units::PERCENT).commandable(&mut slots),
    ];
    let info = DeviceInfo {
        instance: 77,
        name: "Test device",
        vendor_id: 0,
        vendor_name: "Test",
        model: "Test",
        firmware: "1",
        software: "1",
        database_revision: 1,
    };
    test(&mut Device::new(info, &mut points).unwrap());
}

#[test]
fn the_requests_are_valid() {
    with_device(|device| {
        for request in requests() {
            let mut out = [0; REPLY_CAPACITY];
            let reply = device.respond(&request, FROM.parse().unwrap(), &mut out);
            assert!(reply.unwrap().is_some(), "{request:02x?}");
        }
    });
}

#[test]
fn every_value_of_every_octet() {
    with_device(|device| {
        for request in requests() {
            for at in 0..request.len() {
                for value in 0..=255 {
                    let mut bad = request.clone();
                    bad[at] = value;
                    check(device, &bad);
                }
            }
        }
    });
}

#[test]
fn every_truncation_and_extension() {
    with_device(|device| {
        for request in requests() {
            for len in 0..request.len() {
                check(device, &request[..len]);
                // The same with a matching length field.
                if len >= 4 {
                    let mut short = request[..len].to_vec();
                    short[3] = len as u8;
                    check(device, &short);
                }
            }
            for extra in [0x00, 0xff, 0x0e, 0x55] {
                let mut long = request.clone();
                long.push(extra);
                check(device, &long);
                long[3] += 1;
                check(device, &long);
            }
        }
    });
}

#[test]
fn random_content() {
    // xorshift: the same octets on every run.
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    with_device(|device| {
        for _ in 0..200_000 {
            let requests = requests();
            let mut bad = requests[random() as usize % requests.len()].clone();
            for _ in 0..=random() % 4 {
                let at = random() as usize % bad.len();
                bad[at] = random() as u8;
            }
            check(device, &bad);
        }
    });
}
