//! ScreenGlow: spatial lighting from the screen, audio and events.
//!
//! The library wires the portable engine to the platform backends (X11, PipeWire and BlueZ
//! on Linux; DXGI, WASAPI and WinRT on Windows) and opens the room editor. Two thin binaries
//! share it: `screenglow` (a GUI application; on Windows it uses the GUI subsystem, so no
//! console window opens) and `screenglow-cli` (a console application for `--headless`,
//! diagnostics, exit codes and Ctrl+C). Both accept the same options.

mod add_light;
mod alignment;
mod app;
mod atmosphere;
mod autostart;
mod bootstrap;
mod calibration_ui;
#[cfg(test)]
mod canvas_tests;
mod canvas_ui;
mod cli;
mod elevation;
mod events_ui;
#[cfg(test)]
mod harness;
mod icon;
mod inspector;
mod instance;
mod integration_ui;
#[cfg(target_os = "linux")]
mod launcher;
mod logging;
#[cfg(target_os = "macos")]
mod macos;
mod names;
mod neon;
mod power_sync;
#[cfg(test)]
mod power_tests;
mod room;
mod sampling_ui;
mod settings_ui;
mod settings_window;
mod storage;
mod theme;
mod tray;
mod updates;
mod updates_ui;
mod widgets;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use eframe::egui;
use screenglow_core::config::{self, ConfigPaths, Profile};
use screenglow_core::engine::backend::Backends;
use screenglow_core::engine::runner::EngineHandle;
use screenglow_core::engine::{Command, Engine, Presence};
use screenglow_core::model::{StartupLighting, StartupSettings};
use screenglow_core::state::{AppState, StateLoad};
use screenglow_devices::surplife::SimulatedNetwork;
use screenglow_devices::{DriverOptions, Scheduler, builtin_drivers};
#[cfg(target_os = "linux")]
use screenglow_platform::linux::{PipeWireMonitor as PlaybackMonitor, resource_usage};
#[cfg(target_os = "macos")]
use screenglow_platform::macos::{CoreAudioMonitor as PlaybackMonitor, resource_usage};
#[cfg(windows)]
use screenglow_platform::windows::{WasapiMonitor as PlaybackMonitor, resource_usage};
use screenglow_sglp::{GameServer, Notifier};

use crate::cli::Options;

/// Which executable started the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// `screenglow`: the desktop application (GUI subsystem on Windows).
    Gui,
    /// `screenglow-cli`: the console application.
    Console,
}

/// Runs ScreenGlow with the process arguments and returns the exit code.
///
/// Exit codes: 0 on success, 1 when the application fails, 2 for invalid arguments.
pub fn run_main(entry: Entry) -> ExitCode {
    #[cfg(windows)]
    {
        if entry == Entry::Gui && std::env::args_os().len() > 1 {
            // A GUI-subsystem process has no console; when started from a terminal with
            // options, print help and errors there. Use screenglow-cli for waiting shells.
            attach_parent_console();
        }
        enable_physical_desktop_coordinates();
    }
    #[cfg(not(windows))]
    let _ = entry;
    let options = match Options::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("screenglow: {error}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    if options.help {
        println!("{}", cli::USAGE);
        return ExitCode::SUCCESS;
    }
    let level = if options.metrics {
        tracing::Level::INFO
    } else {
        tracing::Level::WARN
    };
    let (mut paths, ignored) = match storage::resolve(options.config_root.as_deref()) {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("screenglow: {error}");
            return ExitCode::FAILURE;
        }
    };
    if options.update_self_test {
        return updates::self_test(&paths);
    }
    if let Some(install) = options.launcher {
        return launcher_command(install, &paths);
    }
    if let Some(transaction) = &options.apply_update {
        let log_path = logging::init_named(tracing::Level::INFO, Some(&paths.logs), "updater.log");
        tracing::info!(log = ?log_path, "updater started");
        return match updates::run_updater(&paths, transaction) {
            Ok(outcome) => {
                tracing::info!(%outcome, "updater finished");
                ExitCode::SUCCESS
            }
            Err(error) => {
                tracing::error!(%error, "updater failed");
                ExitCode::FAILURE
            }
        };
    }
    if options.update_confirm.is_none() && updates::updater_running(&paths, Duration::from_secs(10)) {
        eprintln!("ScreenGlow is being updated and restarts by itself.");
        return ExitCode::SUCCESS;
    }
    // Claim the profile before touching its files: only one instance migrates, logs and
    // connects to lights.
    let (guard, claim_error) = match instance::claim(&paths) {
        Ok(instance::Claim::Primary(guard)) => (Some(guard), None),
        Ok(instance::Claim::Running) => return hand_over(&options, &paths),
        Err(error) => (None, Some(error)),
    };
    let log_path = logging::init(level, Some(&paths.logs));
    if let Some(error) = claim_error {
        tracing::warn!(%error, "the single-instance lock is unavailable; another instance may run");
    }
    for variable in ignored {
        tracing::warn!(
            variable,
            "ignored a relative path in the environment (the XDG specification requires absolute paths)"
        );
    }
    let migration = storage::migrate(&mut paths);
    // The updater confirms or rolls back its own transaction; other starts recover one.
    let update = if options.update_confirm.is_none() {
        updates::recover(&paths)
    } else {
        None
    };
    let migration = [migration, update]
        .into_iter()
        .flatten()
        .reduce(|first, second| format!("{first}. {second}"));
    match run(&options, paths, log_path, migration, guard.as_ref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            eprintln!("screenglow: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Another instance owns the profile: a manual launch shows its window; login, tray and
/// headless launches never take focus.
fn hand_over(options: &Options, paths: &ConfigPaths) -> ExitCode {
    if options.headless {
        eprintln!("screenglow: ScreenGlow is already running with this configuration");
        return ExitCode::FAILURE;
    }
    if options.autostart || options.tray {
        return ExitCode::SUCCESS;
    }
    match instance::activate(paths) {
        Ok(()) => eprintln!("ScreenGlow is already running; showing its window."),
        Err(error) => eprintln!("ScreenGlow is already running (its window could not be shown: {error})."),
    }
    ExitCode::SUCCESS
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "attaches to the console of the shell that started the process"
)]
fn attach_parent_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: AttachConsole has no memory-safety preconditions; failure (no parent console,
    // or already attached) is harmless and leaves the process without a console.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "sets process DPI awareness before creating windows or querying outputs"
)]
fn enable_physical_desktop_coordinates() {
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    // SAFETY: this is a documented constant and no application window exists yet.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Everything the engine and window need, assembled before the window opens.
struct Startup {
    settings: screenglow_core::model::Settings,
    engine: Engine,
    scheduler: Scheduler,
    paths: ConfigPaths,
    message: Option<String>,
    /// State restored from the previous session.
    state: AppState,
    /// False when a newer build wrote the state file, which is then never overwritten.
    state_writable: bool,
}

/// Reads the previous session's state; a missing or unreadable file means defaults.
fn load_state(paths: &ConfigPaths) -> (AppState, bool) {
    let (state, load) = AppState::load(&paths.state_file());
    match load {
        StateLoad::Loaded | StateLoad::Missing => (state, true),
        StateLoad::Unreadable(error) => {
            tracing::warn!(%error, "the application state could not be read; defaults apply");
            (state, true)
        }
        StateLoad::Newer(version) => {
            tracing::warn!(
                version,
                "the application state was written by a newer build and is left unchanged"
            );
            (state, false)
        }
    }
}

/// Whether lighting starts with the window: `--start` always does, otherwise the user's
/// Startup & Behavior choice decides.
fn starts_lighting(explicit: bool, startup: &StartupSettings, state: &AppState) -> bool {
    explicit
        || match startup.lighting {
            StartupLighting::Start => true,
            StartupLighting::Restore => state.lighting_running,
            StartupLighting::Stopped => false,
        }
}

/// Reports a login registration that no longer matches this copy or the user's intent.
fn autostart_notice(backend: &dyn autostart::Backend, startup: &StartupSettings) -> Option<String> {
    let status = match autostart::Status::read(backend, autostart::gui_executable()) {
        Ok(status) => status,
        Err(error) => {
            tracing::warn!(%error, "the login autostart entry could not be read");
            return None;
        }
    };
    if let Some(stale) = status.stale() {
        return Some(format!(
            "Login autostart starts {}, not this copy of ScreenGlow; repair it in Settings → Startup & Behavior",
            stale.display()
        ));
    }
    (startup.launch_at_login && status.registration == autostart::Registration::Absent).then(|| {
        "ScreenGlow was removed from login startup outside ScreenGlow; turn it on again in Settings → Startup & Behavior if needed"
            .to_owned()
    })
}

fn prepare(options: &Options, paths: ConfigPaths, migration: Option<String>) -> anyhow::Result<Startup> {
    #[cfg(target_os = "linux")]
    let x11 = !std::env::var("XDG_SESSION_TYPE").is_ok_and(|session| session == "wayland")
        && std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty());
    #[cfg(target_os = "linux")]
    if !x11 && !options.headless {
        anyhow::bail!("ScreenGlow requires a native X11 session (DISPLAY set, not Wayland)");
    }
    let import = options
        .import_config
        .as_deref()
        .or(options.import_python.then_some(paths.python.as_path()));
    if let Some(source) = import
        && let (Ok(source), Ok(destination)) = (source.canonicalize(), paths.config.canonicalize())
        && source == destination
    {
        anyhow::bail!("Import source must be separate from the active configuration");
    }
    let loaded = bootstrap::load_settings(&paths, import);
    #[cfg(target_os = "linux")]
    let (display, outputs, display_error) = if x11 {
        bootstrap::open_display()
    } else {
        (None, Vec::new(), Some("No native X11 display".to_owned()))
    };
    #[cfg(any(windows, target_os = "macos"))]
    let (display, outputs, display_error) = bootstrap::open_display();
    if let Some(error) = &display_error {
        tracing::warn!(%error, "screen capture unavailable");
    }
    let mut settings = loaded.settings;
    bootstrap::seed(&mut settings, &outputs);
    let scheduler = Scheduler::start(builtin_drivers(&DriverOptions {
        simulated: SimulatedNetwork::new(),
        bluetooth: !options.no_bluetooth,
    }))
    .context("starting the device scheduler")?;
    let backends = Backends {
        display,
        audio: Some(Box::new(PlaybackMonitor::new())),
        devices: Box::new(scheduler.handle()),
        resources: Some(resource_usage),
    };
    let mut engine = Engine::new(Arc::new(settings.clone()), backends, outputs, 0.0);
    let (state, state_writable) = load_state(&paths);
    // Lights switched off in an earlier session stay off until switched on explicitly.
    let latched: Vec<_> = state
        .powered_off
        .iter()
        .filter(|device| {
            settings
                .room
                .lights
                .iter()
                .any(|light| light.device.as_ref() == Some(*device))
        })
        .cloned()
        .collect();
    if !latched.is_empty() {
        tracing::info!(devices = latched.len(), "restoring lights the user switched off");
    }
    engine.restore_power_off(latched);
    let autostart_message = if options.headless || paths.profile != Profile::Standard {
        None
    } else {
        autostart::system_backend().and_then(|backend| autostart_notice(backend.as_ref(), &settings.startup))
    };
    let message = [
        migration,
        loaded.message,
        display_error.map(|error| format!("Screen capture unavailable: {error}")),
        autostart_message,
    ]
    .into_iter()
    .flatten()
    .reduce(|first, second| format!("{first}. {second}"));
    if let Some(message) = &message {
        tracing::info!("{message}");
    }
    Ok(Startup {
        settings,
        engine,
        scheduler,
        paths,
        message,
        state,
        state_writable,
    })
}

/// Sets `flag` and wakes the window on SIGINT or SIGTERM.
#[cfg(unix)]
fn watch_signals(flag: Arc<AtomicBool>, context: Arc<OnceLock<egui::Context>>) -> anyhow::Result<()> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let mut signals =
        signal_hook::iterator::Signals::new([SIGINT, SIGTERM]).context("installing signal handlers")?;
    std::thread::Builder::new()
        .name("screenglow-signals".to_owned())
        .spawn(move || {
            if signals.forever().next().is_some() {
                flag.store(true, Ordering::Relaxed);
                if let Some(context) = context.get() {
                    context.request_repaint();
                }
            }
        })
        .context("starting the signal thread")?;
    Ok(())
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "registers a process-lifetime Win32 console callback")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "shares the fallible signature of the Unix signal handler"
)]
fn watch_signals(flag: Arc<AtomicBool>, context: Arc<OnceLock<egui::Context>>) -> anyhow::Result<()> {
    use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
    use windows::core::BOOL;
    static SHUTDOWN: OnceLock<(Arc<AtomicBool>, Arc<OnceLock<egui::Context>>)> = OnceLock::new();
    unsafe extern "system" fn on_console(kind: u32) -> BOOL {
        if matches!(kind, CTRL_C_EVENT | CTRL_BREAK_EVENT)
            && let Some((flag, context)) = SHUTDOWN.get()
        {
            flag.store(true, Ordering::Relaxed);
            if let Some(context) = context.get() {
                context.request_repaint();
            }
            return true.into();
        }
        false.into()
    }
    let _ = SHUTDOWN.set((flag, context));
    // SAFETY: the callback and its synchronized state remain valid for the process lifetime.
    if let Err(error) = unsafe { SetConsoleCtrlHandler(Some(on_console), true) } {
        // A GUI-subsystem process may have no console; closing the window still works.
        tracing::debug!(%error, "console control handler unavailable");
    }
    Ok(())
}

fn start_live_engine(
    mut engine: Engine,
    paths: &ConfigPaths,
    game_settings: &screenglow_core::model::GameSettings,
    repaint: Notifier,
) -> anyhow::Result<(EngineHandle, GameServer)> {
    let wake_engine: Arc<OnceLock<Notifier>> = Arc::new(OnceLock::new());
    let wake = Arc::clone(&wake_engine);
    let server = GameServer::start(
        paths.sglp_token(),
        Arc::new(move || {
            if let Some(notify) = wake.get() {
                notify();
            }
        }),
        Arc::clone(&repaint),
    )
    .context("starting the game integration worker")?;
    engine.set_game_link(Box::new(server.link()));
    let handle = EngineHandle::spawn(engine, Instant::now(), Box::new(move || repaint()))
        .context("starting the engine")?;
    let _ = wake_engine.set(handle.sglp_waker());
    server.configure(game_settings);
    Ok((handle, server))
}

/// Requests a clean close after `seconds` (`--seconds`).
fn close_after(seconds: f64, flag: Arc<AtomicBool>, context: Arc<OnceLock<egui::Context>>) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs_f64(seconds));
        flag.store(true, Ordering::Relaxed);
        if let Some(context) = context.get() {
            context.request_repaint();
        }
    });
}

/// The background update checker of the window.
///
/// Not on macOS: replacing the executables inside a signed application bundle would break its
/// signature. There the complete application is replaced by hand.
fn start_updates(
    paths: &ConfigPaths,
    settings: &screenglow_core::model::UpdateSettings,
    context: &egui::Context,
) -> Option<updates::UpdateService> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let context = context.clone();
    updates::UpdateService::start(paths, settings, Arc::new(move || context.request_repaint()))
        .map_err(|error| tracing::warn!(%error, "software updates are unavailable"))
        .ok()
}

/// Options a restart after an update keeps (development and diagnostic switches).
fn launch_flags(options: &Options) -> Vec<String> {
    let mut flags = Vec::new();
    if options.no_bluetooth {
        flags.push("--no-bluetooth".to_owned());
    }
    if options.metrics {
        flags.push("--metrics".to_owned());
    }
    flags
}

/// A second manual launch sets the returned flag and wakes the window.
fn listen_for_activation(
    instance: Option<&instance::Guard>,
    context_slot: &Arc<OnceLock<egui::Context>>,
) -> Arc<AtomicBool> {
    let activation = Arc::new(AtomicBool::new(false));
    if let Some(instance) = instance {
        let flag = Arc::clone(&activation);
        let slot = Arc::clone(context_slot);
        if let Err(error) = instance.listen(Arc::new(move || {
            flag.store(true, Ordering::Relaxed);
            if let Some(context) = slot.get() {
                context.request_repaint();
            }
        })) {
            tracing::warn!(%error, "another launch cannot show this window");
        }
    }
    activation
}

/// `--install-launcher` (`install`) or `--remove-launcher`: the user's application menu entry.
fn launcher_command(install: bool, paths: &ConfigPaths) -> ExitCode {
    #[cfg(target_os = "linux")]
    let result = if paths.profile == Profile::Standard {
        launcher::run_command(install, paths.state.clone())
    } else {
        Err("the desktop launcher belongs to the standard profile; omit --config-root".to_owned())
    };
    #[cfg(not(target_os = "linux"))]
    let result: Result<String, String> = {
        let _ = (install, paths);
        Err("the desktop launcher is Linux-only; elsewhere the program itself carries its icon".to_owned())
    };
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("screenglow: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The application menu entry follows the copy the user starts; other profiles never touch it.
fn register_launcher(paths: &ConfigPaths) {
    #[cfg(target_os = "linux")]
    if paths.profile == Profile::Standard {
        launcher::refresh_in_background(paths.state.clone());
    }
    #[cfg(not(target_os = "linux"))]
    let _ = paths;
}

fn window_options(options: &Options) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ScreenGlow")
            .with_app_id(icon::APP_ID)
            .with_icon(Arc::new(icon::window_icon()))
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([760.0, 520.0])
            // A login launch never takes focus from what the user is already doing.
            .with_active(!options.autostart),
        ..eframe::NativeOptions::default()
    }
}

fn run(
    options: &Options,
    paths: ConfigPaths,
    log_path: Option<std::path::PathBuf>,
    migration: Option<String>,
    instance: Option<&instance::Guard>,
) -> anyhow::Result<()> {
    let startup = prepare(options, paths, migration)?;
    let close_requested = Arc::new(AtomicBool::new(false));
    let context_slot: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    watch_signals(Arc::clone(&close_requested), Arc::clone(&context_slot))?;
    if let Some(seconds) = options.seconds {
        close_after(seconds, Arc::clone(&close_requested), Arc::clone(&context_slot));
    }
    if let Some(path) = &log_path {
        tracing::info!(log = %path.display(), "logging to file");
    }
    if options.headless {
        return run_headless(startup, options, &close_requested);
    }
    let activation = listen_for_activation(instance, &context_slot);
    let start = starts_lighting(options.start, &startup.settings.startup, &startup.state);
    // A login launch with Start minimized stays in the tray (minimized until a late tray
    // host appears); `--tray` keeps its explicit meaning.
    let login_tray = options.autostart && startup.settings.startup.start_minimized;
    let start_in_tray = options.tray || login_tray;
    let native = window_options(options);
    register_launcher(&startup.paths);
    let update_confirm = options
        .update_confirm
        .clone()
        .filter(|path| updates::is_transaction(&startup.paths, path));
    let launch_flags = launch_flags(options);
    let mut startup = Some(startup);
    let (exit_cleanup, cleanup) = std::sync::mpsc::channel::<app::ExitCleanup>();
    let result = eframe::run_native(
        "ScreenGlow",
        native,
        Box::new(move |creation| {
            let Startup {
                settings,
                engine,
                scheduler,
                paths,
                message,
                state,
                state_writable,
            } = startup.take().ok_or("the window was created twice")?;
            let context = creation.egui_ctx.clone();
            let _ = context_slot.set(context.clone());
            let notify = context.clone();
            let (handle, game_server) = start_live_engine(
                engine,
                &paths,
                &settings.game,
                Arc::new(move || notify.request_repaint_after(Duration::from_micros(1))),
            )?;
            let wake_context = context.clone();
            let tray = tray::Tray::start(
                Arc::new(move || wake_context.request_repaint()),
                tray::TrayState {
                    window_shown: !start_in_tray,
                    running: start,
                    ..tray::TrayState::default()
                },
                login_tray,
            );
            let autostart = (paths.profile == Profile::Standard)
                .then(autostart::system_backend)
                .flatten();
            let state_path = state_writable.then(|| paths.state_file());
            let updates = start_updates(&paths, &settings.updates, &context);
            let services = app::Services {
                engine: handle,
                game_server,
                scheduler,
                paths,
                close_requested,
                log_path,
                tray,
                start_in_tray,
                wait_for_tray: login_tray,
                activation,
                autostart,
                state_path,
                updates,
                start_lighting: start,
                update_confirm,
                launch_flags,
            };
            Ok(Box::new(app::ScreenGlowApp::new(
                &context,
                settings,
                services,
                state,
                message,
                exit_cleanup.clone(),
            )))
        }),
    )
    .map_err(|error| anyhow::anyhow!("the window could not be opened: {error}"));
    // The window and the tray are gone; hardware teardown may now wait for I/O.
    if let Ok(cleanup) = cleanup.try_recv() {
        cleanup();
    }
    result
}

/// Runs the engine and devices without a window until a signal or `--seconds` ends it.
fn run_headless(startup: Startup, options: &Options, close_requested: &AtomicBool) -> anyhow::Result<()> {
    let Startup {
        settings,
        engine,
        scheduler,
        paths,
        ..
    } = startup;
    let (handle, game_server) = start_live_engine(engine, &paths, &settings.game, Arc::new(|| {}))?;
    handle.set_presence(Presence::default());
    if options.start {
        handle.send(Command::SetRunning(true))?;
    }
    // A headless restart after an update confirms once the engine runs.
    if let Some(path) = options
        .update_confirm
        .as_ref()
        .filter(|path| updates::is_transaction(&paths, path))
        && let Err(error) = screenglow_update::transaction::confirm(path, updates::VERSION, true)
    {
        tracing::warn!(%error, "the update could not be confirmed");
    }
    while !close_requested.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
    handle.shutdown();
    game_server.shutdown();
    if let Err(error) = scheduler.close() {
        tracing::error!(%error, "stopping the device scheduler");
    }
    if options.save {
        config::save(&settings, &paths.config).context("saving the configuration")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_lighting_follows_the_preference_unless_started_explicitly() {
        let running = AppState {
            lighting_running: true,
            ..AppState::default()
        };
        let stopped = AppState::default();
        let preference = |lighting| StartupSettings {
            lighting,
            ..StartupSettings::default()
        };
        assert!(
            !starts_lighting(false, &StartupSettings::default(), &running),
            "stopped by default"
        );
        assert!(
            starts_lighting(true, &StartupSettings::default(), &stopped),
            "--start wins"
        );
        assert!(starts_lighting(
            false,
            &preference(StartupLighting::Start),
            &stopped
        ));
        assert!(!starts_lighting(
            false,
            &preference(StartupLighting::Stopped),
            &running
        ));
        assert!(starts_lighting(
            false,
            &preference(StartupLighting::Restore),
            &running
        ));
        assert!(!starts_lighting(
            false,
            &preference(StartupLighting::Restore),
            &stopped
        ));
    }
}
