//! Shared by the tests that run schedulers with simulated drivers.
#![allow(dead_code, reason = "each test target uses a part of the helpers")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, LinkStatus, OutputFrame};
use screenglow_core::model::DeviceId;
use screenglow_devices::{DriverRegistry, Scheduler, SchedulerHandle, SchedulerLimits};

use crate::memory_driver::{Light, MemoryDriver, World};

/// Limits that let failing releases and shutdowns be tested quickly.
pub(crate) const QUICK: SchedulerLimits = SchedulerLimits {
    release: Duration::from_millis(80),
    shutdown: Duration::from_millis(400),
    blocking: Duration::from_millis(200),
    power_request: Duration::from_millis(250),
    power_command: Duration::from_millis(400),
    discovery: Duration::from_millis(300),
    stable_session: Duration::from_secs(3),
};

pub(crate) fn registry(drivers: Vec<MemoryDriver>) -> DriverRegistry {
    let mut registry = DriverRegistry::new();
    for driver in drivers {
        registry.register(driver).expect("registered");
    }
    registry
}

pub(crate) fn start(registry: DriverRegistry) -> (Scheduler, SchedulerHandle) {
    start_with(registry, SchedulerLimits::default())
}

pub(crate) fn start_with(registry: DriverRegistry, limits: SchedulerLimits) -> (Scheduler, SchedulerHandle) {
    let scheduler = Scheduler::start_with(registry, limits).expect("scheduler starts");
    let handle = scheduler.handle();
    (scheduler, handle)
}

/// One memory light named `name`, and a scheduler with only that driver.
pub(crate) fn single(name: &str, light: Light) -> (World, Scheduler, SchedulerHandle, DeviceId) {
    single_with(name, light, SchedulerLimits::default())
}

pub(crate) fn single_with(
    name: &str,
    light: Light,
    limits: SchedulerLimits,
) -> (World, Scheduler, SchedulerHandle, DeviceId) {
    let world = World::default();
    world.set(name, light);
    let driver = MemoryDriver::new(&world);
    let device = driver.device(name);
    let (scheduler, handle) = start_with(registry(vec![driver]), limits);
    (world, scheduler, handle, device)
}

pub(crate) fn wait(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

/// Sleeps at least this long. A busy or virtual computer may take several times as long, so tests
/// compare counts with [`periods`] of the measured time, not with the sum of the pauses.
pub(crate) fn pause(milliseconds: u64) {
    std::thread::sleep(Duration::from_millis(milliseconds));
}

/// How many whole periods of this length fit into `time`.
pub(crate) fn periods(time: Duration, milliseconds: u128) -> usize {
    usize::try_from(time.as_millis() / milliseconds).expect("a short test")
}

pub(crate) fn ramp(points: u16, seed: u8) -> Vec<Rgb8> {
    (0..points)
        .map(|point| {
            let [high, low] = point.to_be_bytes();
            [seed, high, low]
        })
        .collect()
}

pub(crate) fn frame(colors: &[Rgb8]) -> OutputFrame {
    OutputFrame {
        colors: Arc::from(colors),
        rate: 60,
    }
}

pub(crate) fn show(handle: &SchedulerHandle, device: &DeviceId, colors: &[Rgb8]) {
    handle.publish(HashMap::from([(device.clone(), frame(colors))]));
}

pub(crate) fn status(handle: &SchedulerHandle, device: &DeviceId) -> LinkStatus {
    handle.statuses().get(device).cloned().unwrap_or_default()
}
