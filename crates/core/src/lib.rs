//! Core library for the StompStation PRO control app.
//!
//! Wire protocol (verified against hardware, see `docs/protocol.md`):
//! requests and responses are text; lines are separated by `\r\n` and a frame
//! ends with a single NUL byte. Paths use `\` separators (`root\app\preset`).

#[cfg(feature = "ble")]
pub mod ble;
pub mod bridge;
pub mod chain;
pub mod client;
pub mod diag;
pub mod error;
pub mod frame;
pub mod irfile;
pub mod net;
pub mod node;
pub mod policy;
pub mod progress;
pub mod recovery;
#[cfg(feature = "serial")]
pub mod serial;
pub mod sim;
pub mod tuner;

pub use bridge::{parse_cc, rule_value, validate_rule, BridgeRule};
pub use chain::Chain;
pub use client::{Client, ControllerLink, DeviceInfo, MidiMessage, Transport};
pub use error::{Error, Result};
pub use node::{is_protected_path, Kind, Node, Tree};
pub use policy::{hardware_write_allowed, WriteKind};
pub use sim::SimDevice;
