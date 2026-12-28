#![cfg(feature = "std")]
mod common;
use bacnet_kit::{
    PropertyIdentifier as Prop, PropertyRef, StatusFlags, Value,
    client::{Client, Error, Options, Refusal, RemoteStation},
    parse_object,
};
use common::{ai, apdu, client, device, frame, options, peer};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const READ: u8 = 12;
const READ_MULTIPLE: u8 = 14;

fn present_value() -> PropertyRef {
    PropertyRef::new(ai(1), Prop::PRESENT_VALUE)
}
/// A ReadProperty reply for the request in `datagram`, with a REAL.
fn real(datagram: &[u8], value: f32) -> Vec<u8> {
    let request = apdu(datagram);
    let mut reply = vec![0x30, request[2], READ];
    reply.extend(&request[4..]);
    reply.extend([0x3e, 0x44]);
    reply.extend(value.to_be_bytes());
    reply.push(0x3f);
    frame(&reply)
}

#[test]
fn a_lost_read_is_repeated_with_the_same_invoke_id() {
    let mut seen = Vec::new();
    let p = peer(move |d| {
        seen.push(d.to_vec());
        assert!(seen.iter().all(|s| *s == seen[0]), "requests differ");
        if seen.len() < 3 {
            vec![]
        } else {
            vec![real(d, 4.5)]
        }
    });
    assert_eq!(client(&p).read(present_value()).unwrap(), Value::Real(4.5));
}

#[test]
fn a_silent_device_ends_in_a_timeout_after_every_attempt() {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let p = peer(move |_| {
        seen.fetch_add(1, Ordering::Relaxed);
        vec![]
    });
    let started = Instant::now();
    assert!(matches!(
        client(&p).read(present_value()),
        Err(Error::Timeout)
    ));
    assert!(started.elapsed() >= Duration::from_millis(450));
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(p);
    assert_eq!(count.load(Ordering::Relaxed), 3);
}

#[test]
fn only_the_matching_reply_counts() {
    let p = peer(|d| {
        let good = real(d, 1.0);
        let mut other_invoke = real(d, 2.0);
        other_invoke[7] ^= 1;
        let mut other_service = real(d, 3.0);
        other_service[8] = 15;
        let mut broadcast = real(d, 4.0);
        broadcast[1] = 11;
        // Pretends to come from a station on network 5.
        let mut routed = real(d, 5.0);
        routed.splice(5..6, [8, 0, 5, 1, 9]);
        routed[3] += 4;
        vec![other_invoke, other_service, broadcast, routed, good]
    });
    assert_eq!(client(&p).read(present_value()).unwrap(), Value::Real(1.0));
}

#[test]
fn a_reply_about_something_else_is_an_error() {
    let p = peer(|d| {
        let mut wrong = real(d, 1.0);
        wrong[13] = 2; // analog-input:2
        vec![wrong]
    });
    assert!(matches!(
        client(&p).read(present_value()),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_device_may_echo_the_wildcard() {
    let p = peer(|d| vec![real(d, 1.0)]);
    let reference: PropertyRef = "dev:4194303/present-value".parse().unwrap();
    assert_eq!(client(&p).read(reference).unwrap(), Value::Real(1.0));
}

#[test]
fn every_kind_of_refusal_has_a_name() {
    for (reply, text) in [
        (
            vec![0x50, READ, 0x91, 2, 0x91, 32],
            "unknown-property (property error)",
        ),
        (vec![0x60, 9], "unrecognized-service (rejected)"),
        (vec![0x71, 4], "segmentation-not-supported (aborted)"),
    ] {
        let p = peer(move |d| {
            let mut reply = reply.clone();
            reply.insert(1, apdu(d)[2]);
            vec![frame(&reply)]
        });
        match client(&p).read(present_value()) {
            Err(Error::Refused(refusal)) => assert_eq!(refusal.to_string(), text),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_write_is_sent_once() {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let p = peer(move |_| {
        seen.fetch_add(1, Ordering::Relaxed);
        vec![]
    });
    let result = client(&p).write(present_value(), &Value::Real(1.0), Some(8));
    assert!(matches!(result, Err(Error::OutcomeUnknown)));
    drop(p);
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

#[test]
fn a_malformed_acknowledgement_leaves_the_outcome_unknown() {
    // Right invoke ID, but not a SimpleACK for WriteProperty.
    let p = peer(|d| vec![frame(&[0x20, apdu(d)[2], 99])]);
    let result = client(&p).write(present_value(), &Value::Real(1.0), Some(8));
    assert!(matches!(result, Err(Error::OutcomeUnknown)));
}

#[test]
fn reserved_and_invalid_priorities_are_not_sent() {
    let p = peer(|_| panic!("nothing may be sent"));
    for priority in [0, 6, 17] {
        let result = client(&p).write(present_value(), &Value::Null, Some(priority));
        assert!(matches!(result, Err(Error::Invalid(_))));
    }
}

#[test]
fn a_command_reports_three_separate_facts() {
    // The acknowledgement is lost, the slot is set, a higher priority holds.
    let p = peer(|d| {
        let request = apdu(d);
        match request[3] {
            15 => vec![],
            READ if request[4..].contains(&0x57) => vec![real(d, 20.0)],
            READ => vec![real(d, 30.0)],
            _ => vec![frame(&[0x60, request[2], 9])],
        }
    });
    let report = client(&p).command(ai(1), 8, &Value::Real(20.0)).unwrap();
    assert!(!report.acknowledged);
    assert_eq!(report.slot, Some(Value::Real(20.0)));
    assert_eq!(report.effective, Some(Value::Real(30.0)));
}

#[test]
fn segments_arrive_in_any_condition() {
    // 20 segments; number 5 is lost once and number 7 arrives twice.
    let value: Vec<u8> = (0..200).flat_map(|i| [0x21, i]).collect();
    let expected: Vec<_> = (0..200).map(Value::Unsigned).collect();
    let mut body = Vec::new();
    let mut dropped = false;
    let mut next = 0u8;
    let p = peer(move |d| {
        let request = apdu(d);
        let mut out = Vec::new();
        let (from, window) = if request[0] == 2 {
            body = [&request[4..], &[0x3e], &value, &[0x3f]].concat();
            (0, 1)
        } else {
            assert_eq!(request[0] & 0xfc, 0x40, "expected a SegmentACK");
            (request[2] + 1, request[3])
        };
        let invoke = if request[0] == 2 {
            request[2]
        } else {
            request[1]
        };
        let chunks: Vec<_> = body.chunks(body.len().div_ceil(20)).collect();
        for number in from..(from + window).min(chunks.len() as u8) {
            next = next.max(number);
            if number == 5 && !dropped {
                dropped = true;
                continue;
            }
            let more = usize::from(number) + 1 < chunks.len();
            let head = [0x38 | u8::from(more) << 2, invoke, number, 16, READ];
            let segment = frame(&[&head[..], chunks[usize::from(number)]].concat());
            if number == 7 {
                out.push(segment.clone());
            }
            out.push(segment);
        }
        out
    });
    let read = client(&p)
        .read("dev:1/object-list".parse().unwrap())
        .unwrap();
    assert_eq!(read, Value::List(expected));
}

#[test]
fn an_endless_segmented_reply_is_cut_off() {
    let p = peer(|d| {
        let request = apdu(d);
        let (invoke, from) = match request[0] {
            2 => (request[2], 0),
            0x40 => (request[1], request[2].wrapping_add(1)),
            0x70 => return vec![],
            other => panic!("unexpected {other:#x}"),
        };
        (from..from.saturating_add(8))
            .map(|n| frame(&[&[0x3c, invoke, n, 8, READ][..], &[0; 100]].concat()))
            .collect()
    });
    assert!(matches!(
        client(&p).read(present_value()),
        Err(Error::Limit(_))
    ));
}

#[test]
fn batches_shrink_until_the_device_agrees() {
    let largest = Arc::new(AtomicUsize::new(0));
    let accepted = largest.clone();
    let p = device(40, move |d| {
        let request = apdu(d);
        if request[3] != READ_MULTIPLE {
            return None;
        }
        // Each reference in this test takes 9 octets.
        let n = (request.len() - 4) / 9;
        if n > 5 {
            return Some(vec![frame(&[0x71, request[2], 1])]);
        }
        accepted.fetch_max(n, Ordering::Relaxed);
        None
    });
    let refs: Vec<_> = (1..=40)
        .map(|i| PropertyRef::new(ai(i), Prop::PRESENT_VALUE))
        .collect();
    let rows = client(&p).read_many(&refs).unwrap();
    for (i, (row, reference)) in rows.iter().zip(&refs).enumerate() {
        assert_eq!(row.reference, *reference);
        assert_eq!(row.result, Ok(Value::Real(i as f32 + 1.0)));
    }
    assert_eq!(rows.len(), 40);
    assert_eq!(largest.load(Ordering::Relaxed), 4);
}

#[test]
fn a_device_without_batches_gets_single_reads() {
    let p = device(3, |d| {
        let request = apdu(d);
        (request[3] == READ_MULTIPLE).then(|| vec![frame(&[0x60, request[2], 9])])
    });
    let refs = ["ai:1/present-value", "ai:9/units", "ai:3/9999"].map(|r| r.parse().unwrap());
    let rows = client(&p).read_many(&refs).unwrap();
    assert_eq!(rows[0].result, Ok(Value::Real(1.0)));
    for (row, text) in rows[1..].iter().zip(["unknown-object", "unknown-property"]) {
        assert!(
            row.result
                .as_ref()
                .unwrap_err()
                .to_string()
                .starts_with(text)
        );
    }
}

#[test]
fn a_batch_never_exceeds_the_size_the_device_states() {
    let p = device(60, |d| {
        assert!(apdu(d).len() <= 128);
        let request = apdu(d);
        // Max_APDU_Length_Accepted is property 62: state 128.
        let asks = request[3] == READ && request.ends_with(&[0x19, 62]);
        asks.then(|| {
            let head = [0x30, request[2], READ];
            let value = [0x3e, 0x21, 128, 0x3f];
            vec![frame(&[&head[..], &request[4..], &value].concat())]
        })
    });
    let refs: Vec<_> = (1..=60)
        .map(|i| PropertyRef::new(ai(i), Prop::UNITS))
        .collect();
    let rows = client(&p).read_many(&refs).unwrap();
    assert!(rows.iter().all(|r| r.result == Ok(Value::Enumerated(98))));
}

#[test]
fn a_selector_is_refused_locally() {
    let p = peer(|_| panic!("nothing may be sent"));
    let refs = [PropertyRef::new(ai(1), Prop::ALL); 2];
    assert!(matches!(
        client(&p).read_many(&refs),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn an_inventory_survives_heavy_loss() {
    let mut n = 0;
    let p = device(199, move |_| {
        n += 1;
        (n % 3 == 0).then(Vec::new)
    });
    let inventory = client(&p).inventory(1000).unwrap();
    assert_eq!(inventory.device, 77);
    assert_eq!(inventory.objects.len(), 200);
    assert_eq!(inventory.objects[199].name.as_deref(), Some("Input 199"));
}

#[test]
fn a_thousand_objects_take_seconds() {
    let p = device(999, |_| None);
    let started = Instant::now();
    let inventory = client(&p).inventory(1000).unwrap();
    assert_eq!(inventory.objects.len(), 1000);
    assert!(inventory.objects.iter().all(|o| o.name.is_some()));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn an_inventory_stops_at_the_limit() {
    let p = device(20, |_| None);
    assert!(matches!(client(&p).inventory(20), Err(Error::Limit(_))));
    assert_eq!(client(&p).inventory(21).unwrap().objects.len(), 21);
}

#[test]
fn a_device_that_ignores_the_wildcard_is_asked_with_who_is() {
    let p = device(1, |d| {
        let request = apdu(d);
        // Any request that names device:4194303.
        let wildcard = request.windows(4).any(|w| w == [0x02, 0x3f, 0xff, 0xff]);
        wildcard.then(|| vec![frame(&[0x50, request[2], READ, 0x91, 1, 0x91, 31])])
    });
    assert_eq!(client(&p).identity().unwrap().instance, 77);
}

#[test]
fn points_carry_unit_and_status() {
    let p = device(1, |_| None);
    let point = client(&p).point(ai(1)).unwrap();
    assert_eq!(point.value, Ok(Value::Real(1.0)));
    assert_eq!(point.units, Some(Value::Enumerated(98)));
    assert_eq!(point.status, Some(StatusFlags::empty()));
    assert_eq!(point.name.as_deref(), Some("Input 1"));
}

#[test]
fn invoke_ids_start_over_on_a_new_port() {
    let p = device(1, |_| None);
    let mut client = client(&p);
    for _ in 0..600 {
        client.read(present_value()).unwrap();
    }
}

#[test]
fn a_routed_station_is_addressed_and_checked() {
    let p = peer(|d| {
        // Version, expecting reply + DNET, network 200, station 42, hop count.
        assert_eq!(&d[4..11], [1, 0x24, 0, 200, 1, 42, 255]);
        let local = frame(&d[11..]);
        let answer = |station: u8| {
            let mut reply = real(&local, station.into());
            reply.splice(5..6, [8, 0, 200, 1, station]);
            reply[3] += 4;
            reply
        };
        vec![real(&local, 0.0), answer(41), answer(42)]
    });
    let mut client = Client::connect(
        p.address,
        Options {
            station: Some(RemoteStation::new(200, &[42]).unwrap()),
            ..options()
        },
    )
    .unwrap();
    assert_eq!(client.read(present_value()).unwrap(), Value::Real(42.0));
}

#[test]
fn a_router_without_a_route_is_reported_at_once() {
    // Reject-Message-To-Network, reason 1, network 200.
    let p = peer(|_| vec![vec![0x81, 10, 0, 10, 1, 0x80, 3, 1, 0, 200]]);
    let station = Some("200:42".parse().unwrap());
    let mut client = Client::connect(
        p.address,
        Options {
            station,
            ..options()
        },
    )
    .unwrap();
    let started = Instant::now();
    assert!(matches!(client.read(present_value()), Err(Error::NoRoute)));
    assert!(started.elapsed() < Duration::from_millis(140));
}

#[test]
fn hostile_replies_never_panic() {
    // Every octet of a good reply takes every value; so does the length.
    let good = real(&frame(&[2, 0x65, 0, READ, 0x0c, 0, 0, 0, 1, 0x19, 85]), 1.0);
    let mut replies: Vec<Vec<u8>> = (0..good.len()).map(|n| good[..n].to_vec()).collect();
    for at in 0..good.len() {
        for value in 0..=255 {
            let mut bad = good.clone();
            bad[at] = value;
            replies.push(bad);
        }
    }
    let total = replies.len();
    let mut replies = replies.into_iter();
    let p = peer(move |d| {
        let invoke = apdu(d)[2];
        let mut out: Vec<_> = replies.by_ref().take(32).collect();
        for reply in &mut out {
            if reply.get(7) == Some(&0) {
                reply[7] = invoke;
            }
        }
        out.push(frame(&[0x60, invoke, 0]));
        out
    });
    let mut client = client(&p);
    for _ in 0..total.div_ceil(32) {
        let _ = client.read(present_value());
    }
}

#[test]
fn unusable_peers_and_options_are_refused() {
    for peer in [
        "0.0.0.0:47808",
        "255.255.255.255:47808",
        "224.0.0.1:47808",
        "127.0.0.1:0",
    ] {
        assert!(Client::connect(peer.parse().unwrap(), options()).is_err());
    }
    let peer = "127.0.0.1:47808".parse().unwrap();
    for bad in [
        Options {
            timeout: Duration::ZERO,
            ..options()
        },
        Options {
            timeout: Duration::MAX,
            ..options()
        },
        Options {
            batch: 0,
            ..options()
        },
    ] {
        assert!(Client::connect(peer, bad).is_err());
    }
}

#[test]
fn refusals_compare_by_content() {
    let p = device(1, |_| None);
    let error = client(&p).read(PropertyRef::new(parse_object("av:5").unwrap(), Prop::UNITS));
    let Err(Error::Refused(refusal @ Refusal::Error { .. })) = error else {
        panic!("{error:?}")
    };
    assert_eq!(refusal.to_string(), "unknown-object (object error)");
}

/// Everything the interface returns can be named without another dependency.
#[test]
fn result_types_can_be_named() {
    fn has_name<T>() {}
    has_name::<(bacnet_kit::Date, bacnet_kit::Time)>();
    has_name::<(bacnet_kit::ErrorClass, bacnet_kit::ErrorCode)>();
    has_name::<(bacnet_kit::RejectReason, bacnet_kit::AbortReason)>();
    use bacnet_kit::client;
    has_name::<(client::EventState, client::NotifyType, client::Segmentation)>();
    has_name::<(
        client::EventTransitionBits,
        client::LogStatus,
        client::Timestamp,
    )>();
}
