//! Automatic power, from the settings through the engine and the scheduler to a fake lamp.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use screenglow_core::color::Rgb8;
use screenglow_core::engine::Command;
use screenglow_core::model::{BaseSource, DeviceId, DriverId, Light, PowerSettings, Settings, Transport};
use screenglow_core::state::AppState;
use screenglow_devices::{
    BoxFuture, ConnectionHealth, DeviceCandidate, DeviceCapabilities, DeviceConnection, DeviceDriver,
    DeviceError, DriverInfo, DriverRegistry, Endpoint, FrameOutcome, HealthSignal, PowerControl,
};

use crate::harness::TestApp;
use crate::tray::{Tray, TrayAction};

/// What a lamp saw, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Connected,
    Power(bool),
    Frame,
    Closed,
}

/// One fake lamp and how it behaves.
#[derive(Debug, Clone)]
struct Lamp {
    reachable: bool,
    control: PowerControl,
    /// Whether the lamp reports the state it was switched to.
    answers: bool,
    on: bool,
    seen: Vec<Seen>,
}

impl Default for Lamp {
    fn default() -> Self {
        Self {
            reachable: true,
            control: PowerControl::Absolute,
            answers: true,
            on: false,
            seen: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Lamps(Arc<Mutex<BTreeMap<String, Lamp>>>);

impl Lamps {
    fn all(&self) -> MutexGuard<'_, BTreeMap<String, Lamp>> {
        self.0.lock().expect("lamps")
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Lamp)) {
        change(self.all().entry(name.to_owned()).or_default());
    }

    fn get(&self, name: &str) -> Lamp {
        self.all().get(name).cloned().unwrap_or_default()
    }

    fn powers(&self, name: &str) -> Vec<bool> {
        let powers = |seen: &Seen| match seen {
            Seen::Power(on) => Some(*on),
            _ => None,
        };
        self.get(name).seen.iter().filter_map(powers).collect()
    }
}

#[derive(Debug)]
struct Driver(Lamps);

#[derive(Debug)]
struct Connection {
    lamps: Lamps,
    name: String,
    reported: Option<bool>,
    health: ConnectionHealth,
    _signal: HealthSignal,
}

impl Connection {
    fn lamp<T>(&self, access: impl FnOnce(&mut Lamp) -> T) -> T {
        access(self.lamps.all().entry(self.name.clone()).or_default())
    }
}

impl DeviceDriver for Driver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: DriverId::new("fake"),
            name: "Fake lamps",
            hardware: "Lamps that exist only in tests",
            discovery_hint: None,
        }
    }

    fn endpoint(&self, device: &DeviceId) -> Result<Endpoint, DeviceError> {
        Ok(Endpoint::private(&DriverId::new("fake"), device.value.as_str()))
    }

    fn connect<'a>(
        &'a self,
        device: &'a DeviceId,
        _found: &'a (dyn Fn() + Send + Sync),
    ) -> BoxFuture<'a, Result<Box<dyn DeviceConnection>, DeviceError>> {
        Box::pin(async move {
            if !self.0.get(&device.value).reachable {
                return Err(DeviceError::Unavailable("not here".to_owned()));
            }
            self.0
                .change(&device.value, |lamp| lamp.seen.push(Seen::Connected));
            let (signal, health) = ConnectionHealth::channel();
            Ok(Box::new(Connection {
                lamps: self.0.clone(),
                name: device.value.clone(),
                reported: None,
                health,
                _signal: signal,
            }) as Box<dyn DeviceConnection>)
        })
    }

    fn release<'a>(&'a self, _device: &'a DeviceId) -> BoxFuture<'a, Result<(), DeviceError>> {
        Box::pin(async { Ok(()) })
    }

    fn discover(
        &self,
        _duration: Duration,
    ) -> Option<BoxFuture<'_, Result<Vec<DeviceCandidate>, DeviceError>>> {
        let found = DeviceCandidate {
            device: device("neighbor"),
            name: "Neighbor".to_owned(),
            points: Some(1),
            signal: None,
        };
        Some(Box::pin(async move { Ok(vec![found]) }))
    }
}

impl DeviceConnection for Connection {
    fn capabilities(&mut self) -> DeviceCapabilities {
        DeviceCapabilities {
            points: Some(3),
            power_control: self.lamp(|lamp| lamp.control),
            ..DeviceCapabilities::default()
        }
    }

    fn power(&self) -> Option<bool> {
        self.reported
    }

    fn health(&self) -> ConnectionHealth {
        self.health.clone()
    }

    fn initialize(&mut self) -> BoxFuture<'_, Result<(), DeviceError>> {
        Box::pin(async {
            self.reported = self.lamp(|lamp| lamp.answers.then_some(lamp.on));
            Ok(())
        })
    }

    fn send_frame<'a>(&'a mut self, _colors: &'a [Rgb8]) -> BoxFuture<'a, Result<FrameOutcome, DeviceError>> {
        Box::pin(async {
            self.lamp(|lamp| lamp.seen.push(Seen::Frame));
            Ok(FrameOutcome::Sent {
                transfer: Duration::ZERO,
            })
        })
    }

    fn set_power(&mut self, on: bool) -> BoxFuture<'_, Result<Option<bool>, DeviceError>> {
        Box::pin(async move {
            self.reported = self.lamp(|lamp| {
                lamp.seen.push(Seen::Power(on));
                lamp.on = on;
                lamp.answers.then_some(on)
            });
            Ok(self.reported)
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, Result<(), DeviceError>> {
        self.lamp(|lamp| lamp.seen.push(Seen::Closed));
        Box::pin(async { Ok(()) })
    }
}

fn device(name: &str) -> DeviceId {
    DeviceId::for_driver(DriverId::new("fake"), Transport::Ble, name)
}

/// A room lit in a fixed color, so that frames flow without a display.
fn room(names: &[&str], power: PowerSettings) -> Settings {
    let mut settings = Settings {
        power,
        base_source: BaseSource::Static,
        ..Settings::default()
    };
    for name in names {
        let mut light = Light::new(*name, *name, 1.0, 1.0);
        light.device = Some(device(name));
        settings.room.lights.push(light);
    }
    settings
}

const NOTHING: PowerSettings = PowerSettings {
    on_at_start: false,
    off_at_exit: false,
    follow_lighting: false,
};

fn start(lamps: &Lamps, settings: Settings, state: AppState, lighting: bool) -> TestApp {
    let mut drivers = DriverRegistry::new();
    drivers.register(Driver(lamps.clone())).expect("one driver");
    TestApp::launch(settings, state, drivers, |services| {
        services.start_lighting = lighting;
    })
}

fn switched_off(names: &[&str]) -> AppState {
    AppState {
        powered_off: names.iter().copied().map(device).collect(),
        ..AppState::default()
    }
}

/// Gives a request that must not exist the time to show itself.
fn settle(test: &mut TestApp) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(250) {
        std::thread::sleep(Duration::from_millis(5));
        test.frame(Vec::new());
    }
}

#[test]
fn without_consent_no_lamp_is_switched_by_itself() {
    let lamps = Lamps::default();
    lamps.change("a", |lamp| lamp.on = true);
    let mut test = start(&lamps, room(&["a"], NOTHING), AppState::default(), false);
    settle(&mut test);
    assert!(
        lamps.get("a").seen.is_empty(),
        "nothing connects while the lighting is stopped"
    );
    test.click("power");
    test.wait("frames", |_| lamps.get("a").seen.contains(&Seen::Frame));
    test.click("power");
    test.wait("release", |_| lamps.get("a").seen.last() == Some(&Seen::Closed));
    test.quit();
    assert!(lamps.powers("a").is_empty());
    assert!(lamps.get("a").on, "left as it was");
}

#[test]
fn lights_are_switched_on_at_start_also_after_a_remembered_off() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        on_at_start: true,
        ..NOTHING
    };
    let state = switched_off(&["b"]);
    let mut test = start(&lamps, room(&["a", "b"], power), state, false);
    test.wait("both lamps on", |_| lamps.get("a").on && lamps.get("b").on);
    assert!(
        test.app.state.powered_off.is_empty(),
        "the remembered off is over"
    );
    test.wait("confirmation", |app| !app.startup_power.is_waiting());
    assert!(!test.app.view.running, "the lighting itself stays stopped");
    // The lamps are released again: nothing needs them while the lighting is stopped.
    test.wait("release", |_| lamps.get("a").seen.last() == Some(&Seen::Closed));
    test.quit();
    assert_eq!(lamps.powers("a"), [true], "once, and not switched off at exit");
}

#[test]
fn a_remembered_off_is_kept_without_the_start_option() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        off_at_exit: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a", "b"], power), switched_off(&["b"]), true);
    test.wait("frames for the other lamp", |_| {
        lamps.get("a").seen.contains(&Seen::Frame)
    });
    settle(&mut test);
    assert!(!lamps.get("b").seen.contains(&Seen::Frame));
    assert!(lamps.powers("b").is_empty());
    assert_eq!(test.app.state.powered_off, switched_off(&["b"]).powered_off);
}

#[test]
fn a_light_that_appears_late_is_still_switched_on() {
    let lamps = Lamps::default();
    lamps.change("late", |lamp| lamp.reachable = false);
    let power = PowerSettings {
        on_at_start: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["late"], power), AppState::default(), true);
    settle(&mut test);
    assert!(test.app.startup_power.is_waiting_for(&device("late")));
    // Longer than a single request is kept by the scheduler.
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_millis(8300) {
        std::thread::sleep(Duration::from_millis(20));
        test.frame(Vec::new());
    }
    assert!(lamps.powers("late").is_empty());
    lamps.change("late", |lamp| lamp.reachable = true);
    test.wait("the late light", |_| lamps.get("late").on);
    test.wait("confirmation", |app| !app.startup_power.is_waiting());
    assert_eq!(lamps.powers("late"), [true]);
}

#[test]
fn a_light_switched_by_hand_wins_over_the_start() {
    let lamps = Lamps::default();
    lamps.change("a", |lamp| lamp.reachable = false);
    let power = PowerSettings {
        on_at_start: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a"], power), AppState::default(), true);
    settle(&mut test);
    test.app.send(Command::SetPower(device("a"), false));
    assert!(!test.app.startup_power.is_waiting());
    assert_eq!(test.app.state.powered_off, switched_off(&["a"]).powered_off);
    lamps.change("a", |lamp| lamp.reachable = true);
    test.wait("the light answers", |_| !lamps.powers("a").is_empty());
    settle(&mut test);
    assert_eq!(lamps.powers("a"), [false]);
    assert!(
        !lamps.get("a").seen.contains(&Seen::Frame),
        "dark until it is switched on"
    );
}

#[test]
fn power_follows_the_master_control() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        follow_lighting: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a", "b"], power), switched_off(&["b"]), false);
    settle(&mut test);
    assert!(
        lamps.powers("a").is_empty(),
        "starting the application is not the master control"
    );
    test.click("power");
    test.wait("lit", |_| {
        ["a", "b"]
            .iter()
            .all(|name| lamps.get(name).seen.contains(&Seen::Frame))
    });
    assert_eq!((lamps.powers("a"), lamps.powers("b")), (vec![true], vec![true]));
    test.click("power");
    test.wait("off", |_| !lamps.get("a").on && !lamps.get("b").on);
    test.wait("release", |_| lamps.get("a").seen.last() == Some(&Seen::Closed));
    assert_eq!(lamps.powers("a"), [true, false]);
    let connections = |name: &str| {
        let seen = lamps.get(name).seen;
        seen.iter().filter(|seen| **seen == Seen::Connected).count()
    };
    assert_eq!(connections("a"), 1, "off uses the connection of the lighting");
    assert!(
        test.app.state.powered_off.is_empty(),
        "off belongs to the lighting, not to the lamp"
    );
    // Again, and from the tray this time.
    let (tray, desktop, _host) = Tray::detached();
    test.app.tray = Some(tray);
    desktop.send(TrayAction::SetLighting(true)).expect("listening");
    test.wait("on again", |_| lamps.powers("a") == [true, false, true]);
    test.quit();
    assert_eq!(lamps.powers("a"), [true, false, true], "exit has its own option");
}

#[test]
fn a_repeated_start_does_not_switch_lights_again() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        follow_lighting: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a"], power), AppState::default(), true);
    test.wait("on with the lighting", |_| lamps.get("a").on);
    test.app.send(Command::SetPower(device("a"), false));
    test.wait("off by hand", |_| !lamps.get("a").on);
    // The lighting already runs, for example after a second click in the tray menu.
    test.app.send(Command::SetRunning(true));
    settle(&mut test);
    assert_eq!(lamps.powers("a"), [true, false]);
}

#[test]
fn quick_changes_end_in_the_last_state() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        follow_lighting: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a"], power), AppState::default(), false);
    for running in [true, false, true, false, true] {
        test.app.send(Command::SetRunning(running));
    }
    test.wait("lit", |app| {
        app.view.running && lamps.get("a").seen.contains(&Seen::Frame)
    });
    settle(&mut test);
    assert!(lamps.get("a").on);
}

#[test]
fn lights_are_switched_off_at_exit_before_their_connections_close() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        off_at_exit: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a"], power), AppState::default(), true);
    test.wait("frames", |_| lamps.get("a").seen.contains(&Seen::Frame));
    assert!(lamps.powers("a").is_empty());
    let took = test.quit();
    let seen = lamps.get("a").seen;
    assert_eq!(
        seen[seen.len() - 2..],
        [Seen::Power(false), Seen::Closed],
        "{seen:?}"
    );
    assert_eq!(seen.iter().filter(|seen| **seen == Seen::Connected).count(), 1);
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(
        test.app.state.powered_off.is_empty(),
        "the next start lights them again"
    );
}

#[test]
fn hiding_and_minimizing_are_not_an_exit() {
    let lamps = Lamps::default();
    let power = PowerSettings {
        off_at_exit: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a"], power), AppState::default(), true);
    let (tray, desktop, _host) = Tray::detached();
    test.app.tray = Some(tray);
    test.wait("frames", |_| lamps.get("a").seen.contains(&Seen::Frame));
    desktop.send(TrayAction::ToggleWindow).expect("listening");
    settle(&mut test);
    assert!(test.app.hidden);
    desktop.send(TrayAction::ToggleWindow).expect("listening");
    settle(&mut test);
    test.minimized = true;
    settle(&mut test);
    assert!(lamps.powers("a").is_empty());
    assert!(test.app.view.running);
}

#[test]
fn an_update_restart_leaves_the_lights_alone() {
    let lamps = Lamps::default();
    let all = PowerSettings {
        on_at_start: true,
        off_at_exit: true,
        follow_lighting: true,
    };
    let mut drivers = DriverRegistry::new();
    drivers.register(Driver(lamps.clone())).expect("one driver");
    let state = switched_off(&["a"]);
    let mut test = TestApp::launch(room(&["a"], all), state.clone(), drivers, |services| {
        services.start_lighting = true;
        services.update_confirm = Some("missing-transaction".into());
    });
    test.wait("lighting", |app| app.view.running);
    settle(&mut test);
    assert!(lamps.powers("a").is_empty());
    assert_eq!(test.app.state.powered_off, state.powered_off);
}

#[test]
fn unreachable_lights_delay_the_exit_only_for_a_limited_time() {
    let lamps = Lamps::default();
    lamps.change("gone", |lamp| lamp.reachable = false);
    let power = PowerSettings {
        off_at_exit: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a", "gone"], power), AppState::default(), true);
    test.wait("frames", |_| lamps.get("a").seen.contains(&Seen::Frame));
    let took = test.quit();
    assert!(
        took >= Duration::from_secs(7),
        "the light gets its chance: {took:?}"
    );
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(lamps.powers("a"), [false], "the other light is not affected");
    assert!(lamps.powers("gone").is_empty());
}

#[test]
fn unanswered_and_unsupported_requests_are_not_reported_as_done() {
    let lamps = Lamps::default();
    lamps.change("mute", |lamp| lamp.answers = false);
    lamps.change("simple", |lamp| lamp.control = PowerControl::None);
    let power = PowerSettings {
        follow_lighting: true,
        off_at_exit: true,
        ..NOTHING
    };
    let names = ["good", "mute", "simple"];
    let mut test = start(&lamps, room(&names, power), AppState::default(), false);
    test.click("power");
    test.wait("a message", |app| app.message.is_some());
    let (message, _) = test.app.message.clone().expect("a message");
    assert_eq!(message, "Switching the lights on: 1 of 3 confirmed");
    assert!(lamps.powers("simple").is_empty());
    test.wait("a light without power control is lit", |_| {
        lamps.get("simple").seen.contains(&Seen::Frame)
    });
    let took = test.quit();
    assert!(took < Duration::from_secs(2), "nobody to wait for: {took:?}");
    assert_eq!(lamps.powers("mute"), [true, false]);
}

#[test]
fn found_and_emulated_lights_are_never_switched() {
    let lamps = Lamps::default();
    let all = PowerSettings {
        on_at_start: true,
        off_at_exit: true,
        follow_lighting: true,
    };
    let mut settings = room(&["a"], all);
    let mut emulated = Light::new("e", "Emulated", 1.0, 1.0);
    emulated.device = Some(DeviceId::for_driver(
        DriverId::new("fake"),
        Transport::Simulated,
        "emulated",
    ));
    settings.room.lights.push(emulated);
    let mut test = start(&lamps, settings, AppState::default(), true);
    test.app.search_lights();
    let devices = test.app.devices.clone();
    test.wait("a found light", |_| !devices.scan_results().devices.is_empty());
    test.wait("on", |_| lamps.get("a").on);
    test.wait("frames", |_| lamps.get("emulated").seen.contains(&Seen::Frame));
    test.quit();
    assert_eq!(lamps.powers("a"), [true, false]);
    assert!(lamps.powers("emulated").is_empty());
    assert!(lamps.get("neighbor").seen.is_empty());
}

#[test]
fn a_light_removed_from_the_room_is_not_switched_later() {
    let lamps = Lamps::default();
    lamps.change("a", |lamp| lamp.reachable = false);
    let power = PowerSettings {
        on_at_start: true,
        ..NOTHING
    };
    let mut test = start(&lamps, room(&["a"], power), AppState::default(), false);
    test.idle(2);
    assert!(test.app.startup_power.is_waiting());
    test.app.settings.room.lights.clear();
    test.app.changed();
    test.idle(2);
    assert!(!test.app.startup_power.is_waiting());
}
