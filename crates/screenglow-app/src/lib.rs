//! ScreenGlow: spatial lighting from the screen, audio and events.
//!
//! The library wires the portable engine to the platform backends (X11, PipeWire and BlueZ
//! on Linux; DXGI, WASAPI and WinRT on Windows) and opens the room editor. Two thin binaries
//! share it: `screenglow` (a GUI application; on Windows it uses the GUI subsystem, so no
//! console window opens) and `screenglow-cli` (a console application for `--headless`,
//! diagnostics, exit codes and Ctrl+C). Both accept the same options.

mod alignment;
mod app;
mod bootstrap;
mod calibration_ui;
mod cli;
mod elevation;
mod events_ui;
mod inspector;
mod integration_ui;
mod logging;
mod names;
mod room;
mod settings_ui;
mod storage;
mod theme;
mod tray;
mod widgets;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use eframe::egui;
use screenglow_core::config::{self, ConfigPaths};
use screenglow_core::engine::backend::Backends;
use screenglow_core::engine::runner::EngineHandle;
use screenglow_core::engine::{Command, Engine, Presence};
use screenglow_devices::{Driver, DriverOptions, SimulatedNetwork};
#[cfg(target_os = "linux")]
use screenglow_platform::linux::{PipeWireMonitor as PlaybackMonitor, resource_usage};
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
    let log_path = logging::init(level, Some(&paths.logs));
    for variable in ignored {
        tracing::warn!(
            variable,
            "ignored a relative path in the environment (the XDG specification requires absolute paths)"
        );
    }
    let migration = storage::migrate(&mut paths);
    match run(&options, paths, log_path, migration) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            eprintln!("screenglow: {error:#}");
            ExitCode::FAILURE
        }
    }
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
    driver: Driver,
    paths: ConfigPaths,
    message: Option<String>,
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
    #[cfg(windows)]
    let (display, outputs, display_error) = bootstrap::open_display();
    if let Some(error) = &display_error {
        tracing::warn!(%error, "screen capture unavailable");
    }
    let mut settings = loaded.settings;
    bootstrap::seed(&mut settings, &outputs);
    let driver = Driver::start(DriverOptions {
        simulated: SimulatedNetwork::new(),
        bluetooth: !options.no_bluetooth,
    })
    .context("starting the device driver")?;
    let backends = Backends {
        display,
        audio: Some(Box::new(PlaybackMonitor::new())),
        devices: Box::new(driver.handle()),
        resources: Some(resource_usage),
    };
    let engine = Engine::new(Arc::new(settings.clone()), backends, outputs, 0.0);
    let message = [
        migration,
        loaded.message,
        display_error.map(|error| format!("Screen capture unavailable: {error}")),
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
        driver,
        paths,
        message,
    })
}

/// Sets `flag` and wakes the window on SIGINT or SIGTERM.
#[cfg(target_os = "linux")]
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
    reason = "shares the fallible signature of the Linux signal handler"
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

fn run(
    options: &Options,
    paths: ConfigPaths,
    log_path: Option<std::path::PathBuf>,
    migration: Option<String>,
) -> anyhow::Result<()> {
    let startup = prepare(options, paths, migration)?;
    let close_requested = Arc::new(AtomicBool::new(false));
    let context_slot: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    watch_signals(Arc::clone(&close_requested), Arc::clone(&context_slot))?;
    if let Some(seconds) = options.seconds {
        let flag = Arc::clone(&close_requested);
        let slot = Arc::clone(&context_slot);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(seconds));
            flag.store(true, Ordering::Relaxed);
            if let Some(context) = slot.get() {
                context.request_repaint();
            }
        });
    }
    if let Some(path) = &log_path {
        tracing::info!(log = %path.display(), "logging to file");
    }
    if options.headless {
        return run_headless(startup, options, &close_requested);
    }
    let start = options.start;
    let start_in_tray = options.tray;
    let icon = egui::IconData {
        rgba: tray::icon_rgba(64),
        width: 64,
        height: 64,
    };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ScreenGlow")
            .with_icon(Arc::new(icon))
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([760.0, 520.0]),
        ..eframe::NativeOptions::default()
    };
    let mut startup = Some(startup);
    let (exit_cleanup, cleanup) = std::sync::mpsc::channel::<app::ExitCleanup>();
    let result = eframe::run_native(
        "ScreenGlow",
        native,
        Box::new(move |creation| {
            let Startup {
                settings,
                engine,
                driver,
                paths,
                message,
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
            if start {
                handle.send(Command::SetRunning(true))?;
            }
            let wake_context = context.clone();
            let tray = tray::Tray::start(
                Arc::new(move || wake_context.request_repaint()),
                tray::TrayState {
                    window_shown: !start_in_tray,
                    running: start,
                    ..tray::TrayState::default()
                },
            );
            let services = app::Services {
                engine: handle,
                game_server,
                driver,
                paths,
                close_requested,
                log_path,
                tray,
                start_in_tray,
            };
            Ok(Box::new(app::ScreenGlowApp::new(
                &context,
                settings,
                services,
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
        driver,
        paths,
        ..
    } = startup;
    let (handle, game_server) = start_live_engine(engine, &paths, &settings.game, Arc::new(|| {}))?;
    handle.set_presence(Presence::default());
    if options.start {
        handle.send(Command::SetRunning(true))?;
    }
    while !close_requested.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
    handle.shutdown();
    game_server.shutdown();
    driver.close();
    if options.save {
        config::save(&settings, &paths.config).context("saving the configuration")?;
    }
    Ok(())
}
