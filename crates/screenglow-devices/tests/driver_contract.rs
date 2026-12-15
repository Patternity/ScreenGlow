//! The scheduler operates hardware it knows nothing about.
//!
//! These tests run the independent [`memory_driver`] alone and next to the SurpLife driver.
//! Adding it took no change outside its own file and a registration.

mod helpers;
mod memory_driver;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use helpers::{
    QUICK, frame, pause, periods, ramp, registry, show, single, single_with, start, start_with, status, wait,
};
use memory_driver::{Ending, Light, MemoryDriver, PowerAnswer, Reach, World};
use screenglow_core::engine::backend::{DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, DriverId, Transport};
use screenglow_devices::surplife::{SimulatedNetwork, SurpLifeDriver, emulated_light};
use screenglow_devices::{
    DeviceDriver, DriverOptions, Endpoint, PowerControl, PowerProgress, RegisterError, Scheduler,
    SchedulerHandle, SchedulerLimits, builtin_drivers,
};

/// A Bluetooth address whose spelling depends on case.
const LAMP: &str = "02:00:00:00:00:0A";

// ----- driver independence -------------------------------------------------------------

#[test]
fn another_driver_gets_every_point_in_native_order() {
    for points in [1, 7, 256] {
        let (world, scheduler, handle, device) = single(
            "panel",
            Light {
                points: Some(points),
                ..Light::default()
            },
        );
        let colors = ramp(points, 9);
        show(&handle, &device, &colors);
        wait(|| !world.history("panel").frames.is_empty(), "the frame");
        assert_eq!(world.history("panel").frames, [colors]);
        wait(|| status(&handle, &device).is_connected(), "the status");
        let status = status(&handle, &device);
        assert_eq!((status.zones, status.power), (Some(points), Some(true)));
        scheduler.close().expect("everything released");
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
    drivers.register(memory).expect("a second driver needs only this");
    let (scheduler, handle) = start(drivers);
    let publish = |seed| {
        handle.publish(HashMap::from([
            (slow.clone(), frame(&ramp(4, seed))),
            (quick.clone(), frame(&ramp(4, seed))),
            (lamp.clone(), frame(&[[seed, 0, 0]; 18])),
        ]));
    };
    let started = Instant::now();
    for seed in 1..=20 {
        publish(seed * 10);
        pause(20);
    }
    let published = started.elapsed();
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
        shown <= 3 + periods(published, 200),
        "the slow light skipped obsolete frames, showed {shown} in {published:?}"
    );
    assert!(
        world.history("quick").frames.len() > 10,
        "and did not hold back the quick one"
    );
    assert!(handle.statuses().values().all(LinkStatus::is_connected));
    scheduler.close().expect("everything released");
}

#[test]
fn the_driver_identifier_alone_selects_between_protocols_on_one_transport() {
    let (first, second) = (World::default(), World::default());
    let a = MemoryDriver::named(&first, "lamp-a", "ble");
    let b = MemoryDriver::named(&second, "lamp-b", "ble");
    let (one, two) = (a.device("02:00:00:00:00:01"), b.device("02:00:00:00:00:02"));
    let mut drivers = registry(vec![a, b]);
    drivers
        .register(SurpLifeDriver::new(SimulatedNetwork::new(), false))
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
    scheduler.close().expect("everything released");
}

#[test]
fn unknown_drivers_and_invalid_identities_fail_explicitly_and_once() {
    let network = SimulatedNetwork::new();
    let world = World::default();
    let mut drivers = registry(vec![MemoryDriver::new(&world)]);
    drivers
        .register(SurpLifeDriver::new(network.clone(), false))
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
        || handle.power_progress(&unknown, true, since) == Some(PowerProgress::NotSent),
        "the power request to fail at once",
    );
    assert_eq!(network.connections("sim-1"), 0, "never handed to SurpLife");
    assert_eq!(world.history("two words").attempts, 0);
    scheduler.close().expect("everything released");
}

#[test]
fn the_registry_is_ordered_and_refuses_ambiguous_or_malformed_identifiers() {
    let world = World::default();
    let mut drivers = registry(vec![
        MemoryDriver::named(&world, "b", "x"),
        MemoryDriver::named(&world, "a", "x"),
    ]);
    assert_eq!(
        drivers.register(MemoryDriver::named(&world, "a", "y")),
        Err(RegisterError::Duplicate(DriverId::new("a")))
    );
    for id in ["", "With Space", "Upper", "ünï"] {
        assert_eq!(
            drivers.register(MemoryDriver::named(&world, id, "y")),
            Err(RegisterError::InvalidId(DriverId::new(id)))
        );
    }
    let order: Vec<String> = drivers.drivers().map(|driver| driver.id.to_string()).collect();
    assert_eq!(order, ["b", "a"]);
}

#[test]
fn one_light_is_never_operated_by_two_drivers() {
    let world = World::default();
    world.set(
        LAMP,
        Light {
            close_delay: Duration::from_millis(150),
            ..Light::default()
        },
    );
    let a = MemoryDriver::named(&world, "a", "ble");
    let b = MemoryDriver::named(&world, "b", "ble");
    let (by_a, by_b) = (a.device(LAMP), b.device(&LAMP.to_lowercase()));
    let (scheduler, handle) = start(registry(vec![a, b]));
    show(&handle, &by_a, &ramp(4, 1));
    wait(|| status(&handle, &by_a).is_connected(), "the first driver");
    handle.publish(HashMap::from([
        (by_a, frame(&ramp(4, 1))),
        (by_b.clone(), frame(&ramp(4, 2))),
    ]));
    wait(
        || status(&handle, &by_b).state == LinkState::Failed(format!("Already controlled as a/ble:{LAMP}")),
        "the conflict",
    );
    // Replacing one driver by the other waits until the light was released.
    show(&handle, &by_b, &ramp(4, 2));
    wait(
        || world.history(LAMP).frames.last() == Some(&ramp(4, 2)),
        "the second driver",
    );
    assert_eq!(world.history(LAMP).most_holders, 1);
    scheduler.close().expect("everything released");
}

#[test]
fn an_unusable_record_does_not_block_the_driver_that_works() {
    let world = World::default();
    let memory = MemoryDriver::named(&world, "works", "ble");
    let working = memory.device(LAMP);
    // Sorts before the working driver, so it is started first.
    let unknown = DeviceId::for_driver(DriverId::new("absent"), Transport::Ble, LAMP);
    let (scheduler, handle) = start(registry(vec![memory]));
    handle.publish(HashMap::from([
        (unknown.clone(), frame(&ramp(4, 1))),
        (working.clone(), frame(&ramp(4, 2))),
    ]));
    wait(|| status(&handle, &working).is_connected(), "the working driver");
    assert!(matches!(status(&handle, &unknown).state, LinkState::Failed(_)));
    scheduler.close().expect("everything released");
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
        ("scheduler/device.rs", include_str!("../src/scheduler/device.rs")),
        (
            "scheduler/discovery.rs",
            include_str!("../src/scheduler/discovery.rs"),
        ),
        ("scheduler/lane.rs", include_str!("../src/scheduler/lane.rs")),
        ("scheduler/power.rs", include_str!("../src/scheduler/power.rs")),
        ("scheduler/state.rs", include_str!("../src/scheduler/state.rs")),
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
    scheduler.close().expect("everything released");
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
    scheduler.close().expect("everything released");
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
    scheduler.close().expect("everything released");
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
    assert_eq!((history.holders, history.releases), (0, 1));

    // A second attempt is pending when the scheduler stops.
    show(&handle, &device, &ramp(4, 1));
    wait(|| world.history("slow").attempts == 2, "the second attempt");
    let started = Instant::now();
    scheduler.close().expect("everything released");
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
    let started = Instant::now();
    for _ in 0..30 {
        handle.publish(frames.clone());
        pause(20);
    }
    assert_eq!(world.history("static").frames.len(), 1);
    let refreshed = world.history("fading").frames.len();
    let took = started.elapsed();
    assert!(
        (5..=2 + periods(took, 60)).contains(&refreshed),
        "every 60 ms for {took:?}, got {refreshed} frames"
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
    scheduler.close().expect("everything released");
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
    let started = Instant::now();
    for seed in 0..100 {
        show(&handle, &device, &ramp(4, seed));
        pause(10);
    }
    let shown = world.history("lamp").frames.len();
    let took = started.elapsed();
    assert!(
        (8..=4 + periods(took, 100)).contains(&shown),
        "10 Hz for {took:?}, got {shown}"
    );
    scheduler.close().expect("everything released");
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
    scheduler.close().expect("everything released");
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
            power_control: PowerControl::None,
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
    scheduler.close().expect("everything released");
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
    scheduler.close().expect("everything released");
}

// ----- discovery -----------------------------------------------------------------------

#[test]
fn discovery_combines_drivers_without_overlapping_searches() {
    let world = World::default();
    world.set(LAMP, Light::default());
    let lowercase = LAMP.to_lowercase();
    let one = MemoryDriver::named(&world, "one", "ble").discovering(Ok(&[LAMP, "02:00:00:00:00:0B"]));
    let two = MemoryDriver::named(&world, "two", "ble").discovering(Ok(&[&lowercase, "not an address"]));
    let broken = MemoryDriver::named(&world, "broken", "udp").discovering(Err("no network"));
    let manual = MemoryDriver::named(&world, "manual", "serial");
    let expected = [
        one.device(LAMP),
        one.device("02:00:00:00:00:0B"),
        two.device(&lowercase),
    ];
    let (scheduler, handle) = start(registry(vec![one, two, broken, manual]));
    assert_eq!(handle.scan_results().message, "Search for nearby lights");
    handle.search(Vec::new());
    wait(|| handle.scan_results().message.contains("found"), "the results");
    let results = handle.scan_results();
    assert_eq!(
        results.message,
        "3 compatible candidates found · Memory: no network"
    );
    let devices: Vec<DeviceId> = results.devices.iter().map(|found| found.device.clone()).collect();
    assert_eq!(
        devices, expected,
        "both claims of one light are offered, in driver order, but no unusable identity"
    );
    assert!(handle.same_hardware(&expected[0], &expected[2]));
    assert!(!handle.same_hardware(&expected[0], &expected[1]));
    assert_eq!(results.devices[0].points, Some(4));
    assert_eq!(results.devices[1].points, None, "unknown stays unknown");
    let searches = world.searches();
    assert_eq!(searches.len(), 3);
    assert!(searches.windows(2).all(|pair| pair[0].1 <= pair[1].0));
    scheduler.close().expect("everything released");
}

#[test]
fn surplife_discovery_messages_are_unchanged() {
    let (scheduler, handle) = start(builtin_drivers(&DriverOptions::default()));
    assert_eq!(
        handle.scan_results().message,
        "Bluetooth is disabled; emulated devices remain available"
    );
    handle.search(Vec::new());
    wait(
        || handle.scan_results().message == "Bluetooth is disabled",
        "the reason",
    );
    assert!(handle.scan_results().devices.is_empty());
    scheduler.close().expect("everything released");
}

// ----- exclusive use of the hardware ---------------------------------------------------

/// Two drivers for one light that an outside service keeps connected, and a bystander.
struct Contest {
    world: World,
    scheduler: Scheduler,
    handle: SchedulerHandle,
    by_a: DeviceId,
    by_b: DeviceId,
    bystander: DeviceId,
}

fn contest(light: &Light) -> Contest {
    let world = World::default();
    world.set(
        LAMP,
        Light {
            outlives_drop: true,
            ..*light
        },
    );
    let a = MemoryDriver::named(&world, "a", "ble");
    let b = MemoryDriver::named(&world, "b", "ble");
    let (by_a, by_b) = (a.device(LAMP), b.device(&LAMP.to_lowercase()));
    let bystander = a.device("02:00:00:00:00:0B");
    let (scheduler, handle) = start_with(registry(vec![a, b]), QUICK);
    Contest {
        world,
        scheduler,
        handle,
        by_a,
        by_b,
        bystander,
    }
}

impl Contest {
    fn publish(&self, light: &DeviceId, seed: u8) {
        self.handle.publish(HashMap::from([
            (light.clone(), frame(&ramp(4, seed))),
            (self.bystander.clone(), frame(&ramp(4, seed))),
        ]));
    }

    /// The light is refused to the second driver while the bystander keeps working.
    fn expect_reserved(&self, attempts: u32, reason: &str) {
        wait(
            || status(&self.handle, &self.by_a).state == LinkState::DisconnectError(reason.into()),
            "the failed release to be shown",
        );
        let shown = self.world.history(&self.bystander.value).frames.len();
        for seed in 100..130 {
            self.publish(&self.by_b, seed);
            pause(40);
        }
        let history = self.world.history(LAMP);
        assert_eq!(history.attempts, attempts, "nobody else connects");
        assert!(history.releases >= 2, "the driver is asked again");
        assert!(self.world.history(&self.bystander.value).frames.len() > shown + 10);
    }

    fn expect_handover(self) {
        self.world.change(LAMP, |light| {
            (light.release, light.close) = (Ending::Clean, Ending::Clean);
        });
        wait(
            || self.world.history(LAMP).frames.last() == Some(&ramp(4, 129)),
            "the second driver",
        );
        assert_eq!(self.world.history(LAMP).most_holders, 1, "never two at once");
        assert_eq!(status(&self.handle, &self.by_a).state, LinkState::Disconnected);
        self.scheduler.close().expect("everything released");
        assert_eq!(self.world.history(LAMP).holders, 0);
    }
}

#[test]
fn a_failed_close_keeps_the_light_reserved_until_the_release_is_confirmed() {
    let contest = contest(&Light {
        close: Ending::Fails,
        release: Ending::Fails,
        ..Light::default()
    });
    contest.publish(&contest.by_a, 1);
    wait(
        || !contest.world.history(LAMP).frames.is_empty(),
        "the first driver",
    );
    contest.publish(&contest.by_b, 2);
    contest.expect_reserved(1, "the light does not answer");
    contest.expect_handover();
}

#[test]
fn a_hanging_close_keeps_the_light_reserved_until_the_release_is_confirmed() {
    let contest = contest(&Light {
        close: Ending::Hangs,
        release: Ending::Hangs,
        ..Light::default()
    });
    contest.publish(&contest.by_a, 1);
    wait(
        || !contest.world.history(LAMP).frames.is_empty(),
        "the first driver",
    );
    contest.publish(&contest.by_b, 2);
    contest.expect_reserved(1, "the driver did not confirm the release in time");
    contest.expect_handover();
}

#[test]
fn a_cancelled_handshake_that_cannot_be_undone_keeps_the_light_reserved() {
    let contest = contest(&Light {
        connect_delay: Duration::from_mins(1),
        release: Ending::Fails,
        ..Light::default()
    });
    contest.publish(&contest.by_a, 1);
    wait(
        || status(&contest.handle, &contest.by_a).state == LinkState::Connecting,
        "the handshake",
    );
    contest.publish(&contest.by_b, 2);
    contest.expect_reserved(1, "the light does not answer");
    contest
        .world
        .change(LAMP, |light| light.connect_delay = Duration::ZERO);
    contest.expect_handover();
}

#[test]
fn a_failed_handshake_is_released_before_the_next_attempt() {
    let (world, scheduler, handle, device) = single_with(
        "lamp",
        Light {
            reach: Reach::Refusing,
            outlives_drop: true,
            release: Ending::Fails,
            ..Light::default()
        },
        QUICK,
    );
    show(&handle, &device, &ramp(4, 1));
    wait(
        || world.history("lamp").releases >= 2,
        "repeated release attempts",
    );
    assert_eq!(world.history("lamp").attempts, 1);
    world.change("lamp", |light| light.release = Ending::Clean);
    wait(|| world.history("lamp").attempts >= 2, "the next attempt");
    assert_eq!(world.history("lamp").most_holders, 1);
    world.change("lamp", |light| light.reach = Reach::Online);
    wait(|| !world.history("lamp").frames.is_empty(), "the light");
    scheduler.close().expect("everything released");
}

#[test]
fn reconnecting_waits_until_the_lost_connection_is_released() {
    let (world, scheduler, handle, device) = single_with(
        "lamp",
        Light {
            outlives_drop: true,
            close: Ending::Fails,
            release: Ending::Fails,
            ..Light::default()
        },
        QUICK,
    );
    show(&handle, &device, &ramp(4, 1));
    wait(|| world.history("lamp").frames.len() == 1, "the first frame");
    world.drop_connection("lamp");
    wait(
        || world.history("lamp").releases >= 2,
        "repeated release attempts",
    );
    assert_eq!(world.history("lamp").attempts, 1, "no second connection yet");
    show(&handle, &device, &ramp(4, 2));
    world.change("lamp", |light| {
        (light.release, light.close) = (Ending::Clean, Ending::Clean);
    });
    wait(
        || world.history("lamp").frames.last() == Some(&ramp(4, 2)),
        "the newest frame",
    );
    assert_eq!(world.history("lamp").most_holders, 1);
    scheduler.close().expect("everything released");
}

#[test]
fn a_panicking_driver_does_not_free_the_light_early() {
    let (world, scheduler, handle, device) = single_with(
        "lamp",
        Light {
            outlives_drop: true,
            panics: true,
            release: Ending::Fails,
            ..Light::default()
        },
        QUICK,
    );
    show(&handle, &device, &ramp(4, 1));
    wait(
        || world.history("lamp").releases >= 2,
        "repeated release attempts",
    );
    assert_eq!(
        (world.history("lamp").attempts, world.history("lamp").holders),
        (1, 1)
    );
    world.change("lamp", |light| {
        (light.panics, light.release) = (false, Ending::Clean);
    });
    wait(|| !world.history("lamp").frames.is_empty(), "the light");
    assert_eq!(world.history("lamp").most_holders, 1);
    scheduler.close().expect("everything released");
}

#[test]
fn spellings_of_one_address_name_one_light_even_within_one_driver() {
    let world = World::default();
    let memory = MemoryDriver::named(&world, "a", "ble");
    let (upper, lower) = (memory.device(LAMP), memory.device(&LAMP.to_lowercase()));
    assert_ne!(upper, lower, "the stored identities stay as they are");
    let (scheduler, handle) = start(registry(vec![memory]));
    handle.publish(HashMap::from([
        (upper.clone(), frame(&ramp(4, 1))),
        (lower.clone(), frame(&ramp(4, 2))),
    ]));
    wait(
        || status(&handle, &lower).state == LinkState::Failed(format!("Already controlled as a/ble:{LAMP}")),
        "the second spelling to be refused",
    );
    wait(|| status(&handle, &upper).is_connected(), "the first spelling");
    // Without lighting nothing is refused any more.
    handle.publish(HashMap::new());
    for device in [&upper, &lower] {
        wait(
            || status(&handle, device).state == LinkState::Disconnected,
            "the end of the conflict",
        );
    }
    // Once the first entry is gone, the other one works.
    show(&handle, &lower, &ramp(4, 2));
    wait(|| status(&handle, &lower).is_connected(), "the second spelling");
    assert_eq!(world.history(LAMP).most_holders, 1);
    scheduler.close().expect("everything released");
}

#[test]
fn endpoints_are_canonical_only_where_the_transport_says_so() {
    assert_eq!(
        Endpoint::bluetooth(LAMP),
        Endpoint::bluetooth(&LAMP.to_lowercase())
    );
    for invalid in [
        "",
        "02:00:00:00:00",
        "02:00:00:00:00:0G",
        "02-00-00-00-00-0A",
        "02:00:00:00:00:+A",
    ] {
        assert_eq!(Endpoint::bluetooth(invalid), None, "{invalid:?}");
    }
    assert_ne!(Endpoint::new("usb", "Serial-a"), Endpoint::new("usb", "Serial-A"));
    assert_ne!(Endpoint::new("udp", "panel"), Endpoint::new("tcp", "panel"));
    let (a, b) = (DriverId::new("a"), DriverId::new("b"));
    assert_ne!(Endpoint::private(&a, "sim-1"), Endpoint::private(&b, "sim-1"));

    // Creating the production driver and asking for endpoints performs no Bluetooth access.
    let surplife = SurpLifeDriver::new(SimulatedNetwork::new(), true);
    let endpoint = |address: &str| surplife.endpoint(&DeviceId::new(Transport::Ble, address));
    assert_eq!(endpoint(LAMP), endpoint(&LAMP.to_lowercase()));
    assert_eq!(endpoint(LAMP).ok(), Endpoint::bluetooth(LAMP));
    assert!(endpoint("lamp").is_err());
}

// ----- shutdown ------------------------------------------------------------------------

#[test]
fn shutdown_is_bounded_and_names_what_could_not_be_released() {
    for (ending, problem) in [
        (Ending::Fails, "the light does not answer"),
        (Ending::Hangs, "the driver did not confirm the release in time"),
    ] {
        let (world, scheduler, handle, device) = single_with(
            "lamp",
            Light {
                outlives_drop: true,
                close: ending,
                release: ending,
                ..Light::default()
            },
            QUICK,
        );
        show(&handle, &device, &ramp(4, 1));
        wait(|| !world.history("lamp").frames.is_empty(), "the light");
        let started = Instant::now();
        let error = scheduler.close().expect_err("the light is still held");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(error.devices, [(device, problem.to_owned())]);
        assert!(error.drivers.is_empty(), "{error}");
        assert!(world.history("lamp").releases >= 1);
    }
}

#[test]
fn a_blocking_call_cannot_hold_up_the_shutdown() {
    for (ending, problem) in [
        (
            Ending::Blocks(Duration::from_secs(4)),
            "a blocking call is still running",
        ),
        (
            Ending::BlocksThread(Duration::from_secs(4)),
            "its thread is still busy",
        ),
    ] {
        let (world, scheduler, handle, device) = single_with(
            "lamp",
            Light {
                close: ending,
                ..Light::default()
            },
            QUICK,
        );
        show(&handle, &device, &ramp(4, 1));
        wait(|| !world.history("lamp").frames.is_empty(), "the light");
        let started = Instant::now();
        let error = scheduler.close().expect_err("the call is still running");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(error.drivers, [(device.driver.clone(), problem)]);
    }
}

// ----- capabilities --------------------------------------------------------------------

#[test]
fn layouts_follow_the_confirmed_point_count_up_and_down() {
    use screenglow_core::engine::backend::Backends;
    use screenglow_core::engine::{Command, Engine};
    use screenglow_core::model::{BaseSource, Settings, Shape};

    let world = World::default();
    world.set(
        "panel",
        Light {
            points: None,
            ..Light::default()
        },
    );
    let memory = MemoryDriver::new(&world);
    let device = memory.device("panel");
    let (scheduler, handle) = start(registry(vec![memory]));
    let mut settings = Settings::default();
    settings.set_base_source(BaseSource::Static);
    let mut light = screenglow_core::model::Light::new("panel", "Panel", 1.0, 1.0);
    light.device = Some(device.clone());
    light.shape = Shape::VerticalLightBar;
    light.zone_count = 6;
    settings.room.lights.push(light);
    let backends = Backends {
        display: None,
        audio: None,
        devices: Box::new(handle.clone()),
        resources: None,
    };
    // The engine only ever reads the settings, so no report can change the stored layout.
    let mut engine = Engine::new(Arc::new(settings), backends, Vec::new(), 0.0);
    let mut capacity = None;
    // The search guessed a count that the hardware later corrects.
    engine.handle(Command::ProvisionalCapacity(device.clone(), 9), 0.0);
    engine.handle(Command::SetRunning(true), 0.0);
    let clock = Instant::now();
    let mut run_until = |condition: &dyn Fn() -> bool, what: &str| {
        wait(
            || {
                engine.tick(clock.elapsed().as_secs_f64());
                if let Some(view) = engine.take_view() {
                    capacity = view.capacities.get(&device).copied();
                }
                condition()
            },
            what,
        );
        capacity
    };
    let shows = |points: usize| {
        let world = &world;
        move || world.history("panel").frames.last().map(Vec::len) == Some(points)
    };
    let guess = run_until(
        &|| matches!(status(&handle, &device).state, LinkState::Rejected(_)),
        "an explicit refusal while the count is unknown",
    );
    assert_eq!(guess, Some(9), "an unknown count leaves the guess alone");
    assert_eq!(status(&handle, &device).zones, None);

    world.change("panel", |light| light.points = Some(4));
    assert_eq!(run_until(&shows(4), "four points, fewer than guessed"), Some(4));
    world.change("panel", |light| light.points = Some(12));
    assert_eq!(run_until(&shows(12), "twelve points"), Some(12));
    // The same identity answers with fewer points after a reconnect.
    world.change("panel", |light| light.points = Some(3));
    world.drop_connection("panel");
    assert_eq!(run_until(&shows(3), "three points after reconnecting"), Some(3));
    assert_eq!(world.history("panel").attempts, 2);
    engine.handle(Command::SetRunning(false), clock.elapsed().as_secs_f64());
    scheduler.close().expect("everything released");
}

#[test]
fn devices_beyond_the_layout_limit_are_refused_without_a_frame() {
    for (points, reason) in [
        (257, "This device has 257 points; one light can have 256"),
        (0, "This device reports no controllable points"),
    ] {
        let (world, scheduler, handle, device) = single(
            "panel",
            Light {
                points: Some(points),
                ..Light::default()
            },
        );
        show(&handle, &device, &ramp(points.min(256), 1));
        wait(
            || status(&handle, &device).state == LinkState::Failed(reason.into()),
            "the refusal",
        );
        let history = world.history("panel");
        assert_eq!((history.offers, history.attempts, history.holders), (0, 1, 0));
        scheduler.close().expect("everything released");
    }
}

// ----- lifetime of power requests ------------------------------------------------------

#[test]
fn an_expired_power_request_is_never_carried_out_later() {
    for on in [false, true] {
        let (world, scheduler, handle, device) = single_with(
            "lamp",
            Light {
                reach: Reach::Offline,
                powered: !on,
                ..Light::default()
            },
            QUICK,
        );
        let since = Instant::now();
        handle.set_power(&device, on);
        wait(
            || handle.power_progress(&device, on, since) == Some(PowerProgress::NotSent),
            "the request to expire",
        );
        // Lighting starts, and later the light comes back.
        show(&handle, &device, &ramp(4, 1));
        world.change("lamp", |light| light.reach = Reach::Online);
        wait(|| status(&handle, &device).is_connected(), "the connection");
        pause(150);
        world.drop_connection("lamp");
        wait(|| world.history("lamp").attempts >= 3, "a reconnection");
        wait(|| status(&handle, &device).is_connected(), "the connection");
        pause(150);
        let history = world.history("lamp");
        assert!(history.power_commands.is_empty(), "requested {on}");
        // The wish itself lasts: a light switched off stays without frames.
        assert_eq!(history.frames.is_empty(), !on, "requested {on}");
        if !on {
            handle.set_power(&device, true);
            wait(
                || !world.history("lamp").frames.is_empty(),
                "frames after power on",
            );
            assert_eq!(world.history("lamp").power_commands, [true]);
        }
        scheduler.close().expect("everything released");
    }
}

#[test]
fn a_power_request_survives_a_short_outage_but_runs_once() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            reach: Reach::Refusing,
            ..Light::default()
        },
    );
    let since = Instant::now();
    handle.set_power(&device, false);
    wait(|| world.history("lamp").attempts >= 1, "a failed attempt");
    world.change("lamp", |light| light.reach = Reach::Online);
    wait(
        || handle.power_progress(&device, false, since) == Some(PowerProgress::Confirmed),
        "the request within its time",
    );
    assert_eq!(world.history("lamp").power_commands, [false]);
    scheduler.close().expect("everything released");
}

#[test]
fn reconnecting_repeats_no_power_command_except_to_keep_a_light_off() {
    let (world, scheduler, handle, device) = single("lamp", Light::default());
    let reconnect = |attempts: u32| {
        world.drop_connection("lamp");
        wait(|| world.history("lamp").attempts == attempts, "a reconnection");
        wait(|| status(&handle, &device).is_connected(), "the connection");
        pause(80);
    };
    show(&handle, &device, &ramp(4, 1));
    wait(|| status(&handle, &device).is_connected(), "the connection");
    handle.set_power(&device, true);
    wait(|| world.history("lamp").power_commands == [true], "power on");
    reconnect(2);
    assert_eq!(world.history("lamp").power_commands, [true], "on is not repeated");
    handle.set_power(&device, false);
    wait(|| status(&handle, &device).power == Some(false), "power off");
    reconnect(3);
    assert_eq!(
        world.history("lamp").power_commands,
        [true, false],
        "it is still off"
    );
    // After a mains failure the light comes back switched on by itself.
    world.change("lamp", |light| light.powered = true);
    reconnect(4);
    assert_eq!(world.history("lamp").power_commands, [true, false, false]);
    assert_eq!(world.light("lamp").map(|light| light.powered), Some(false));
    scheduler.close().expect("everything released");
}

#[test]
fn a_remembered_power_off_never_sends_a_command() {
    let (world, scheduler, handle, device) = single("lamp", Light::default());
    handle.latch_power(&device, false);
    show(&handle, &device, &ramp(4, 1));
    wait(|| status(&handle, &device).is_connected(), "the connection");
    world.drop_connection("lamp");
    wait(|| world.history("lamp").attempts == 2, "a reconnection");
    wait(|| status(&handle, &device).is_connected(), "the connection");
    pause(80);
    let history = world.history("lamp");
    assert!(history.power_commands.is_empty() && history.frames.is_empty());
    scheduler.close().expect("everything released");
}

// ----- retries -------------------------------------------------------------------------

#[test]
fn endless_deferral_backs_off_and_recovers_with_the_newest_frame() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            busy: true,
            ..Light::default()
        },
    );
    let started = Instant::now();
    for seed in 0..60 {
        show(&handle, &device, &ramp(4, seed));
        pause(16);
    }
    let offers = world.history("lamp").offers;
    let took = started.elapsed();
    // The pauses double up to 250 ms, which they reach within eight offers.
    assert!(
        (5..=10 + periods(took, 250)).contains(&usize::try_from(offers).expect("a short test")),
        "{offers} offers in {took:?}"
    );
    assert!(world.history("lamp").frames.is_empty());
    world.change("lamp", |light| light.busy = false);
    wait(
        || !world.history("lamp").frames.is_empty(),
        "the light to be ready",
    );
    assert_eq!(world.history("lamp").frames[0], ramp(4, 59));
    scheduler.close().expect("everything released");
}

#[test]
fn a_rejected_frame_is_offered_again_only_for_a_reason() {
    let (world, scheduler, handle, device) = single("lamp", Light::default());
    let rejected = LinkState::Rejected("this light has 4 points".into());
    for _ in 0..30 {
        show(&handle, &device, &ramp(6, 1));
        pause(20);
    }
    assert_eq!(world.history("lamp").offers, 1, "the same frame, the same answer");
    assert_eq!(status(&handle, &device).state, rejected);
    // Other frames are new questions, at no more than the frame rate.
    let started = Instant::now();
    let mut seed = 0;
    while started.elapsed() < Duration::from_millis(500) {
        seed += 1;
        let mut colors = ramp(6, 2);
        colors[0] = [seed, 0, 0];
        let frames = OutputFrame {
            rate: 20,
            ..frame(&colors)
        };
        handle.publish(HashMap::from([(device.clone(), frames)]));
        pause(5);
    }
    let offers = world.history("lamp").offers;
    assert!(
        (5..=14).contains(&offers),
        "20 Hz for half a second, got {offers}"
    );
    // So is the last frame once the hardware changed.
    world.change("lamp", |light| light.points = Some(6));
    wait(|| status(&handle, &device).is_connected(), "the accepted frame");
    assert_eq!(world.history("lamp").frames.len(), 1);
    assert_eq!(world.history("lamp").attempts, 1);
    scheduler.close().expect("everything released");
}

#[test]
fn only_the_last_refusal_is_remembered() {
    let (world, scheduler, handle, device) = single("lamp", Light::default());
    for (offers, seed) in [(1, 1), (2, 2), (3, 1)] {
        for _ in 0..5 {
            show(&handle, &device, &ramp(6, seed));
            pause(20);
        }
        wait(
            || world.history("lamp").offers == offers,
            "the newest frame to be offered",
        );
    }
    pause(100);
    assert_eq!(world.history("lamp").offers, 3, "A, B and A again, once each");
    assert!(world.history("lamp").frames.is_empty());
    scheduler.close().expect("everything released");
}

#[test]
fn a_missing_function_during_connecting_is_final() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            reach: Reach::Lacking,
            ..Light::default()
        },
    );
    show(&handle, &device, &ramp(4, 1));
    wait(
        || status(&handle, &device).state == LinkState::Failed("no color control".into()),
        "the failure",
    );
    pause(900);
    assert_eq!(world.history("lamp").attempts, 1);
    scheduler.close().expect("everything released");
}

// ----- unknown outcomes of power commands -----------------------------------------------

/// Requests "off" from a light that is on and not used for lighting.
fn switch_off(light: Light) -> (World, Scheduler, SchedulerHandle, DeviceId, Instant) {
    let limits = SchedulerLimits {
        power_request: Duration::from_millis(1500),
        ..QUICK
    };
    let (world, scheduler, handle, device) = single_with("lamp", light, limits);
    let since = Instant::now();
    handle.set_power(&device, false);
    (world, scheduler, handle, device, since)
}

fn outcome(handle: &SchedulerHandle, device: &DeviceId, on: bool, since: Instant) -> PowerProgress {
    let progress = || handle.power_progress(device, on, since).expect("a request");
    wait(|| progress() != PowerProgress::Pending, "an outcome");
    progress()
}

#[test]
fn a_lost_answer_is_settled_by_the_reported_state_without_repeating_the_command() {
    for power_control in [PowerControl::Absolute, PowerControl::NotRepeatable] {
        let (world, scheduler, handle, device, since) = switch_off(Light {
            power_control,
            power_answer: PowerAnswer::LostAfterExecution,
            ..Light::default()
        });
        assert_eq!(
            outcome(&handle, &device, false, since),
            PowerProgress::Confirmed,
            "{power_control:?}"
        );
        let history = world.history("lamp");
        assert_eq!(history.power_commands, [false], "executed once");
        assert_eq!(history.attempts, 2, "and read back on a new connection");
        assert_eq!(world.light("lamp").map(|light| light.powered), Some(false));
        scheduler.close().expect("everything released");
    }
}

#[test]
fn a_lost_answer_without_a_readable_state_is_repeated_only_if_that_is_harmless() {
    for (power_control, commands) in [
        (PowerControl::Absolute, &[false, false][..]),
        (PowerControl::NotRepeatable, &[false]),
    ] {
        let (world, scheduler, handle, device, since) = switch_off(Light {
            power_control,
            reports_power: false,
            power_answer: PowerAnswer::LostAfterExecution,
            ..Light::default()
        });
        wait(|| world.history("lamp").power_commands.len() == 1, "the command");
        world.change("lamp", |light| light.power_answer = PowerAnswer::Arrives);
        assert_eq!(
            outcome(&handle, &device, false, since),
            PowerProgress::Unconfirmed,
            "never reported as confirmed: {power_control:?}"
        );
        assert_eq!(
            world.history("lamp").power_commands,
            commands,
            "{power_control:?}"
        );
        scheduler.close().expect("everything released");
    }
}

#[test]
fn a_command_lost_on_the_way_is_sent_again_within_its_time() {
    let (world, scheduler, handle, device, since) = switch_off(Light {
        power_answer: PowerAnswer::LostBeforeExecution,
        ..Light::default()
    });
    wait(|| world.history("lamp").attempts >= 1, "the first attempt");
    pause(100);
    assert!(world.history("lamp").power_commands.is_empty());
    world.change("lamp", |light| light.power_answer = PowerAnswer::Arrives);
    assert_eq!(outcome(&handle, &device, false, since), PowerProgress::Confirmed);
    assert_eq!(world.history("lamp").power_commands, [false]);
    scheduler.close().expect("everything released");

    // If it never gets through, the outcome is unknown, and nothing is sent later.
    let (world, scheduler, handle, device, since) = switch_off(Light {
        power_answer: PowerAnswer::LostBeforeExecution,
        ..Light::default()
    });
    assert_eq!(
        outcome(&handle, &device, false, since),
        PowerProgress::Unconfirmed
    );
    world.change("lamp", |light| light.power_answer = PowerAnswer::Arrives);
    show(&handle, &device, &ramp(4, 1));
    wait(|| status(&handle, &device).is_connected(), "the light");
    pause(100);
    let history = world.history("lamp");
    assert!(history.power_commands.is_empty() && history.frames.is_empty());
    scheduler.close().expect("everything released");
}

#[test]
fn a_command_that_started_in_time_may_finish_after_the_deadline() {
    // Nothing but the request needs the connection, and the request expires meanwhile.
    let limits = SchedulerLimits {
        power_request: Duration::from_millis(250),
        power_command: Duration::from_secs(2),
        ..QUICK
    };
    let light = Light {
        connect_delay: Duration::from_millis(150),
        power_answer: PowerAnswer::Late(Duration::from_millis(400)),
        ..Light::default()
    };
    let (world, scheduler, handle, device) = single_with("lamp", light, limits);
    let since = Instant::now();
    handle.set_power(&device, false);
    pause(350);
    assert_eq!(
        handle.power_progress(&device, false, since),
        Some(PowerProgress::Pending),
        "still being carried out"
    );
    assert_eq!(outcome(&handle, &device, false, since), PowerProgress::Confirmed);
    assert_eq!(world.history("lamp").power_commands, [false]);
    wait(|| world.history("lamp").holders == 0, "the release afterwards");
    scheduler.close().expect("everything released");
}

#[test]
fn a_command_without_an_end_is_given_up() {
    let (world, scheduler, handle, device, since) = switch_off(Light {
        power_control: PowerControl::NotRepeatable,
        reports_power: false,
        power_answer: PowerAnswer::Late(Duration::from_mins(1)),
        ..Light::default()
    });
    assert_eq!(
        outcome(&handle, &device, false, since),
        PowerProgress::Unconfirmed
    );
    assert_eq!(world.history("lamp").power_commands, [false]);
    scheduler.close().expect("everything released");
}

#[test]
fn a_command_without_an_end_does_not_stop_the_frames() {
    let (world, scheduler, handle, device) = single_with("lamp", Light::default(), QUICK);
    show(&handle, &device, &ramp(4, 1));
    wait(|| !world.history("lamp").frames.is_empty(), "the first frame");
    world.change("lamp", |light| {
        light.power_answer = PowerAnswer::Late(Duration::from_mins(1));
    });
    handle.set_power(&device, true);
    wait(|| world.history("lamp").power_commands.len() == 1, "the command");
    world.change("lamp", |light| light.power_answer = PowerAnswer::Arrives);
    // The connection is closed after the limit, and the next one shows the newest frame.
    show(&handle, &device, &ramp(4, 2));
    wait(
        || world.history("lamp").frames.last() == Some(&ramp(4, 2)),
        "the newest frame",
    );
    assert_eq!(world.history("lamp").attempts, 2);
    scheduler.close().expect("everything released");
}

#[test]
fn a_newer_request_follows_the_one_being_carried_out() {
    let (world, scheduler, handle, device, since) = switch_off(Light {
        power_answer: PowerAnswer::Late(Duration::from_millis(200)),
        ..Light::default()
    });
    wait(
        || world.history("lamp").power_commands.len() == 1,
        "the first command",
    );
    handle.set_power(&device, true);
    assert_eq!(
        handle.power_progress(&device, false, since),
        None,
        "the older request no longer counts"
    );
    assert_eq!(outcome(&handle, &device, true, since), PowerProgress::Confirmed);
    assert_eq!(world.history("lamp").power_commands, [false, true]);
    assert_eq!(world.light("lamp").map(|light| light.powered), Some(true));
    scheduler.close().expect("everything released");
}

#[test]
fn a_light_whose_command_cannot_be_repeated_is_never_switched_by_itself() {
    let (world, scheduler, handle, device) = single(
        "lamp",
        Light {
            power_control: PowerControl::NotRepeatable,
            ..Light::default()
        },
    );
    show(&handle, &device, &ramp(4, 1));
    handle.set_power(&device, false);
    wait(|| status(&handle, &device).power == Some(false), "power off");
    world.change("lamp", |light| light.powered = true);
    world.drop_connection("lamp");
    wait(|| world.history("lamp").attempts == 2, "a reconnection");
    wait(
        || status(&handle, &device).power == Some(true),
        "the reported state",
    );
    pause(100);
    assert_eq!(world.history("lamp").power_commands, [false]);
    scheduler.close().expect("everything released");
}

// ----- pauses between attempts ---------------------------------------------------------

#[test]
fn pauses_grow_until_a_session_lasts() {
    let limits = SchedulerLimits {
        stable_session: Duration::from_millis(200),
        ..SchedulerLimits::default()
    };
    let light = Light {
        initializes: false,
        ..Light::default()
    };
    let (world, scheduler, handle, device) = single_with("lamp", light, limits);
    show(&handle, &device, &ramp(4, 1));
    let pauses = || -> Vec<u128> {
        let attempted = world.history("lamp").attempted;
        let pairs = attempted.windows(2);
        pairs.map(|pair| (pair[1] - pair[0]).as_millis()).collect()
    };
    // Connecting works every time; only the initialization fails.
    wait(|| world.history("lamp").attempts == 3, "three attempts");
    assert!((590..1000).contains(&pauses()[0]), "{:?}", pauses());
    assert!((1190..1700).contains(&pauses()[1]), "{:?}", pauses());
    // The next attempt succeeds, but breaks at once: still not a stable session.
    world.change("lamp", |light| light.initializes = true);
    wait(|| status(&handle, &device).is_connected(), "a session");
    world.drop_connection("lamp");
    let third = world.history("lamp").attempts;
    wait(|| world.history("lamp").attempts == third + 1, "the next attempt");
    assert!(
        pauses().last().is_some_and(|pause| *pause >= 2300),
        "{:?}",
        pauses()
    );
    // After a session that lasted, the pauses start over.
    wait(|| status(&handle, &device).is_connected(), "a session");
    pause(300);
    world.drop_connection("lamp");
    let dropped = Instant::now();
    wait(|| world.history("lamp").attempts == third + 2, "the next attempt");
    assert!(
        dropped.elapsed() < Duration::from_secs(1),
        "{:?}",
        dropped.elapsed()
    );
    scheduler.close().expect("everything released");
}
