#![cfg(feature = "std")]
mod common;
use bacnet_kit::{
    StatusFlags, Value,
    client::{Error, Source, Watch, WatchEvent, WatchOptions},
};
use common::{ai, apdu, client, device, frame};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SUBSCRIBE: u8 = 5;

fn options() -> WatchOptions {
    WatchOptions {
        interval: Duration::from_millis(400),
        ..Default::default()
    }
}
fn events(watch: &mut Watch, time: Duration) -> Vec<WatchEvent> {
    let end = Instant::now() + time;
    std::iter::from_fn(|| watch.next_until(end).unwrap()).collect()
}
fn values(events: &[WatchEvent], wanted: Source) -> Vec<f64> {
    events
        .iter()
        .filter_map(|e| match e {
            WatchEvent::Value { source, value, .. } if *source == wanted => value.as_f64(),
            _ => None,
        })
        .collect()
}
/// Notification parameters for analog-input:1 of device 77.
fn notice(process: u8, value: f32) -> Vec<u8> {
    let mut body = vec![
        0x09, process, 0x1c, 2, 0, 0, 77, 0x2c, 0, 0, 0, 1, 0x39, 60, 0x4e,
    ];
    body.extend([0x09, 85, 0x2e, 0x44]);
    body.extend(value.to_be_bytes());
    body.extend([0x2f, 0x09, 111, 0x2e, 0x82, 4, 0x40, 0x2f, 0x4f]);
    body
}

#[test]
fn notifications_carry_the_change() {
    let p = device(1, |d| {
        let request = apdu(d);
        (request[3] == SUBSCRIBE).then(|| {
            assert_eq!(request[4], 0x09, "one-octet process identifier");
            let process = request[5];
            let send = |process, value| frame(&[&[0x10, 2][..], &notice(process, value)].concat());
            vec![
                // Even before the acknowledgement, and for another process.
                send(process, 5.0),
                frame(&[0x20, request[2], SUBSCRIBE]),
                send(process.wrapping_add(100), 99.0),
                send(process, 6.0),
            ]
        })
    });
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    let events = events(&mut watch, Duration::from_millis(300));
    assert_eq!(values(&events, Source::Notification), [5.0, 6.0]);
    assert_eq!(values(&events, Source::Read), [1.0]);
    assert!(watch.is_subscribed());
    let Some(WatchEvent::Value { status, .. }) = events.last() else {
        panic!("{events:?}")
    };
    assert_eq!(*status, Some(StatusFlags::FAULT));
}

#[test]
fn confirmed_notifications_are_acknowledged_and_not_repeated() {
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = received.clone();
    let p = device(1, move |d| {
        let request = apdu(d);
        if request[0] >> 4 != 0 {
            log.lock().unwrap().push(request.to_vec());
            return Some(vec![]);
        }
        (request[3] == SUBSCRIBE).then(|| {
            let process = request[5];
            let send =
                |invoke, process| frame(&[&[0, 5, invoke, 1][..], &notice(process, 5.0)].concat());
            vec![
                frame(&[0x20, request[2], SUBSCRIBE]),
                send(40, process),
                send(40, process),
                send(41, process.wrapping_add(100)),
            ]
        })
    });
    let options = WatchOptions {
        confirmed: true,
        ..options()
    };
    let mut watch = client(&p).watch(ai(1), options).unwrap();
    let events = events(&mut watch, Duration::from_millis(300));
    assert_eq!(values(&events, Source::Notification), [5.0]);
    let expected = [
        vec![0x20, 40, 1],
        vec![0x20, 40, 1],
        // Unknown subscription.
        vec![0x50, 41, 1, 0x91, 5, 0x91, 79],
    ];
    assert_eq!(*received.lock().unwrap(), expected);
}

#[test]
fn a_refused_subscription_leaves_timed_reads() {
    // The responder itself has no SubscribeCOV.
    let p = device(1, |_| None);
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    let events = events(&mut watch, Duration::from_millis(1000));
    assert_eq!(values(&events, Source::Read), [1.0, 1.0, 1.0]);
    let refused = |e: &&WatchEvent| matches!(e, WatchEvent::SubscriptionFailed(Error::Refused(_)));
    assert_eq!(events.iter().filter(refused).count(), 1);
}

#[test]
fn a_lost_subscription_request_is_repeated() {
    let mut requests = Vec::new();
    let p = device(1, move |d| {
        let request = apdu(d);
        (request[3] == SUBSCRIBE).then(|| {
            requests.push(request.to_vec());
            assert_eq!(requests[0], request);
            match requests.len() {
                1 => vec![],
                _ => vec![frame(&[0x20, request[2], SUBSCRIBE])],
            }
        })
    });
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    let events = events(&mut watch, Duration::from_millis(350));
    assert!(events.iter().any(|e| matches!(e, WatchEvent::Subscribed)));
}

#[test]
fn a_device_that_disappears_is_reported() {
    let mut reads = 0;
    let p = device(1, move |d| {
        if apdu(d)[3] != SUBSCRIBE {
            reads += 1;
        }
        // The first read needs a few requests; then silence.
        (reads > 3).then(Vec::new)
    });
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    let events = events(&mut watch, Duration::from_millis(1500));
    assert_eq!(values(&events, Source::Read)[0], 1.0);
    let failed = |e: &WatchEvent| matches!(e, WatchEvent::ReadFailed(Error::Timeout));
    assert!(events.iter().any(failed), "{events:?}");
}

#[test]
fn cancel_ends_the_subscription() {
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = received.clone();
    let p = device(1, move |d| {
        let request = apdu(d);
        (request[3] == SUBSCRIBE).then(|| {
            log.lock().unwrap().push(request[4..].to_vec());
            vec![frame(&[0x20, request[2], SUBSCRIBE])]
        })
    });
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    events(&mut watch, Duration::from_millis(100));
    watch.cancel();
    let received = received.lock().unwrap();
    assert_eq!(received.len(), 2);
    // Without "confirmed" and "lifetime": a cancellation (clause 13.14.1.1.4).
    assert_eq!(received[1], received[0][..7]);
}

#[test]
fn impossible_options_are_refused() {
    let p = device(1, |_| None);
    for bad in [
        WatchOptions {
            lease: Duration::from_secs(1),
            ..options()
        },
        WatchOptions {
            interval: Duration::ZERO,
            ..options()
        },
    ] {
        assert!(client(&p).watch(ai(1), bad).is_err());
    }
}

#[test]
fn values_of_every_point_type_are_reported() {
    let p = device(1, |d| {
        let request = apdu(d);
        (request[3] == SUBSCRIBE).then(|| {
            let mut body = notice(request[5], 0.0);
            // Replace the REAL with an enumerated value.
            body.splice(18..23, [0x91, 1]);
            vec![frame(&[&[0x10, 2][..], &body].concat())]
        })
    });
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    let events = events(&mut watch, Duration::from_millis(100));
    let found = events.iter().any(|e| {
        matches!(e, WatchEvent::Value { source: Source::Notification, value, .. }
            if *value == Value::Enumerated(1))
    });
    assert!(found, "{events:?}");
}

#[test]
fn a_forgotten_subscription_does_not_hide_a_change() {
    let mut reads = 0;
    let p = device(1, move |d| {
        let request = apdu(d);
        if request[3] == SUBSCRIBE {
            // Acknowledged, and never served.
            return Some(vec![frame(&[0x20, request[2], SUBSCRIBE])]);
        }
        reads += 1;
        // Later single reads show another value.
        (reads > 3 && request[3] == 14).then(|| {
            let mut points = [bacnet_kit::device::Point::analog_input(
                1,
                "Input 1",
                9.0,
                bacnet_kit::EngineeringUnits::PERCENT,
            )];
            common::respond(d, &mut points)
        })
    });
    let mut watch = client(&p).watch(ai(1), options()).unwrap();
    let events = events(&mut watch, Duration::from_millis(1700));
    assert!(watch.is_subscribed());
    assert_eq!(values(&events, Source::Notification), []);
    assert_eq!(values(&events, Source::Read).first(), Some(&1.0));
    assert_eq!(values(&events, Source::Read).last(), Some(&9.0));
}
