//! The offline MS/TP command.
use super::{args::FrameInput, output::Output};
use crate::{Failure, Outcome};
use bacnet_kit::mstp::{InspectError, MAX_RECORD, inspect};
use serde_json::json;
use std::io::{self, Read};

fn parse_hex(text: &str) -> Outcome<Vec<u8>> {
    let mut bytes = Vec::new();
    for group in text.split_ascii_whitespace() {
        let (pairs, rest) = group.as_bytes().as_chunks::<2>();
        if !rest.is_empty() {
            return Err(Failure::usage("expected two hex digits per octet"));
        }
        for [hi, lo] in pairs {
            if bytes.len() == MAX_RECORD {
                return Err(Failure::usage(InspectError::TooLarge.to_string()));
            }
            let digit = |b: u8| {
                char::from(b)
                    .to_digit(16)
                    .ok_or_else(|| Failure::usage("invalid hex digit"))
            };
            bytes.push((digit(*hi)? << 4 | digit(*lo)?) as u8);
        }
    }
    Ok(bytes)
}

pub fn run(input: FrameInput, out: &Output) -> Outcome<()> {
    let mut record = match input.hex {
        Some(hex) => parse_hex(&hex)?,
        None => {
            let mut bytes = Vec::new();
            let limit = MAX_RECORD as u64 + 1;
            io::stdin().lock().take(limit).read_to_end(&mut bytes)?;
            bytes
        }
    };
    let frame = inspect(&mut record).map_err(|e| Failure::local(e.to_string()))?;
    let kind = frame.header.frame_type;
    let (source, destination) = (frame.header.source, frame.header.destination);
    out.row(
        || {
            format!(
                "Frame        {kind} ({})\nSource       {source}\nDestination  {destination}{}\nData octets  {}\nWire octets  {}\nPad          {}",
                kind.to_raw(),
                if destination == 255 { " (broadcast)" } else { "" },
                frame.data_octets,
                frame.wire_octets,
                if frame.padded { "FF" } else { "none" },
            )
        },
        || {
            json!({
                "frame": kind.to_string(),
                "frame_type": kind.to_raw(),
                "source": source,
                "destination": destination,
                "data_octets": frame.data_octets,
                "wire_octets": frame.wire_octets,
                "padded": frame.padded,
            })
        },
    )?;
    Ok(())
}
