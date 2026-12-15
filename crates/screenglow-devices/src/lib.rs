//! Device output for ScreenGlow: hardware drivers and their latest-state scheduler.
//!
//! - [`api`](DeviceDriver) is the contract between the scheduler and a hardware driver.
//! - [`DriverRegistry`] holds the registered drivers; [`builtin_drivers`] is the one place
//!   where the application's drivers are listed.
//! - [`Scheduler`] gives each driver a thread and each device a task on it. Each device keeps
//!   only its newest frame, honors its own rate cap and keeps power requests separate from
//!   frames. It knows no protocol and no transport.
//! - [`surplife`] is the production driver, over BlueZ, WinRT or an emulated GATT link.
//!
//! `docs/HARDWARE_DRIVER_DEVELOPMENT.md` explains how to add a driver.

mod api;
mod registry;
mod scheduler;
pub mod surplife;

pub use api::{
    BoxFuture, ConnectionHealth, DeviceCandidate, DeviceCapabilities, DeviceConnection, DeviceDriver,
    DeviceError, DriverInfo, Endpoint, FrameOutcome, HealthSignal, PowerControl,
};
pub use registry::{DriverOptions, DriverRegistry, RegisterError, builtin_drivers};
pub use scheduler::{
    IncompleteShutdown, PowerProgress, ScanResults, Scheduler, SchedulerHandle, SchedulerLimits,
};

// Compiles and runs the examples of the driver guide with the documentation tests.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/HARDWARE_DRIVER_DEVELOPMENT.md")]
struct DriverGuide;
