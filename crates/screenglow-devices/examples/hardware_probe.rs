//! Interactive, opt-in probe of a SurpLife lamp using the production device scheduler.
use std::collections::HashMap;
use std::io::{self, BufRead};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, OutputFrame};
use screenglow_core::model::{DeviceId, Transport};
use screenglow_devices::{DriverOptions, Scheduler, SchedulerHandle, builtin_drivers};

fn frame(handle: &SchedulerHandle, device: &DeviceId, colors: Vec<Rgb8>) {
    handle.publish(HashMap::from([(
        device.clone(),
        OutputFrame {
            colors: Arc::from(colors),
            rate: 20,
        },
    )]));
}

fn visual(handle: &SchedulerHandle, device: &DeviceId) {
    for color in [[72, 0, 0], [0, 72, 0], [0, 0, 72], [60; 3], [18, 68, 64]] {
        println!("color {color:?}");
        frame(handle, device, vec![color; 18]);
        sleep(Duration::from_secs(2));
    }
    frame(handle, device, vec![[0; 3]; 18]);
    sleep(Duration::from_secs(2));
    for index in 0..18 {
        println!("hardware index {index}");
        let mut pixels = vec![[0; 3]; 18];
        pixels[index] = [70; 3];
        frame(handle, device, pixels);
        sleep(Duration::from_millis(850));
    }
    frame(handle, device, (0..18).map(|i| [4 * i, 20, 68 - 4 * i]).collect());
    sleep(Duration::from_secs(4));
    let mut ends = vec![[0; 3]; 18];
    ends[0] = [70, 0, 0];
    ends[17] = [0, 0, 70];
    frame(handle, device, ends.clone());
    sleep(Duration::from_secs(3));
    ends.reverse();
    frame(handle, device, ends);
    sleep(Duration::from_secs(3));
}

fn throughput(handle: &SchedulerHandle, device: &DeviceId, fps: u32) {
    let start = Instant::now();
    for index in 0..(fps * 4) {
        let v = u8::try_from(index % 100).unwrap_or_default();
        let delta = v.min(100 - v);
        frame(handle, device, vec![[18 + delta, 56, 68 - delta]; 18]);
        let deadline = start + Duration::from_secs_f64(f64::from(index + 1) / f64::from(fps));
        sleep(deadline.saturating_duration_since(Instant::now()));
        if (index + 1) % fps == 0 {
            println!(
                "fps={fps} submitted={} {:?}",
                index + 1,
                handle.statuses().get(device)
            );
        }
    }
}

fn main() -> io::Result<()> {
    if std::env::var_os("SCREENGLOW_PROBE_TRACE").is_some() {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_target(false)
            .with_ansi(false)
            .compact()
            .init();
    }
    let address = std::env::args()
        .nth(1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "usage: hardware_probe BLE_ADDRESS"))?;
    let device = DeviceId::new(Transport::Ble, address);
    let driver = Scheduler::start(builtin_drivers(&DriverOptions {
        bluetooth: true,
        ..DriverOptions::default()
    }))?;
    let handle = driver.handle();
    println!("Commands: scan, connect, status, visual, 15, 30, 60, off, on, release, quit");
    for line in io::stdin().lock().lines() {
        match line?.trim() {
            "scan" => {
                handle.search(Vec::new());
                sleep(Duration::from_secs(7));
                let scan = handle.scan_results();
                println!(
                    "{}; target found: {}",
                    scan.message,
                    scan.devices
                        .iter()
                        .any(|entry| entry.device.value.eq_ignore_ascii_case(&device.value))
                );
            }
            "connect" => frame(&handle, &device, vec![]),
            "status" => println!("{:?}", handle.statuses().get(&device)),
            "visual" => visual(&handle, &device),
            "15" => throughput(&handle, &device, 15),
            "30" => throughput(&handle, &device, 30),
            "60" => throughput(&handle, &device, 60),
            "off" => handle.set_power(&device, false),
            "on" => handle.set_power(&device, true),
            "release" => handle.publish(HashMap::new()),
            "quit" => break,
            _ => {}
        }
    }
    let started = Instant::now();
    if let Err(error) = driver.close() {
        eprintln!("{error}");
    }
    println!("release_ms={:.1}", started.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}
