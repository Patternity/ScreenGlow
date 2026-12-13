//! End to end over real loopback TCP: `sglp-client` → embedded listener → engine → devices.
//!
//! Five single-point lights sit around the Listener Anchor (front, behind, left, right and
//! above). Games use the production SGLP client library; the engine runs with emulated
//! devices and real time, so these tests exercise the same path as the application.

use std::collections::HashMap;
use std::net::SocketAddrV4;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use screenglow_core::engine::backend::{Backends, DeviceOutput, LinkState, LinkStatus, OutputFrame};
use screenglow_core::engine::{Command, Engine, GameSessionState};
use screenglow_core::model::{
    BaseSource, DeviceId, GameApplication, Light, LightingSource, Listener, NativeFallback, Screen, Settings,
    Shape, Transport,
};
use screenglow_sglp::{Admission, GameServer, ServerState};
use sglp_client::{Client, ConnectionState, Options};
use sglp_core::{Capability, Dimensions, EventTrigger, FieldFormat, FieldRequest, Hello, Token};

const FALLBACK: [u8; 3] = [0x22, 0x22, 0x44];
const NAMES: [&str; 5] = ["front", "behind", "left", "right", "above"];

#[derive(Clone)]
struct Devices {
    ids: Vec<DeviceId>,
    frames: Arc<Mutex<HashMap<DeviceId, OutputFrame>>>,
}

impl DeviceOutput for Devices {
    fn publish(&self, frames: HashMap<DeviceId, OutputFrame>) {
        *self.frames.lock().expect("frames") = frames;
    }

    fn set_power(&self, _device: &DeviceId, _on: bool) {}

    fn statuses(&self) -> HashMap<DeviceId, LinkStatus> {
        self.ids
            .iter()
            .map(|id| (id.clone(), LinkStatus::new(LinkState::Connected)))
            .collect()
    }
}

fn settings() -> Settings {
    let mut settings = Settings::default();
    settings.set_base_source(BaseSource::Static);
    "#222244".clone_into(&mut settings.static_hex);
    settings.smoothing = 0.0;
    settings.lamp_confirmations = false;
    "SG".clone_into(&mut settings.active);
    settings.room.width = 6.0;
    settings.room.height = 6.0;
    let mut screen = Screen::new("SG", 3.0, 0.65, 1.4);
    screen.z = 1.3;
    settings.room.screens.push(screen);
    settings.room.listener = Some(Listener {
        x: 3.0,
        y: 3.0,
        z: 1.3,
        yaw: 0.0,
        face_display: true,
        display: "SG".to_owned(),
    });
    for (name, (x, y, z)) in NAMES.into_iter().zip([
        (3.0, 1.5, 1.3),
        (3.0, 4.5, 1.3),
        (1.5, 3.0, 1.3),
        (4.5, 3.0, 1.3),
        (3.0, 3.0, 2.8),
    ]) {
        let mut light = Light::new(name, name, x, y);
        light.z = z;
        light.shape = Shape::SinglePoint;
        light.zone_count = 1;
        light.device = Some(DeviceId::new(Transport::Simulated, name));
        settings.room.lights.push(light);
    }
    settings.game.enabled = true;
    settings.game.port = 0;
    settings
}

/// A canonical field: red forward, blue right, green behind, yellow left, white above.
fn canonical(dimensions: Dimensions) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(dimensions.payload_len());
    for row in 0..dimensions.height() {
        for column in 0..dimensions.width() {
            let [x, y, z] = dimensions.direction(column, row).expect("cell");
            let color: [u8; 3] = if z > 0.7 {
                [255, 255, 255]
            } else if z < -0.7 {
                [0, 0, 0]
            } else if y.abs() >= x.abs() {
                if y > 0.0 { [255, 0, 0] } else { [0, 255, 0] }
            } else if x > 0.0 {
                [0, 0, 255]
            } else {
                [255, 255, 0]
            };
            rgb.extend_from_slice(&color);
        }
    }
    rgb
}

struct Harness {
    engine: Engine,
    devices: Devices,
    poke: Arc<AtomicBool>,
    server: GameServer,
    endpoint: SocketAddrV4,
    token: Token,
    started: Instant,
    settings: Settings,
    _directory: TempDir,
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Harness {
    async fn new(name: &str, configure: impl FnOnce(&mut Settings)) -> Self {
        let directory = std::env::temp_dir().join(format!("screenglow-sglp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let mut settings = settings();
        configure(&mut settings);
        let poke = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&poke);
        let server = GameServer::start(
            directory.join("sglp-token"),
            Arc::new(move || flag.store(true, Ordering::SeqCst)),
            Arc::new(|| {}),
        )
        .expect("controller");
        server.configure(&settings.game);
        let endpoint = wait_listening(&server).await;
        let ids: Vec<DeviceId> = settings
            .room
            .lights
            .iter()
            .filter_map(|light| light.device.clone())
            .collect();
        let devices = Devices {
            ids,
            frames: Arc::default(),
        };
        let mut engine = Engine::new(
            Arc::new(settings.clone()),
            Backends {
                display: None,
                audio: None,
                devices: Box::new(devices.clone()),
                resources: None,
            },
            Vec::new(),
            0.0,
        );
        engine.set_game_link(Box::new(server.link()));
        engine.handle(Command::SetRunning(true), 0.0);
        let token = server.credential().expect("credential");
        Self {
            engine,
            devices,
            poke,
            server,
            endpoint,
            token,
            started: Instant::now(),
            settings,
            _directory: TempDir(directory),
        }
    }

    /// Drives the engine in real time while the client tasks run.
    async fn run(&mut self, seconds: f64) {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            if self.poke.swap(false, Ordering::SeqCst) {
                self.engine.game_changed();
            }
            self.engine.tick(self.started.elapsed().as_secs_f64());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn color(&self, name: &str) -> [u8; 3] {
        let frames = self.devices.frames.lock().expect("frames");
        frames
            .get(&DeviceId::new(Transport::Simulated, name))
            .and_then(|frame| frame.colors.first().copied())
            .unwrap_or([0, 0, 0])
    }

    fn apply(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        self.server.configure(&self.settings.game);
        self.engine.apply_settings(
            Arc::new(self.settings.clone()),
            self.started.elapsed().as_secs_f64(),
        );
    }

    fn client(&self, id: &str, field: Option<u16>, events: bool) -> Client {
        self.client_with(id, field, events, self.token.clone())
    }

    fn client_with(&self, id: &str, field: Option<u16>, events: bool, token: Token) -> Client {
        let mut capabilities = Vec::new();
        if field.is_some() {
            capabilities.push(Capability::DirectionalLighting);
        }
        if events {
            capabilities.push(Capability::Events);
        }
        Client::connect(Options {
            endpoint: self.endpoint,
            hello: Hello {
                protocol_version: sglp_core::VERSION,
                application_id: id.to_owned(),
                application_name: format!("Test {id}"),
                token,
                capabilities,
                field: field.map(|width| FieldRequest {
                    width,
                    height: width / 2,
                    format: FieldFormat::Rgb8Srgb,
                    target_fps: 30,
                }),
            },
            reconnect: false,
        })
        .expect("client")
    }
}

async fn wait_listening(server: &GameServer) -> SocketAddrV4 {
    for _ in 0..400 {
        if let ServerState::Listening(endpoint) = server.state() {
            return endpoint;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("listener did not start: {:?}", server.state());
}

async fn connected(client: &Client) -> bool {
    let mut state = client.state();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        state.wait_for(|state| {
            matches!(
                state,
                ConnectionState::Connected { .. } | ConnectionState::Disconnected
            )
        }),
    )
    .await;
    match result {
        Ok(Ok(current)) => matches!(*current, ConnectionState::Connected { .. }),
        _ => false,
    }
}

/// Publishes `rgb` at about 30 Hz while the engine runs for `seconds`.
async fn stream(harness: &mut Harness, clients: &[(&Client, &[u8])], seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        for (client, rgb) in clients {
            let _ = client.publish_field(rgb.to_vec());
        }
        harness.run(1.0 / 30.0).await;
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn near(actual: [u8; 3], expected: [u8; 3]) -> bool {
    actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3)
}

#[test]
fn canonical_directions_reach_the_matching_lights_and_fall_back_on_disconnect() {
    runtime().block_on(async {
        let mut harness = Harness::new("canonical", |_| {}).await;
        harness.run(0.2).await;
        assert!(
            near(harness.color("front"), FALLBACK),
            "configured base before a game"
        );
        let game = harness.client("org.example.canonical", Some(16), false);
        assert!(connected(&game).await);
        let field = canonical(Dimensions::new(16, 8).expect("16×8"));
        stream(&mut harness, &[(&game, &field)], 0.8).await;
        assert!(harness.engine.native_active());
        assert!(
            near(harness.color("front"), [255, 0, 0]),
            "front {:?}",
            harness.color("front")
        );
        assert!(
            near(harness.color("right"), [0, 0, 255]),
            "right {:?}",
            harness.color("right")
        );
        assert!(
            near(harness.color("behind"), [0, 255, 0]),
            "behind {:?}",
            harness.color("behind")
        );
        assert!(
            near(harness.color("left"), [255, 255, 0]),
            "left {:?}",
            harness.color("left")
        );
        assert!(
            near(harness.color("above"), [255, 255, 255]),
            "above {:?}",
            harness.color("above")
        );
        let bakes = harness.engine.bake_stats().bakes;
        stream(&mut harness, &[(&game, &field)], 1.0).await;
        assert_eq!(harness.engine.bake_stats().bakes, bakes, "frames never rebake");
        game.disconnect().await;
        harness.run(0.6).await;
        assert!(!harness.engine.native_active());
        assert!(
            near(harness.color("front"), FALLBACK),
            "fallback {:?}",
            harness.color("front")
        );
        harness.server.shutdown();
    });
}

#[test]
fn a_stale_field_falls_back_even_while_heartbeats_continue() {
    runtime().block_on(async {
        let mut harness = Harness::new("stale", |_| {}).await;
        let game = harness.client("org.example.stale", Some(16), false);
        assert!(connected(&game).await);
        let red = [255, 0, 0].repeat(128);
        stream(&mut harness, &[(&game, &red)], 0.6).await;
        assert!(near(harness.color("left"), [255, 0, 0]));
        // No new frames: the connection stays alive on heartbeats but the field goes stale.
        harness.run(1.3).await;
        assert!(!harness.engine.native_active());
        assert!(near(harness.color("left"), FALLBACK));
        assert_eq!(
            harness.engine.game_view().sessions.len(),
            1,
            "heartbeats keep the session"
        );
        // A fresh frame restores native lighting.
        stream(&mut harness, &[(&game, &red)], 0.6).await;
        assert!(harness.engine.native_active());
        game.disconnect().await;
    });
}

#[test]
fn a_healthy_owner_keeps_the_base_and_standby_is_promoted() {
    runtime().block_on(async {
        let mut harness = Harness::new("owners", |_| {}).await;
        let first = harness.client("org.example.first", Some(16), false);
        assert!(connected(&first).await);
        let red = [255, 0, 0].repeat(128);
        let green = [0, 255, 0].repeat(128);
        stream(&mut harness, &[(&first, &red)], 0.6).await;
        let second = harness.client("org.example.second", Some(32), false);
        assert!(connected(&second).await);
        let green32 = green.repeat(4);
        stream(&mut harness, &[(&first, &red), (&second, &green32)], 0.8).await;
        assert!(
            near(harness.color("front"), [255, 0, 0]),
            "the first game keeps ownership"
        );
        let view = harness.engine.game_view();
        let states: Vec<GameSessionState> = view.sessions.iter().map(|session| session.state).collect();
        assert_eq!(states, [GameSessionState::Active, GameSessionState::Standby]);
        first.disconnect().await;
        stream(&mut harness, &[(&second, &green32)], 0.8).await;
        assert!(near(harness.color("front"), [0, 255, 0]), "standby promoted");
        second.disconnect().await;
    });
}

#[test]
fn directional_and_omnidirectional_events_overlay_the_current_base() {
    runtime().block_on(async {
        let mut harness = Harness::new("events", |_| {}).await;
        let game = harness.client("org.example.events", Some(16), true);
        assert!(connected(&game).await);
        let dark = [0, 0, 0].repeat(128);
        stream(&mut harness, &[(&game, &dark)], 0.5).await;
        game.trigger_event(EventTrigger {
            id: "hit-1".to_owned(),
            name: "player.damage".to_owned(),
            color: "#FF00FF".to_owned(),
            intensity: 1.0,
            duration_ms: 3000,
            priority: None,
            direction: Some(sglp_core::RIGHT),
            spread_degrees: Some(90.0),
        })
        .expect("trigger");
        stream(&mut harness, &[(&game, &dark)], 0.5).await;
        assert!(
            near(harness.color("right"), [255, 0, 255]),
            "right {:?}",
            harness.color("right")
        );
        assert!(
            near(harness.color("left"), [0, 0, 0]),
            "left untouched {:?}",
            harness.color("left")
        );
        assert!(
            near(harness.color("above"), [0, 0, 0]),
            "above is outside the cone"
        );
        game.cancel_event("hit-1".to_owned()).expect("cancel");
        stream(&mut harness, &[(&game, &dark)], 0.5).await;
        assert!(
            near(harness.color("right"), [0, 0, 0]),
            "cancel returns to the current base"
        );
        game.trigger_event(EventTrigger {
            id: "flash-2".to_owned(),
            name: "world.flash".to_owned(),
            color: "#FFFFFF".to_owned(),
            intensity: 0.5,
            duration_ms: 3000,
            priority: Some(2),
            direction: None,
            spread_degrees: None,
        })
        .expect("trigger");
        stream(&mut harness, &[(&game, &dark)], 0.5).await;
        for name in NAMES {
            assert!(
                near(harness.color(name), [128, 128, 128]),
                "{name} {:?}",
                harness.color(name)
            );
        }
        // Disconnecting the session removes its events and the base falls back.
        game.disconnect().await;
        harness.run(0.6).await;
        assert_eq!(harness.engine.game_overlay().active, 0);
        assert!(near(harness.color("right"), FALLBACK));
    });
}

#[test]
fn events_only_sessions_never_take_the_base_and_user_limits_apply() {
    runtime().block_on(async {
        let mut harness = Harness::new("events-only", |settings| {
            settings.game.event_intensity = 0.5;
            settings.brightness = 0.5;
        })
        .await;
        let notifier = harness.client("org.example.notifier", None, true);
        assert!(connected(&notifier).await);
        harness.run(0.3).await;
        assert!(!harness.engine.native_active());
        let view = harness.engine.game_view();
        assert_eq!(view.sessions[0].state, GameSessionState::EventsOnly);
        notifier
            .trigger_event(EventTrigger {
                id: "n-1".to_owned(),
                name: "quest.update".to_owned(),
                color: "#FFFFFF".to_owned(),
                intensity: 1.0,
                duration_ms: 3000,
                priority: None,
                direction: None,
                spread_degrees: None,
            })
            .expect("trigger");
        harness.run(0.5).await;
        // Base #222244 at 50 % brightness, blended halfway (event limit) to white at 50 %.
        let expected = [
            u8::midpoint(0x11, 128),
            u8::midpoint(0x11, 128),
            u8::midpoint(0x22, 128),
        ];
        let front = harness.color("front");
        assert!(
            front.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4),
            "{front:?} vs {expected:?}"
        );
        // Manual Override always wins over game events.
        harness.apply(|settings| settings.manual_color = "#00FF00".to_owned());
        harness.run(0.2).await;
        assert_eq!(harness.color("front"), [0, 255, 0]);
        notifier.disconnect().await;
    });
}

#[test]
fn credentials_permissions_and_revocation_are_enforced() {
    runtime().block_on(async {
        let mut harness = Harness::new("security", |settings| {
            settings.game.applications.insert(
                "org.example.blocked".to_owned(),
                GameApplication {
                    name: "Blocked".to_owned(),
                    allowed: false,
                },
            );
        })
        .await;
        let wrong = Token::new("0".repeat(64)).expect("token");
        let impostor = harness.client_with("org.example.impostor", Some(16), false, wrong);
        assert!(!connected(&impostor).await, "a wrong credential is refused");
        let blocked = harness.client("org.example.blocked", Some(16), false);
        assert!(!connected(&blocked).await, "a blocked game is refused");
        assert!(
            harness
                .server
                .seen()
                .iter()
                .any(|seen| seen.id == "org.example.blocked" && seen.admission == Admission::Blocked)
        );
        harness.apply(|settings| settings.game.ask_new_games = true);
        harness.run(0.1).await;
        let unknown = harness.client("org.example.unknown", Some(16), false);
        assert!(!connected(&unknown).await, "unknown games wait for approval");
        harness.apply(|settings| {
            settings.game.applications.insert(
                "org.example.unknown".to_owned(),
                GameApplication {
                    name: "Unknown".to_owned(),
                    allowed: true,
                },
            );
        });
        harness.run(0.1).await;
        let approved = harness.client("org.example.unknown", Some(16), false);
        assert!(connected(&approved).await, "approved after the user allowed it");
        harness.run(0.3).await;
        let session = harness.engine.game_view().sessions[0].id.clone();
        harness.server.revoke_session(&session);
        harness.run(0.5).await;
        assert!(harness.engine.game_view().sessions.is_empty(), "revoked");
        let again = harness.client("org.example.unknown", Some(16), false);
        assert!(connected(&again).await);
        harness.server.rotate_credential();
        harness.run(0.5).await;
        assert!(
            harness.engine.game_view().sessions.is_empty(),
            "rotation closes sessions"
        );
        let stale_token = harness.client("org.example.unknown", Some(16), false);
        assert!(
            !connected(&stale_token).await,
            "the old credential no longer works"
        );
        harness.apply(|settings| settings.game.enabled = false);
        harness.run(0.3).await;
        assert_eq!(harness.server.state(), ServerState::Disabled);
        assert!(
            std::net::TcpStream::connect(harness.endpoint).is_err(),
            "the port is closed"
        );
    });
}

#[test]
fn native_mode_without_a_game_follows_the_fallback_policy() {
    runtime().block_on(async {
        let mut harness = Harness::new("native-mode", |settings| {
            settings.game.source = LightingSource::NativeGameLighting;
        })
        .await;
        harness.run(0.3).await;
        assert_eq!(harness.color("front"), [0, 0, 0], "no base light while waiting");
        harness.apply(|settings| settings.game.native_fallback = NativeFallback::ConfiguredBase);
        harness.run(0.3).await;
        assert!(near(harness.color("front"), FALLBACK));
        harness.apply(|settings| settings.game.source = LightingSource::ScreenCapture);
        let game = harness.client("org.example.ignored", Some(16), false);
        assert!(connected(&game).await);
        let red = [255, 0, 0].repeat(128);
        stream(&mut harness, &[(&game, &red)], 0.5).await;
        assert!(
            !harness.engine.native_active(),
            "Screen Capture never uses game fields"
        );
        game.disconnect().await;
    });
}
