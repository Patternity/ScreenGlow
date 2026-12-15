//! How long stopping takes, and what is still held afterwards.
//!
//! Each case runs a healthy and a faulty driver with the default limits and then calls
//! `Scheduler::close`. The table shows when the call returned, when the healthy light was
//! released, and how many connections still held the faulty light at that moment, according to
//! the simulated hardware. No real hardware is involved. The slowest case takes 40 seconds.
#![expect(clippy::print_stdout, reason = "the benchmark reports to stdout")]

#[path = "../tests/helpers/mod.rs"]
mod helpers;
#[path = "../tests/memory_driver/mod.rs"]
mod memory_driver;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use helpers::{frame, ramp, registry, start_with, wait};
use memory_driver::{Ending, Light, MemoryDriver, World};
use screenglow_core::engine::backend::DeviceOutput;
use screenglow_devices::SchedulerLimits;

/// Longer than every default limit together.
const FOREVER: Duration = Duration::from_secs(45);

fn case(name: &str, close: Ending, release: Ending, drop_delay: Duration, driver_drop: Duration) -> String {
    let world = World::default();
    let light = |close, release, drop_delay| Light {
        outlives_drop: true,
        close,
        release,
        drop_delay,
        ..Light::default()
    };
    world.set("good", light(Ending::Clean, Ending::Clean, Duration::ZERO));
    world.set("bad", light(close, release, drop_delay));
    let faulty = MemoryDriver::named(&world, "faulty", "one").blocking_destructor(driver_drop);
    let healthy = MemoryDriver::named(&world, "healthy", "two");
    let (good, bad) = (healthy.device("good"), faulty.device("bad"));
    let (scheduler, handle) = start_with(registry(vec![faulty, healthy]), SchedulerLimits::default());
    handle.publish(HashMap::from([
        (good, frame(&ramp(4, 1))),
        (bad, frame(&ramp(4, 1))),
    ]));
    for name in ["good", "bad"] {
        wait(|| !world.history(name).frames.is_empty(), name);
    }
    let started = Instant::now();
    let result = scheduler.close();
    let returned = started.elapsed();
    let released = world.history("good").released.map_or_else(
        || "never".to_owned(),
        |at| format!("{:.2}", (at - started).as_secs_f64() * 1000.0),
    );
    let (good, bad) = (world.history("good").holders, world.history("bad").holders);
    let report = result.map_or_else(|error| error.to_string(), |()| "complete".to_owned());
    format!(
        "| {name} | {:.2} | {released} | {good} | {bad} | {report} |",
        returned.as_secs_f64() * 1000.0
    )
}

fn main() {
    use Ending::{Blocks, BlocksThread, Clean, Hangs, Panics};
    const NO_TIME: Duration = Duration::ZERO;
    println!(
        "| Faulty driver | close() ms | Healthy light released after ms | Healthy held | Faulty held | Reported |"
    );
    println!("| --- | ---: | ---: | ---: | ---: | --- |");
    println!("{}", case("none", Clean, Clean, NO_TIME, NO_TIME));
    println!("{}", case("panics in close", Panics, Clean, NO_TIME, NO_TIME));
    // The others wait for limits, so they run at the same time.
    let cases = [
        ("close and release hang", Hangs, Hangs, NO_TIME, NO_TIME),
        ("spawn_blocking hangs", Blocks(FOREVER), Hangs, NO_TIME, NO_TIME),
        (
            "blocks its thread",
            BlocksThread(FOREVER),
            Clean,
            NO_TIME,
            NO_TIME,
        ),
        ("connection destructor blocks", Clean, Clean, FOREVER, NO_TIME),
        ("driver destructor blocks", Clean, Clean, NO_TIME, FOREVER),
        ("panics in close, release hangs", Panics, Hangs, NO_TIME, NO_TIME),
    ];
    let running = cases.map(|(name, close, release, connection, driver)| {
        std::thread::spawn(move || case(name, close, release, connection, driver))
    });
    for case in running {
        println!("{}", case.join().expect("case"));
    }
}
