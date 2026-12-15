//! Latest-state scheduler tests with emulated devices (no Bluetooth traffic).
//!
//! `test_slow_device_coalesces_frames_and_does_not_block_others` ports the reference's
//! `tests/test_driver_mailbox.py`; the others pin down wire bytes, rate caps, power handling
//! and reconnection.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use screenglow_core::engine::backend::{DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::model::{DeviceId, Transport};
use screenglow_core::protocol::{POWER_OFF, POWER_ON, STATE_QUERY, color_payload, to_hex};
use screenglow_devices::surplife::{SimulatedDevice, SimulatedNetwork};
use screenglow_devices::{DriverOptions, Scheduler, SchedulerHandle, builtin_drivers};

/// Between two frames of a 60 FPS producer.
const PRODUCER_PAUSE: Duration = Duration::from_millis(1000 / 60);

fn device(name: &str) -> DeviceId {
    DeviceId::new(Transport::Simulated, name)
}

fn frame(colors: &[[u8; 3]], rate: u32) -> OutputFrame {
    OutputFrame {
        colors: Arc::from(colors),
        rate,
    }
}

fn single(value: u8) -> OutputFrame {
    frame(&[[value, 0, 0]], 40)
}

fn start(network: &SimulatedNetwork) -> (Scheduler, SchedulerHandle) {
    let driver = Scheduler::start(builtin_drivers(&DriverOptions {
        simulated: network.clone(),
        bluetooth: false,
    }))
    .expect("driver starts");
    let handle = driver.handle();
    (driver, handle)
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

/// Payloads of color commands (kind 0x0B) written to `address`, excluding power commands.
fn color_writes(network: &SimulatedNetwork, address: &str) -> Vec<Vec<u8>> {
    network
        .writes(address)
        .into_iter()
        .filter(|frame| frame[7] == 0x0B && frame[8..] != POWER_ON && frame[8..] != POWER_OFF)
        .map(|frame| frame[8..].to_vec())
        .collect()
}

#[test]
fn test_slow_device_coalesces_frames_and_does_not_block_others() {
    let network = SimulatedNetwork::new();
    network.configure(
        "slow",
        SimulatedDevice {
            write_delay: Duration::from_millis(200),
            close_delay: Duration::from_millis(350),
            ..SimulatedDevice::default()
        },
    );
    let (driver, handle) = start(&network);
    let both = |value| HashMap::from([(device("slow"), single(value)), (device("fast"), single(value))]);
    handle.publish(both(20));
    wait(|| !color_writes(&network, "fast").is_empty(), "the fast device");
    for value in [45, 70, 95, 120, 200] {
        handle.publish(both(value));
        std::thread::sleep(Duration::from_millis(22));
    }
    let newest = color_payload([200.0, 0.0, 0.0]).to_vec();
    wait(
        || color_writes(&network, "fast").last() == Some(&newest),
        "the fast device to show the newest frame",
    );
    wait(
        || color_writes(&network, "slow").last() == Some(&newest),
        "the slow device to show the newest frame",
    );
    assert!(
        color_writes(&network, "slow").len() < 6,
        "the slow device skipped stale frames"
    );
    assert!(handle.statuses()[&device("slow")].coalesced > 0);
    handle.publish(HashMap::from([
        (device("fast"), single(205)),
        (device("new"), single(205)),
    ]));
    wait(
        || !color_writes(&network, "new").is_empty(),
        "a new device while the slow one closes",
    );
    assert_eq!(network.connections("slow"), 1, "the slow link is still closing");
    wait(|| network.connections("slow") == 0, "the slow link to close");
    driver.close().expect("everything released");
}

#[test]
fn eighteen_point_picture_is_one_87_byte_write() {
    let network = SimulatedNetwork::new();
    let (driver, handle) = start(&network);
    let mut colors = vec![[255, 0, 0]; 9];
    colors.extend(vec![[0, 0, 255]; 9]);
    handle.publish(HashMap::from([(device("luna"), frame(&colors, 20))]));
    wait(|| !color_writes(&network, "luna").is_empty(), "the picture");
    let writes = network.writes("luna");
    assert_eq!(
        writes[0][7..],
        [0x0A, 0x81, 0x8A, 0x8B, 0x96],
        "the link starts with a state query"
    );
    assert_eq!(writes[0][8..], STATE_QUERY);
    let picture = &writes[1];
    assert_eq!(picture.len(), 87);
    assert_eq!(
        to_hex(&picture[2..]),
        "8000004f500be1030114000012a1006464a1006464a1006464a1006464a1006464a1006464a1006464a1006464\
         a1006464a1786464a1786464a1786464a1786464a1786464a1786464a1786464a1786464a1786464"
            .replace(' ', "")
    );
    assert_eq!(picture[1], 2, "sequence numbers advance per write");
    driver.close().expect("everything released");
}

#[test]
fn rate_cap_coalesces_a_faster_producer_and_skips_identical_payloads() {
    let network = SimulatedNetwork::new();
    let (driver, handle) = start(&network);
    handle.publish(HashMap::from([(device("lamp"), single(1))]));
    wait(|| !color_writes(&network, "lamp").is_empty(), "the first frame");
    let started = Instant::now();
    let mut value = 1_u8;
    let mut produced = 0_u32;
    while started.elapsed() < Duration::from_secs(1) {
        value = value.wrapping_add(1).max(1);
        handle.publish(HashMap::from([(device("lamp"), frame(&[[value, 10, 10]], 20))]));
        std::thread::sleep(PRODUCER_PAUSE);
        produced += 1;
    }
    let written = color_writes(&network, "lamp").len();
    let writes = f64::from(u32::try_from(written).expect("a short test"));
    let took = started.elapsed().as_secs_f64();
    // Sleeping takes longer than asked on a busy or virtual computer, for the scheduler as well.
    let late = took / f64::from(produced) - PRODUCER_PAUSE.as_secs_f64();
    let reachable = f64::from(produced).min(took / (0.05 + late));
    assert!(
        writes >= 0.75 * reachable && writes <= 20.0 * took + 4.0,
        "a 20 Hz cap: {writes} writes of {produced} frames in {took:.2} s, sleeping {late:.3} s too long"
    );
    let coalesced = handle.statuses()[&device("lamp")].coalesced;
    assert!(
        coalesced + u64::try_from(written).expect("a short test") + 5 >= u64::from(produced),
        "replaced frames are counted: {coalesced} of {produced} with {writes} writes"
    );
    let before = color_writes(&network, "lamp").len();
    for _ in 0..10 {
        handle.publish(HashMap::from([(device("lamp"), frame(&[[value, 10, 10]], 20))]));
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        color_writes(&network, "lamp").len() <= before + 1,
        "identical frames are not resent"
    );
    driver.close().expect("everything released");
}

#[test]
fn power_requests_are_confirmed_and_gate_frames() {
    let network = SimulatedNetwork::new();
    let (driver, handle) = start(&network);
    let lamp = device("lamp");
    handle.publish(HashMap::from([(lamp.clone(), single(10))]));
    wait(|| !color_writes(&network, "lamp").is_empty(), "the first frame");
    handle.set_power(&lamp, false);
    wait(|| network.powered("lamp") == Some(false), "power off");
    wait(
        || handle.statuses()[&lamp].power == Some(false),
        "a confirmed power-off status",
    );
    let before = color_writes(&network, "lamp").len();
    handle.publish(HashMap::from([(lamp.clone(), single(99))]));
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        color_writes(&network, "lamp").len(),
        before,
        "no frames while powered off"
    );
    handle.set_power(&lamp, true);
    wait(|| network.powered("lamp") == Some(true), "power on");
    let newest = color_payload([99.0, 0.0, 0.0]).to_vec();
    wait(
        || color_writes(&network, "lamp").last() == Some(&newest),
        "the latest frame after power on",
    );
    driver.close().expect("everything released");
}

#[test]
fn picture_wakes_a_confirmed_off_lamp() {
    let network = SimulatedNetwork::new();
    network.configure(
        "lamp",
        SimulatedDevice {
            powered: false,
            ..SimulatedDevice::default()
        },
    );
    let (driver, handle) = start(&network);
    handle.publish(HashMap::from([(
        device("lamp"),
        frame(&[[200, 0, 0], [0, 0, 200]], 20),
    )]));
    wait(|| !color_writes(&network, "lamp").is_empty(), "the picture");
    assert_eq!(
        network.powered("lamp"),
        Some(true),
        "a multi-point picture powers the lamp on first"
    );
    driver.close().expect("everything released");
}

#[test]
fn a_restored_power_off_latch_keeps_the_lamp_off_until_an_explicit_request() {
    let network = SimulatedNetwork::new();
    network.configure(
        "lamp",
        SimulatedDevice {
            powered: false,
            ..SimulatedDevice::default()
        },
    );
    let (driver, handle) = start(&network);
    let lamp = device("lamp");
    handle.latch_power(&lamp, false);
    handle.publish(HashMap::from([(
        lamp.clone(),
        frame(&[[200, 0, 0], [0, 0, 200]], 20),
    )]));
    wait(
        || handle.statuses().get(&lamp).is_some_and(LinkStatus::is_connected),
        "the link",
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        network.powered("lamp"),
        Some(false),
        "the latch never powers the lamp on"
    );
    assert!(
        color_writes(&network, "lamp").is_empty(),
        "no frames while latched off"
    );
    assert!(
        !network
            .writes("lamp")
            .iter()
            .any(|write| write[8..] == POWER_ON || write[8..] == POWER_OFF),
        "restoring the latch sends no power command"
    );
    // A latch never replaces an explicit request of this session.
    handle.set_power(&lamp, true);
    handle.latch_power(&lamp, false);
    wait(|| network.powered("lamp") == Some(true), "explicit power on");
    wait(
        || !color_writes(&network, "lamp").is_empty(),
        "frames after power on",
    );
    driver.close().expect("everything released");
}

#[test]
fn reconnects_with_a_fresh_session_and_the_latest_frame() {
    let network = SimulatedNetwork::new();
    let (driver, handle) = start(&network);
    let lamp = device("lamp");
    handle.publish(HashMap::from([(lamp.clone(), single(10))]));
    wait(
        || {
            handle
                .statuses()
                .get(&lamp)
                .is_some_and(|s| s.state == LinkState::Connected)
        },
        "connection",
    );
    let before = network.writes("lamp").len();
    network.drop_connections("lamp");
    handle.publish(HashMap::from([(lamp, single(77))]));
    wait(
        || network.writes("lamp").len() > before + 1,
        "writes after reconnection",
    );
    let after = &network.writes("lamp")[before..];
    assert_eq!(
        after[0][8..],
        STATE_QUERY,
        "a new session starts with a state query"
    );
    assert_eq!(after[0][1], 1, "a new session restarts the sequence");
    assert_eq!(
        after[1][8..],
        color_payload([77.0, 0.0, 0.0]),
        "only the latest frame is sent"
    );
    driver.close().expect("everything released");
}

#[test]
fn unaddressable_device_rejects_multi_point_frames() {
    let network = SimulatedNetwork::new();
    network.configure(
        "single",
        SimulatedDevice {
            points: 1,
            ..SimulatedDevice::default()
        },
    );
    network.configure(
        "away",
        SimulatedDevice {
            available: false,
            ..SimulatedDevice::default()
        },
    );
    let (driver, handle) = start(&network);
    handle.publish(HashMap::from([
        (device("single"), frame(&[[1, 2, 3], [4, 5, 6]], 20)),
        (device("away"), single(5)),
    ]));
    wait(
        || {
            handle.statuses().get(&device("single")).is_some_and(|s| {
                s.state == LinkState::Rejected("Device did not report addressable zones".into())
            })
        },
        "rejection",
    );
    assert_eq!(handle.statuses()[&device("away")].state, LinkState::Waiting);
    assert!(color_writes(&network, "single").is_empty());
    driver.close().expect("everything released");
}

#[test]
fn removing_every_frame_releases_links() {
    let network = SimulatedNetwork::new();
    let (driver, handle) = start(&network);
    handle.publish(HashMap::from([
        (device("a"), single(1)),
        (device("b"), single(2)),
    ]));
    wait(
        || network.connections("a") == 1 && network.connections("b") == 1,
        "connections",
    );
    handle.publish(HashMap::new());
    wait(
        || network.connections("a") == 0 && network.connections("b") == 0,
        "release",
    );
    wait(
        || {
            handle
                .statuses()
                .values()
                .all(|status| status.state == LinkState::Disconnected)
        },
        "disconnected statuses",
    );
    driver.close().expect("everything released");
}

#[test]
fn explicit_power_without_lighting_frames_is_independent_and_releases_links() {
    use screenglow_devices::PowerProgress;

    let network = SimulatedNetwork::new();
    network.configure(
        "slow",
        SimulatedDevice {
            write_delay: Duration::from_millis(180),
            ..SimulatedDevice::default()
        },
    );
    network.configure(
        "away",
        SimulatedDevice {
            available: false,
            ..SimulatedDevice::default()
        },
    );
    let (driver, handle) = start(&network);
    let at = Instant::now();
    for lamp in ["slow", "away", "fast"] {
        handle.set_power(&device(lamp), false);
    }
    wait(
        || handle.power_progress(&device("fast"), false, at) == Some(PowerProgress::Confirmed),
        "fast off confirmation",
    );
    assert_eq!(
        handle.power_progress(&device("away"), false, at),
        Some(PowerProgress::Pending)
    );
    wait(
        || handle.power_progress(&device("slow"), false, at) == Some(PowerProgress::Confirmed),
        "slow off confirmation",
    );
    wait(
        || handle.statuses()[&device("fast")].state == LinkState::Disconnected,
        "power-only link to close",
    );
    let at = Instant::now();
    let fast = device("fast");
    handle.set_power(&fast, true);
    handle.set_power(&fast, false);
    handle.set_power(&fast, true);
    wait(
        || handle.power_progress(&fast, true, at) == Some(PowerProgress::Confirmed),
        "latest power request",
    );
    assert_eq!(network.powered("fast"), Some(true));
    assert!(
        color_writes(&network, "fast").is_empty(),
        "a power request does not need frames"
    );
    driver.close().expect("everything released");
}
