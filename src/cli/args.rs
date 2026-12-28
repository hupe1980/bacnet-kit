//! Command line arguments.
use bacnet_kit::{
    DEFAULT_UDP_PORT, ObjectIdentifier, PropertyRef, client::RemoteStation, parse_object,
};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    time::Duration,
};

const AFTER: &str = "\
Targets:
  192.0.2.10              device at an address (port 47808)
  192.0.2.10:47809        device at another port
  200:42@192.0.2.1        station 42 on network 200, behind the router 192.0.2.1
  1234                    device instance, looked up on the local network

Exit status:
  0 done    1 local failure    2 usage    3 refused by the device
  4 no answer    5 write sent, but its outcome is unknown";

#[derive(Parser)]
#[command(name = "bacnet-kit", version, about = "Find, read and command BACnet devices", after_help = AFTER)]
pub struct Cli {
    #[command(flatten)]
    pub common: Common,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args)]
pub struct Common {
    /// Print one JSON object per line
    #[arg(long, global = true)]
    pub json: bool,
    /// Seconds to wait for each answer [default: 2, or 5 for a Secure Connect hub]
    #[arg(long, global = true, value_name = "SECONDS", value_parser = seconds)]
    pub timeout: Option<Duration>,
    /// How often to repeat an unanswered read. Writes are never repeated
    #[arg(long, global = true, value_name = "N", default_value_t = 2)]
    pub retries: u8,
    /// Address of the local interface to use
    #[arg(long, global = true, value_name = "IP", default_value_t = Ipv4Addr::UNSPECIFIED, hide_default_value = true)]
    pub interface: Ipv4Addr,
}

#[derive(Subcommand)]
pub enum Command {
    /// Find devices on the local network
    Discover {
        /// Ask only this address, for example a subnet broadcast address
        #[arg(value_name = "IP[:PORT]", value_parser = address, conflicts_with = "bbmd")]
        address: Option<SocketAddrV4>,
        /// Only devices with these instances
        #[arg(long, value_name = "LOW-HIGH", value_parser = range)]
        range: Option<(u32, u32)>,
        /// Seconds to collect answers
        #[arg(long, value_name = "SECONDS", value_parser = seconds, default_value = "2")]
        wait: Duration,
        /// Also ask every network behind routers
        #[arg(long)]
        global: bool,
        /// Ask through this broadcast manager on another subnet
        #[arg(long, value_name = "IP[:PORT]", value_parser = address)]
        bbmd: Option<SocketAddrV4>,
    },
    /// Show a device and all its objects
    Inspect {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// Also read the value, unit and status of every object
        #[arg(long)]
        values: bool,
        /// Stop if the device has more objects than this
        #[arg(long, value_name = "N", default_value_t = 10_000)]
        max: usize,
    },
    /// Read points or single properties
    Read {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// Points like ai:1, or properties like ai:1/units or dev:5/object-list/2
        #[arg(required = true, value_name = "REF", value_parser = reference)]
        references: Vec<Reference>,
    },
    /// Command a point or write a property, then read it back
    Write {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// A point like av:1, or a property like av:1/description
        #[arg(value_name = "REF", value_parser = reference)]
        reference: Reference,
        /// The new value, or null to release a priority
        #[arg(allow_negative_numbers = true)]
        value: String,
        /// Priority from 1 (highest) to 16 (lowest); 8 is the manual operator
        #[arg(long, value_name = "1-16", value_parser = priority)]
        priority: Option<u8>,
        /// Data type, if the current value does not tell
        #[arg(long = "type", value_name = "TYPE")]
        kind: Option<ValueKind>,
    },
    /// Show changes of a point as they happen
    Watch {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// An analog, binary or multi-state point, for example ai:1
        #[arg(value_name = "OBJECT", value_parser = object)]
        object: ObjectIdentifier,
        /// End after this time instead of running until interrupted
        #[arg(long, value_name = "SECONDS", value_parser = seconds)]
        seconds: Option<Duration>,
        /// Ask the device to repeat notifications until they are acknowledged
        #[arg(long)]
        confirmed: bool,
        /// Lifetime of the subscription
        #[arg(long, value_name = "SECONDS", value_parser = seconds, default_value = "300")]
        lease: Duration,
        /// Also read the point this often
        #[arg(long, value_name = "SECONDS", value_parser = seconds, default_value = "30")]
        interval: Duration,
    },
    /// Show the newest records of a trend log
    Trend {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// The trend log, for example trend-log:1
        #[arg(value_name = "LOG", value_parser = object)]
        log: ObjectIdentifier,
        /// Number of records
        #[arg(long, value_name = "N", default_value_t = 100)]
        last: u32,
    },
    /// List active and unacknowledged alarms
    Alarms {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// Stop if there are more alarms than this
        #[arg(long, value_name = "N", default_value_t = 1000)]
        max: usize,
    },
    /// Download a file object. Records are joined in order
    File {
        /// Device: IP[:PORT], NETWORK:STATION@IP[:PORT] or an instance number
        #[arg(value_parser = target)]
        target: Target,
        /// The file object, for example file:1
        #[arg(value_name = "FILE", value_parser = object)]
        file: ObjectIdentifier,
        /// Where to save it. An existing file is never replaced
        #[arg(long, short, value_name = "PATH")]
        output: PathBuf,
        /// Stop if the file is larger than this
        #[arg(long, value_name = "N", default_value_t = 16 << 20)]
        max_bytes: usize,
    },
    /// Simulate a device with a few points
    Serve {
        /// Local address. Use 0.0.0.0 to be found by other hosts
        #[arg(value_name = "IP[:PORT]", value_parser = address, default_value = "127.0.0.1:47808")]
        bind: SocketAddrV4,
        /// Device instance
        #[arg(long, default_value_t = 1234)]
        instance: u32,
        /// Accept commands from anyone who can reach the address
        #[arg(long)]
        writable: bool,
        /// Report a sensor fault on the temperature
        #[arg(long)]
        fault: bool,
    },
    /// Run a simulated device and client on this host, without a network
    Demo,
    /// Check and describe one captured MS/TP frame
    MstpFrame(FrameInput),
    /// Check Secure Connect credentials before installing them
    #[cfg(feature = "sc-pki")]
    ScCheck {
        #[command(flatten)]
        files: CredentialFiles,
        /// Fail if fewer whole days of validity remain
        #[arg(long, value_name = "N", default_value_t = 30)]
        min_days: u32,
    },
    /// Read one property through a Secure Connect hub
    #[cfg(feature = "sc-node")]
    ScRead(ScRead),
}

#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct FrameInput {
    /// Captured hex octets (quote spaced hex)
    pub hex: Option<String>,
    /// Read one binary record from standard input
    #[arg(long)]
    pub raw: bool,
}

#[cfg(feature = "sc-pki")]
#[derive(Args)]
pub struct CredentialFiles {
    /// Operational node certificate (PEM)
    #[arg(long, value_name = "FILE")]
    pub cert: PathBuf,
    /// Node private key (PEM)
    #[arg(long, value_name = "FILE")]
    pub key: PathBuf,
    /// Trusted issuer certificates (PEM)
    #[arg(long, value_name = "FILE")]
    pub issuers: PathBuf,
    /// Node issuer's revocation list (PEM)
    #[arg(long, value_name = "FILE")]
    pub crl: Option<PathBuf>,
}

#[cfg(feature = "sc-node")]
#[derive(Args)]
pub struct ScRead {
    /// Primary hub's wss:// URL
    #[arg(value_name = "PRIMARY-WSS")]
    pub primary: String,
    /// Device VMAC as twelve hex digits
    #[arg(value_parser = hex_octets::<6>, value_name = "TARGET-VMAC")]
    pub target: [u8; 6],
    /// Property like ai:1/present-value
    pub reference: PropertyRef,
    /// Permanent identity of this node. Generate it once and keep it
    #[arg(long, value_parser = uuid)]
    pub uuid: [u8; 16],
    /// Failover hub's wss:// URL
    #[arg(long, value_name = "BACKUP-WSS")]
    pub failover: Option<String>,
    #[command(flatten)]
    pub files: CredentialFiles,
    /// Hub issuer's revocation list (PEM)
    #[arg(long, value_name = "FILE")]
    pub peer_crl: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ValueKind {
    Boolean,
    Unsigned,
    Signed,
    Real,
    Double,
    String,
    Enumerated,
    Object,
}

#[derive(Clone, Copy, Debug)]
pub enum Target {
    Address {
        peer: SocketAddrV4,
        station: Option<RemoteStation>,
    },
    Instance(u32),
}

/// A whole point, or one property.
#[derive(Clone, Copy, Debug)]
pub enum Reference {
    Point(ObjectIdentifier),
    Property(PropertyRef),
}

type Parsed<T> = Result<T, String>;

fn address(text: &str) -> Parsed<SocketAddrV4> {
    let ip = text
        .parse()
        .map(|ip| SocketAddrV4::new(ip, DEFAULT_UDP_PORT));
    ip.or_else(|_| text.parse())
        .map_err(|_| "expected an IPv4 address, optionally with :PORT".into())
}

fn target(text: &str) -> Parsed<Target> {
    let instance = text.strip_prefix("dev:").unwrap_or(text);
    if let Ok(instance) = instance.parse::<u32>() {
        return if instance <= ObjectIdentifier::MAX_ADDRESSABLE_INSTANCE {
            Ok(Target::Instance(instance))
        } else {
            Err("a device instance is at most 4194302".into())
        };
    }
    let (station, peer) = match text.split_once('@') {
        Some((station, peer)) => (Some(station.parse()), peer),
        None => (None, text),
    };
    Ok(Target::Address {
        peer: address(peer).map_err(|_| {
            "expected IP[:PORT], NETWORK:STATION@IP[:PORT] or a device instance".to_owned()
        })?,
        station: station
            .transpose()
            .map_err(|e: bacnet_kit::client::Error| e.to_string())?,
    })
}

fn object(text: &str) -> Parsed<ObjectIdentifier> {
    parse_object(text).map_err(|e| e.to_string())
}

fn reference(text: &str) -> Parsed<Reference> {
    if text.contains('/') {
        let reference = text.parse().map_err(|e| format!("{e}"));
        reference.map(Reference::Property)
    } else {
        object(text).map(Reference::Point)
    }
}

fn seconds(text: &str) -> Parsed<Duration> {
    text.parse()
        .ok()
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
        .filter(|d| (Duration::from_millis(1)..=Duration::from_secs(86_400 * 365)).contains(d))
        .ok_or("expected a positive number of seconds".into())
}

fn range(text: &str) -> Parsed<(u32, u32)> {
    let (low, high) = text.split_once('-').unwrap_or((text, text));
    match (low.parse(), high.parse()) {
        (Ok(low), Ok(high)) if low <= high && high <= ObjectIdentifier::MAX_INSTANCE => {
            Ok((low, high))
        }
        _ => Err("expected LOW-HIGH with instances up to 4194303".into()),
    }
}

fn priority(text: &str) -> Parsed<u8> {
    match text.parse() {
        Ok(6) => Err("6 is reserved for minimum on and off times".into()),
        Ok(n @ 1..=16) => Ok(n),
        _ => Err("expected 1 to 16".into()),
    }
}

#[cfg(feature = "sc-node")]
fn hex_octets<const N: usize>(text: &str) -> Parsed<[u8; N]> {
    let shape = || format!("expected {} hex digits", 2 * N);
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    let digit = |b: u8| char::from(b).to_digit(16).ok_or_else(shape);
    let octets = pairs
        .iter()
        .map(|[hi, lo]| Ok((digit(*hi)? << 4 | digit(*lo)?) as u8))
        .collect::<Parsed<Vec<_>>>()?;
    match octets.try_into() {
        Ok(octets) if rest.is_empty() => Ok(octets),
        _ => Err(shape()),
    }
}

#[cfg(feature = "sc-node")]
fn uuid(text: &str) -> Parsed<[u8; 16]> {
    let groups: Vec<_> = text.split('-').map(str::len).collect();
    if groups != [8, 4, 4, 4, 12] && groups != [32] {
        return Err("expected a UUID such as 6ba7b810-9dad-41d1-80b4-00c04fd430c8".into());
    }
    hex_octets(&text.replace('-', ""))
}
