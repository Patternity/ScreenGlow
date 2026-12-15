//! The desktop window: the room is the main workspace; scenarios, brightness and Start/Stop
//! sit in the toolbar; details live in a side panel with progressive disclosure.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, TextEdit, Ui};
use screenglow_core::config::{self, ConfigPaths};
use screenglow_core::engine::backend::{LinkState, LinkStatus};
use screenglow_core::engine::runner::EngineHandle;
use screenglow_core::engine::{Command, EngineView, Presence};
use screenglow_core::model::{DeviceId, Light, LightId, Screen, Settings};
use screenglow_core::scenario::Scenario;
use screenglow_core::spatial::{PointMapping, light_mapping};
use screenglow_core::state::AppState;
use screenglow_devices::surplife::{EMULATED_POINTS, emulated_light};
use screenglow_devices::{Scheduler, SchedulerHandle};

use crate::add_light::{self, AddError};
use crate::bootstrap::{default_screen, new_id};
use crate::calibration_ui::CalibrationPanel;
use crate::events_ui::{EditorContext, EventEditor};
use crate::names::{self, display_title, light_title, output_name_title, shorten};
use crate::room::{self, CanvasState, Drag, ObjectActions, PlanView, Selection};
use crate::theme;
use crate::tray::{Tray, TrayAction, TrayState};
use crate::widgets;

/// Delay between the last edit and the configuration save.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(350);
/// How long a transient message stays in the status bar.
const MESSAGE_TIME: Duration = Duration::from_secs(8);
/// Palette bands assumed for the mapping before a frame was analyzed.
const DEFAULT_BANDS: usize = 9;

/// The side panel's pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Room,
    Events,
    Calibrate,
    Settings,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::Room, Tab::Events, Tab::Calibrate, Tab::Settings];

    fn label(self) -> &'static str {
        match self {
            Tab::Room => "Room",
            Tab::Events => "Glow Events",
            Tab::Calibrate => "Calibrate",
            Tab::Settings => "Settings",
        }
    }
}

#[derive(Debug)]
pub(crate) enum Dialog {
    AddDisplay { choice: usize },
    AddLight,
    CustomPoints { light: LightId, text: String },
}

pub(crate) type ExitCleanup = Box<dyn FnOnce() + Send>;

/// Everything the application owns besides the window.
pub(crate) struct Services {
    pub(crate) engine: EngineHandle,
    pub(crate) game_server: screenglow_sglp::GameServer,
    pub(crate) scheduler: Scheduler,
    pub(crate) paths: ConfigPaths,
    pub(crate) close_requested: Arc<AtomicBool>,
    pub(crate) log_path: Option<PathBuf>,
    /// The system tray icon, when the desktop provides a tray.
    pub(crate) tray: Option<Tray>,
    /// Hide to the tray as soon as the window exists (`--tray` or a login launch).
    pub(crate) start_in_tray: bool,
    /// A login launch: until a late tray host appears, stay minimized instead of showing.
    pub(crate) wait_for_tray: bool,
    /// Set by a second launch that asks for this window.
    pub(crate) activation: Arc<AtomicBool>,
    /// The login autostart registry (none for an isolated `--config-root` profile).
    pub(crate) autostart: Option<Box<dyn crate::autostart::Backend>>,
    /// Where application state is saved; none when a newer build owns the file.
    pub(crate) state_path: Option<PathBuf>,
    /// The background update checker (absent if its thread could not start).
    pub(crate) updates: Option<crate::updates::UpdateService>,
    /// Started by the updater: confirm the update once the window runs.
    pub(crate) update_confirm: Option<PathBuf>,
    /// Command-line switches a restart after an update keeps.
    pub(crate) launch_flags: Vec<String>,
}

/// The exact mapping of the selected light, rebaked only when its inputs change.
#[derive(Debug, Default)]
pub(crate) struct MappingCache {
    key: Option<(u64, LightId, String, usize, usize)>,
    pub(crate) mapping: Vec<PointMapping>,
}

/// The ScreenGlow window.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent UI toggles (dirty state, side view, audio section, A/B comparison)"
)]
pub(crate) struct ScreenGlowApp {
    pub(crate) settings: Settings,
    pub(crate) services: Option<Services>,
    exit_cleanup: std::sync::mpsc::Sender<ExitCleanup>,
    tray_power: Option<(bool, Vec<DeviceId>, Instant)>,
    pub(crate) devices: SchedulerHandle,
    pub(crate) view: EngineView,
    pub(crate) tab: Tab,
    pub(crate) selection: Option<Selection>,
    object_actions: Option<ObjectActions>,
    object_power: Option<(DeviceId, bool, Instant)>,
    pub(crate) drag: Option<Drag>,
    pub(crate) canvas: CanvasState,
    pub(crate) presence: Presence,
    pub(crate) dirty: bool,
    pub(crate) revision: u64,
    pub(crate) save_due: Option<Instant>,
    pub(crate) message: Option<(String, Instant)>,
    pub(crate) buffers: HashMap<String, String>,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) scan_choice: Option<DeviceId>,
    pub(crate) events: EventEditor,
    pub(crate) calibration: CalibrationPanel,
    pub(crate) mapping: MappingCache,
    pub(crate) sampling: crate::sampling_ui::SamplingPanel,
    pub(crate) side_view: bool,
    pub(crate) audio_open: bool,
    /// A/B comparison: while set, the engine receives the natural colors (Color Vibrance and
    /// Shadow Depth at zero); the saved settings keep the slider values.
    pub(crate) compare_natural: bool,
    /// The system tray icon (kept here, on the window's thread).
    pub(crate) tray: Option<Tray>,
    /// The window is hidden to the tray.
    pub(crate) hidden: bool,
    /// Hide to the tray at the first opportunity (`--tray` or a login launch).
    pub(crate) pending_tray_start: bool,
    /// A login launch minimized the window while waiting for the tray host.
    pub(crate) waiting_for_tray: bool,
    /// State restored at the next start (lighting, explicit power-off).
    pub(crate) state: AppState,
    /// The newest version already announced in the status bar.
    pub(crate) update_notified: Option<String>,
    /// The updater to start after shutdown ("Update & Restart").
    pub(crate) pending_update: Option<crate::updates::PendingUpdate>,
    /// The last read login autostart status and when it was read.
    pub(crate) autostart_status: Option<(Instant, Result<crate::autostart::Status, String>)>,
    /// The application is quitting; closing must not be redirected to the tray.
    pub(crate) quitting: bool,
    pub(crate) frames: u32,
    pub(crate) frames_since: Instant,
}

impl ScreenGlowApp {
    pub(crate) fn new(
        context: &egui::Context,
        settings: Settings,
        services: Services,
        state: AppState,
        message: Option<String>,
        exit_cleanup: std::sync::mpsc::Sender<ExitCleanup>,
    ) -> Self {
        theme::apply(context);
        let mut services = services;
        let tray = services.tray.take();
        let pending_tray_start = services.start_in_tray;
        let devices = services.scheduler.handle();
        let view = services.engine.view();
        Self {
            settings,
            services: Some(services),
            exit_cleanup,
            tray_power: None,
            devices,
            view,
            tab: Tab::Room,
            selection: None,
            object_actions: None,
            object_power: None,
            drag: None,
            canvas: CanvasState::default(),
            presence: Presence::default(),
            dirty: false,
            revision: 0,
            save_due: None,
            message: message.map(|message| (message, Instant::now())),
            buffers: HashMap::new(),
            dialog: None,
            scan_choice: None,
            events: EventEditor::default(),
            calibration: CalibrationPanel::default(),
            mapping: MappingCache::default(),
            sampling: crate::sampling_ui::SamplingPanel::default(),
            side_view: false,
            audio_open: false,
            compare_natural: false,
            tray,
            hidden: false,
            pending_tray_start,
            waiting_for_tray: false,
            update_notified: None,
            pending_update: None,
            state,
            autostart_status: None,
            quitting: false,
            frames: 0,
            frames_since: Instant::now(),
        }
    }

    /// Logs the user-interface repaint rate with the other metrics.
    fn count_frame(&mut self) {
        self.frames += 1;
        let elapsed = self.frames_since.elapsed();
        if elapsed >= Duration::from_secs(2) {
            tracing::info!(
                ui_fps = format_args!("{:.1}", f64::from(self.frames) / elapsed.as_secs_f64()),
                "ui"
            );
            self.frames = 0;
            self.frames_since = Instant::now();
        }
    }

    fn engine(&self) -> Option<&EngineHandle> {
        self.services.as_ref().map(|services| &services.engine)
    }

    pub(crate) fn send(&mut self, command: Command) {
        let record = match &command {
            Command::SetRunning(running) => Some((*running, None)),
            Command::SetPower(device, on) => Some((*on, Some(device.clone()))),
            _ => None,
        };
        let Some(engine) = self.engine() else {
            return;
        };
        if let Err(error) = engine.send(command) {
            self.notify(error.to_string());
            return;
        }
        match record {
            Some((running, None)) => self.record_lighting(running),
            Some((on, Some(device))) => self.record_power(&[device], on),
            None => {}
        }
    }

    /// Remembers the lighting state the user chose for "Restore previous lighting state".
    fn record_lighting(&mut self, running: bool) {
        if self.state.lighting_running != running {
            self.state.lighting_running = running;
            self.save_state();
        }
    }

    /// Remembers explicit power requests so a light switched off stays off after a restart.
    pub(crate) fn record_power(&mut self, devices: &[DeviceId], on: bool) {
        if self.state.record_power(devices, on) {
            self.save_state();
        }
    }

    /// Writes the application state; it changes only on explicit user actions.
    fn save_state(&mut self) {
        let Some(path) = self
            .services
            .as_ref()
            .and_then(|services| services.state_path.clone())
        else {
            return;
        };
        if let Err(error) = self.state.save(&path) {
            tracing::warn!(%error, path = %path.display(), "the application state could not be saved");
            self.notify(format!("Could not save the application state: {error}"));
        }
    }

    pub(crate) fn changed(&mut self) {
        self.dirty = true;
        self.revision += 1;
    }

    pub(crate) fn notify(&mut self, message: impl Into<String>) {
        self.message = Some((message.into(), Instant::now()));
    }

    pub(crate) fn game_server(&self) -> Option<&screenglow_sglp::GameServer> {
        self.services.as_ref().map(|services| &services.game_server)
    }

    /// The storage locations of this instance.
    pub(crate) fn paths(&self) -> Option<&ConfigPaths> {
        self.services.as_ref().map(|services| &services.paths)
    }

    pub(crate) fn log_path(&self) -> Option<&std::path::Path> {
        self.services
            .as_ref()
            .and_then(|services| services.log_path.as_deref())
    }

    fn persist(&mut self) {
        self.save_due = None;
        let Some(services) = &self.services else {
            return;
        };
        if let Err(error) = config::save(&self.settings, &services.paths.config) {
            tracing::error!(%error, "configuration save failed");
            self.notify(format!("Configuration save failed: {error}"));
        }
    }

    fn flush_changes(&mut self, context: &egui::Context) {
        if self.dirty {
            self.dirty = false;
            self.settings.remember_scenario_edits();
            if let Some(services) = &self.services {
                services.game_server.configure(&self.settings.game);
                if let Some(updates) = &services.updates {
                    updates.configure(&self.settings.updates);
                }
            }
            if let Some(engine) = self.engine() {
                let mut live = self.settings.clone();
                if self.compare_natural {
                    live.color_vibrance = 0.0;
                    live.shadow_depth = 0.0;
                }
                engine.update_settings(Arc::new(live));
            }
            self.save_due = Some(Instant::now() + SAVE_DEBOUNCE);
        }
        if let Some(due) = self.save_due {
            let now = Instant::now();
            if now >= due {
                self.persist();
            } else {
                context.request_repaint_after(due - now);
            }
        }
    }

    fn update_presence(&mut self, context: &egui::Context) {
        let minimized = context.input(|input| input.viewport().minimized.unwrap_or(false));
        let presence = Presence {
            window_visible: !minimized && !self.hidden,
            audio_tab_visible: !minimized
                && !self.hidden
                && self.settings.inspector_visible
                && self.tab == Tab::Settings
                && self.audio_open,
            dragging: self.drag.as_ref().is_some_and(Drag::edits_room),
        };
        if presence != self.presence {
            self.presence = presence;
            if let Some(engine) = self.engine() {
                engine.set_presence(presence);
            }
        }
    }

    fn shutdown(&mut self) {
        let pending = self.pending_update.take().or_else(|| self.install_on_quit());
        if let Some(Services {
            engine,
            game_server,
            scheduler,
            paths,
            updates,
            ..
        }) = self.services.take()
        {
            if let Some(updates) = &updates {
                updates.stop();
            }
            let settings = self.settings.clone();
            let cleanup: ExitCleanup = Box::new(move || {
                if let Err(error) = config::save(&settings, &paths.config) {
                    tracing::error!(%error, "configuration save failed on exit");
                }
                engine.shutdown();
                game_server.shutdown();
                // Lamps are released before the updater can start the next version.
                if let Err(error) = scheduler.close() {
                    tracing::error!(%error, "stopping the device scheduler");
                }
                if let Some(pending) = pending {
                    pending.launch();
                }
            });
            let _ = self.exit_cleanup.send(cleanup);
        }
    }

    /// Automatic installation: only when the user quits (not on a signal or timeout), only a
    /// verified update that never failed before, and without restarting.
    fn install_on_quit(&self) -> Option<crate::updates::PendingUpdate> {
        let services = self.services.as_ref()?;
        if !self.settings.updates.auto_install || services.close_requested.load(Ordering::Relaxed) {
            return None;
        }
        let status = services.updates.as_ref()?.status();
        let ready = status.ready.as_ref()?;
        if status.offer.as_ref().is_some_and(|offer| offer.failed_before) {
            return None;
        }
        match crate::updates::prepare(&services.paths, ready, None) {
            Ok(pending) => {
                tracing::info!(version = %ready.version, "installing the update on quit");
                Some(pending)
            }
            Err(error) => {
                tracing::warn!(%error, "the update is not installed on quit");
                None
            }
        }
    }

    /// Arguments that restart ScreenGlow as it is now (lighting, tray, profile).
    fn restart_arguments(&self) -> Vec<String> {
        let Some(services) = &self.services else {
            return Vec::new();
        };
        let mut arguments = services.launch_flags.clone();
        if self.view.running {
            arguments.push("--start".to_owned());
        }
        if self.hidden {
            arguments.push("--tray".to_owned());
        }
        if let screenglow_core::config::Profile::Override(root) = &services.paths.profile {
            arguments.extend(["--config-root".to_owned(), root.display().to_string()]);
        }
        arguments
    }

    /// "Update & Restart": hands over to the updater once the update is verified.
    pub(crate) fn update_and_restart(&mut self, context: &egui::Context) {
        let Some(services) = &self.services else {
            return;
        };
        let Some(updates) = &services.updates else {
            return;
        };
        let status = updates.status();
        let Some(ready) = status.ready else {
            updates.download(true);
            return;
        };
        updates.clear_restart();
        match crate::updates::prepare(&services.paths, &ready, Some(self.restart_arguments())) {
            Ok(pending) => {
                tracing::info!(version = %ready.version, "restarting to install the update");
                self.pending_update = Some(pending);
                self.quitting = true;
                context.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(error) => self.notify(format!("Update not installed: {error}")),
        }
    }

    /// Confirms a successful start after an update and announces new versions once.
    fn follow_updates(&mut self, context: &egui::Context) {
        let Some(services) = &mut self.services else {
            return;
        };
        if let Some(path) = services.update_confirm.take() {
            match screenglow_update::transaction::confirm(&path, crate::updates::VERSION, true) {
                Ok(_) => self.notify(format!("Updated to ScreenGlow {}", crate::updates::VERSION)),
                Err(error) => tracing::warn!(%error, "the update could not be confirmed"),
            }
            return;
        }
        let Some(status) = services
            .updates
            .as_ref()
            .map(crate::updates::UpdateService::status)
        else {
            return;
        };
        if status.restart_requested && status.ready.is_some() {
            self.update_and_restart(context);
            return;
        }
        if let Some(offer) = status.offer
            && self.update_notified.as_deref() != Some(offer.version.as_str())
        {
            self.notify(format!(
                "ScreenGlow {} is available: Settings → Software Updates",
                offer.version
            ));
            self.update_notified = Some(offer.version);
        }
    }

    fn tray_power_status(&self, context: &egui::Context) -> String {
        use screenglow_devices::PowerProgress;

        let Some((on, devices, started)) = &self.tray_power else {
            return String::new();
        };
        let mut pending = 0;
        let mut confirmed = 0;
        for device in devices {
            match self.devices.power_progress(device, *on, *started) {
                Some(PowerProgress::Confirmed) => confirmed += 1,
                Some(PowerProgress::Pending) => pending += 1,
                None if started.elapsed() < Duration::from_secs(2) => pending += 1,
                _ => {}
            }
        }
        let desired = if *on { "On" } else { "Off" };
        let unconfirmed = devices.len() - pending - confirmed;
        if pending > 0 {
            context.request_repaint_after(Duration::from_millis(250));
            format!("Power {desired}: {confirmed} confirmed, {pending} pending, {unconfirmed} unconfirmed")
        } else {
            format!("Power {desired}: {confirmed} confirmed, {unconfirmed} unconfirmed")
        }
    }

    fn set_tray_power(&mut self, on: bool) {
        let mut devices: Vec<_> = self
            .settings
            .room
            .lights
            .iter()
            .filter_map(|light| light.device.as_ref())
            .filter(|device| device.is_physical())
            .cloned()
            .collect();
        devices.sort();
        devices.dedup();
        if devices.is_empty() {
            return;
        }
        if let Some(engine) = self.engine() {
            let started = Instant::now();
            match engine.send(Command::SetAllPower(on)) {
                Ok(()) => {
                    self.record_power(&devices, on);
                    self.tray_power = Some((on, devices, started));
                }
                Err(error) => self.notify(error.to_string()),
            }
        }
    }

    // ----- system tray ------------------------------------------------------------------

    /// Whether a tray host currently shows the icon; the window is only hidden then.
    pub(crate) fn tray_available(&self) -> bool {
        self.tray.as_ref().is_some_and(Tray::available)
    }

    pub(crate) fn hide_to_tray(&mut self, context: &egui::Context) {
        if self.tray_available() && !self.hidden {
            context.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden = true;
        }
    }

    fn show_from_tray(&mut self, context: &egui::Context) {
        if self.hidden {
            context.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            context.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            context.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.hidden = false;
        }
    }

    /// Shows and focuses the window for a second manual launch.
    fn bring_to_front(&mut self, context: &egui::Context) {
        tracing::info!("another launch asked for this window");
        self.pending_tray_start = false;
        self.waiting_for_tray = false;
        if self.hidden {
            self.show_from_tray(context);
        } else {
            context.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            context.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    /// Applies tray actions and the minimize/close-to-tray preferences.
    fn handle_tray(&mut self, context: &egui::Context) {
        let mut actions = Vec::new();
        if let Some(tray) = &self.tray {
            while let Some(action) = tray.next_action() {
                actions.push(action);
            }
        }
        for action in actions {
            match action {
                TrayAction::ToggleWindow if self.hidden => self.show_from_tray(context),
                TrayAction::ToggleWindow => self.hide_to_tray(context),
                TrayAction::SetLighting(running) => self.send(Command::SetRunning(running)),
                TrayAction::SetPower(on) => self.set_tray_power(on),
                TrayAction::Quit => {
                    self.quitting = true;
                    context.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        let available = self.tray_available();
        let wait_for_tray = self
            .services
            .as_ref()
            .is_some_and(|services| services.wait_for_tray);
        if self.pending_tray_start {
            if available {
                self.pending_tray_start = false;
                // A login launch hides only while the user has not restored the window.
                let minimized = context.input(|input| input.viewport().minimized.unwrap_or(false));
                if !self.waiting_for_tray || minimized {
                    self.hide_to_tray(context);
                }
            } else if wait_for_tray && self.tray.is_some() {
                // The tray host may start after ScreenGlow at login: stay out of the way.
                if !self.waiting_for_tray {
                    context.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    self.waiting_for_tray = true;
                }
            } else {
                self.pending_tray_start = false;
                if wait_for_tray {
                    context.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            }
        }
        let (minimized, close_requested) = context.input(|input| {
            let viewport = input.viewport();
            (viewport.minimized.unwrap_or(false), viewport.close_requested())
        });
        if minimized && self.settings.minimize_to_tray {
            self.hide_to_tray(context);
        }
        if close_requested && !self.quitting && available && self.settings.close_to_tray {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(context);
        }
        if self.hidden && !available {
            // The tray host went away: never leave the window unreachable.
            self.show_from_tray(context);
        }
        let state = TrayState {
            window_shown: !self.hidden,
            running: self.view.running,
            has_physical_lights: self
                .settings
                .room
                .lights
                .iter()
                .any(|light| light.device.as_ref().is_some_and(DeviceId::is_physical)),
            power_status: self.tray_power_status(context),
        };
        if let Some(tray) = &mut self.tray {
            tray.set_state(state);
        }
    }

    // ----- shared lookups -------------------------------------------------------------

    /// Friendly titles of every known output and placed display.
    pub(crate) fn titles(&self) -> HashMap<String, String> {
        let screens = &self.settings.room.screens;
        let mut titles: HashMap<String, String> = self
            .view
            .outputs
            .iter()
            .map(|output| {
                (
                    output.name.clone(),
                    output_name_title(&output.name, screens, &self.view.outputs),
                )
            })
            .collect();
        for screen in screens {
            titles.insert(
                screen.key().to_owned(),
                display_title(screen, screens, &self.view.outputs),
            );
        }
        titles
    }

    /// The display the engine renders: the active output if placed, else the first display.
    pub(crate) fn active_screen(&self) -> Option<&Screen> {
        let room = &self.settings.room;
        room.screen(&self.view.active)
            .or_else(|| room.screen(&self.settings.active))
            .or_else(|| room.screens.first())
    }

    /// Native point count of a light.
    pub(crate) fn point_count(&self, light: &Light) -> usize {
        light.device.as_ref().map_or_else(
            || usize::try_from(light.zone_count).unwrap_or(1),
            |device| {
                self.view.capacities.get(device).map_or_else(
                    || usize::try_from(light.zone_count).unwrap_or(1),
                    |count| usize::from(*count),
                )
            },
        )
    }

    pub(crate) fn selected_light(&self) -> Option<&Light> {
        match &self.selection {
            Some(Selection::Light(id)) => self.settings.room.lights.iter().find(|light| light.id == *id),
            _ => None,
        }
    }

    /// Recomputes the selected light's mapping when the geometry, selection or palette
    /// shape changed; otherwise reuses it.
    fn refresh_mapping(&mut self) {
        let Some(light) = self.selected_light() else {
            self.mapping = MappingCache::default();
            return;
        };
        let Some(screen) = self.active_screen() else {
            self.mapping = MappingCache::default();
            return;
        };
        let bands = if self.view.bands > 0 {
            self.view.bands
        } else {
            DEFAULT_BANDS
        };
        let count = self.point_count(light);
        if self
            .mapping
            .key
            .as_ref()
            .is_some_and(|(revision, id, output, cached_bands, cached_count)| {
                *revision == self.revision
                    && id == &light.id
                    && output == screen.key()
                    && *cached_bands == bands
                    && *cached_count == count
            })
        {
            return;
        }
        let mapping = light_mapping(screen, &self.settings, light, count, bands);
        let key = (
            self.revision,
            light.id.clone(),
            screen.key().to_owned(),
            bands,
            count,
        );
        self.mapping = MappingCache {
            key: Some(key),
            mapping,
        };
    }

    pub(crate) fn mapping_bands(&self) -> usize {
        self.mapping.key.as_ref().map_or(DEFAULT_BANDS, |key| key.3)
    }

    // ----- shared widgets -------------------------------------------------------------

    /// A single-line text field applied with Enter or when focus leaves it.
    pub(crate) fn entry(&mut self, ui: &mut Ui, key: &str, current: &str, hint: &str) -> Option<String> {
        let buffer = self
            .buffers
            .entry(key.to_owned())
            .or_insert_with(|| current.to_owned());
        let response = ui.add(TextEdit::singleline(buffer).desired_width(190.0).hint_text(hint));
        if response.lost_focus() {
            let value = buffer.trim().to_owned();
            if value != current {
                return Some(value);
            }
        }
        if !response.has_focus() && buffer != current {
            current.clone_into(buffer);
        }
        None
    }

    // ----- room editing ---------------------------------------------------------------

    /// Selects a light that was just added, or tells the user why it was not.
    fn added(&mut self, result: Result<LightId, AddError>) {
        match result {
            Ok(id) => {
                self.selection = Some(Selection::Light(id));
                self.tab = Tab::Room;
                self.changed();
            }
            Err(error) => self.notify(error.to_string()),
        }
    }

    pub(crate) fn add_virtual(&mut self) {
        let mut number = 1;
        while self
            .settings
            .room
            .lights
            .iter()
            .any(|light| light.name == format!("Virtual {number}"))
        {
            number += 1;
        }
        let screen = self.active_screen().cloned();
        let name = format!("Virtual {number}");
        let result = add_light::add_virtual(&mut self.settings, name, screen.as_ref());
        self.added(result);
    }

    pub(crate) fn add_emulated(&mut self) {
        let lights = &self.settings.room.lights;
        let unused = |device: &DeviceId| !lights.iter().any(|light| light.device.as_ref() == Some(device));
        let mut number = 1;
        let mut device = emulated_light(number);
        while !unused(&device) {
            number += 1;
            device = emulated_light(number);
        }
        self.add_device(format!("Emulated {number}"), device, Some(EMULATED_POINTS));
    }

    fn add_device(&mut self, name: String, device: DeviceId, points: Option<u16>) {
        let screen = self.active_screen().cloned();
        let result = add_light::add_device(&mut self.settings, name, device.clone(), points, screen.as_ref());
        if let (Ok(_), Some(points)) = (&result, points) {
            self.send(Command::ProvisionalCapacity(device, points));
        }
        self.added(result);
    }

    pub(crate) fn search_lights(&self) {
        let lights = self.settings.room.lights.iter();
        self.devices
            .search(lights.filter_map(|light| light.device.clone()).collect());
    }

    pub(crate) fn add_scanned(&mut self) {
        let Some(device) = self.scan_choice.clone() else {
            return;
        };
        if let Some(existing) = self.settings.room.lights.iter().find(|light| {
            light
                .device
                .as_ref()
                .is_some_and(|known| self.devices.same_hardware(known, &device))
        }) {
            self.selection = Some(Selection::Light(existing.id.clone()));
            self.notify("This light is already in the room");
            return;
        }
        let results = self.devices.scan_results();
        if let Some(found) = results
            .devices
            .iter()
            .find(|candidate| candidate.device == device)
        {
            self.add_device(found.name.clone(), device, found.points);
        }
    }

    pub(crate) fn add_display(&mut self, name: &str) {
        let mut screen = default_screen(
            &self.settings,
            &self.view.outputs,
            name,
            self.settings.room.screens.len(),
        );
        screen.id = new_id();
        screen.bind_output(name.to_owned());
        self.insert_display(screen);
    }

    fn add_virtual_display(&mut self) {
        let index = self.settings.room.screens.len();
        let mut screen = default_screen(&self.settings, &[], "", index);
        screen.id = new_id();
        screen.name = format!("Virtual display {}", index + 1);
        self.insert_display(screen);
    }

    fn insert_display(&mut self, screen: Screen) {
        let id = screen.key().to_owned();
        self.settings.room.screens.push(screen);
        if self.settings.active.is_empty() {
            self.settings.active.clone_from(&id);
        }
        self.selection = Some(Selection::Screen(id));
        self.tab = Tab::Room;
        self.changed();
    }

    pub(crate) fn remove_selected(&mut self) {
        let Some(selection) = self.selection.take() else {
            return;
        };
        remove_room_object(&mut self.settings, &selection);
        self.object_actions = None;
        self.changed();
    }

    pub(crate) fn resize_room(&mut self) {
        let (width, height) = (self.settings.room.width, self.settings.room.height);
        for screen in &mut self.settings.room.screens {
            screen.x = screen.x.min(width);
            screen.y = screen.y.min(height);
        }
        for light in &mut self.settings.room.lights {
            light.x = light.x.min(width);
            light.y = light.y.min(height);
        }
        self.changed();
    }

    // ----- toolbar and status ---------------------------------------------------------

    fn set_inspector_visible(&mut self, visible: bool) {
        if self.settings.inspector_visible != visible {
            self.settings.inspector_visible = visible;
            self.save_due = Some(Instant::now() + SAVE_DEBOUNCE);
        }
    }

    fn edit_selection(&mut self) {
        self.tab = Tab::Room;
        self.set_inspector_visible(true);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let inspector_visible = self.settings.inspector_visible;
            let tooltip = if inspector_visible {
                "Hide inspector"
            } else {
                "Show inspector"
            };
            if widgets::inspector_button(ui, inspector_visible)
                .on_hover_text(tooltip)
                .clicked()
            {
                self.set_inspector_visible(!inspector_visible);
            }
            ui.separator();
            for scenario in Scenario::ALL {
                let selected = self.settings.scenarios.active() == Some(scenario);
                let text =
                    RichText::new(scenario.name()).color(if selected { theme::ACCENT } else { theme::TEXT });
                let button = ui.add(egui::Button::new(text).selected(selected)).on_hover_text(
                    if self.settings.scenarios.is_customized(scenario) {
                        "Customized preset"
                    } else {
                        scenario.description()
                    },
                );
                if button.clicked() {
                    self.settings.select_scenario(scenario);
                    self.changed();
                }
                button.context_menu(|ui| {
                    ui.menu_button("Reset to defaults", |ui| {
                        ui.label(format!("Reset {} settings?", scenario.name()));
                        if ui.button("Reset preset").clicked() {
                            self.settings.reset_scenario(scenario);
                            self.changed();
                            ui.close();
                        }
                    });
                });
            }
            ui.separator();
            ui.spacing_mut().slider_width = 110.0;
            ui.label(RichText::new("Brightness").color(theme::MUTED));
            let mut percent = (self.settings.brightness * 100.0).round();
            if ui
                .add(
                    egui::Slider::new(&mut percent, 0.0..=100.0)
                        .suffix(" %")
                        .fixed_decimals(0)
                        .show_value(true),
                )
                .on_hover_text("Overall brightness")
                .changed()
            {
                self.settings.brightness = percent / 100.0;
                self.changed();
            }
            ui.separator();
            if self.tray_available()
                && ui
                    .button("To tray")
                    .on_hover_text("Hide the window; the tray icon brings it back")
                    .clicked()
            {
                self.hide_to_tray(ui.ctx());
            }
            self.add_menu(ui);
            if let Some(calibration) = self.view.calibration {
                let text = format!("Calibrating: {}", calibration.pattern.name());
                if ui
                    .add(egui::Button::new(RichText::new(text).color(theme::ACCENT)).fill(theme::ROOM))
                    .on_hover_text("Open the calibration panel")
                    .clicked()
                {
                    self.tab = Tab::Calibrate;
                    self.set_inspector_visible(true);
                }
                if ui.button("Finish").clicked() {
                    self.send(Command::Calibrate(None));
                }
            }
        });
    }

    fn add_menu(&mut self, ui: &mut Ui) {
        ui.menu_button(RichText::new("+ Add").strong(), |ui| {
            if ui.button("Display…").clicked() {
                self.dialog = Some(Dialog::AddDisplay { choice: 0 });
                ui.close();
            }
            if ui.button("Virtual display").clicked() {
                self.add_virtual_display();
                ui.close();
            }
            if ui.button("Light…").clicked() {
                self.dialog = Some(Dialog::AddLight);
                ui.close();
            }
            if ui.button("Virtual light source").clicked() {
                self.add_virtual();
                ui.close();
            }
        });
    }

    fn window_source_controls(&mut self, ui: &mut Ui) {
        use screenglow_core::model::ImageSource;

        if !self.view.window_capture_supported {
            return;
        }
        let Some(screen) = self.active_screen() else {
            return;
        };
        let following = screen.image_source == Some(ImageSource::ActiveWindow);
        let pinned = screen.image_source == Some(ImageSource::PinnedWindow);
        let id = screen.key().to_owned();
        ui.horizontal_wrapped(|ui| {
            let mut follow = following;
            if ui.checkbox(&mut follow, "Follow active window").changed() {
                let binding = follow.then_some(ImageSource::ActiveWindow);
                self.set_window_binding(&id, binding);
            }
            if pinned && ui.small_button("Unpin window").clicked() {
                self.send(Command::PinWindow {
                    display: id.clone(),
                    window: None,
                });
                self.set_window_binding(&id, None);
            }
            let mut chosen = None;
            ui.menu_button("Pin window", |ui| {
                if let Some(window) = self.view.focused_window.as_ref()
                    && ui
                        .button("Pin current eligible window")
                        .on_hover_text(&window.title)
                        .clicked()
                {
                    chosen = Some(window.clone());
                    ui.close();
                }
                if ui.button("Refresh window list").clicked() {
                    self.send(Command::RefreshWindows);
                }
                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    for window in self.view.windows.iter() {
                        if ui.button(shorten(&window.title, 48)).clicked() {
                            chosen = Some(window.clone());
                            ui.close();
                        }
                    }
                });
            });
            if let Some(window) = chosen {
                self.send(Command::PinWindow {
                    display: id.clone(),
                    window: Some(window),
                });
                self.set_window_binding(&id, Some(ImageSource::PinnedWindow));
            }
            if let Some(title) = self.view.captured_window.as_deref() {
                ui.label(format!("Capture: {}", shorten(title, 42)))
                    .on_hover_text(title);
            }
        });
    }

    fn set_window_binding(&mut self, id: &str, binding: Option<screenglow_core::model::ImageSource>) {
        use screenglow_core::model::ImageSource;
        let Some(screen) = self
            .settings
            .room
            .screens
            .iter_mut()
            .find(|screen| screen.key() == id)
        else {
            return;
        };
        if screen.id.is_empty() {
            id.clone_into(&mut screen.id);
        }
        screen.image_source = binding.or_else(|| {
            (!screen.output.is_empty()).then(|| ImageSource::PhysicalDisplay {
                output: screen.output.clone(),
            })
        });
        self.settings.mode = screenglow_core::model::DisplayMode::Manual;
        id.clone_into(&mut self.settings.active);
        self.changed();
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (dot, state) = if self.view.running {
                (theme::ACCENT, "Engine running")
            } else {
                (theme::MUTED, "Engine stopped")
            };
            widgets::dot(ui, dot);
            ui.label(state);
            ui.separator();
            let lights: Vec<(String, LinkStatus)> = self
                .settings
                .room
                .lights
                .iter()
                .filter_map(|light| {
                    let device = light.device.as_ref()?;
                    let status = self
                        .view
                        .statuses
                        .get(device)
                        .cloned()
                        .unwrap_or_else(|| LinkStatus::new(LinkState::Disconnected));
                    Some((light_title(light), status))
                })
                .collect();
            let message = self
                .message
                .as_ref()
                .filter(|(_, at)| at.elapsed() < MESSAGE_TIME)
                .map(|(message, _)| message.clone());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(message) = &message {
                    widgets::truncated(ui, RichText::new(message).color(theme::WARNING));
                } else if !self.view.status_line.is_empty() && self.view.running {
                    widgets::truncated(
                        ui,
                        RichText::new(&self.view.status_line).small().color(theme::MUTED),
                    );
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("status-lights")
                        .max_width(ui.available_width())
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if lights.is_empty() {
                                    ui.label(RichText::new("No physical lights").color(theme::MUTED));
                                }
                                for (name, status) in &lights {
                                    let color = if status.is_connected() {
                                        theme::ACCENT
                                    } else {
                                        theme::MUTED
                                    };
                                    let power = match status.power {
                                        Some(false) => " · off",
                                        _ => "",
                                    };
                                    widgets::dot(ui, color);
                                    ui.label(format!("{} · {}{power}", shorten(name, 20), status.state))
                                        .on_hover_text(name);
                                }
                            });
                        });
                });
            });
        });
    }

    // ----- panels ---------------------------------------------------------------------

    fn side_panel(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for tab in Tab::ALL {
                let selected = self.tab == tab;
                let text = RichText::new(tab.label()).size(14.0).color(if selected {
                    theme::ACCENT
                } else {
                    theme::TEXT
                });
                if ui
                    .add(egui::Button::new(text).selected(selected).frame(selected))
                    .clicked()
                {
                    self.tab = tab;
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(("side-scroll", self.tab.label()))
            .auto_shrink([false, false])
            .show(ui, |ui| match self.tab {
                Tab::Room => self.room_tab(ui),
                Tab::Events => self.events_tab(ui),
                Tab::Calibrate => self.calibrate_tab(ui),
                Tab::Settings => self.settings_tab(ui),
            });
    }

    fn events_tab(&mut self, ui: &mut Ui) {
        let screen = self.active_screen().cloned();
        let capacities = Arc::clone(&self.view.capacities);
        let preview = Arc::clone(&self.view.preview);
        let capacity = move |light: &Light| {
            light.device.as_ref().map_or_else(
                || usize::try_from(light.zone_count).unwrap_or(1),
                |device| {
                    capacities.get(device).map_or_else(
                        || usize::try_from(light.zone_count).unwrap_or(1),
                        |count| usize::from(*count),
                    )
                },
            )
        };
        let colors = move |light: &Light| preview.get(&light.id).cloned();
        let mut editor = std::mem::take(&mut self.events);
        let requests = editor.show(
            ui,
            &mut EditorContext {
                settings: &mut self.settings,
                screen: screen.as_ref(),
                capacity: &capacity,
                colors: &colors,
                report: self.view.event_report,
                running: self.view.running,
            },
        );
        self.events = editor;
        if requests.changed {
            self.changed();
        }
        if requests.start {
            self.send(Command::SetRunning(true));
        }
        if let Some(rule) = requests.test {
            self.send(Command::TestEvent(rule));
        }
    }

    fn calibrate_tab(&mut self, ui: &mut Ui) {
        let has_display = !self.settings.room.screens.is_empty();
        let change = self
            .calibration
            .show(ui, self.view.calibration, self.view.running, has_display);
        if let Some(request) = change {
            self.send(Command::Calibrate(request));
        }
        if self.view.calibration.is_some() {
            ui.add_space(8.0);
            widgets::section(ui, "Expected colors");
            if self.selected_light().is_some() {
                self.display_mapping(ui);
            } else {
                widgets::hint(
                    ui,
                    "Select a light on the plan to see which part of the test image it reads.",
                );
            }
        }
    }

    fn floating_controls(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let running = self.view.running;
            if widgets::lighting_power_button(ui, running).clicked() {
                self.send(Command::SetRunning(!running));
            }
            let expanded = self.settings.controls_expanded;
            if widgets::controls_toggle(ui, expanded).clicked() {
                self.settings.controls_expanded = !expanded;
                self.save_due = Some(Instant::now() + SAVE_DEBOUNCE);
            }
        });
    }

    fn room_canvas(&mut self, ui: &mut Ui) {
        self.floating_controls(ui);
        let native = self.view.game.reason == screenglow_core::game::SourceReason::Native;
        if native {
            self.game_field_preview(ui);
        }
        self.plan_toolbar(ui, native);
        if !native && (self.side_view || self.canvas.show_mapping) {
            self.refresh_mapping();
        }
        let preview = Arc::clone(&self.view.preview);
        let capacities = Arc::clone(&self.view.capacities);
        let palette = Arc::clone(&self.view.palette);
        let titles = self.titles();
        let active = self
            .active_screen()
            .map_or_else(|| self.view.active.clone(), |screen| screen.key().to_owned());
        let mapping = (!native
            && !self.mapping.mapping.is_empty()
            && self.selected_light().is_some_and(Light::is_physical))
        .then_some(self.mapping.mapping.as_slice());
        let show_side = self.side_view && mapping.is_some();
        let side_height = if show_side {
            222.0_f32.min(ui.available_height() * 0.4)
        } else {
            0.0
        };
        let canvas_height = (ui.available_height() - side_height).max(160.0);
        let mut changed = false;
        let mut edit_requested = false;
        ui.allocate_ui(egui::vec2(ui.available_width(), canvas_height), |ui| {
            let mut view = PlanView {
                room: &mut self.settings.room,
                active: &active,
                listener_display: &self.settings.active,
                game_enabled: self.settings.game.enabled,
                screen_overlays: !native,
                selection: &mut self.selection,
                edit_requested: &mut edit_requested,
                actions: &mut self.object_actions,
                drag: &mut self.drag,
                canvas: &mut self.canvas,
                preview: &preview,
                capacities: &capacities,
                palette: &palette,
                mapping,
                titles: &titles,
            };
            changed = room::show(ui, &mut view);
        });
        if changed {
            self.changed();
        }
        if edit_requested {
            self.edit_selection();
        }
        if show_side {
            self.draw_selected_mapping(ui, crate::elevation::side_view);
        }
    }

    fn show_object_actions(&mut self, context: &egui::Context) {
        let Some(mut actions) = self.object_actions.take() else {
            return;
        };
        if context.input(|input| input.key_pressed(egui::Key::Escape)) {
            return;
        }
        let exists = match &actions.selection {
            Selection::Light(id) => self.settings.room.lights.iter().any(|light| &light.id == id),
            Selection::Screen(id) => self.settings.room.screen(id).is_some(),
            Selection::Listener => self.settings.game.enabled || self.settings.room.listener.is_some(),
        };
        if !exists {
            return;
        }
        let power = self.object_power_action(context, &actions.selection);
        let mut close = false;
        let size = egui::vec2(if actions.confirm_delete { 185.0 } else { 124.0 }, 42.0);
        let popup = egui::Area::new(egui::Id::unique("room-object-actions"))
            .order(egui::Order::Foreground)
            .fixed_pos(actions.position(size))
            .constrain_to(actions.bounds)
            .show(context, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if actions.confirm_delete {
                            ui.label("Remove object?");
                            if ui.small_button("Remove").clicked() {
                                self.selection = Some(actions.selection.clone());
                                self.remove_selected();
                                close = true;
                            }
                            if ui.small_button("Cancel").clicked() {
                                actions.confirm_delete = false;
                            }
                            return;
                        }
                        if let Some((on, label, device)) = &power
                            && crate::widgets::power_button(ui).on_hover_text(*label).clicked()
                        {
                            if let Some(device) = device {
                                let started = Instant::now();
                                if let Some(engine) = self.engine() {
                                    match engine.send(Command::SetPower(device.clone(), *on)) {
                                        Ok(()) => {
                                            self.record_power(std::slice::from_ref(device), *on);
                                            self.object_power = Some((device.clone(), *on, started));
                                        }
                                        Err(error) => self.notify(error.to_string()),
                                    }
                                }
                            } else {
                                self.set_object_enabled(&actions.selection, *on);
                            }
                        }
                        if ui.small_button("⚙").on_hover_text("Object settings").clicked() {
                            self.selection = Some(actions.selection.clone());
                            self.edit_selection();
                            close = true;
                        }
                        if ui.small_button("×").on_hover_text("Remove object").clicked() {
                            actions.confirm_delete = true;
                        }
                    });
                });
            });
        let outside =
            context.input(|input| input.pointer.primary_clicked()) && popup.response.clicked_elsewhere();
        if !close && !outside {
            self.object_actions = Some(actions);
        }
    }

    fn object_power_action(
        &self,
        context: &egui::Context,
        selection: &Selection,
    ) -> Option<(bool, &'static str, Option<DeviceId>)> {
        use screenglow_devices::PowerProgress;
        match selection {
            Selection::Light(id) => {
                let light = self.settings.room.lights.iter().find(|light| &light.id == id)?;
                match &light.device {
                    Some(device) => {
                        let requested = self
                            .object_power
                            .as_ref()
                            .filter(|(candidate, _, _)| candidate == device);
                        let progress =
                            requested.and_then(|(_, on, at)| self.devices.power_progress(device, *on, *at));
                        let on = requested
                            .map(|(_, on, _)| *on)
                            .or_else(|| self.view.statuses.get(device).and_then(|status| status.power));
                        let label = match progress {
                            Some(PowerProgress::Pending) => "Power command pending",
                            Some(PowerProgress::Unconfirmed) => "Requested power was not confirmed",
                            Some(PowerProgress::NotSent) => "The light could not be reached",
                            Some(PowerProgress::Unsupported) => "This light has no power control",
                            Some(PowerProgress::Confirmed) | None if on == Some(true) => "Turn light off",
                            _ => "Turn light on",
                        };
                        if progress == Some(PowerProgress::Pending) {
                            context.request_repaint_after(Duration::from_millis(250));
                        }
                        Some((!on.unwrap_or(false), label, Some(device.clone())))
                    }
                    None => Some((
                        !light.enabled,
                        if light.enabled {
                            "Disable emitter"
                        } else {
                            "Enable emitter"
                        },
                        None,
                    )),
                }
            }
            Selection::Screen(id) => {
                let screen = self.settings.room.screen(id)?;
                Some((
                    !screen.enabled,
                    if screen.enabled {
                        "Disable display lighting"
                    } else {
                        "Enable display lighting"
                    },
                    None,
                ))
            }
            Selection::Listener => None,
        }
    }

    fn set_object_enabled(&mut self, selection: &Selection, enabled: bool) {
        match selection {
            Selection::Light(id) => {
                if let Some(light) = self
                    .settings
                    .room
                    .lights
                    .iter_mut()
                    .find(|light| &light.id == id && light.device.is_none())
                {
                    light.enabled = enabled;
                }
            }
            Selection::Screen(id) => {
                if let Some(screen) = self
                    .settings
                    .room
                    .screens
                    .iter_mut()
                    .find(|screen| screen.key() == id)
                {
                    screen.enabled = enabled;
                }
            }
            Selection::Listener => return,
        }
        self.changed();
    }

    fn plan_toolbar(&mut self, ui: &mut Ui, native: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Room").size(16.0).strong());
            if self.selection.is_some()
                && ui
                    .small_button("Edit")
                    .on_hover_text("Edit selected object")
                    .clicked()
            {
                self.edit_selection();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("View", |ui| {
                    ui.add_enabled_ui(!native, |ui| {
                        ui.checkbox(&mut self.side_view, "Side View");
                        ui.checkbox(&mut self.canvas.show_mapping, "Light Mapping");
                        ui.checkbox(&mut self.canvas.show_field, "Screen Field");
                    });
                    ui.checkbox(&mut self.canvas.show_influence, "Influence");
                });
                if ui
                    .button("Fit")
                    .on_hover_text("Fit the room in the view")
                    .clicked()
                {
                    self.canvas.zoom = 1.0;
                    self.canvas.pan = egui::Vec2::ZERO;
                }
                if ui.button(" + ").on_hover_text("Zoom in").clicked() {
                    self.canvas.zoom = (self.canvas.zoom * 1.25).min(8.0);
                }
                if ui.button(" - ").on_hover_text("Zoom out").clicked() {
                    self.canvas.zoom = (self.canvas.zoom / 1.25).max(0.4);
                }
            });
        });
    }

    /// The selected light's display map, shown only by an open inspector.
    pub(crate) fn display_mapping(&mut self, ui: &mut Ui) {
        if self.view.game.reason != screenglow_core::game::SourceReason::Native {
            self.draw_selected_mapping(ui, crate::elevation::screen_map);
        }
    }

    fn draw_selected_mapping(&mut self, ui: &mut Ui, draw: fn(&mut Ui, &crate::elevation::MappingView<'_>)) {
        self.refresh_mapping();
        let (Some(screen), Some(light)) = (self.active_screen(), self.selected_light()) else {
            return;
        };
        if !self.mapping.mapping.is_empty() {
            draw(
                ui,
                &crate::elevation::MappingView {
                    screen,
                    mapping: &self.mapping.mapping,
                    colors: self.view.preview.get(&light.id).map(Vec::as_slice),
                    palette: &self.view.palette,
                    bands: self.mapping_bands(),
                },
            );
        }
    }

    // ----- dialogs --------------------------------------------------------------------

    fn dialogs(&mut self, context: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let keep = match &mut dialog {
            Dialog::AddDisplay { choice } => self.add_display_dialog(context, choice),
            Dialog::AddLight => self.add_light_dialog(context),
            Dialog::CustomPoints { light, text } => self.custom_points_dialog(context, light, text),
        };
        if keep {
            self.dialog = Some(dialog);
        }
    }

    /// Returns whether the dialog stays open.
    fn add_display_dialog(&mut self, context: &egui::Context, choice: &mut usize) -> bool {
        let mut keep = true;
        let candidates: Vec<(String, String, String)> = self
            .view
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, output)| {
                !self
                    .settings
                    .room
                    .screens
                    .iter()
                    .any(|screen| screen.physical_output() == Some(&output.name))
            })
            .map(|(index, output)| {
                (
                    output.name.clone(),
                    names::output_title(output, index),
                    names::output_details(output),
                )
            })
            .collect();
        egui::Window::new("Add Display")
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(context, |ui| {
                if candidates.is_empty() {
                    ui.label("Every connected display is already in the room.");
                    keep = !ui.button("Close").clicked();
                    return;
                }
                *choice = (*choice).min(candidates.len() - 1);
                for (index, (name, title, details)) in candidates.iter().enumerate() {
                    ui.radio_value(choice, index, format!("{} · {details}", shorten(title, 32)))
                        .on_hover_text(name);
                }
                widgets::hint(
                    ui,
                    "It is placed on a desk facing into the room; drag it to its real place.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Add").clicked() {
                        let name = candidates[*choice].0.clone();
                        self.add_display(&name);
                        keep = false;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
        keep
    }

    /// Returns whether the dialog stays open.
    fn add_light_dialog(&mut self, context: &egui::Context) -> bool {
        let mut keep = true;
        egui::Window::new("Add Light")
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(context, |ui| {
                widgets::section(ui, "Nearby lights");
                if ui.button("Search for lights").clicked() {
                    self.search_lights();
                }
                let results = self.devices.scan_results();
                widgets::truncated(ui, RichText::new(&results.message).color(theme::MUTED));
                if self
                    .scan_choice
                    .as_ref()
                    .is_none_or(|choice| !results.devices.iter().any(|found| &found.device == choice))
                {
                    self.scan_choice = results.devices.first().map(|found| found.device.clone());
                }
                for found in &results.devices {
                    ui.radio_value(
                        &mut self.scan_choice,
                        Some(found.device.clone()),
                        names::candidate_label(found, &results.devices, |a, b| {
                            self.devices.same_hardware(a, b)
                        }),
                    )
                    .on_hover_text(&found.device.value);
                }
                if ui
                    .add_enabled(
                        self.scan_choice.is_some(),
                        egui::Button::new("Add selected light"),
                    )
                    .clicked()
                {
                    self.add_scanned();
                    keep = false;
                }
                ui.separator();
                widgets::section(ui, "Emulated light");
                widgets::hint(
                    ui,
                    "An 18-point light without hardware: useful to try layouts and events.",
                );
                if ui.button("Add emulated light").clicked() {
                    self.add_emulated();
                    keep = false;
                }
                ui.separator();
                if ui.button("Close").clicked() {
                    keep = false;
                }
            });
        keep
    }

    /// Returns whether the dialog stays open.
    fn custom_points_dialog(&mut self, context: &egui::Context, light: &LightId, text: &mut String) -> bool {
        let mut keep = true;
        egui::Window::new("Custom Pixel Coordinates")
            .collapsible(false)
            .show(context, |ui| {
                ui.label("One local X Y Z point per line, in meters, in hardware order");
                ui.add(TextEdit::multiline(text).desired_rows(10).code_editor());
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        match parse_points(text) {
                            Some(points) => {
                                if let Some(target) = self
                                    .settings
                                    .room
                                    .lights
                                    .iter_mut()
                                    .find(|item| item.id == *light)
                                {
                                    target.custom_points = points;
                                    self.changed();
                                }
                                keep = false;
                            }
                            None => {
                                self.notify("Enter 1–256 finite XYZ points within ±30 room units");
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
        keep
    }
}

/// Parses custom points: 1–256 lines of three finite numbers within ±30.
pub(crate) fn parse_points(text: &str) -> Option<Vec<[f64; 3]>> {
    let points: Option<Vec<[f64; 3]>> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let values: Option<Vec<f64>> = line.split_whitespace().map(|value| value.parse().ok()).collect();
            match values?.as_slice() {
                &[x, y, z] if [x, y, z].iter().all(|v| v.is_finite() && v.abs() <= 30.0) => Some([x, y, z]),
                _ => None,
            }
        })
        .collect();
    points.filter(|points| (1..=256).contains(&points.len()))
}

fn remove_room_object(settings: &mut Settings, selection: &Selection) {
    use screenglow_core::routing::Target;

    match selection {
        Selection::Screen(id) => {
            settings.room.screens.retain(|screen| screen.key() != id);
            if &settings.active == id {
                settings.active = settings
                    .room
                    .screens
                    .iter()
                    .find(|screen| screen.enabled)
                    .map_or_else(String::new, |screen| screen.key().to_owned());
            }
            if let Some(listener) = settings.room.listener.as_mut()
                && &listener.display == id
            {
                listener.display.clone_from(&settings.active);
            }
        }
        Selection::Light(id) => {
            let removed = settings.room.lights.iter().find(|light| &light.id == id).cloned();
            settings.room.lights.retain(|light| &light.id != id);
            let Some(removed) = removed else { return };
            let disable_removed = |rule: &mut String| {
                let (expression, mask) = rule.split_once('|').unwrap_or((rule, ""));
                let target = Target::parse(expression);
                if matches!(target, Target::Light(_))
                    && target.matches(&removed)
                    && !settings.room.lights.iter().any(|light| target.matches(light))
                {
                    *rule = if mask.is_empty() {
                        "Disabled".into()
                    } else {
                        format!("Disabled|{mask}")
                    };
                }
            };
            disable_removed(&mut settings.manual_target);
            disable_removed(&mut settings.game.event_target);
            for route in settings.audio_routes.values_mut() {
                disable_removed(route);
            }
            for event in settings.event_rules.values_mut() {
                if let Some(target) = event.target.as_mut() {
                    disable_removed(target);
                }
            }
        }
        Selection::Listener => settings.room.listener = None,
    }
}

impl eframe::App for ScreenGlowApp {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(services) = &self.services {
            if services.close_requested.load(Ordering::Relaxed) {
                self.quitting = true;
                context.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.view = services.engine.view();
            if services.activation.swap(false, Ordering::Relaxed) {
                self.bring_to_front(context);
            }
        }
        self.follow_updates(context);
        self.handle_tray(context);
        self.update_presence(context);
        self.flush_changes(context);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.count_frame();
        let context = ui.ctx().clone();
        let width = ui.available_width();
        if self.settings.controls_expanded {
            egui::Panel::top("toolbar").show(ui, |ui| {
                ui.add_space(5.0);
                self.toolbar(ui);
                self.lighting_source_controls(ui);
                self.window_source_controls(ui);
                ui.add_space(3.0);
            });
        }
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status_bar(ui);
        });
        if self.settings.inspector_visible {
            let maximum = (width * 0.65).max(1.0);
            let minimum = 280.0_f32.min(maximum);
            let side_width = (width * 0.36).clamp(minimum, maximum.min(440.0));
            egui::Panel::right("side")
                .default_size(side_width)
                .size_range(minimum..=maximum)
                .show(ui, |ui| self.side_panel(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| self.room_canvas(ui));
        self.show_object_actions(&context);
        self.dialogs(&context);
        self.update_presence(&context);
        self.flush_changes(&context);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        Color32::from_rgb(11, 14, 19).to_normalized_gamma_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_display_rebinds_the_capture_and_listener() {
        let mut settings = Settings {
            active: "one".into(),
            ..Settings::default()
        };
        settings.room.screens = vec![
            Screen::new("one", 0.0, 0.0, 1.0),
            Screen::new("two", 1.0, 1.0, 1.0),
        ];
        settings.room.listener = Some(screenglow_core::model::Listener::in_front_of(
            &settings.room.screens[0],
            4.0,
            4.0,
        ));
        remove_room_object(&mut settings, &Selection::Screen("one".into()));
        assert_eq!(settings.active, "two");
        assert_eq!(settings.room.listener.expect("listener").display, "two");
    }

    #[test]
    fn deleting_a_light_disables_only_its_explicit_routes() {
        let mut settings = Settings::default();
        let light = Light::new("desk", "Desk", 1.0, 1.0);
        let id = light.id.clone();
        settings.room.lights.push(light);
        settings.manual_target = "device:desk".into();
        settings.game.event_target = "Physical".into();
        settings.audio_routes.insert("*".into(), "desk|Top".into());
        remove_room_object(&mut settings, &Selection::Light(id));
        assert_eq!(settings.manual_target, "Disabled");
        assert_eq!(settings.audio_routes["*"], "Disabled|Top");
        assert_eq!(settings.game.event_target, "Physical");
    }

    #[test]
    fn point_validation_follows_the_reference() {
        assert_eq!(
            parse_points("0 0 0\n1 2 3\n"),
            Some(vec![[0.0; 3], [1.0, 2.0, 3.0]])
        );
        assert_eq!(parse_points("0 0\n"), None);
        assert_eq!(parse_points("0 0 31\n"), None);
        assert_eq!(parse_points(""), None);
    }
}
