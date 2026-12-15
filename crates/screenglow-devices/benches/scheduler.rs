//! Latest-state scheduler under load: N emulated devices, a fast producer, a 20 Hz cap.
//!
//! Reports delivered writes per device per second, coalesced frames, the largest pending
//! backlog observed (at most one frame per device by construction), the cost of one
//! `publish` call and process CPU. No Bluetooth traffic is produced.
#![expect(clippy::print_stdout, reason = "the benchmark reports to stdout")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use screenglow_core::engine::backend::{DeviceOutput, OutputFrame};
use screenglow_core::model::{DeviceId, Transport};
use screenglow_devices::surplife::{SimulatedDevice, SimulatedNetwork};
use screenglow_devices::{DriverOptions, Scheduler, builtin_drivers};
#[cfg(target_os = "linux")]
use screenglow_platform::linux::resource_usage;
#[cfg(target_os = "macos")]
use screenglow_platform::macos::resource_usage;
#[cfg(windows)]
use screenglow_platform::windows::resource_usage;

fn run(devices: usize, producer_fps: u32, seconds: f64, write_delay: Duration) {
    let network = SimulatedNetwork::new();
    for index in 0..devices {
        network.configure(
            &format!("bench-{index}"),
            SimulatedDevice {
                write_delay,
                ..SimulatedDevice::default()
            },
        );
    }
    let driver = Scheduler::start(builtin_drivers(&DriverOptions {
        simulated: network.clone(),
        bluetooth: false,
    }))
    .expect("driver starts");
    let handle = driver.handle();
    let ids: Vec<DeviceId> = (0..devices)
        .map(|index| DeviceId::new(Transport::Simulated, format!("bench-{index}")))
        .collect();
    let frame = |step: u32| -> OutputFrame {
        let colors: Vec<[u8; 3]> = (0..18_u8)
            .map(|point| [step.to_le_bytes()[0].wrapping_mul(3), point.wrapping_mul(10), 128])
            .collect();
        OutputFrame {
            colors: Arc::from(colors),
            rate: 20,
        }
    };
    // Warm-up: connect everything first.
    handle.publish(ids.iter().map(|id| (id.clone(), frame(0))).collect());
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline
        && !ids.iter().all(|id| {
            handle
                .statuses()
                .get(id)
                .is_some_and(screenglow_core::engine::backend::LinkStatus::is_connected)
        })
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let writes_before: usize = (0..devices)
        .map(|index| network.writes(&format!("bench-{index}")).len())
        .sum();
    let cpu_before = resource_usage().map_or(0.0, |usage| usage.cpu_seconds);
    let started = Instant::now();
    let period = Duration::from_secs_f64(1.0 / f64::from(producer_fps));
    let (mut step, mut publish_ns, mut max_pending) = (1_u32, Vec::new(), 0_usize);
    while started.elapsed().as_secs_f64() < seconds {
        let frames: HashMap<DeviceId, OutputFrame> = ids.iter().map(|id| (id.clone(), frame(step))).collect();
        let before = Instant::now();
        handle.publish(frames);
        publish_ns.push(before.elapsed().as_nanos());
        let pending = handle.statuses().values().filter(|status| status.pending).count();
        max_pending = max_pending.max(pending);
        step += 1;
        std::thread::sleep(period.saturating_sub(before.elapsed()));
    }
    let elapsed = started.elapsed().as_secs_f64();
    let cpu = resource_usage().map_or(0.0, |usage| usage.cpu_seconds) - cpu_before;
    let writes_after: usize = (0..devices)
        .map(|index| network.writes(&format!("bench-{index}")).len())
        .sum();
    let statuses = handle.statuses();
    let coalesced: u64 = statuses.values().map(|status| status.coalesced).sum();
    publish_ns.sort_unstable();
    let median_publish = publish_ns[publish_ns.len() / 2] as f64 / 1000.0;
    println!(
        "| {devices} | {producer_fps} | {:.1} | {:.1} | {coalesced} | {max_pending} | {median_publish:.1} | {:.1} |",
        f64::from(step) / elapsed,
        (writes_after - writes_before) as f64 / devices as f64 / elapsed,
        cpu * 100.0 / elapsed,
    );
    driver.close().expect("everything released");
}

fn main() {
    println!(
        "| Devices | Producer FPS | Published FPS | Writes/s per device (cap 20) | Coalesced | Max pending devices | publish() µs | CPU % |"
    );
    println!("| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for devices in [1, 4, 20, 50] {
        run(devices, 60, 3.0, Duration::ZERO);
    }
    // A device whose writes take 120 ms cannot reach its cap; frames coalesce instead of queueing.
    run(4, 30, 3.0, Duration::from_millis(120));
}
