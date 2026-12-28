//! Find, read and command BACnet devices, or be one.
//!
//! - `client` talks to a device over BACnet/IP. It blocks and needs no async
//!   runtime. Start with `client::discover` or `client::Client::connect`.
//! - [`device`] answers requests for the application's own points. It needs
//!   neither the standard library nor an allocator.
//! - [`mstp`] checks a captured MS/TP frame.
//! - `sc_pki` and `sc_node` check Secure Connect credentials and read through
//!   a hub.
//!
//! ```no_run
//! # #[cfg(feature = "std")] {
//! use bacnet_kit::{Value, client::{Client, Options}, parse_object};
//!
//! let mut client = Client::connect("192.0.2.10:47808".parse()?, Options::default())?;
//! let temperature = client.point(parse_object("ai:1")?)?;
//! println!("{:?} {:?}", temperature.value, temperature.status);
//!
//! // Command a setpoint as the manual operator, then release it.
//! let setpoint = parse_object("av:1")?;
//! client.command(setpoint, 8, &Value::Real(23.5))?;
//! client.command(setpoint, 8, &Value::Null)?;
//! # }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Features
//!
//! | Feature | Adds |
//! | --- | --- |
//! | none | `device` and `mstp`, without the standard library |
//! | `std` | `client` |
//! | `cli` (default) | The `bacnet-kit` program |
//! | `sc-pki` | `sc_pki` |
//! | `sc-node` | `sc_node` |
//!
//! # Limits
//!
//! Until 1.0, interfaces can change with every minor version. The project has
//! not been certified. The [status page] lists what has been tested.
//!
//! [status page]: https://hupe1980.github.io/bacnet-kit/docs/status/
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

#[cfg(feature = "std")]
mod apdu;
#[cfg(feature = "std")]
pub mod client;
pub mod device;
pub mod mstp;
#[cfg(feature = "sc-node")]
pub mod sc_node;
#[cfg(feature = "sc-pki")]
pub mod sc_pki;
mod station;
#[cfg(feature = "std")]
mod value;

pub use bacnet_types::{
    enums::{
        AbortReason, EngineeringUnits, ErrorClass, ErrorCode, ObjectType, PropertyIdentifier,
        RejectReason,
    },
    primitives::{Date, ObjectIdentifier, StatusFlags, Time},
};
pub use station::RemoteStation;
#[cfg(feature = "std")]
pub use value::{PropertyRef, Value, object_name, parse_object};

/// The UDP port registered for BACnet/IP.
pub const DEFAULT_UDP_PORT: u16 = 47808;
