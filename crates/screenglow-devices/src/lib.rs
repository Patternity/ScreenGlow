//! Device output for ScreenGlow: latest-state scheduling and the SurpLife transports.
//!
//! [`Driver`] runs one task per device on a single Tokio runtime thread. Each device keeps
//! only its newest frame, honors its own rate cap, skips byte-identical payloads and keeps
//! power requests separate from color frames. Links are SurpLife sessions over either an
//! emulated transport ([`SimulatedNetwork`]) or BlueZ on Linux. A Windows transport would add
//! one more [`link`] backend without changing the scheduler.

#[cfg(target_os = "linux")]
mod bluez;
mod driver;
mod link;
mod simulated;

pub use driver::{Driver, DriverHandle, DriverOptions, PowerProgress, ScanResults};
pub use link::LinkError;
pub use simulated::{SimulatedDevice, SimulatedNetwork, state_notification};

#[cfg(windows)]
mod winrt;
