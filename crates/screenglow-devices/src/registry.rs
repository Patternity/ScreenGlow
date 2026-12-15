//! Driver registration and lookup.

use screenglow_core::model::DriverId;
use thiserror::Error;

use crate::api::{DeviceDriver, DriverInfo};
use crate::surplife::{SimulatedNetwork, SurpLifeDriver};

/// What the built-in drivers may use.
#[derive(Debug, Clone, Default)]
pub struct DriverOptions {
    /// Emulated SurpLife lights.
    pub simulated: SimulatedNetwork,
    /// Whether drivers may use the system Bluetooth stack.
    pub bluetooth: bool,
}

/// The drivers of this build. **A new hardware driver is registered here and nowhere else.**
pub fn builtin_drivers(options: &DriverOptions) -> DriverRegistry {
    let mut registry = DriverRegistry::new();
    registry
        .register(SurpLifeDriver::new(options.simulated.clone(), options.bluetooth))
        .expect("built-in driver identifiers are valid and unique");
    registry
}

/// Why a driver could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegisterError {
    /// Another driver already uses the identifier.
    #[error("driver {0} is already registered")]
    Duplicate(DriverId),
    /// The identifier is empty or uses characters other than `a-z`, `0-9` and `-`.
    #[error("invalid driver identifier {0:?}")]
    InvalidId(DriverId),
}

/// The registered drivers, in registration order.
///
/// A device always names its driver, so selection is an exact lookup: there is no default
/// driver and no guessing between drivers that could handle the same hardware. The registry is
/// the only owner of the drivers until the scheduler moves each one to its own thread.
#[derive(Debug, Default)]
pub struct DriverRegistry {
    drivers: Vec<(DriverInfo, Box<dyn DeviceDriver>)>,
}

impl DriverRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a driver under the identifier it reports.
    pub fn register(&mut self, driver: impl DeviceDriver + 'static) -> Result<(), RegisterError> {
        let info = driver.info();
        let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if info.id.as_str().is_empty() || !info.id.as_str().bytes().all(valid) {
            return Err(RegisterError::InvalidId(info.id));
        }
        if self.drivers().any(|known| known.id == info.id) {
            return Err(RegisterError::Duplicate(info.id));
        }
        self.drivers.push((info, Box::new(driver)));
        Ok(())
    }

    /// What every driver reported about itself, in registration order.
    pub fn drivers(&self) -> impl Iterator<Item = &DriverInfo> {
        self.drivers.iter().map(|(info, _)| info)
    }

    pub(crate) fn into_drivers(self) -> Vec<(DriverInfo, Box<dyn DeviceDriver>)> {
        self.drivers
    }
}
