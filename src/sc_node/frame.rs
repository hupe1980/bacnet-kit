//! The Secure Connect message envelope (Annex AB.2).
pub(super) type Vmac = [u8; 6];
pub(super) const BROADCAST: Vmac = [0xff; 6];

pub(super) const RESULT: u8 = 0;
pub(super) const NPDU: u8 = 1;
pub(super) const CONNECT_REQUEST: u8 = 6;
pub(super) const CONNECT_ACCEPT: u8 = 7;
pub(super) const DISCONNECT_REQUEST: u8 = 8;
pub(super) const DISCONNECT_ACK: u8 = 9;
pub(super) const HEARTBEAT_REQUEST: u8 = 10;
pub(super) const HEARTBEAT_ACK: u8 = 11;

const ORIGIN: u8 = 8;
const DESTINATION: u8 = 4;
const DESTINATION_OPTIONS: u8 = 2;
const DATA_OPTIONS: u8 = 1;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Frame<'a> {
    pub function: u8,
    pub id: u16,
    pub origin: Option<Vmac>,
    pub destination: Option<Vmac>,
    /// An option that this node must understand, and does not.
    pub not_understood: bool,
    pub payload: &'a [u8],
}

pub(super) fn encode(function: u8, id: u16, destination: Option<Vmac>, payload: &[u8]) -> Vec<u8> {
    let control = if destination.is_some() {
        DESTINATION
    } else {
        0
    };
    let [hi, lo] = id.to_be_bytes();
    let mut out = vec![function, control, hi, lo];
    out.extend(destination.iter().flatten());
    out.extend_from_slice(payload);
    out
}

pub(super) fn decode(data: &[u8]) -> Option<Frame<'_>> {
    let (&[function, control, hi, lo], mut rest) = data.split_first_chunk()?;
    let mut vmac = |flag| {
        if control & flag == 0 {
            return Some(None);
        }
        let (address, tail) = rest.split_first_chunk()?;
        rest = tail;
        Some(Some(*address))
    };
    let (origin, destination) = (vmac(ORIGIN)?, vmac(DESTINATION)?);
    let mut not_understood = false;
    for flag in [DESTINATION_OPTIONS, DATA_OPTIONS] {
        let mut more = control & flag != 0;
        while more {
            // Marker: more options, must understand, has data, five bits of type.
            let (&marker, tail) = rest.split_first()?;
            rest = tail;
            more = marker & 0x80 != 0;
            // Data option 1 is Secure Path, a statement without obligations.
            let known = flag == DATA_OPTIONS && marker & 0x1f == 1;
            not_understood |= marker & 0x40 != 0 && !known;
            if marker & 0x20 != 0 {
                let (len, tail) = rest.split_first_chunk()?;
                rest = tail.get(u16::from_be_bytes(*len).into()..)?;
            }
        }
    }
    Some(Frame {
        function,
        id: u16::from_be_bytes([hi, lo]),
        origin,
        destination,
        not_understood,
        payload: rest,
    })
}

/// Whether a Connect-Accept describes a usable hub: 26 octets with a VMAC, a
/// UUID, and the largest message and NPDU the hub accepts.
pub(super) fn valid_accept(payload: &[u8], npdu_len: usize) -> bool {
    let Ok(accept) = <&[u8; 26]>::try_from(payload) else {
        return false;
    };
    let vmac = &accept[..6];
    let max = |at: usize| usize::from(u16::from_be_bytes([accept[at], accept[at + 1]]));
    vmac != [0; 6]
        && vmac != BROADCAST
        && accept[6..22] != [0; 16]
        && max(22) >= npdu_len + 10
        && max(24) >= npdu_len
}

/// Error class and code of a negative result for `function`.
pub(super) fn refusal(payload: &[u8], function: u8) -> Option<(u16, u16)> {
    match payload {
        [f, 1, _marker, c1, c0, e1, e0, ..] if *f == function => Some((
            u16::from_be_bytes([*c1, *c0]),
            u16::from_be_bytes([*e1, *e0]),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelopes() {
        let sent = encode(NPDU, 0x1234, Some([2; 6]), &[9, 9]);
        assert_eq!(sent, [1, 4, 0x12, 0x34, 2, 2, 2, 2, 2, 2, 9, 9]);
        let got = decode(&sent).unwrap();
        assert_eq!((got.function, got.id), (NPDU, 0x1234));
        assert_eq!((got.origin, got.destination), (None, Some([2; 6])));
        assert_eq!(got.payload, [9, 9]);
        assert!((0..10).all(|n| decode(&sent[..n]).is_none()));
    }

    #[test]
    fn options() {
        // Two destination options: one with data, then one that must be understood.
        let got = [1, 2, 0, 1, 0xa1, 0, 2, 7, 7, 0x42, 9];
        let frame = decode(&got).unwrap();
        assert!(frame.not_understood);
        assert_eq!(frame.payload, [9]);
        // A Secure Path data option is understood.
        let frame = decode(&[1, 1, 0, 1, 0x41, 9]).unwrap();
        assert!(!frame.not_understood);
        assert_eq!(frame.payload, [9]);
        // An option length past the end is malformed.
        assert_eq!(decode(&[1, 1, 0, 1, 0x21, 0, 9, 1]), None);
        assert_eq!(decode(&[1, 1, 0, 1, 0x81]), None);
    }

    #[test]
    fn connect_accept_rules() {
        let mut good = [1u8; 26];
        good[22..].copy_from_slice(&[0x16, 0x49, 5, 0xd9]);
        assert!(valid_accept(&good, 100));
        for (range, value) in [
            (0..6, 0),
            (0..6, 0xff),
            (6..22, 0),
            (22..24, 0),
            (24..26, 0),
        ] {
            let mut bad = good;
            bad[range].fill(value);
            assert!(!valid_accept(&bad, 100));
        }
        assert!(!valid_accept(&good[..25], 100));
        assert!(!valid_accept(&[1; 27], 100));
        assert!(!valid_accept(&good, 1498));
    }

    #[test]
    fn results() {
        assert_eq!(refusal(&[6, 1, 0, 0, 7, 0, 9], 6), Some((7, 9)));
        assert_eq!(refusal(&[6, 0], 6), None);
        assert_eq!(refusal(&[1, 1, 0, 0, 7, 0, 9], 6), None);
    }
}
