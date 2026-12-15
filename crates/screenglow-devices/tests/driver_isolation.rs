//! A faulty driver harms itself only.
//!
//! Every shutdown test runs a healthy and a faulty driver side by side. It checks what the
//! simulated hardware says after `close` returned (who still holds which light), not only the
//! returned result, and how long the healthy light took to be released.

mod helpers;
mod memory_driver;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use helpers::{QUICK, frame, pause, ramp, registry, start_with, status, wait};
use memory_driver::{Ending, Light, MemoryDriver, Search, World};
use screenglow_core::engine::backend::{DeviceOutput, LinkState};
use screenglow_core::model::{DeviceId, DriverId};
use screenglow_devices::{IncompleteShutdown, Scheduler, SchedulerHandle, SchedulerLimits};

/// Longer than any limit, so only isolation can explain a quick result.
const LONG: Duration = Duration::from_secs(3);
/// The longest time `close` may take with [`QUICK`], with some room for a busy computer.
const QUICK_CLOSE: Duration = Duration::from_millis(400 + 2 * 200 + 400);
/// "At once", for work that waits for nothing.
const AT_ONCE: Duration = Duration::from_millis(250);

/// A light that stays connected until its driver disconnects it, like one held by a service.
fn held(mut light: Light) -> Light {
    light.outlives_drop = true;
    light
}

struct Fleet {
    world: World,
    scheduler: Scheduler,
    handle: SchedulerHandle,
    good: DeviceId,
    bad: DeviceId,
}

/// What a shutdown did.
struct Stopped {
    world: World,
    result: Result<(), IncompleteShutdown>,
    took: Duration,
    /// When the healthy light was released, counted from the call.
    good_after: Duration,
    bad: DeviceId,
}

impl Fleet {
    fn start(bad: Light, limits: SchedulerLimits) -> Self {
        Self::start_with(bad, limits, |driver| driver)
    }

    /// Both lights are connected and have shown a frame.
    fn start_with(
        bad_light: Light,
        limits: SchedulerLimits,
        faulty: impl FnOnce(MemoryDriver) -> MemoryDriver,
    ) -> Self {
        let world = World::default();
        world.set("good", held(Light::default()));
        world.set("bad", held(bad_light));
        let faulty = faulty(MemoryDriver::named(&world, "faulty", "one"));
        let healthy = MemoryDriver::named(&world, "healthy", "two");
        let (good, bad) = (healthy.device("good"), faulty.device("bad"));
        // The faulty driver comes first, so nothing is healthy only because of its position.
        let (scheduler, handle) = start_with(registry(vec![faulty, healthy]), limits);
        let fleet = Self {
            world,
            scheduler,
            handle,
            good,
            bad,
        };
        fleet.publish(1);
        for name in ["good", "bad"] {
            wait(|| !fleet.world.history(name).frames.is_empty(), name);
        }
        fleet
    }

    fn publish(&self, seed: u8) {
        self.handle.publish(HashMap::from([
            (self.good.clone(), frame(&ramp(4, seed))),
            (self.bad.clone(), frame(&ramp(4, seed))),
        ]));
    }

    fn stop(self) -> Stopped {
        let started = Instant::now();
        let result = self.scheduler.close();
        let took = started.elapsed();
        // Whatever the drivers still do, the healthy light was released before `close` returned.
        let good = self.world.history("good");
        assert_eq!(
            (good.holders, good.controllers),
            (0, 0),
            "the healthy light is free"
        );
        Stopped {
            good_after: good.released.expect("released") - started,
            world: self.world,
            result,
            took,
            bad: self.bad,
        }
    }
}

impl Stopped {
    /// The healthy light was released at once, the caller got an answer in time, and the faulty
    /// light is reported exactly as the hardware sees it.
    fn expect(&self, devices: &[&str], drivers: &[&str]) {
        assert!(
            self.good_after < AT_ONCE,
            "healthy light after {:?}",
            self.good_after
        );
        assert!(self.took < QUICK_CLOSE, "close took {:?}", self.took);
        let error = self.result.clone().err().unwrap_or_default();
        let expected: Vec<(DeviceId, String)> = devices
            .iter()
            .map(|problem| (self.bad.clone(), (*problem).to_owned()))
            .collect();
        assert_eq!(error.devices, expected, "{error}");
        let problems: Vec<&str> = error.drivers.iter().map(|(_, problem)| *problem).collect();
        assert_eq!(problems, drivers, "{error}");
        assert!(
            error
                .drivers
                .iter()
                .all(|(driver, _)| driver.as_str() == "faulty")
        );
        assert_eq!(self.result.is_ok(), devices.is_empty() && drivers.is_empty());
        let holders = self.world.history("bad").holders;
        assert_eq!(holders > 0, !devices.is_empty(), "{holders} holders, {error}");
    }
}

// ----- shutdown ------------------------------------------------------------------------

#[test]
fn healthy_drivers_stop_at_once() {
    let stopped = Fleet::start(Light::default(), SchedulerLimits::default()).stop();
    stopped.expect(&[], &[]);
    assert!(stopped.took < AT_ONCE, "{:?}", stopped.took);
}

#[test]
fn an_asynchronously_hanging_driver_delays_only_the_answer() {
    let light = Light {
        close: Ending::Hangs,
        release: Ending::Hangs,
        ..Light::default()
    };
    Fleet::start(light, QUICK)
        .stop()
        .expect(&["the driver did not confirm the release in time"], &[]);
}

#[test]
fn a_hanging_blocking_call_delays_only_the_answer() {
    let light = Light {
        close: Ending::Blocks(LONG),
        release: Ending::Fails,
        ..Light::default()
    };
    Fleet::start(light, QUICK).stop().expect(
        &["the light does not answer"],
        &["a blocking call is still running"],
    );
}

#[test]
fn a_driver_that_blocks_its_thread_delays_only_the_answer() {
    let light = Light {
        close: Ending::BlocksThread(LONG),
        ..Light::default()
    };
    Fleet::start(light, QUICK).stop().expect(
        &["its driver did not finish in time"],
        &["its thread is still busy"],
    );
}

#[test]
fn all_faulty_drivers_share_one_deadline() {
    let world = World::default();
    world.set("good", held(Light::default()));
    let blocking = Light {
        close: Ending::BlocksThread(LONG),
        ..Light::default()
    };
    let mut drivers = Vec::new();
    for id in ["first", "second", "third"] {
        world.set(id, held(blocking.clone()));
        drivers.push(MemoryDriver::named(&world, id, id));
    }
    drivers.push(MemoryDriver::named(&world, "healthy", "healthy"));
    let mut lights: Vec<DeviceId> = ["first", "second", "third", "good"]
        .into_iter()
        .zip(&drivers)
        .map(|(name, driver)| driver.device(name))
        .collect();
    let (scheduler, handle) = start_with(registry(drivers), QUICK);
    handle.publish(
        lights
            .iter()
            .map(|light| (light.clone(), frame(&ramp(4, 1))))
            .collect(),
    );
    wait(
        || lights.iter().all(|light| status(&handle, light).is_connected()),
        "all lights",
    );
    let started = Instant::now();
    let error = scheduler.close().expect_err("three drivers are blocked");
    assert!(started.elapsed() < QUICK_CLOSE, "{:?}", started.elapsed());
    assert!(world.history("good").released.expect("released") - started < AT_ONCE);
    lights.pop();
    let unreleased: Vec<DeviceId> = error.devices.iter().map(|(device, _)| device.clone()).collect();
    assert_eq!(unreleased, lights);
    assert_eq!(error.drivers.len(), 3);
}

#[test]
fn a_blocking_connection_destructor_delays_only_the_answer() {
    let light = Light {
        drop_delay: LONG,
        ..Light::default()
    };
    Fleet::start(light, QUICK).stop().expect(
        &["its driver did not finish in time"],
        &["its thread is still busy"],
    );
}

#[test]
fn a_blocking_driver_destructor_never_runs_on_the_calling_thread() {
    let stopped =
        Fleet::start_with(Light::default(), QUICK, |driver| driver.blocking_destructor(LONG)).stop();
    // The light itself is free; only the driver has not ended.
    stopped.expect(&[], &["its thread is still busy"]);

    // Registering such a driver is enough; it needs no light.
    let world = World::default();
    let driver = MemoryDriver::named(&world, "faulty", "one").blocking_destructor(LONG);
    let (scheduler, handle) = start_with(registry(vec![driver]), QUICK);
    let started = Instant::now();
    let error = scheduler
        .close()
        .expect_err("the driver is still being destroyed");
    drop(handle);
    assert!(started.elapsed() < QUICK_CLOSE, "{:?}", started.elapsed());
    assert_eq!(
        error.drivers,
        [(DriverId::new("faulty"), "its thread is still busy")]
    );
}

#[test]
fn destructors_run_on_the_thread_of_their_driver() {
    let stopped = Fleet::start(Light::default(), SchedulerLimits::default()).stop();
    stopped.expect(&[], &[]);
    let mut threads = stopped.world.destroyed_on();
    threads.sort();
    // One connection and one driver each.
    assert_eq!(
        threads,
        [
            "lights-faulty",
            "lights-faulty",
            "lights-healthy",
            "lights-healthy"
        ]
    );
}

#[test]
fn a_panic_while_closing_falls_back_to_release() {
    let light = Light {
        close: Ending::Panics,
        ..Light::default()
    };
    let stopped = Fleet::start(light, QUICK).stop();
    // The fallback really ran and really freed the light, so there is nothing to report.
    stopped.expect(&[], &[]);
    let bad = stopped.world.history("bad");
    assert_eq!((bad.releases, bad.holders, bad.left_behind), (1, 0, 0));
}

#[test]
fn a_failed_recovery_after_a_panic_is_reported() {
    for (release, problem) in [
        (Ending::Fails, "the light does not answer"),
        (Ending::Panics, "the driver panicked: simulated driver fault"),
        (Ending::Hangs, "the driver did not confirm the release in time"),
    ] {
        let light = Light {
            close: Ending::Panics,
            release,
            ..Light::default()
        };
        let stopped = Fleet::start(light, QUICK).stop();
        stopped.expect(&[problem], &[]);
        assert_eq!(stopped.world.history("bad").releases, 1, "{release:?}");
    }
}

#[test]
fn recovery_after_a_panic_obeys_the_shutdown_limit() {
    let limits = SchedulerLimits {
        release: LONG,
        ..QUICK
    };
    let light = Light {
        close: Ending::Panics,
        release: Ending::Hangs,
        ..Light::default()
    };
    Fleet::start(light, limits)
        .stop()
        .expect(&["the driver did not release it in time"], &[]);
}

#[test]
fn blocking_calls_that_never_return_do_not_pile_up_threads() {
    let world = World::default();
    let driver = MemoryDriver::new(&world);
    let lights: Vec<DeviceId> = (0..40)
        .map(|index| {
            let name = format!("light-{index}");
            let light = Light {
                close: Ending::Blocks(Duration::from_millis(400)),
                ..Light::default()
            };
            world.set(&name, light);
            driver.device(&name)
        })
        .collect();
    let (scheduler, handle) = start_with(registry(vec![driver]), QUICK);
    handle.publish(
        lights
            .iter()
            .map(|light| (light.clone(), frame(&ramp(4, 1))))
            .collect(),
    );
    wait(
        || lights.iter().all(|light| status(&handle, light).is_connected()),
        "all lights",
    );
    let _incomplete = scheduler.close();
    let most = world.most_blocking_calls();
    assert_eq!(most, 16, "40 calls share 16 threads");
}

// ----- normal operation ----------------------------------------------------------------

#[test]
fn a_blocked_driver_stops_neither_other_lights_nor_the_interface() {
    let fleet = Fleet::start(
        Light {
            close: Ending::BlocksThread(Duration::from_millis(1500)),
            ..Light::default()
        },
        SchedulerLimits::default(),
    );
    // The faulty light is removed, and closing it blocks the thread of its driver.
    let only_good = |seed| {
        let frames = HashMap::from([(fleet.good.clone(), frame(&ramp(4, seed)))]);
        fleet.handle.publish(frames);
    };
    only_good(2);
    pause(50);
    let before = fleet.world.history("good").frames.len();
    for seed in 10..50 {
        let started = Instant::now();
        only_good(seed);
        fleet.handle.set_power(&fleet.bad, seed % 2 == 0);
        let _read = (fleet.handle.statuses(), fleet.handle.scan_results());
        let _same = fleet.handle.same_hardware(&fleet.good, &fleet.bad);
        assert!(started.elapsed() < Duration::from_millis(50));
        pause(20);
    }
    let shown = fleet.world.history("good").frames.len() - before;
    assert!(shown >= 20, "the healthy light showed {shown} frames meanwhile");
    assert_eq!(fleet.world.history("bad").holders, 1, "still blocked");
    wait(|| fleet.world.history("bad").holders == 0, "the faulty light");
    fleet.scheduler.close().expect("both are free");
}

#[test]
fn a_blocking_endpoint_stops_neither_other_lights_nor_the_interface() {
    let world = World::default();
    let faulty = MemoryDriver::named(&world, "faulty", "one").blocking_endpoint(Duration::from_millis(800));
    let healthy = MemoryDriver::named(&world, "healthy", "two");
    let (good, bad) = (healthy.device("good"), faulty.device("bad"));
    let (scheduler, handle) = start_with(registry(vec![faulty, healthy]), SchedulerLimits::default());
    let started = Instant::now();
    handle.publish(HashMap::from([
        (good.clone(), frame(&ramp(4, 1))),
        (bad.clone(), frame(&ramp(4, 1))),
    ]));
    handle.search(vec![good.clone(), bad.clone()]);
    assert!(!handle.same_hardware(&good, &bad));
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "the caller never waits"
    );
    wait(|| !world.history("good").frames.is_empty(), "the healthy light");
    assert!(started.elapsed() < Duration::from_millis(500));
    wait(|| !world.history("bad").frames.is_empty(), "the faulty light");
    scheduler.close().expect("everything released");
}

#[test]
fn repeated_panics_are_retried_with_growing_pauses() {
    let world = World::default();
    world.set(
        "lamp",
        held(Light {
            panics: true,
            ..Light::default()
        }),
    );
    let driver = MemoryDriver::new(&world);
    let lamp = driver.device("lamp");
    let (scheduler, handle) = start_with(registry(vec![driver]), SchedulerLimits::default());
    handle.publish(HashMap::from([(lamp, frame(&ramp(4, 1)))]));
    wait(|| world.history("lamp").attempts == 3, "three attempts");
    let history = world.history("lamp");
    let pauses: Vec<u128> = history
        .attempted
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).as_millis())
        .collect();
    assert!(pauses[0] >= 590 && pauses[1] >= 1190, "{pauses:?}");
    assert_eq!(history.most_holders, 1);
    assert!(history.releases >= 2, "released after every panic");
    scheduler.close().expect("everything released");
}

#[test]
fn a_release_that_panics_is_repeated_with_growing_pauses() {
    let world = World::default();
    let light = Light {
        close: Ending::Panics,
        release: Ending::Panics,
        ..Light::default()
    };
    world.set("lamp", held(light));
    let driver = MemoryDriver::new(&world);
    let lamp = driver.device("lamp");
    let (scheduler, handle) = start_with(registry(vec![driver]), SchedulerLimits::default());
    handle.publish(HashMap::from([(lamp.clone(), frame(&ramp(4, 1)))]));
    wait(|| !world.history("lamp").frames.is_empty(), "the lamp");
    world.drop_connection("lamp");
    // At once after the panic, then after 1 s; the next one would follow 2 s later.
    pause(1500);
    let history = world.history("lamp");
    assert_eq!((history.releases, history.attempts, history.holders), (2, 1, 1));
    assert_eq!(
        status(&handle, &lamp).state,
        LinkState::DisconnectError("the driver panicked: simulated driver fault".to_owned())
    );
    world.change("lamp", |light| {
        (light.close, light.release) = (Ending::Clean, Ending::Clean);
    });
    wait(|| world.history("lamp").attempts == 2, "the next connection");
    scheduler.close().expect("everything released");
}

// ----- discovery -----------------------------------------------------------------------

/// A faulty driver that searches first, and a healthy one with one light.
fn searching(search: Search) -> (World, Scheduler, SchedulerHandle, DeviceId) {
    let world = World::default();
    let first = MemoryDriver::named(&world, "first", "one").searching(search);
    let second = MemoryDriver::named(&world, "second", "two").discovering(Ok(&["found"]));
    let found = second.device("found");
    let (scheduler, handle) = start_with(registry(vec![first, second]), QUICK);
    (world, scheduler, handle, found)
}

/// A refused search is over after a few milliseconds, which a sleeping test can miss.
fn wait_for_search(handle: &SchedulerHandle) {
    let started = Instant::now();
    while handle.scan_results().message != "Scanning…" {
        assert!(started.elapsed() < Duration::from_secs(5), "the search starts");
        std::thread::yield_now();
    }
}

/// Runs a search to its end and returns its message and how long it took.
fn search(handle: &SchedulerHandle) -> (String, Duration) {
    let started = Instant::now();
    handle.search(Vec::new());
    wait_for_search(handle);
    wait(|| handle.scan_results().message != "Scanning…", "the end");
    (handle.scan_results().message, started.elapsed())
}

#[test]
fn a_failing_search_does_not_keep_other_drivers_from_searching() {
    for (faulty, problem) in [
        (Search::Hangs, "the search did not finish in time"),
        (Search::Panics, "the driver failed while searching"),
    ] {
        let (_world, scheduler, handle, found) = searching(faulty);
        // Twice: the cancelled search has ended and blocks no later one.
        for _ in 0..2 {
            let (message, took) = search(&handle);
            assert_eq!(
                message,
                format!("1 compatible candidates found · Memory: {problem}")
            );
            assert!(took < Duration::from_secs(1), "{took:?}");
            let devices: Vec<DeviceId> = handle
                .scan_results()
                .devices
                .into_iter()
                .map(|candidate| candidate.device)
                .collect();
            assert_eq!(devices, std::slice::from_ref(&found));
        }
        scheduler.close().expect("everything released");
    }
}

#[test]
fn a_search_that_blocks_its_thread_is_not_started_twice() {
    let (_world, scheduler, handle, _) = searching(Search::BlocksThread(Duration::from_millis(1200)));
    let late = "1 compatible candidates found · Memory: the search did not finish in time";
    let busy = "1 compatible candidates found · Memory: the previous search has not stopped yet";
    assert_eq!(search(&handle).0, late);
    let (message, took) = search(&handle);
    assert_eq!(message, busy);
    assert!(took < AT_ONCE, "nothing to wait for: {took:?}");
    pause(1000);
    assert_eq!(search(&handle).0, late, "searching again once it has stopped");
    pause(1000);
    scheduler.close().expect("everything released");
}

#[test]
fn results_are_shown_while_a_later_driver_still_searches() {
    let world = World::default();
    let first = MemoryDriver::named(&world, "first", "one").discovering(Ok(&["found"]));
    let second = MemoryDriver::named(&world, "second", "two").searching(Search::Hangs);
    let light = first.device("light");
    let (scheduler, handle) = start_with(registry(vec![first, second]), QUICK);
    handle.publish(HashMap::from([(light.clone(), frame(&ramp(4, 1)))]));
    handle.search(Vec::new());
    wait(|| !handle.scan_results().devices.is_empty(), "a partial result");
    assert_eq!(handle.scan_results().message, "Scanning…");
    // Searching does not interrupt lights that are connected or being connected.
    wait(|| !world.history("light").frames.is_empty(), "the light");
    assert_eq!(status(&handle, &light).state, LinkState::Connected);
    wait(|| handle.scan_results().message != "Scanning…", "the end");
    assert_eq!(handle.scan_results().devices.len(), 1);
    scheduler.close().expect("everything released");
}

#[test]
fn a_candidate_keeps_its_identity_while_a_new_search_stalls() {
    let world = World::default();
    let (stored, advertised) = ("02:00:00:00:00:0A", "02:00:00:00:00:0a");
    let first = MemoryDriver::named(&world, "first", "one").searching(Search::HangsLater);
    let second = MemoryDriver::named(&world, "second", "ble").discovering(Ok(&[advertised]));
    let (known, candidate) = (second.device(stored), second.device(advertised));
    assert_ne!(known, candidate, "two spellings of one address");
    let (scheduler, handle) = start_with(registry(vec![first, second]), QUICK);
    let selectable = || -> Vec<DeviceId> {
        let found = handle.scan_results().devices.into_iter();
        found.map(|candidate| candidate.device).collect()
    };
    handle.search(vec![known.clone()]);
    wait(
        || selectable() == std::slice::from_ref(&candidate),
        "the candidate",
    );
    wait(|| handle.scan_results().message != "Scanning…", "the end");
    assert!(handle.same_hardware(&known, &candidate));

    // The first driver hangs now, so the second one is not asked for a while. Its old result
    // stays selectable, and must still be recognized as the light that is in the room.
    handle.search(vec![known.clone()]);
    wait_for_search(&handle);
    let mut checks = 0;
    while handle.scan_results().message == "Scanning…" {
        assert_eq!(selectable(), std::slice::from_ref(&candidate));
        assert!(
            handle.same_hardware(&known, &candidate),
            "still the same hardware while searching"
        );
        checks += 1;
        pause(10);
    }
    assert!(checks > 5, "the search stalled for a while: {checks}");
    assert!(handle.same_hardware(&known, &candidate));
    scheduler.close().expect("everything released");
}
