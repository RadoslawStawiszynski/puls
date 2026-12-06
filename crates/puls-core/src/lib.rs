//! `puls-core`: shared building blocks of the Puls system monitor.
//!
//! * [`collector`]: metrics collection on top of the `sysinfo` crate
//! * [`model`]: serialisable data types ([`model::Snapshot`], [`model::Point`], ...)
//! * [`ring`]: fixed-capacity ring buffer used for history
//! * [`alerts`]: threshold alert rules evaluated over history
//! * [`config`]: TOML configuration shared by all binaries

pub mod alerts;
pub mod collector;
pub mod config;
pub mod demo;
pub mod model;
pub mod ring;

pub use collector::Collector;
pub use config::Config;
pub use model::{HostInfo, IngestPayload, Point, Snapshot};
pub use ring::RingBuffer;
