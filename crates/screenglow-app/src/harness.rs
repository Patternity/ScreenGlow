//! Runs the real application in tests: engine, scheduler and interface, without a window, a
//! display or hardware.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Pos2, Rect, Vec2, ViewportId};
use screenglow_core::engine::Engine;
use screenglow_core::engine::backend::Backends;
use screenglow_core::engine::runner::EngineHandle;
use screenglow_core::model::Settings;
use screenglow_core::state::AppState;
use screenglow_devices::{DriverRegistry, Scheduler};
use screenglow_sglp::GameServer;

use crate::app::{ExitCleanup, ScreenGlowApp, Services};
use crate::canvas_ui::control_id;
use crate::settings_window::SettingsWindow;

/// How long a test waits for another thread before it fails.
const PATIENCE: Duration = Duration::from_secs(10);

/// What one frame of the interface asked for.
#[derive(Debug)]
pub(crate) struct Frame {
    /// Number of shapes painted in the main window.
    pub(crate) shapes: usize,
    /// When the main window wants to be painted again.
    pub(crate) repaint_after: Duration,
    /// Whether a settings window exists after this frame.
    pub(crate) settings_window: bool,
}

/// The application with a private profile.
pub(crate) struct TestApp {
    pub(crate) app: ScreenGlowApp,
    pub(crate) context: egui::Context,
    /// State of the main window as the window system would report it.
    pub(crate) minimized: bool,
    /// Asks the settings window to close, as its close button does.
    pub(crate) close_settings: bool,
    pub(crate) size: Vec2,
    cleanup: Receiver<ExitCleanup>,
    root: PathBuf,
    time: f64,
}

impl TestApp {
    pub(crate) fn new(settings: Settings, state: AppState, drivers: DriverRegistry) -> Self {
        Self::launch(settings, state, drivers, |_| {})
    }

    /// Starts the application after `configure` adjusted how it is launched.
    pub(crate) fn launch(
        settings: Settings,
        state: AppState,
        drivers: DriverRegistry,
        configure: impl FnOnce(&mut Services),
    ) -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("screenglow-app-{}-{number}", std::process::id()));
        let _removed = std::fs::remove_dir_all(&root);
        let (paths, _) = crate::storage::resolve(Some(&root)).expect("an isolated profile");
        let scheduler = Scheduler::start(drivers).expect("scheduler");
        let backends = Backends {
            display: None,
            audio: None,
            devices: Box::new(scheduler.handle()),
            resources: None,
        };
        let mut engine = Engine::new(Arc::new(settings.clone()), backends, Vec::new(), 0.0);
        engine.restore_power_off(state.powered_off.iter().cloned());
        let engine = EngineHandle::spawn(engine, Instant::now(), Box::new(|| {})).expect("engine");
        let quiet = || Arc::new(|| {}) as Arc<dyn Fn() + Send + Sync>;
        let game_server = GameServer::start(paths.sglp_token(), quiet(), quiet()).expect("game server");
        let mut services = Services {
            engine,
            game_server,
            scheduler,
            close_requested: Arc::new(AtomicBool::new(false)),
            log_path: None,
            tray: None,
            start_in_tray: false,
            wait_for_tray: false,
            activation: Arc::new(AtomicBool::new(false)),
            autostart: None,
            state_path: Some(paths.state_file()),
            updates: None,
            start_lighting: false,
            update_confirm: None,
            launch_flags: Vec::new(),
            paths,
        };
        configure(&mut services);
        let context = egui::Context::default();
        context.set_embed_viewports(false);
        let (exit, cleanup) = channel();
        let app = ScreenGlowApp::new(&context, settings, services, state, None, exit);
        Self {
            app,
            context,
            minimized: false,
            close_settings: false,
            size: Vec2::new(1320.0, 820.0),
            cleanup,
            root,
            time: 0.0,
        }
    }

    /// One pass as eframe runs it: the logic always, the interface unless the window is minimized
    /// and hosts no visible settings window.
    pub(crate) fn frame(&mut self, events: Vec<egui::Event>) -> Frame {
        self.time += 0.05;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            focused: true,
            ..egui::RawInput::default()
        };
        let main = input.viewports.entry(ViewportId::ROOT).or_default();
        main.minimized = Some(self.minimized);
        let closing = std::mem::take(&mut self.close_settings);
        if self.app.settings_window.is_open() {
            input.viewports.entry(SettingsWindow::id()).or_default().minimized = Some(false);
        }
        let app = &mut self.app;
        let hosts = app.settings_window.is_open();
        if self.minimized && !hosts {
            let output = self.context.run_logic(&input, |context| app.tick(context));
            drop(output);
            return Frame {
                shapes: 0,
                repaint_after: Duration::MAX,
                settings_window: false,
            };
        }
        // Stands in for the native window of the settings.
        egui::Context::set_immediate_viewport_renderer(move |context, mut viewport| {
            let mut info = egui::ViewportInfo::default();
            if closing {
                info.events.push(egui::ViewportEvent::Close);
            }
            let input = egui::RawInput {
                viewport_id: viewport.ids.this,
                viewports: std::iter::once((viewport.ids.this, info)).collect(),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                ..egui::RawInput::default()
            };
            let mut output = context.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
            output.textures_delta.clear();
        });
        let mut output = self.context.run_ui(input, |ui| {
            app.tick(ui.ctx());
            app.draw(ui);
        });
        output.textures_delta.clear();
        Frame {
            shapes: output.shapes.len(),
            repaint_after: output.viewport_output[&ViewportId::ROOT].repaint_delay,
            settings_window: output.viewport_output.contains_key(&SettingsWindow::id()),
        }
    }

    /// Frames without input, so that layout and animations settle.
    pub(crate) fn idle(&mut self, frames: usize) -> Frame {
        for _ in 1..frames {
            self.frame(Vec::new());
        }
        self.frame(Vec::new())
    }

    /// Clicks the middle of a canvas control.
    pub(crate) fn click(&mut self, control: &str) {
        self.idle(2);
        let response = self.context.read_response(control_id(control));
        let point = response
            .unwrap_or_else(|| panic!("no control {control:?} on the canvas"))
            .rect
            .center();
        self.click_at(point);
    }

    pub(crate) fn click_at(&mut self, point: Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(point)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.frame(vec![egui::Event::PointerGone]);
    }

    /// Runs frames until `reached` holds; other threads need real time for their part.
    pub(crate) fn wait(&mut self, what: &str, mut reached: impl FnMut(&ScreenGlowApp) -> bool) {
        let start = Instant::now();
        while !reached(&self.app) {
            assert!(start.elapsed() < PATIENCE, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.frame(Vec::new());
        }
    }

    /// Ends the application as closing the window does and returns how long the hardware took.
    pub(crate) fn quit(&mut self) -> Duration {
        let start = Instant::now();
        self.app.shutdown();
        // On macOS the cleanup has already run.
        if !cfg!(target_os = "macos") {
            let cleanup = self.cleanup.try_recv();
            cleanup.expect("the window hands over its cleanup")();
        }
        start.elapsed()
    }

    /// The configuration file as it is stored now.
    pub(crate) fn stored_settings(&self) -> Settings {
        let path = self.root.join("screenglow").join("config.json");
        screenglow_core::config::read(&path).expect("a stored configuration")
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        self.app.shutdown();
        if let Ok(cleanup) = self.cleanup.try_recv() {
            cleanup();
        }
        let _removed = std::fs::remove_dir_all(&self.root);
    }
}
