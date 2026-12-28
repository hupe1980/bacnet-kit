//! One property read through a Secure Connect hub, with an optional failover hub.
//!
//! Everything blocks and ends at a deadline. There is no async runtime.
mod frame;
mod socket;
mod tls;

use crate::{
    PropertyRef, Value,
    apdu::{self, Answer},
    client::Error,
    sc_pki,
    value::kebab,
};
use bacnet_npdu::Npdu;
use bacnet_types::enums::{ConfirmedServiceChoice as Service, ErrorClass, ErrorCode};
use frame::Vmac;
use socket::Socket;
use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tungstenite::http::Uri;

/// Staged PEM material. The node and hub CRLs may have different issuers.
pub struct Credentials<'a> {
    pub certificate: &'a [u8],
    pub key: &'a [u8],
    pub issuers: &'a [u8],
    pub crl: Option<&'a [u8]>,
    pub peer_crl: Option<&'a [u8]>,
}
/// Public diagnosis of the phase that did not complete.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Stage {
    Configuration,
    Tcp,
    Tls,
    PeerCertificate(sc_pki::CheckError),
    MutualAuth,
    WebSocket,
    Connect,
    /// The hub refused the connection or could not deliver the request.
    Refused {
        class: ErrorClass,
        code: ErrorCode,
    },
    Read,
}
impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Configuration => "invalid hub, UUID, target VMAC or time limit",
            Self::Tcp => "TCP connection",
            Self::PeerCertificate(reason) => {
                return write!(f, "TLS peer authentication ({reason})");
            }
            Self::Tls => "TLS peer authentication",
            Self::MutualAuth => "hub did not request the node certificate",
            Self::WebSocket => "hub WebSocket upgrade",
            Self::Connect => "SC Connect-Accept",
            Self::Refused { class, code } => {
                return write!(
                    f,
                    "the hub refused: {} ({} error)",
                    kebab(code),
                    kebab(class)
                );
            }
            Self::Read => "property read outstanding",
        })
    }
}
impl std::error::Error for Stage {}
#[derive(Debug)]
pub enum Failure {
    Link(Stage),
    Deadline(Stage),
    Application(Error),
    Credential(sc_pki::CheckError),
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Link(s @ Stage::Refused { .. }) => s.fmt(f),
            Self::Link(s) => write!(f, "{s} failed"),
            Self::Deadline(s) => write!(f, "deadline during {s}"),
            Self::Application(e) => e.fmt(f),
            Self::Credential(e) => e.fmt(f),
        }
    }
}
impl From<Stage> for Failure {
    fn from(s: Stage) -> Self {
        Self::Link(s)
    }
}
#[derive(Debug)]
pub struct ReadError {
    pub primary: Failure,
    pub failover: Option<Failure>,
}
impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "primary: {}", self.primary)?;
        if let Some(other) = &self.failover {
            write!(f, ", failover: {other}")?;
        }
        Ok(())
    }
}
impl std::error::Error for ReadError {}

#[derive(Debug)]
pub struct Outcome {
    pub value: Value,
    /// Why the primary hub was not used, if the failover hub answered.
    pub primary_failure: Option<Failure>,
}

/// A commissioning node. Each read connects, asks once and disconnects.
pub struct Node<'a> {
    uuid: [u8; 16],
    vmac: Vmac,
    credentials: Credentials<'a>,
    timeout: Duration,
    next_invoke: u8,
}
impl<'a> Node<'a> {
    /// `uuid` identifies this node permanently: generate it once and keep it.
    /// `timeout` limits everything that happens with one hub.
    pub fn new(
        uuid: [u8; 16],
        credentials: Credentials<'a>,
        timeout: Duration,
    ) -> Result<Self, Stage> {
        if uuid == [0; 16]
            || timeout < Duration::from_millis(1)
            || timeout > Duration::from_secs(3600)
        {
            return Err(Stage::Configuration);
        }
        Ok(Self {
            uuid,
            vmac: random_vmac()?,
            credentials,
            timeout,
            next_invoke: 1,
        })
    }

    /// Read a property of the device with the VMAC `target`. The failover hub
    /// is used only if the primary hub did not deliver an answer.
    pub fn read(
        &mut self,
        primary: &str,
        failover: Option<&str>,
        target: [u8; 6],
        reference: &PropertyRef,
    ) -> Result<Outcome, ReadError> {
        let config = |stage| ReadError {
            primary: Failure::Link(stage),
            failover: None,
        };
        if target == [0; 6] || target == frame::BROADCAST || target == self.vmac {
            return Err(config(Stage::Configuration));
        }
        let primary = socket::endpoint(primary).map_err(config)?;
        let failover = failover.map(socket::endpoint).transpose().map_err(config)?;
        let first = match self.attempt(primary, target, reference) {
            Ok(value) => {
                return Ok(Outcome {
                    value,
                    primary_failure: None,
                });
            }
            Err(e) => e,
        };
        let Some(uri) =
            failover.filter(|_| matches!(first, Failure::Link(_) | Failure::Deadline(_)))
        else {
            return Err(ReadError {
                primary: first,
                failover: None,
            });
        };
        match self.attempt(uri, target, reference) {
            Ok(value) => Ok(Outcome {
                value,
                primary_failure: Some(first),
            }),
            Err(e) => Err(ReadError {
                primary: first,
                failover: Some(e),
            }),
        }
    }

    fn attempt(
        &mut self,
        uri: Uri,
        target: Vmac,
        reference: &PropertyRef,
    ) -> Result<Value, Failure> {
        let deadline = Instant::now() + self.timeout;
        let c = &self.credentials;
        if c.peer_crl.is_some_and(|p| p.len() > sc_pki::MAX_PEM_BYTES) {
            return Err(Failure::Credential(sc_pki::CheckError::OversizedInput));
        }
        let (identity, _) =
            sc_pki::node_identity(c.certificate, c.key, c.issuers, c.crl, SystemTime::now())
                .map_err(Failure::Credential)?;
        let (config, auth) = tls::config(
            Arc::new(identity),
            c.issuers.into(),
            c.peer_crl.map(Into::into),
        )?;
        let mut stage = Stage::Tcp;
        let late = |stage| {
            if Instant::now() >= deadline {
                Failure::Deadline(stage)
            } else {
                Failure::Link(stage)
            }
        };
        let mut socket =
            Socket::connect(uri, config, &auth, deadline, &mut stage).map_err(|failed| {
                if matches!(failed, Stage::PeerCertificate(_)) {
                    Failure::Link(failed)
                } else {
                    late(failed)
                }
            })?;
        let invoke = self.next_invoke;
        self.next_invoke = invoke.wrapping_add(1);
        let body = apdu::encode_read(reference);
        let request = apdu::request(invoke, Service::READ_PROPERTY, &body, false);
        let mut npdu = Npdu::apdu(&request);
        npdu.expecting_reply = true;
        let mut out = vec![0; npdu.encoded_len()];
        npdu.encode_into(&mut out)
            .map_err(|_| Stage::Configuration)?;
        self.join(&mut socket, out.len()).map_err(late)?;
        let answer = ask(&mut socket, target, out, invoke, reference);
        // Leave politely, but a slow hub cannot spoil an answer we have.
        let grace = Instant::now() + Duration::from_millis(150);
        socket.set_deadline(deadline.min(grace));
        if socket
            .send(frame::encode(frame::DISCONNECT_REQUEST, 3, None, &[]))
            .is_some()
        {
            while let Some(message) = socket.receive() {
                if frame::decode(&message).is_some_and(|m| m.function == frame::DISCONNECT_ACK) {
                    break;
                }
            }
        }
        match answer {
            Ok(result) => result.map_err(Failure::Application),
            Err(stage) => Err(late(stage)),
        }
    }

    /// Connect-Request and Connect-Accept (AB.6.2.2).
    fn join(&mut self, socket: &mut Socket, npdu_len: usize) -> Result<(), Stage> {
        // If another node uses our random address, draw a new one, once.
        for (id, last) in [(1, false), (2, true)] {
            let mut payload = [0; 26];
            payload[..6].copy_from_slice(&self.vmac);
            payload[6..22].copy_from_slice(&self.uuid);
            payload[22..24].copy_from_slice(&5705u16.to_be_bytes());
            payload[24..].copy_from_slice(&1497u16.to_be_bytes());
            let request = frame::encode(frame::CONNECT_REQUEST, id, None, &payload);
            socket.send(request).ok_or(Stage::Connect)?;
            loop {
                let message = socket.receive().ok_or(Stage::Connect)?;
                let Some(got) = frame::decode(&message).filter(|m| m.id == id) else {
                    continue;
                };
                if got.function == frame::CONNECT_ACCEPT
                    && got.origin.is_none()
                    && got.destination.is_none()
                    && frame::valid_accept(got.payload, npdu_len)
                {
                    return Ok(());
                }
                if got.function != frame::RESULT {
                    continue;
                }
                let Some((class, code)) = frame::refusal(got.payload, frame::CONNECT_REQUEST)
                else {
                    continue;
                };
                let code = ErrorCode::from_raw(code);
                if code == ErrorCode::NODE_DUPLICATE_VMAC && !last {
                    self.vmac = random_vmac()?;
                    break;
                }
                return Err(Stage::Refused {
                    class: ErrorClass::from_raw(class),
                    code,
                });
            }
        }
        Err(Stage::Connect)
    }
}

/// Send the request and wait for the answer from exactly `target`.
fn ask(
    socket: &mut Socket,
    target: Vmac,
    npdu: Vec<u8>,
    invoke: u8,
    reference: &PropertyRef,
) -> Result<Result<Value, Error>, Stage> {
    const ID: u16 = 0x0100;
    socket
        .send(frame::encode(frame::NPDU, ID, Some(target), &npdu))
        .ok_or(Stage::Read)?;
    loop {
        let message = socket.receive().ok_or(Stage::Read)?;
        let Some(got) = frame::decode(&message) else {
            continue;
        };
        match got.function {
            frame::HEARTBEAT_REQUEST => {
                let ack = frame::encode(frame::HEARTBEAT_ACK, got.id, None, &[]);
                socket.send(ack).ok_or(Stage::Read)?;
            }
            frame::DISCONNECT_REQUEST => {
                let _ = socket.send(frame::encode(frame::DISCONNECT_ACK, got.id, None, &[]));
                return Err(Stage::Read);
            }
            frame::RESULT if got.id == ID => {
                if let Some((class, code)) = frame::refusal(got.payload, frame::NPDU) {
                    return Err(Stage::Refused {
                        class: ErrorClass::from_raw(class),
                        code: ErrorCode::from_raw(code),
                    });
                }
            }
            frame::NPDU => {
                if let Some(result) = matching(&got, target, invoke, reference) {
                    return Ok(result);
                }
            }
            _ => {}
        }
    }
}

fn matching(
    got: &frame::Frame<'_>,
    target: Vmac,
    invoke: u8,
    reference: &PropertyRef,
) -> Option<Result<Value, Error>> {
    if got.origin != Some(target) || got.destination == Some(frame::BROADCAST) || got.not_understood
    {
        return None;
    }
    let npdu = Npdu::decode(got.payload).ok()?;
    if npdu.destination.is_some() || npdu.source.is_some() || npdu.message_type.is_some() {
        return None;
    }
    match apdu::answer(npdu.payload, invoke, Service::READ_PROPERTY)? {
        // Unlike UDP, a hub connection can carry a late answer to somebody
        // else's request, so a mismatch is skipped.
        Answer::Body(body) => {
            let value = apdu::read_reply(body, reference).ok()?;
            Some(Ok(Value::decode(value)))
        }
        Answer::Refused(refusal) => Some(Err(Error::Refused(refusal))),
        Answer::Done | Answer::Segment { .. } => None,
    }
}

/// A Random-48 address: the low four bits of the first octet are 2.
fn random_vmac() -> Result<Vmac, Stage> {
    let mut vmac = [0; 6];
    getrandom::fill(&mut vmac).map_err(|_| Stage::Configuration)?;
    vmac[0] = vmac[0] & 0xf0 | 2;
    Ok(vmac)
}
