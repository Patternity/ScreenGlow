//! Powers lights off through the production scheduler and releases them.
//!
//! Usage: `power_off ADDRESS [ADDRESS ...]` (BLE addresses as stored in the configuration;
//! `sim-N` names an emulated light, which never touches Bluetooth).
//! The power-off request is queued before the connection opens, so no picture is ever sent:
//! a light that is off stays off. Each light is retried a bounded number of times until it
//! confirms the off state; then every connection is released. Prints one line per light and
//! exits with 0 only if every light confirmed.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use screenglow_core::engine::backend::{DeviceOutput, LinkState, OutputFrame};
use screenglow_core::model::{DeviceId, Transport};
use screenglow_devices::{DriverOptions, Scheduler, builtin_drivers};

/// How long to wait for a connection before giving up on a light.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);
/// How long to wait for the off confirmation after a request.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(8);
/// Power-off requests per light.
const ATTEMPTS: u32 = 3;

fn main() -> std::process::ExitCode {
    let devices: Vec<DeviceId> = std::env::args()
        .skip(1)
        .map(|address| {
            if address.starts_with("sim-") {
                DeviceId::new(Transport::Simulated, address)
            } else {
                DeviceId::new(Transport::Ble, address)
            }
        })
        .collect();
    let bluetooth = devices.iter().any(|device| device.transport == Transport::Ble);
    if devices.is_empty() {
        eprintln!("usage: power_off BLE_ADDRESS [BLE_ADDRESS ...]");
        return std::process::ExitCode::from(2);
    }
    let driver = match Scheduler::start(builtin_drivers(&DriverOptions {
        bluetooth,
        ..DriverOptions::default()
    })) {
        Ok(driver) => driver,
        Err(error) => {
            eprintln!("cannot start the device driver: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let handle = driver.handle();
    for device in &devices {
        handle.set_power(device, false);
    }
    // An empty frame only opens the connection; with power off nothing is drawn.
    handle.publish(
        devices
            .iter()
            .map(|device| {
                (
                    device.clone(),
                    OutputFrame {
                        colors: Arc::from(Vec::new()),
                        rate: 20,
                    },
                )
            })
            .collect(),
    );
    let mut confirmed: HashMap<DeviceId, bool> =
        devices.iter().map(|device| (device.clone(), false)).collect();
    let started = Instant::now();
    let mut attempts: HashMap<DeviceId, (u32, Instant)> = HashMap::new();
    while started.elapsed() < CONNECT_TIMEOUT + CONFIRM_TIMEOUT * ATTEMPTS {
        let statuses = handle.statuses();
        for device in &devices {
            if confirmed[device] {
                continue;
            }
            let Some(status) = statuses.get(device) else {
                continue;
            };
            if status.state != LinkState::Connected {
                continue;
            }
            if status.power == Some(false) {
                println!("{device}: off (confirmed by the light)");
                confirmed.insert(device.clone(), true);
                continue;
            }
            let (count, since) = attempts.entry(device.clone()).or_insert((1, Instant::now()));
            if since.elapsed() >= CONFIRM_TIMEOUT && *count < ATTEMPTS {
                *count += 1;
                *since = Instant::now();
                println!(
                    "{device}: no confirmation yet, repeating the power-off request ({count}/{ATTEMPTS})"
                );
                handle.set_power(device, false);
            }
        }
        if confirmed.values().all(|done| *done) {
            break;
        }
        if started.elapsed() > CONNECT_TIMEOUT && attempts.is_empty() {
            break;
        }
        sleep(Duration::from_millis(200));
    }
    let statuses = handle.statuses();
    for device in &devices {
        if !confirmed[device] {
            let state = statuses.get(device).map_or_else(
                || "never reached".to_owned(),
                |status| format!("{} (power {:?})", status.state, status.power),
            );
            println!("{device}: NOT confirmed off: {state}");
        }
    }
    handle.publish(HashMap::new());
    let released = driver.close().map(|()| "connections released".to_owned());
    println!("{}", released.unwrap_or_else(|error| error.to_string()));
    if confirmed.values().all(|done| *done) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
