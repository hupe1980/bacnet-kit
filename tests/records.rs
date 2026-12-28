#![cfg(feature = "std")]
mod common;
use bacnet_kit::{
    Value,
    client::{Error, FileContent, LogContent},
    parse_object,
};
use common::{Peer, apdu, client, frame, peer};
use std::time::Duration;

const READ: u8 = 12;

/// Answers ReadProperty from a table and passes everything else on.
fn with_properties(
    table: &'static [(u8, u16)],
    mut other: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
) -> Peer {
    peer(move |d| {
        let request = apdu(d);
        if request[3] != READ {
            return vec![frame(&other(request))];
        }
        let property = *request.last().unwrap();
        let value = table.iter().find(|(p, _)| *p == property);
        let Some((_, value)) = value else {
            return vec![frame(&[0x50, request[2], READ, 0x91, 2, 0x91, 32])];
        };
        let [hi, lo] = value.to_be_bytes();
        // File_Access_Method is enumerated, the others are unsigned.
        let tag = if property == 41 { 0x92 } else { 0x22 };
        let head = [0x30, request[2], READ];
        vec![frame(
            &[&head[..], &request[4..], &[0x3e, tag, hi, lo, 0x3f]].concat(),
        )]
    })
}

/// A log record at 12:MM:00 with a REAL.
fn record(minute: u8, value: f32) -> Vec<u8> {
    let mut out = vec![
        0x0e, 0xa4, 126, 12, 28, 1, 0xb4, 12, minute, 0, 0, 0x0f, 0x1e, 0x2c,
    ];
    out.extend(value.to_be_bytes());
    out.extend([0x1f, 0x2a, 4, 0]);
    out
}
fn range_reply(invoke: u8, count: u8, items: &[u8]) -> Vec<u8> {
    let head = [
        0x30, invoke, 26, 0x0c, 5, 0, 0, 1, 0x19, 131, 0x3a, 5, 0, 0x49, count, 0x5e,
    ];
    [&head[..], items, &[0x5f]].concat()
}

#[test]
fn a_trend_is_read_in_parts() {
    // 7 records; at most 2 per reply. Ask for the newest 5.
    let p = with_properties(&[(141, 7), (145, 900)], |request| {
        // byPosition [3]: reference index, count.
        assert_eq!(&request[4..12], [0x0c, 5, 0, 0, 1, 0x19, 131, 0x3e]);
        let (position, count) = (request[13], request[15]);
        assert!(position + count == 8);
        let n = count.min(2);
        let items: Vec<_> = (position..position + n)
            .flat_map(|i| record(i, i.into()))
            .collect();
        range_reply(request[2], n, &items)
    });
    let log = parse_object("trend-log:1").unwrap();
    let trend = client(&p).trend(log, 5).unwrap();
    let values: Vec<_> = trend
        .records
        .iter()
        .map(|r| match &r.content {
            LogContent::Value(Value::Real(v)) => *v,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(values, [3.0, 4.0, 5.0, 6.0, 7.0]);
    assert_eq!((trend.available, trend.moved), (7, false));
}

#[test]
fn log_events_are_not_values() {
    let p = with_properties(&[(141, 2)], |request| {
        let stamp = [0x0e, 0xa4, 126, 12, 28, 1, 0xb4, 12, 0, 0, 0, 0x0f];
        let status = [&stamp[..], &[0x1e, 0x0a, 5, 0x80, 0x1f]].concat();
        let failure = [&stamp[..], &[0x1e, 0x8e, 0x91, 2, 0x91, 32, 0x8f, 0x1f]].concat();
        range_reply(request[2], 2, &[status, failure].concat())
    });
    let log = parse_object("trend-log:1").unwrap();
    let records = client(&p).trend(log, 10).unwrap().records;
    assert!(matches!(records[0].content, LogContent::Status(_)));
    assert!(matches!(records[1].content, LogContent::Failure { .. }));
}

#[test]
fn a_trend_with_a_wrong_count_is_refused() {
    let p = with_properties(&[(141, 7)], |request| {
        range_reply(request[2], 3, &record(1, 1.0))
    });
    let log = parse_object("trend-log:1").unwrap();
    assert!(matches!(client(&p).trend(log, 5), Err(Error::Invalid(_))));
}

/// One event summary: high-limit, only to-offnormal unacknowledged.
fn summary(instance: u8) -> Vec<u8> {
    let mut out = vec![0x0c, 0, 0x80, 0, instance, 0x19, 3, 0x2a, 5, 0x60, 0x3e];
    for time in [12, 255, 255] {
        out.extend([0x0c, time, time, time, time]);
    }
    out.extend([
        0x3f, 0x49, 0, 0x5a, 5, 0xe0, 0x6e, 0x21, 3, 0x21, 3, 0x21, 200, 0x6f,
    ]);
    out
}
fn events(invoke: u8, summaries: &[u8], more: bool) -> Vec<u8> {
    [
        &[0x30, invoke, 29, 0x0e][..],
        summaries,
        &[0x0f, 0x19, more.into()],
    ]
    .concat()
}

#[test]
fn alarms_continue_after_the_last_object() {
    let p = with_properties(&[], |request| match request[4..] {
        [] => events(request[2], &[summary(1), summary(2)].concat(), true),
        [0x0c, 0, 0x80, 0, 2] => events(request[2], &summary(3), false),
        ref other => panic!("{other:02x?}"),
    });
    let mut client = client(&p);
    let alarms = client.alarms(10).unwrap();
    let ids: Vec<_> = alarms.iter().map(|a| a.object.instance_number()).collect();
    assert_eq!(ids, [1, 2, 3]);
    assert_eq!(alarms[0].state.to_string(), "HIGH_LIMIT");
    let waiting: Vec<_> = alarms[0]
        .unacknowledged
        .iter_names()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(waiting, ["TO_OFFNORMAL"]);
    assert_eq!(alarms[0].priorities, [3, 3, 200]);
    assert!(matches!(client.alarms(2), Err(Error::Limit(_))));
}

#[test]
fn alarms_that_repeat_end_the_loop() {
    let p = with_properties(&[], |request| events(request[2], &summary(1), true));
    assert!(matches!(client(&p).alarms(1000), Err(Error::Invalid(_))));
    let p = with_properties(&[], |request| events(request[2], &[], true));
    assert!(matches!(client(&p).alarms(1000), Err(Error::Invalid(_))));
}

/// AtomicReadFile for a stream of `size` octets, `part` octets per reply.
fn stream(size: usize, part: usize) -> Peer {
    with_properties(&[(41, 1), (62, 480)], move |request| {
        // file:1, opening tag 0, signed position (1 or 2 octets).
        assert_eq!(&request[4..10], [0xc4, 2, 0x80, 0, 1, 0x0e]);
        let at = match request[10] {
            0x31 => usize::from(request[11]),
            0x32 => usize::from(u16::from_be_bytes([request[11], request[12]])),
            other => panic!("{other:#x}"),
        };
        let n = part.min(size - at);
        let position = (at as u16).to_be_bytes();
        let mut reply = vec![
            0x30,
            request[2],
            6,
            0x10 | u8::from(at + n == size),
            0x0e,
            0x32,
        ];
        reply.extend(position);
        match n {
            0 => reply.push(0x60),
            1..254 => reply.extend([0x65, n as u8]),
            _ => reply.extend([0x65, 254, (n >> 8) as u8, n as u8]),
        }
        reply.extend((at..at + n).map(|i| i as u8));
        reply.push(0x0f);
        reply
    })
}

#[test]
fn a_file_is_complete_or_an_error() {
    let file = parse_object("file:1").unwrap();
    let content = client(&stream(1000, 300)).read_file(file, 1000).unwrap();
    let expected: Vec<u8> = (0..1000).map(|i| i as u8).collect();
    assert_eq!(content, FileContent::Stream(expected));
    let result = client(&stream(1000, 300)).read_file(file, 999);
    assert!(matches!(result, Err(Error::Limit(_))));
    // No progress.
    let result = client(&stream(1000, 0)).read_file(file, 1000);
    assert!(matches!(result, Err(Error::Invalid(_))));
}

#[test]
fn the_wrong_object_type_is_refused_locally() {
    let p = peer(|_| panic!("nothing may be sent"));
    let point = common::ai(1);
    assert!(client(&p).trend(point, 1).is_err());
    assert!(client(&p).read_file(point, 1).is_err());
    std::thread::sleep(Duration::from_millis(30));
}
