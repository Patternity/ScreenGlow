//! The scheduler operates hardware it knows nothing about.
//!
//! These tests run the independent [`memory_driver`] alone and next to the SurpLife driver.
//! Adding it took no change outside its own file and a registration.

mod memory_driver;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use memory_driver::{Light, MemoryDriver, Reach, World};
use screenglow_core::color::Rgb8;
use screenglow_core::engine::backend::{DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, DriverId, Transport};
use screenglow_devices::surplife::{SimulatedNetwork, SurpLifeDriver, emulated_light};
use screenglow_devices::{
    DriverOptions, DriverRegistry, PowerProgress, RegisterError, Scheduler, SchedulerHandle, builtin_drivers,
};

fn registry(drivers: Vec<MemoryDriver>) -> DriverRegistry {
    let mut registry = DriverRegistry::new();
    for driver in drivers {
        registry.register(Arc::new(driver)).expect("registered");
    }
    registry
}

fn start(registry: DriverRegistry) -> (Scheduler, SchedulerHandle) {
    let scheduler = Scheduler::start(registry).expect("scheduler starts");
    let handle = scheduler.handle();
    (scheduler, handle)
}

/// One memory light named `name`, and a scheduler with only that driver.
fn single(name: &str, light: Light) -> (World, Scheduler, SchedulerHandle, DeviceId) {
    let world = World::default();
    world.set(name, light);
    let driver = MemoryDriver::new(&world);
    let device = driver.device(name);
    let (scheduler, handle) = start(registry(vec![driver]));
    (world, scheduler, handle, device)
}

fn wait(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

fn pause(milliseconds: u64) {
    std::thread::sleep(Duration::from_millis(milliseconds));
}

fn ramp(points: u16, seed: u8) -> Vec<Rgb8> {
    (0..points)
        .map(|point| {
            let [high, low] = point.to_be_bytes();
            [seed, high, low]
        })
        .collect()
}

fn frame(colors: &[Rgb8]) -> OutputFrame {
    OutputFrame {
        colors: Arc::from(colors),
        rate: 60,
    }
}

fn show(handle: &SchedulerHandle, device: &DeviceId, colors: &[Rgb8]) {
    handle.publish(HashMap::from([(device.clone(), frame(colors))]));
}

fn status(handle: &SchedulerHandle, device: &DeviceId) -> LinkStatus {
    handle.statuses().get(device).cloned().unwrap_or_default()
}

// ----- driver independence -------------------------------------------------------------

#[test]
fn another_driver_gets_every_point_in_native_order() {
    for points in [1, 7, 300] {
        let (world, scheduler, handle, device) = single(
            "panel",
            Light {
                points,
                ..Light::default()
            },
        );
        let colors = ramp(points, 9);
        show(&handle, &device, &colors);
        wait(|| !world.history("panel").frames.is_empty(), "the frame");
        assert_eq!(world.history("panel").frames, [colors]);
        wait(|| status(&handle, &device).is_connected(), "the status");
        let status = status(&handle, &device);
        assert_eq!((status.zones, status.power), (points, Some(true)));
        scheduler.close();
    }
}

#[test]
fn different_drivers_run_side_by_side_and_a_slow_one_blocks_nobody() {
    let network = SimulatedNetwork::new();
    let world = World::default();
    world.set(
        "slow",
        Light {
            frame_delay: Duration::from_millis(200),
            ..Light::default()
        },
    );
    let memory = MemoryDriver::new(&world);
    let (slow, quick) = (memory.device("slow"), memory.device("quick"));
    let lamp = emulated_light(1);
    let mut drivers = builtin_drivers(&DriverOptions {
        simulated: network.clone(),
        bluetooth: false,
    });
    drivers
        .register(Arc::new(memory))
        .expect("a second driver needs only this");
    let (scheduler, handle) = start(drivers);
    let publish = |seed| {
        handle.publish(HashMap::from([
            (slow.clone(), frame(&ramp(4, seed))),
            (quick.clone(), frame(&ramp(4, seed))),
            (lamp.clone(), frame(&[[seed, 0, 0]; 18])),
        ]));
    };
    for seed in 1..=20 {
        publish(seed * 10);
        pause(20);
    }
    let newest = ramp(4, 200);
    wait(
        || world.history("quick").frames.last() == Some(&newest),
        "the quick light",
    );
    wait(|| network.writes("sim-1").len() > 10, "the SurpLife lamp");
    wait(
        || world.history("slow").frames.last() == Some(&newest),
        "the slow light to show the newest frame",
    );
    let shown = world.history("slow").frames.len();
    assert!(
        shown <= 5,
        "the slow light skipped obsolete frames, showed {shown}"
    );
    assert!(
        world.history("quick").frames.len() > 10,
        "and did not hold back the quick one"
    );
    assert!(handle.statuses().values().all(LinkStatus::is_connected));
    scheduler.close();
}

#[test]
fn the_driver_identifier_alone_selects_between_protocols_on_one_transport() {
    let (first, second) = (World::default(), World::default());
    let a = MemoryDriver::named(&first, "lamp-a", "ble");
    let b = MemoryDriver::named(&second, "lamp-b", "ble");
    let (one, two) = (a.device("02:00:00:00:00:01"), b.device("02:00:00:00:00:02"));
    let mut drivers = registry(vec![a, b]);
    drivers
        .register(Arc::new(SurpLifeDriver::new(SimulatedNetwork::new(), false)))
        .expect("registered");
    let (scheduler, handle) = start(drivers);
    handle.publish(HashMap::from([
        (one.clone(), frame(&ramp(4, 1))),
        (two.clone(), frame(&ramp(4, 2))),
        (
            DeviceId::new(Transport::Ble, "02:00:00:00:00:03"),
            frame(&ramp(4, 3)),
        ),
    ]));
    wait(
        || !first.history(&one.value).frames.is_empty() && !second.history(&two.value).frames.is_empty(),
        "both drivers",
    );
    assert_eq!(first.history(&two.value).attempts, 0);
    assert_eq!(second.history(&one.value).attempts, 0);
    let surplife = status(&handle, &DeviceId::new(Transport::Ble, "02:00:00:00:00:03"));
    assert_eq!(
        surplife.state,
        LinkState::Failed("Bluetooth is disabled".into()),
        "a record without a driver still belongs to SurpLife"
    );
    scheduler.close();
}

#[test]
fn unknown_drivers_and_invalid_identities_fail_explicitly_and_once() {
    let network = SimulatedNetwork::new();
    let world = World::default();
    let mut drivers = registry(vec![MemoryDriver::new(&world)]);
    drivers
        .register(Arc::new(SurpLifeDriver::new(network.clone(), false)))
        .expect("registered");
    let (scheduler, handle) = start(drivers);
    let unknown = DeviceId::for_driver(DriverId::new("future-lamp"), Transport::Simulated, "sim-1");
    let invalid = DeviceId::for_driver(
        DriverId::new("memory"),
        Transport::Other("memory".into()),
        "two words",
    );
    let foreign = DeviceId::new(Transport::Other("udp".into()), "192.0.2.1");
    let since = Instant::now();
    handle.publish(
        [&unknown, &invalid, &foreign]
            .into_iter()
            .map(|device| (device.clone(), frame(&ramp(4, 1))))
            .collect(),
    );
    handle.set_power(&unknown, true);
    let failed = |device: &DeviceId| match status(&handle, device).state {
        LinkState::Failed(reason) => Some(reason),
        _ => None,
    };
    wait(
        || {
            [&unknown, &invalid, &foreign]
                .into_iter()
                .all(|id| failed(id).is_some())
        },
        "failures",
    );
    assert_eq!(
        failed(&unknown).as_deref(),
        Some("This version has no driver \"future-lamp\" for this light")
    );
    assert_eq!(failed(&invalid).as_deref(), Some("invalid light name"));
    assert!(failed(&foreign).is_some_and(|reason| reason.contains("udp")));
    wait(
        || handle.power_progress(&unknown, true, since) == Some(PowerProgress::Unconfirmed),
        "the power request to fail at once",
    );
    assert_eq!(network.connections("sim-1"), 0, "never handed to SurpLife");
    assert_eq!(world.history("two words").attempts, 0);
    scheduler.close();
}

#[test]
fn the_registry_is_ordered_and_refuses_ambiguous_or_malformed_identifiers() {
    let world = World::default();
    let mut drivers = registry(vec![
        MemoryDriver::named(&world, "b", "x"),
        MemoryDriver::named(&world, "a", "x"),
    ]);
    assert_eq!(
        drivers.register(Arc::new(MemoryDriver::named(&world, "a", "y"))),
        Err(RegisterError::Duplicate(DriverId::new("a")))
    );
    for id in ["", "With Space", "Upper", "ünï"] {
        assert_eq!(
            drivers.register(Arc::new(MemoryDriver::named(&world, id, "y"))),
            Err(RegisterError::InvalidId(DriverId::new(id)))
        );
    }
    let order: Vec<String> = drivers
        .drivers()
        .map(|driver| driver.info().id.to_string())
        .collect();
    assert_eq!(order, ["b", "a"]);
    assert!(drivers.get(&DriverId::new("missing")).is_none());
}

#[test]
fn one_light_is_never_operated_by_two_drivers() {
    let world = World::default();
    world.set(
        "x",
        Light {
            close_delay: Duration::from_millis(150),
            ..Light::default()
        },
    );
    let a = MemoryDriver::named(&world, "a", "ble");
    let b = MemoryDriver::named(&world, "b", "ble");
    let (by_a, by_b) = (a.device("x"), b.device("x"));
    let (scheduler, handle) = start(registry(vec![a, b]));
    show(&handle, &by_a, &ramp(4, 1));
    wait(|| status(&handle, &by_a).is_connected(), "the first driver");
    handle.publish(HashMap::from([
        (by_a, frame(&ramp(4, 1))),
        (by_b.clone(), frame(&ramp(4, 2))),
    ]));
    wait(
        || {
            status(&handle, &by_b).state
                == LinkState::Failed("Driver \"a\" already controls this light".into())
        },
        "the conflict",
    );
    // Replacing one driver by the other waits until the light was released.
    show(&handle, &by_b, &ramp(4, 2));
    wait(
        || world.history("x").frames.last() == Some(&ramp(4, 2)),
        "the second driver",
    );
    assert_eq!(world.history("x").most_holders, 1);
    scheduler.close();
}

#[test]
fn an_unusable_record_does_not_block_the_driver_that_works() {
    let world = World::default();
    let memory = MemoryDriver::named(&world, "works", "ble");
    let working = memory.device("x");
    // Sorts before the working driver, so it is started first.
    let unknown = DeviceId::for_driver(DriverId::new("absent"), Transport::Ble, "x");
    let (scheduler, handle) = start(registry(vec![memory]));
    handle.publish(HashMap::from([
        (unknown.clone(), frame(&ramp(4, 1))),
        (working.clone(), frame(&ramp(4, 2))),
    ]));
    wait(|| status(&handle, &working).is_connected(), "the working driver");
    assert!(matches!(status(&handle, &unknown).state, LinkState::Failed(_)));
    scheduler.close();
}

/// The generic modules must not learn about a protocol or transport again.
#[test]
fn generic_modules_name_no_hardware() {
    let words = [
        "surplife",
        "lunalight",
        "gatt",
        "bluez",
        "winrt",
        "bluetooth",
        "mtu",
        "characteristic",
        "uuid",
        "transport::",
        "core::protocol",
    ];
    for (name, source) in [
        ("scheduler.rs", include_str!("../src/scheduler.rs")),
        (
            "engine.rs",
            include_str!("../../screenglow-core/src/engine/engine.rs"),
        ),
        (
            "compositor.rs",
            include_str!("../../screenglow-core/src/compositor.rs"),
        ),
        ("spatial.rs", include_str!("../../screenglow-core/src/spatial.rs")),
    ] {
        let source = source.to_lowercase();
        for word in words {
            assert!(!source.contains(word), "{name} mentions {word:?}");
        }
    }
}

// ----- lifecycle -----------------------------------------------------------------------

#[test]
fn temporary_failures_are_retried_until_the_light_returns() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            reach: Reach::Offline,
            ..Light::default()
        },
    );
    show(&handle, &device, &ramp(4, 1));
    wait(|| world.history("lamp").attempts >= 1, "an attempt");
    pause(30);
    assert_eq!(status(&handle, &device).state, LinkState::Waiting);
    world.change("lamp", |light| light.reach = Reach::Refusing);
    wait(
        || status(&handle, &device).state == LinkState::Retrying("connection refused".into()),
        "the retry state",
    );
    world.change("lamp", |light| light.reach = Reach::Online);
    show(&handle, &device, &ramp(4, 2));
    wait(|| !world.history("lamp").frames.is_empty(), "the connection");
    let history = world.history("lamp");
    assert_eq!(history.frames, [ramp(4, 2)], "no backlog from the outage");
    assert_eq!((history.holders, history.most_holders), (1, 1));
    scheduler.close();
}

#[test]
fn permanent_failures_are_shown_and_not_retried() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            reach: Reach::Incompatible,
            ..Light::default()
        },
    );
    show(&handle, &device, &ramp(4, 1));
    wait(
        || status(&handle, &device).state == LinkState::Failed("incompatible light".into()),
        "the failure",
    );
    for seed in 2..20 {
        show(&handle, &device, &ramp(4, seed));
        pause(50);
    }
    assert_eq!(world.history("lamp").attempts, 1);
    assert_eq!(world.history("lamp").holders, 0);
    // Removing and adding the light again is a new configuration.
    world.change("lamp", |light| light.reach = Reach::Online);
    handle.publish(HashMap::new());
    wait(
        || status(&handle, &device).state == LinkState::Disconnected,
        "the release",
    );
    show(&handle, &device, &ramp(4, 30));
    wait(|| !world.history("lamp").frames.is_empty(), "the light");
    scheduler.close();
}

#[test]
fn a_lost_connection_is_reopened_with_only_the_newest_frame() {
    let (world, scheduler, handle, device) = single("lamp", Light::default());
    show(&handle, &device, &ramp(4, 1));
    wait(|| world.history("lamp").frames.len() == 1, "the first frame");
    world.drop_connection("lamp");
    for seed in 2..=9 {
        show(&handle, &device, &ramp(4, seed));
        pause(5);
    }
    wait(|| world.history("lamp").attempts == 2, "the second connection");
    wait(|| world.history("lamp").frames.len() >= 2, "a frame");
    pause(50);
    let history = world.history("lamp");
    assert_eq!(history.frames, [ramp(4, 1), ramp(4, 9)]);
    assert_eq!(history.most_holders, 1, "connections never overlap");
    scheduler.close();
    assert_eq!(world.history("lamp").controllers, 0);
}

#[test]
fn cancelling_an_attempt_and_shutting_down_release_everything() {
    let (world, scheduler, handle, device) = single(
        "slow",
        Light {
            connect_delay: Duration::from_mins(1),
            ..Light::default()
        },
    );
    let other = DeviceId::for_driver(device.driver.clone(), device.transport.clone(), "open");
    handle.publish(HashMap::from([
        (device.clone(), frame(&ramp(4, 1))),
        (other.clone(), frame(&ramp(4, 1))),
    ]));
    wait(
        || status(&handle, &device).state == LinkState::Connecting,
        "the attempt",
    );
    wait(|| world.history("open").frames.len() == 1, "the open light");
    show(&handle, &other, &ramp(4, 1));
    wait(
        || status(&handle, &device).state == LinkState::Disconnected,
        "the cancelled attempt",
    );
    let history = world.history("slow");
    assert_eq!((history.holders, history.abandoned), (0, 1));

    // A second attempt is pending when the scheduler stops.
    show(&handle, &device, &ramp(4, 1));
    wait(|| world.history("slow").attempts == 2, "the second attempt");
    let started = Instant::now();
    scheduler.close();
    assert!(started.elapsed() < Duration::from_secs(2), "shutdown is prompt");
    for name in ["slow", "open"] {
        let history = world.history(name);
        assert_eq!((history.holders, history.controllers), (0, 0), "{name}");
    }
}

// ----- frames --------------------------------------------------------------------------

#[test]
fn unchanged_frames_are_sent_once_unless_the_hardware_needs_refreshing() {
    let (world, scheduler, handle, device) = single("static", Light::default());
    let fading = DeviceId::for_driver(device.driver.clone(), device.transport.clone(), "fading");
    world.set(
        "fading",
        Light {
            refresh_interval: Some(Duration::from_millis(60)),
            ..Light::default()
        },
    );
    let frames = HashMap::from([(device, frame(&ramp(4, 1))), (fading.clone(), frame(&ramp(4, 1)))]);
    for _ in 0..30 {
        handle.publish(frames.clone());
        pause(20);
    }
    assert_eq!(world.history("static").frames.len(), 1);
    let refreshed = world.history("fading").frames.len();
    assert!(
        (5..=12).contains(&refreshed),
        "600 ms at 60 ms, got {refreshed} frames"
    );
    // A light the user switched off is not refreshed.
    handle.set_power(&fading, false);
    wait(
        || world.history("fading").power_commands == [false],
        "the power command",
    );
    pause(20);
    let before = world.history("fading").frames.len();
    pause(250);
    assert_eq!(world.history("fading").frames.len(), before);
    scheduler.close();
}

#[test]
fn the_hardware_rate_limit_lowers_the_configured_rate() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            max_rate: Some(10),
            ..Light::default()
        },
    );
    for seed in 0..100 {
        show(&handle, &device, &ramp(4, seed));
        pause(10);
    }
    let shown = world.history("lamp").frames.len();
    assert!((8..=14).contains(&shown), "10 Hz for about a second, got {shown}");
    scheduler.close();
}

#[test]
fn rejected_frames_keep_the_connection() {
    let (world, scheduler, handle, device) = single("lamp", Light::default());
    for colors in [ramp(9, 1), Vec::new()] {
        show(&handle, &device, &colors);
        wait(
            || status(&handle, &device).state == LinkState::Rejected("this light has 4 points".into()),
            "the rejection",
        );
        show(&handle, &device, &ramp(4, 7));
        wait(|| status(&handle, &device).is_connected(), "a valid frame");
    }
    let history = world.history("lamp");
    assert_eq!(
        history.attempts, 1,
        "a rejected frame is not a connection failure"
    );
    assert!(history.frames.iter().all(|frame| *frame == ramp(4, 7)));
    scheduler.close();
}

// ----- power ---------------------------------------------------------------------------

#[test]
fn power_outcomes_follow_what_the_hardware_can_do() {
    let (world, scheduler, handle, confirming) = single("confirming", Light::default());
    let sibling =
        |name: &str| DeviceId::for_driver(confirming.driver.clone(), confirming.transport.clone(), name);
    let (silent, fixed) = (sibling("silent"), sibling("fixed"));
    world.set(
        "silent",
        Light {
            reports_power: false,
            ..Light::default()
        },
    );
    world.set(
        "fixed",
        Light {
            power_control: false,
            reports_power: false,
            ..Light::default()
        },
    );
    let all = [&confirming, &silent, &fixed];
    let publish = |seed| {
        handle.publish(
            all.iter()
                .map(|id| ((*id).clone(), frame(&ramp(4, seed))))
                .collect(),
        );
    };
    publish(1);
    wait(
        || all.iter().all(|id| status(&handle, id).is_connected()),
        "connections",
    );
    assert_eq!(
        status(&handle, &silent).power,
        None,
        "an unknown state is not guessed"
    );

    let since = Instant::now();
    for device in all {
        handle.set_power(device, false);
    }
    let progress = |id: &DeviceId, on| handle.power_progress(id, on, since);
    wait(
        || {
            all.iter()
                .all(|id| progress(id, false) != Some(PowerProgress::Pending))
        },
        "outcomes",
    );
    assert_eq!(progress(&confirming, false), Some(PowerProgress::Confirmed));
    assert_eq!(progress(&silent, false), Some(PowerProgress::Unconfirmed));
    assert_eq!(progress(&fixed, false), Some(PowerProgress::Unsupported));
    assert!(world.history("fixed").power_commands.is_empty());
    wait(
        || status(&handle, &confirming).power == Some(false),
        "the reported state",
    );
    assert_eq!(status(&handle, &silent).power, None);

    // Lights the user switched off get no frames and are not switched on by them.
    // The pause lets the rate limit expire, so only the request can hold the frame back.
    pause(40);
    let before: Vec<usize> = all
        .iter()
        .map(|id| world.history(&id.value).frames.len())
        .collect();
    publish(2);
    pause(150);
    let after: Vec<usize> = all
        .iter()
        .map(|id| world.history(&id.value).frames.len())
        .collect();
    assert_eq!(before, after);
    assert!(all.iter().all(|id| status(&handle, id).is_connected()));
    for device in all {
        handle.set_power(device, true);
        wait(
            || world.history(&device.value).frames.last() == Some(&ramp(4, 2)),
            "the newest frame after power on",
        );
    }
    assert_eq!(world.history("confirming").power_commands, [false, true]);
    assert_eq!(world.history("confirming").attempts, 1);
    scheduler.close();
}

#[test]
fn a_remembered_power_off_is_kept_for_any_driver() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            powered: false,
            ..Light::default()
        },
    );
    handle.latch_power(&device, false);
    show(&handle, &device, &ramp(4, 1));
    wait(|| status(&handle, &device).is_connected(), "the connection");
    pause(100);
    let history = world.history("lamp");
    assert!(history.frames.is_empty() && history.power_commands.is_empty());
    assert_eq!(status(&handle, &device).power, Some(false));
    scheduler.close();
}

// ----- discovery -----------------------------------------------------------------------

#[test]
fn discovery_combines_drivers_without_overlapping_searches() {
    let world = World::default();
    world.set("found", Light::default());
    let one = MemoryDriver::named(&world, "one", "ble").discovering(Ok(&["found", "new"]));
    let two = MemoryDriver::named(&world, "two", "ble").discovering(Ok(&["found"]));
    let broken = MemoryDriver::named(&world, "broken", "udp").discovering(Err("no network"));
    let manual = MemoryDriver::named(&world, "manual", "serial");
    let expected = [one.device("found"), one.device("new"), two.device("found")];
    let (scheduler, handle) = start(registry(vec![one, two, broken, manual]));
    assert_eq!(handle.scan_results().message, "Search for nearby lights");
    handle.search();
    wait(|| !handle.scan_results().devices.is_empty(), "the results");
    let results = handle.scan_results();
    assert_eq!(
        results.message,
        "3 compatible candidates found · Memory: no network"
    );
    let devices: Vec<DeviceId> = results.devices.iter().map(|found| found.device.clone()).collect();
    assert_eq!(
        devices, expected,
        "both claims of one light are offered, in driver order"
    );
    assert_eq!(results.devices[0].points, Some(4));
    assert_eq!(results.devices[1].points, None, "unknown stays unknown");
    let searches = world.searches();
    assert_eq!(searches.len(), 3);
    assert!(searches.windows(2).all(|pair| pair[0].1 <= pair[1].0));
    scheduler.close();
}

#[test]
fn surplife_discovery_messages_are_unchanged() {
    let (scheduler, handle) = start(builtin_drivers(&DriverOptions::default()));
    assert_eq!(
        handle.scan_results().message,
        "Bluetooth is disabled; emulated devices remain available"
    );
    handle.search();
    wait(
        || handle.scan_results().message == "Bluetooth is disabled",
        "the reason",
    );
    assert!(handle.scan_results().devices.is_empty());
    scheduler.close();
}
