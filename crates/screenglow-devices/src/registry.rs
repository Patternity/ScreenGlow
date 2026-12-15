//! Driver registration and lookup.

use std::sync::Arc;

use screenglow_core::model::DriverId;
use thiserror::Error;

use crate::api::DeviceDriver;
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
        .register(Arc::new(SurpLifeDriver::new(
            options.simulated.clone(),
            options.bluetooth,
        )))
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
/// driver and no guessing between drivers that could handle the same hardware.
#[derive(Debug, Clone, Default)]
pub struct DriverRegistry {
    drivers: Vec<(DriverId, Arc<dyn DeviceDriver>)>,
}

impl DriverRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a driver under the identifier it reports.
    pub fn register(&mut self, driver: Arc<dyn DeviceDriver>) -> Result<(), RegisterError> {
        let id = driver.info().id;
        let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if id.as_str().is_empty() || !id.as_str().bytes().all(valid) {
            return Err(RegisterError::InvalidId(id));
        }
        if self.get(&id).is_some() {
            return Err(RegisterError::Duplicate(id));
        }
        self.drivers.push((id, driver));
        Ok(())
    }

    /// The driver with exactly this identifier.
    pub fn get(&self, id: &DriverId) -> Option<&Arc<dyn DeviceDriver>> {
        self.drivers
            .iter()
            .find(|(candidate, _)| candidate == id)
            .map(|(_, driver)| driver)
    }

    /// Every driver, in registration order.
    pub fn drivers(&self) -> impl Iterator<Item = &Arc<dyn DeviceDriver>> {
        self.drivers.iter().map(|(_, driver)| driver)
    }
}
