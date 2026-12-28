//! A blocking WebSocket over mutually authenticated TLS, with one deadline for
//! everything.
use super::{Stage, tls::NodeAuth};
use rustls::{ClientConnection, StreamOwned, pki_types::ServerName};
use std::{
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};
use tungstenite::{
    ClientRequestBuilder, Message, WebSocket,
    client::client_with_config,
    http::{Uri, header::SEC_WEBSOCKET_PROTOCOL},
    protocol::WebSocketConfig,
};

const HUB_PROTOCOL: &str = "hub.bsc.bacnet.org";
/// The largest message with every standard option (Annex AB).
const MAX_MESSAGE: usize = 5705;

/// Every read and write gets the time that is left, so a peer that sends one
/// octet at a time cannot extend the deadline.
struct Timed {
    tcp: TcpStream,
    deadline: Instant,
}
impl Timed {
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(Some(left))
    }
}
impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(self.left()?)?;
        self.tcp.read(buf)
    }
}
impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(self.left()?)?;
        self.tcp.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

pub(super) struct Socket(WebSocket<StreamOwned<ClientConnection, Timed>>);

pub(super) fn endpoint(url: &str) -> Result<Uri, Stage> {
    if url.len() > 2048 || url.contains('#') {
        return Err(Stage::Configuration);
    }
    let uri: Uri = url.parse().map_err(|_| Stage::Configuration)?;
    let authority = uri.authority().ok_or(Stage::Configuration)?;
    // Check the port before applying the default. An invalid port must never
    // silently become a different one.
    if uri.scheme_str() != Some("wss") || authority.as_str().contains('@') {
        return Err(Stage::Configuration);
    }
    let host = authority.host();
    let suffix = &authority.as_str()[host.len()..];
    if host.is_empty()
        || (!suffix.is_empty()
            && (authority.port_u16().is_none_or(|p| p == 0)
                || !suffix
                    .strip_prefix(':')
                    .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))))
    {
        return Err(Stage::Configuration);
    }
    Ok(uri)
}

fn dial(host: &str, port: u16, deadline: Instant) -> Option<TcpStream> {
    // Name resolution uses the system resolver and its own time limit.
    (host, port).to_socket_addrs().ok()?.find_map(|address| {
        let left = deadline.checked_duration_since(Instant::now())?;
        TcpStream::connect_timeout(&address, left.max(Duration::from_millis(1))).ok()
    })
}

impl Socket {
    pub(super) fn connect(
        uri: Uri,
        config: Arc<rustls::ClientConfig>,
        auth: &NodeAuth,
        deadline: Instant,
        stage: &mut Stage,
    ) -> Result<Self, Stage> {
        let host = uri
            .host()
            .ok_or(Stage::Configuration)?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let name = ServerName::try_from(host.clone()).map_err(|_| Stage::Configuration)?;
        *stage = Stage::Tcp;
        let tcp = dial(&host, uri.port_u16().unwrap_or(443), deadline).ok_or(Stage::Tcp)?;
        let _ = tcp.set_nodelay(true);
        let mut tcp = Timed { tcp, deadline };
        *stage = Stage::Tls;
        let mut tls = ClientConnection::new(config, name).map_err(|_| Stage::Tls)?;
        while tls.is_handshaking() {
            tls.complete_io(&mut tcp).map_err(super::tls::failure)?;
        }
        if !auth.requested() {
            return Err(Stage::MutualAuth);
        }
        *stage = Stage::WebSocket;
        let request = ClientRequestBuilder::new(uri).with_sub_protocol(HUB_PROTOCOL);
        let limits = WebSocketConfig::default()
            .read_buffer_size(4096)
            .write_buffer_size(0)
            .max_frame_size(Some(MAX_MESSAGE))
            .max_message_size(Some(MAX_MESSAGE));
        let (socket, response) =
            client_with_config(request, StreamOwned::new(tls, tcp), Some(limits))
                .map_err(|_| Stage::WebSocket)?;
        let protocol = response.headers().get(SEC_WEBSOCKET_PROTOCOL);
        if protocol.and_then(|s| s.to_str().ok()) != Some(HUB_PROTOCOL) {
            return Err(Stage::WebSocket);
        }
        Ok(Self(socket))
    }

    /// `None` means the connection is unusable or the deadline passed.
    pub(super) fn send(&mut self, message: Vec<u8>) -> Option<()> {
        self.0.send(Message::Binary(message.into())).ok()
    }

    /// The next binary message. `None` as for [`Socket::send`].
    pub(super) fn receive(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.0.read().ok()? {
                Message::Binary(data) => return Some(data.to_vec()),
                // The answer to a ping is queued by the library.
                Message::Ping(_) => self.0.flush().ok()?,
                Message::Pong(_) => {}
                _ => return None,
            }
        }
    }

    pub(super) fn set_deadline(&mut self, deadline: Instant) {
        self.0.get_mut().sock.deadline = deadline;
    }
}
