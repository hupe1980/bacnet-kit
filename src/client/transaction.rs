//! One confirmed request with retransmission and segmented replies (clause 5.4).
use super::{
    Error,
    link::{BUFFER, Link, Received},
};
use crate::apdu::{self, Answer, MAX_SEGMENTS};
use bacnet_types::enums::{AbortReason, ConfirmedServiceChoice as Service};
use std::time::{Duration, Instant};

/// Segments the device may send before waiting for an acknowledgement.
const WINDOW: u8 = 8;

pub(super) struct Exchange<'a> {
    pub link: &'a Link,
    pub timeout: Duration,
    /// Further transmissions after the first.
    pub retries: u8,
    /// Report every failure after transmission as an unknown outcome.
    pub once: bool,
    pub invoke: u8,
    pub service: Service,
}
impl Exchange<'_> {
    /// Returns the reply body, which is empty for a simple acknowledgement.
    pub fn run(&self, body: &[u8]) -> Result<Vec<u8>, Error> {
        let request = apdu::request(self.invoke, self.service, body, !self.once);
        self.link.send(&request, true)?;
        match self.wait(&request) {
            Err(Error::Refused(refusal)) => Err(Error::Refused(refusal)),
            Err(_) if self.once => Err(Error::OutcomeUnknown),
            other => other,
        }
    }

    fn wait(&self, request: &[u8]) -> Result<Vec<u8>, Error> {
        let mut packet = [0; BUFFER];
        for attempt in 0..=self.retries {
            if attempt > 0 {
                self.link.send(request, true)?;
            }
            let due = Instant::now() + self.timeout;
            while Instant::now() < due {
                let apdu = match self.link.receive(&mut packet, due)? {
                    Received::Apdu(apdu) => apdu,
                    Received::NoRoute => return Err(Error::NoRoute),
                    Received::Nothing => continue,
                };
                match apdu::answer(apdu, self.invoke, self.service) {
                    Some(Answer::Done) => return Ok(Vec::new()),
                    Some(Answer::Body(body)) => return Ok(body.to_vec()),
                    Some(Answer::Refused(refusal)) => return Err(Error::Refused(refusal)),
                    Some(Answer::Segment {
                        number: 0,
                        window,
                        more,
                        body,
                    }) => return self.collect(window, more, body.to_vec()),
                    Some(Answer::Segment { .. }) | None => {}
                }
            }
        }
        Err(Error::Timeout)
    }

    fn acknowledge(&self, number: u8, window: u8, negative: bool) -> Result<(), Error> {
        let kind = 0x40 | u8::from(negative) << 1;
        self.link.send(&[kind, self.invoke, number, window], false)
    }

    fn abort(&self, reason: AbortReason) {
        // Best effort: the device also gives up by itself.
        let _ = self.link.send(&[0x70, self.invoke, reason.to_raw()], false);
    }

    /// Receive the segments after the first one.
    fn collect(&self, proposed: u8, more: bool, mut body: Vec<u8>) -> Result<Vec<u8>, Error> {
        if !(1..=127).contains(&proposed) {
            self.abort(AbortReason::WINDOW_SIZE_OUT_OF_RANGE);
            return Err(Error::Invalid(
                "the device proposed an invalid segment window",
            ));
        }
        let window = proposed.min(WINDOW);
        self.acknowledge(0, window, false)?;
        if !more {
            return Ok(body);
        }
        let (mut last, mut window_end, mut gap) = (0u8, window, false);
        let mut packet = [0; BUFFER];
        // Every new segment extends the wait, so slow links work. The total
        // stays bounded by the segment limit.
        let mut due = Instant::now() + self.timeout;
        while Instant::now() < due {
            let Received::Apdu(apdu) = self.link.receive(&mut packet, due)? else {
                continue;
            };
            let (number, more, part) = match apdu::answer(apdu, self.invoke, self.service) {
                Some(Answer::Segment {
                    number, more, body, ..
                }) => (number, more, body),
                Some(Answer::Refused(refusal)) => return Err(Error::Refused(refusal)),
                _ => continue,
            };
            if number == last {
                // Our acknowledgement was lost and the device repeated the window.
                self.acknowledge(last, window, false)?;
                continue;
            }
            if number != last + 1 {
                // Ask once per gap for everything after the last good segment.
                if number > last && !gap {
                    gap = true;
                    window_end = last.saturating_add(window);
                    self.acknowledge(last, window, true)?;
                }
                continue;
            }
            if number >= MAX_SEGMENTS {
                self.abort(AbortReason::BUFFER_OVERFLOW);
                return Err(Error::Limit("the reply has more than 64 segments"));
            }
            body.extend_from_slice(part);
            last = number;
            gap = false;
            due = Instant::now() + self.timeout;
            if !more {
                self.acknowledge(last, window, false)?;
                return Ok(body);
            }
            if last == window_end {
                window_end = last.saturating_add(window);
                self.acknowledge(last, window, false)?;
            }
        }
        self.abort(AbortReason::TSM_TIMEOUT);
        Err(Error::Timeout)
    }
}
