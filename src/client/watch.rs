//! Changes of one point: notifications for speed, timed reads for certainty.
use super::{
    Client, Error,
    inventory::status_flags,
    link::{BUFFER, Link, Received},
};
use crate::{
    ObjectIdentifier, PropertyIdentifier as Prop, StatusFlags, Value,
    apdu::{self, Answer},
};
use bacnet_services::cov::{CovNotificationRequest, SubscribeCOVRequest};
use bacnet_types::enums::ConfirmedServiceChoice as Service;
use bytes::BytesMut;
use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

/// Tells apart the watches of this process.
static PROCESS: AtomicU32 = AtomicU32::new(1);

const CONFIRMED_COV: u8 = 1;
const UNCONFIRMED_COV: u8 = 2;

#[derive(Debug, Clone, Copy)]
pub struct WatchOptions {
    /// Ask for notifications that the device repeats until acknowledged.
    pub confirmed: bool,
    /// Lifetime of the subscription, renewed at half time. If this program
    /// dies, the device forgets it after this long.
    pub lease: Duration,
    /// Read the point this often, whether or not notifications arrive.
    pub interval: Duration,
}
impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            confirmed: false,
            lease: Duration::from_secs(300),
            interval: Duration::from_secs(30),
        }
    }
}

/// How a value became known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Notification,
    Read,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum WatchEvent {
    /// The value and status, which may be the same as before.
    Value {
        source: Source,
        value: Value,
        status: Option<StatusFlags>,
    },
    /// The device accepted or renewed the subscription.
    Subscribed,
    /// No notifications for now. Timed reads continue, and the subscription is
    /// tried again after half its lifetime.
    SubscriptionFailed(Error),
    /// A timed read failed. The last value is getting old.
    ReadFailed(Error),
}

struct Pending {
    invoke: u8,
    due: Instant,
    attempts_left: u8,
}

/// A running watch. Nothing happens in the background: call
/// [`Watch::next_until`] in a loop.
pub struct Watch {
    client: Client,
    lease_link: Link,
    object: ObjectIdentifier,
    options: WatchOptions,
    process: u32,
    invoke: u8,
    read_at: Instant,
    subscribe_at: Instant,
    pending: Option<Pending>,
    subscribed: bool,
    /// Last confirmed notification, to recognise repetitions.
    last_confirmed: Option<(u8, Vec<u8>)>,
}

impl Client {
    /// Watch the Present_Value and Status_Flags of one object.
    ///
    /// ```no_run
    /// use bacnet_kit::client::{Client, Options, WatchEvent, WatchOptions};
    /// use std::time::{Duration, Instant};
    /// let client = Client::connect("192.0.2.10:47808".parse()?, Options::default())?;
    /// let mut watch = client.watch(bacnet_kit::parse_object("ai:1")?, WatchOptions::default())?;
    /// let end = Instant::now() + Duration::from_secs(60);
    /// while let Some(event) = watch.next_until(end)? {
    ///     if let WatchEvent::Value { value, .. } = event {
    ///         println!("{value}");
    ///     }
    /// }
    /// watch.cancel();
    /// # Ok::<(), bacnet_kit::client::Error>(())
    /// ```
    pub fn watch(self, object: ObjectIdentifier, options: WatchOptions) -> Result<Watch, Error> {
        let seconds = 10..=86_400;
        if !seconds.contains(&options.lease.as_secs()) {
            return Err(Error::Invalid(
                "the lease must be between 10 seconds and one day",
            ));
        }
        if options.interval < Duration::from_millis(100)
            || options.interval > Duration::from_secs(86_400)
        {
            return Err(Error::Invalid(
                "the read interval must be between 100 ms and one day",
            ));
        }
        let now = Instant::now();
        Ok(Watch {
            // Notifications go to the port that subscribed, away from the
            // replies to reads.
            lease_link: self.link.reopen()?,
            client: self,
            object,
            options,
            process: PROCESS.fetch_add(1, Ordering::Relaxed),
            invoke: 0,
            read_at: now,
            subscribe_at: now,
            pending: None,
            subscribed: false,
            last_confirmed: None,
        })
    }
}

impl Watch {
    /// Wait for the next event, or return `None` at `end`. The first event is
    /// a read of the current value.
    pub fn next_until(&mut self, end: Instant) -> Result<Option<WatchEvent>, Error> {
        let mut packet = [0; BUFFER];
        loop {
            let now = Instant::now();
            if now >= end {
                return Ok(None);
            }
            if now >= self.read_at {
                self.read_at = now + self.options.interval;
                return Ok(Some(self.read()));
            }
            if let Some(pending) = self.pending.as_mut().filter(|p| now >= p.due) {
                if pending.attempts_left == 0 {
                    self.pending = None;
                    self.subscribed = false;
                    return Ok(Some(WatchEvent::SubscriptionFailed(Error::Timeout)));
                }
                pending.attempts_left -= 1;
                pending.due = now + self.client.timeout;
                let invoke = pending.invoke;
                self.subscribe(invoke, false)?;
            } else if now >= self.subscribe_at {
                self.subscribe_at = now + self.options.lease / 2;
                self.invoke = self.invoke.wrapping_add(1);
                self.subscribe(self.invoke, false)?;
                self.pending = Some(Pending {
                    invoke: self.invoke,
                    due: now + self.client.timeout,
                    attempts_left: self.client.retries,
                });
            }
            let until = self
                .pending
                .as_ref()
                .map_or(self.subscribe_at, |p| p.due)
                .min(self.read_at)
                .min(end);
            let apdu = match self.lease_link.receive(&mut packet, until) {
                Ok(Received::Apdu(apdu)) => apdu,
                // Reads report an unreachable device.
                Ok(_) | Err(Error::Io(_)) => continue,
                Err(e) => return Err(e),
            };
            if let Some(event) = self.handle(apdu)? {
                return Ok(Some(event));
            }
        }
    }

    /// Whether the device currently promises notifications.
    pub fn is_subscribed(&self) -> bool {
        self.subscribed
    }

    /// End the subscription. Best effort: it also expires by itself.
    pub fn cancel(mut self) {
        if !self.subscribed && self.pending.is_none() {
            return;
        }
        let invoke = self.invoke.wrapping_add(1);
        let mut packet = [0; BUFFER];
        for _ in 0..2 {
            if self.subscribe(invoke, true).is_err() {
                return;
            }
            let due = Instant::now() + self.client.timeout.min(Duration::from_secs(1));
            while Instant::now() < due {
                let Ok(Received::Apdu(apdu)) = self.lease_link.receive(&mut packet, due) else {
                    continue;
                };
                if apdu::answer(apdu, invoke, Service::SUBSCRIBE_COV).is_some() {
                    return;
                }
                // Release the device from repeating a final notification.
                let _ = self.handle(apdu);
            }
        }
    }

    fn read(&mut self) -> WatchEvent {
        let refs = [Prop::PRESENT_VALUE, Prop::STATUS_FLAGS]
            .map(|p| crate::PropertyRef::new(self.object, p));
        match self.client.read_many(&refs).map(<[_; 2]>::try_from) {
            Ok(Ok([value, status])) => match value.result {
                Ok(value) => WatchEvent::Value {
                    source: Source::Read,
                    value,
                    status: status.result.ok().as_ref().and_then(status_flags),
                },
                Err(refusal) => WatchEvent::ReadFailed(Error::Refused(refusal)),
            },
            Ok(Err(_)) => WatchEvent::ReadFailed(Error::Invalid("the device sent no result")),
            Err(e) => WatchEvent::ReadFailed(e),
        }
    }

    fn subscribe(&self, invoke: u8, cancel: bool) -> Result<(), Error> {
        let mut body = BytesMut::new();
        SubscribeCOVRequest {
            subscriber_process_identifier: self.process,
            monitored_object_identifier: self.object,
            issue_confirmed_notifications: (!cancel).then_some(self.options.confirmed),
            lifetime: (!cancel).then_some(self.options.lease.as_secs() as u32),
        }
        .encode(&mut body)
        .map_err(|_| Error::Invalid("the subscription cannot be encoded"))?;
        let request = apdu::request(invoke, Service::SUBSCRIBE_COV, &body, false);
        match self.lease_link.send(&request, true) {
            // An earlier "port closed" report surfaces here. Reads report it.
            Err(Error::Io(_)) => Ok(()),
            other => other,
        }
    }

    fn handle(&mut self, apdu: &[u8]) -> Result<Option<WatchEvent>, Error> {
        if let Some(pending) = &self.pending
            && let Some(answer) = apdu::answer(apdu, pending.invoke, Service::SUBSCRIBE_COV)
        {
            self.pending = None;
            self.subscribed = matches!(answer, Answer::Done);
            return Ok(Some(match answer {
                Answer::Done => WatchEvent::Subscribed,
                Answer::Refused(refusal) => WatchEvent::SubscriptionFailed(Error::Refused(refusal)),
                _ => WatchEvent::SubscriptionFailed(Error::Invalid(
                    "the device sent a malformed subscription reply",
                )),
            }));
        }
        match apdu {
            [0x10, UNCONFIRMED_COV, body @ ..] => Ok(self.changed(body)),
            // A confirmed request without segmentation: flags, limits, invoke ID, service.
            [0x00 | 0x02, _, invoke, CONFIRMED_COV, body @ ..] => {
                let event = self.changed(body);
                if event.is_none() {
                    // Not ours, or malformed: services / unknown-subscription.
                    self.lease_link
                        .send(&[0x50, *invoke, CONFIRMED_COV, 0x91, 5, 0x91, 79], false)?;
                    return Ok(None);
                }
                self.lease_link
                    .send(&[0x20, *invoke, CONFIRMED_COV], false)?;
                let repeated = self
                    .last_confirmed
                    .as_ref()
                    .is_some_and(|(id, last)| id == invoke && last == body);
                self.last_confirmed = Some((*invoke, body.to_vec()));
                Ok(event.filter(|_| !repeated))
            }
            _ => Ok(None),
        }
    }

    fn changed(&self, body: &[u8]) -> Option<WatchEvent> {
        let notice = CovNotificationRequest::decode(body).ok()?;
        if notice.subscriber_process_identifier != self.process
            || notice.monitored_object_identifier != self.object
        {
            return None;
        }
        let find = |property| {
            notice
                .list_of_values
                .iter()
                .find(|v| v.property_identifier == property)
                .map(|v| Value::decode(&v.value))
        };
        Some(WatchEvent::Value {
            source: Source::Notification,
            value: find(Prop::PRESENT_VALUE)?,
            status: find(Prop::STATUS_FLAGS).as_ref().and_then(status_flags),
        })
    }
}
