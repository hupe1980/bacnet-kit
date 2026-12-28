#![cfg(feature = "std")]
//! Discovery through directed targets and a scripted broadcast manager. Real
//! broadcasts are covered by the interoperability job.
mod common;
use bacnet_kit::client::{Discovered, Discovery, Error, discover};
use common::{Peer, frame, peer};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_millis(300);

/// I-Am for a device instance below 256.
fn i_am(instance: u8) -> Vec<u8> {
    vec![
        0x10, 0, 0xc4, 2, 0, 0, instance, 0x22, 5, 0xc4, 0x91, 3, 0x21, 99,
    ]
}
fn ask(p: &Peer, options: Discovery) -> Result<Discovered, Error> {
    discover(&Discovery {
        target: options.bbmd.is_none().then_some(p.address),
        wait: WAIT,
        ..options
    })
}

#[test]
fn repeated_answers_are_one_device() {
    let p = peer(|d| {
        // Directed, local network only, no range.
        assert_eq!(d, [0x81, 10, 0, 8, 1, 0, 0x10, 8]);
        vec![frame(&i_am(5)), frame(&i_am(5))]
    });
    let found = ask(&p, Discovery::default()).unwrap().devices;
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].instance, found[0].address), (5, p.address));
    assert_eq!((found[0].vendor_id, found[0].max_apdu), (99, 1476));
    assert!(!found[0].duplicate);
}

#[test]
fn stations_behind_a_router_are_told_apart_and_duplicates_flagged() {
    let p = peer(|_| {
        let from = |station, instance| {
            let mut answer = frame(&i_am(instance));
            answer.splice(5..6, [8, 0, 200, 1, station]);
            answer[3] += 4;
            answer
        };
        vec![from(2, 9), from(1, 7), from(3, 7)]
    });
    let found = ask(&p, Discovery::default()).unwrap().devices;
    let shown: Vec<_> = found
        .iter()
        .map(|d| (d.instance, d.station.unwrap().to_string(), d.duplicate))
        .collect();
    let expected = [(7, "200:1", true), (7, "200:3", true), (9, "200:2", false)];
    assert_eq!(shown, expected.map(|(i, s, d)| (i, s.to_owned(), d)));
}

#[test]
fn unusable_announcements_are_ignored() {
    let p = peer(|_| {
        let mut wildcard = i_am(0);
        wildcard[3..7].copy_from_slice(&[2, 0x3f, 0xff, 0xff]);
        let mut no_device = i_am(1);
        no_device[3] = 0;
        // SLEN 200 with SNET 200.
        let bad_length = [&[0x81, 10, 0, 24, 1, 8, 0, 200, 200, 1][..], &i_am(3)].concat();
        vec![
            frame(&wildcard),
            frame(&no_device),
            frame(&i_am(2)[..9]),
            bad_length,
            // Outside the requested range.
            frame(&i_am(200)),
            frame(&i_am(4)),
        ]
    });
    let range = Some((1, 100));
    let found = ask(
        &p,
        Discovery {
            range,
            ..Default::default()
        },
    )
    .unwrap();
    let instances: Vec<_> = found.devices.iter().map(|d| d.instance).collect();
    assert_eq!(instances, [4]);
}

#[test]
fn a_broadcast_manager_distributes_the_question() {
    let p = peer(|d| match d[1] {
        // Register-Foreign-Device.
        5 => vec![vec![0x81, 0, 0, 6, 0, 0]],
        // Distribute-Broadcast-To-Network, to every network.
        9 => {
            assert_eq!(&d[4..], [1, 0x20, 0xff, 0xff, 0, 255, 0x10, 8]);
            let npdu = [&[1, 0][..], &i_am(5)].concat();
            let origin = [198, 51, 100, 9, 0xba, 0xc0];
            let mut forwarded = vec![0x81, 4, 0, (10 + npdu.len()) as u8];
            forwarded.extend(origin);
            forwarded.extend(npdu);
            vec![forwarded]
        }
        other => panic!("unexpected function {other}"),
    });
    let options = Discovery {
        bbmd: Some(p.address),
        global: true,
        ..Default::default()
    };
    let found = ask(&p, options).unwrap().devices;
    assert_eq!(found[0].address, "198.51.100.9:47808".parse().unwrap());
}

#[test]
fn a_refused_registration_is_an_error() {
    let p = peer(|_| vec![vec![0x81, 0, 0, 6, 0, 0x30]]);
    let bbmd = Some(p.address);
    let result = ask(
        &p,
        Discovery {
            bbmd,
            ..Default::default()
        },
    );
    assert!(matches!(result, Err(Error::Invalid(_))));
}

#[test]
fn a_flood_does_not_extend_the_wait() {
    let p = peer(|_| (0..=255).map(|i| frame(&i_am(i))).collect());
    let started = Instant::now();
    let found = ask(&p, Discovery::default()).unwrap();
    assert!(found.devices.len() <= 256);
    assert!(started.elapsed() < WAIT * 3);
}
