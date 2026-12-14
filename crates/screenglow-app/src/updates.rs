//! Software updates in the application: a background checker and the hand-over to the
//! external updater.
//!
//! The worker thread checks at startup (after [`schedule::STARTUP_DELAY`]), every
//! [`schedule::INTERVAL`] and on request, with exponential backoff and the provider's rate
//! limits; it never blocks the window, tray, engine, SGLP or devices, and a missing network
//! is only a status line. Release metadata is cached with its entity tag. A found update is
//! verified (signed manifest, platform, version, size, SHA-256) and downloaded and staged
//! only when the user asks for it, or in the background when automatic installation is on.
//! [`prepare`] writes the transaction and copies the running executable out of the program
//! folder; the copy runs as the updater after the application has exited.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use screenglow_core::config::{ConfigPaths, FORMAT_VERSION, Profile};
use screenglow_core::model::{UpdateChannel, UpdateSettings};
use screenglow_update::check::{self, Candidate, CheckError};
use screenglow_update::github::{GitHub, Listing, Provider as _, ProviderError};
use screenglow_update::manifest::DistFile;
use screenglow_update::release::{Channel, Release};
use screenglow_update::transaction::{self, History, Phase, ProfileFiles, TRANSACTION_FILE, Transaction};
use screenglow_update::trust::UpdateTrust;
use screenglow_update::{Platform, disk, schedule};
use semver::Version;
use serde::{Deserialize, Serialize};

/// The installed version.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Wakes the window.
pub(crate) type Notifier = Arc<dyn Fn() + Send + Sync>;

/// What the worker is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Activity {
    #[default]
    Idle,
    Checking,
    Downloading {
        done: u64,
        total: u64,
    },
    Verifying,
}

/// A verified update offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offer {
    pub(crate) version: String,
    pub(crate) notes: String,
    pub(crate) size: u64,
    /// This version failed and was rolled back before; it is never installed automatically.
    pub(crate) failed_before: bool,
}

/// A downloaded, verified and extracted update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ready {
    pub(crate) version: String,
    pub(crate) staging: PathBuf,
    pub(crate) archive: PathBuf,
    pub(crate) files: Vec<DistFile>,
    /// Whether the program folder accepts the new files; otherwise update manually.
    pub(crate) writable: bool,
}

/// The update state shown in Settings.
#[derive(Debug, Clone, Default)]
pub(crate) struct UpdateStatus {
    /// An official repository and signing key are compiled in.
    pub(crate) configured: bool,
    pub(crate) activity: Activity,
    pub(crate) offer: Option<Offer>,
    pub(crate) ready: Option<Ready>,
    pub(crate) last_checked: Option<SystemTime>,
    pub(crate) error: Option<String>,
    /// The user asked to restart as soon as the download is verified.
    pub(crate) restart_requested: bool,
}

enum Request {
    Check,
    Configure(UpdateSettings),
    Download { restart: bool },
}

/// The background update checker.
pub(crate) struct UpdateService {
    status: Arc<Mutex<UpdateStatus>>,
    requests: Sender<Request>,
    stopping: Arc<AtomicBool>,
}

impl std::fmt::Debug for UpdateService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("UpdateService").finish_non_exhaustive()
    }
}

/// Cached release metadata.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    etag: Option<String>,
    releases: Vec<Release>,
}

struct Worker {
    status: Arc<Mutex<UpdateStatus>>,
    notify: Notifier,
    stopping: Arc<AtomicBool>,
    settings: UpdateSettings,
    trust: UpdateTrust,
    provider: Option<GitHub>,
    updates: PathBuf,
    cache: PathBuf,
    app_dir: Option<PathBuf>,
    candidate: Option<Candidate>,
    failures: u32,
    retry_after: Option<Duration>,
}

fn lock(status: &Mutex<UpdateStatus>) -> std::sync::MutexGuard<'_, UpdateStatus> {
    status.lock().expect("update status lock poisoned")
}

/// The folder holding the running executable.
pub(crate) fn program_folder() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_owned)
}

impl UpdateService {
    /// Starts the worker; nothing touches the network before the startup delay.
    pub(crate) fn start(
        paths: &ConfigPaths,
        settings: &UpdateSettings,
        notify: Notifier,
    ) -> std::io::Result<Self> {
        let trust = UpdateTrust::official();
        let status = Arc::new(Mutex::new(UpdateStatus {
            configured: trust.is_configured(),
            ..UpdateStatus::default()
        }));
        let (requests, inbox) = channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let mut worker = Worker {
            status: Arc::clone(&status),
            notify,
            stopping: Arc::clone(&stopping),
            settings: settings.clone(),
            provider: trust
                .repository
                .as_ref()
                .filter(|_| trust.is_configured())
                .map(|repository| GitHub::new(repository, VERSION)),
            trust,
            updates: paths.updates(),
            cache: paths.update_cache(),
            app_dir: program_folder(),
            candidate: None,
            failures: 0,
            retry_after: None,
        };
        std::thread::Builder::new()
            .name("screenglow-updates".to_owned())
            .spawn(move || {
                let mut next = worker
                    .settings
                    .auto_check
                    .then(|| Instant::now() + schedule::STARTUP_DELAY);
                loop {
                    let request = match next {
                        Some(due) => {
                            match inbox.recv_timeout(due.saturating_duration_since(Instant::now())) {
                                Ok(request) => Some(request),
                                Err(RecvTimeoutError::Timeout) => None,
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        None => match inbox.recv() {
                            Ok(request) => Some(request),
                            Err(_) => return,
                        },
                    };
                    if worker.stopping.load(Ordering::Relaxed) {
                        return;
                    }
                    match request {
                        None | Some(Request::Check) => {
                            let delay = worker.check();
                            next = worker.settings.auto_check.then(|| Instant::now() + delay);
                        }
                        Some(Request::Configure(settings)) => {
                            let enabled = settings.auto_check && !worker.settings.auto_check;
                            let channel_changed = settings.channel != worker.settings.channel;
                            worker.settings = settings;
                            if !worker.settings.auto_check {
                                next = None;
                            } else if enabled || channel_changed {
                                next = Some(Instant::now() + Duration::from_secs(1));
                            }
                        }
                        Some(Request::Download { restart }) => worker.download(restart),
                    }
                }
            })?;
        Ok(Self {
            status,
            requests,
            stopping,
        })
    }

    pub(crate) fn status(&self) -> UpdateStatus {
        lock(&self.status).clone()
    }

    pub(crate) fn check_now(&self) {
        let _ = self.requests.send(Request::Check);
    }

    pub(crate) fn configure(&self, settings: &UpdateSettings) {
        let _ = self.requests.send(Request::Configure(settings.clone()));
    }

    /// Downloads and verifies the offered update; `restart` asks to install it right after.
    pub(crate) fn download(&self, restart: bool) {
        lock(&self.status).restart_requested = restart;
        let _ = self.requests.send(Request::Download { restart });
    }

    pub(crate) fn clear_restart(&self) {
        lock(&self.status).restart_requested = false;
    }

    /// Cancels transfers; the worker exits at its next step.
    pub(crate) fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }
}

impl Worker {
    fn update(&self, change: impl FnOnce(&mut UpdateStatus)) {
        change(&mut lock(&self.status));
        (self.notify)();
    }

    fn channel(&self) -> Channel {
        match self.settings.channel {
            UpdateChannel::Stable => Channel::Stable,
            UpdateChannel::Prerelease => Channel::Prerelease,
        }
    }

    /// One check; returns the delay before the next automatic one.
    fn check(&mut self) -> Duration {
        let Some(provider) = &self.provider else {
            self.update(|status| status.configured = false);
            return schedule::INTERVAL;
        };
        self.update(|status| {
            status.activity = Activity::Checking;
            status.error = None;
        });
        let mut cache: Cache = fs::read(&self.cache)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let listing = provider.releases(cache.etag.as_deref().filter(|_| !cache.releases.is_empty()));
        let result = listing.map_err(CheckError::from).and_then(|listing| {
            if let Listing::Fresh { releases, etag } = listing {
                cache = Cache { etag, releases };
                if let Ok(bytes) = serde_json::to_vec(&cache) {
                    let _ = screenglow_core::config::create_private_dir(
                        self.cache.parent().unwrap_or(&self.cache),
                    );
                    let _ = transaction::write_atomic(&self.cache, &bytes);
                }
            }
            let current = Version::parse(VERSION).unwrap_or_else(|_| Version::new(0, 0, 0));
            check::find_update(
                provider,
                &cache.releases,
                &current,
                self.channel(),
                Platform::current(),
                &self.trust.keys,
                FORMAT_VERSION,
            )
        });
        let failed = History::load(&self.updates).failed;
        match result {
            Ok(candidate) => {
                self.failures = 0;
                self.retry_after = None;
                let platform = Platform::current();
                let offer = candidate.as_ref().map(|candidate| Offer {
                    version: candidate.version.to_string(),
                    notes: candidate.notes().to_owned(),
                    size: candidate.artifact(platform).map_or(0, |artifact| artifact.size),
                    failed_before: failed.contains(&candidate.version.to_string()),
                });
                let automatic =
                    self.settings.auto_install && offer.as_ref().is_some_and(|offer| !offer.failed_before);
                let stale = lock(&self.status)
                    .ready
                    .as_ref()
                    .is_some_and(|ready| offer.as_ref().is_none_or(|offer| offer.version != ready.version));
                self.candidate = candidate;
                self.update(|status| {
                    status.activity = Activity::Idle;
                    status.offer = offer;
                    status.last_checked = Some(SystemTime::now());
                    if stale {
                        status.ready = None;
                    }
                });
                if automatic {
                    self.download(false);
                }
            }
            Err(error) => {
                self.failures += 1;
                self.retry_after = match &error {
                    CheckError::Provider(ProviderError::RateLimited { retry_after }) => Some(*retry_after),
                    _ => None,
                };
                tracing::info!(%error, "update check failed");
                self.update(|status| {
                    status.activity = Activity::Idle;
                    status.error = Some(error.to_string());
                    status.last_checked = Some(SystemTime::now());
                });
            }
        }
        schedule::next_delay(self.failures, self.retry_after)
    }

    fn download(&mut self, restart: bool) {
        let (Some(provider), Some(candidate)) = (&self.provider, &self.candidate) else {
            self.update(|status| {
                status.restart_requested = false;
                status.error = Some("No verified update to download; check for updates first".into());
            });
            return;
        };
        let version = candidate.version.to_string();
        if let Some(ready) = lock(&self.status).ready.clone()
            && ready.version == version
        {
            self.update(|status| status.restart_requested = restart);
            return;
        }
        let platform = Platform::current();
        let directory = self.updates.join(&version);
        self.update(|status| {
            status.activity = Activity::Downloading { done: 0, total: 0 };
            status.error = None;
        });
        let mut shown = 0_u64;
        let status = Arc::clone(&self.status);
        let notify = Arc::clone(&self.notify);
        let stopping = Arc::clone(&self.stopping);
        let result = check::download(
            provider,
            candidate,
            platform,
            &directory,
            &disk::available_space,
            &mut |done, total| {
                // Repaint at most every percent.
                if done == total || done.saturating_sub(shown) * 100 >= total.max(1) {
                    shown = done;
                    lock(&status).activity = Activity::Downloading { done, total };
                    notify();
                }
                !stopping.load(Ordering::Relaxed)
            },
        )
        .and_then(|archive| {
            self.update(|status| status.activity = Activity::Verifying);
            let artifact = candidate.artifact(platform)?;
            let staging = directory.join("staging");
            check::stage(&archive, &staging, artifact)?;
            Ok(Ready {
                version: version.clone(),
                staging,
                archive,
                files: artifact.files.clone(),
                writable: self.app_dir.as_deref().is_some_and(disk::writable),
            })
        });
        match result {
            Ok(ready) => {
                tracing::info!(version = %ready.version, "update downloaded and verified");
                self.update(|status| {
                    status.activity = Activity::Idle;
                    status.ready = Some(ready);
                    status.restart_requested = restart;
                });
            }
            Err(error) => {
                tracing::warn!(%error, "update download failed");
                self.update(|status| {
                    status.activity = Activity::Idle;
                    status.restart_requested = false;
                    status.error = Some(error.to_string());
                });
            }
        }
    }
}

/// An updater ready to start once the application has released its devices.
#[derive(Debug)]
pub(crate) struct PendingUpdate {
    updater: PathBuf,
    arguments: Vec<OsString>,
}

impl PendingUpdate {
    /// Starts the updater; it waits for this process to exit.
    pub(crate) fn launch(self) {
        if let Err(error) = transaction::spawn_detached(&self.updater, &self.arguments) {
            tracing::error!(%error, "the updater could not be started");
        }
    }
}

/// The executable to copy as the updater: the running program (on Linux through
/// `/proc/self/exe`, which still works if the file was replaced meanwhile).
fn running_executable() -> std::io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        Ok(PathBuf::from("/proc/self/exe"))
    } else {
        std::env::current_exe()
    }
}

/// Writes the update transaction and copies the updater out of the program folder.
///
/// `restart` holds the arguments to restart with; `None` installs without restarting.
pub(crate) fn prepare(
    paths: &ConfigPaths,
    ready: &Ready,
    restart: Option<Vec<String>>,
) -> Result<PendingUpdate, String> {
    let updates = paths.updates();
    let app_dir = program_folder().ok_or("the program folder is unknown")?;
    if !ready.writable || !disk::writable(&app_dir) {
        return Err(format!(
            "the program folder {} is read-only; replace the files manually",
            app_dir.display()
        ));
    }
    let path = updates.join(TRANSACTION_FILE);
    if let Ok(existing) = Transaction::load(&path)
        && !matches!(
            existing.phase,
            Phase::Completed | Phase::RolledBack | Phase::Failed
        )
    {
        return Err("another update is still being installed".into());
    }
    let platform = Platform::current();
    let config_root = match &paths.profile {
        Profile::Override(root) => Some(root.clone()),
        Profile::Standard => None,
    };
    Transaction {
        from_version: VERSION.to_owned(),
        to_version: ready.version.clone(),
        app_dir,
        staging: ready.staging.clone(),
        files: ready.files.clone(),
        gui: platform.gui_executable().to_owned(),
        cli: platform.cli_executable().to_owned(),
        profile: ProfileFiles {
            config: paths.config.clone(),
            state: paths.state_file(),
            backups: paths.backups.clone(),
            config_format: FORMAT_VERSION,
            config_root: config_root.clone(),
        },
        restart,
        instance_lock: crate::instance::lock_path(paths),
        phase: Phase::Prepared,
        swapped: Vec::new(),
        message: None,
    }
    .save(&path)
    .map_err(|error| error.to_string())?;
    let directory = updates.join("updater");
    screenglow_core::config::create_private_dir(&directory).map_err(|error| error.to_string())?;
    let updater = directory.join(if cfg!(windows) {
        "screenglow-updater.exe"
    } else {
        "screenglow-updater"
    });
    let _ = fs::remove_file(&updater);
    let source = running_executable().map_err(|error| error.to_string())?;
    fs::copy(&source, &updater).map_err(|error| format!("cannot copy the updater: {error}"))?;
    screenglow_update::archive::set_mode(&updater, true).map_err(|error| error.to_string())?;
    let mut arguments: Vec<OsString> = vec!["--apply-update".into(), path.into_os_string()];
    if let Some(root) = config_root {
        arguments.extend(["--config-root".into(), root.into_os_string()]);
    }
    Ok(PendingUpdate { updater, arguments })
}

/// Whether an updater currently works on this profile; waits briefly for it to finish
/// (it restarts the previous version right before exiting).
pub(crate) fn updater_running(paths: &ConfigPaths, wait: Duration) -> bool {
    let lock = paths.updates().join(transaction::UPDATER_LOCK);
    let deadline = Instant::now() + wait;
    loop {
        let busy = fs::File::open(&lock).is_ok_and(|file| file.try_lock().is_err());
        if !busy || Instant::now() >= deadline {
            return busy;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whether `candidate` is this profile's transaction document (internal options accept no
/// other file).
pub(crate) fn is_transaction(paths: &ConfigPaths, candidate: &Path) -> bool {
    let expected = paths.updates().join(TRANSACTION_FILE);
    match (candidate.canonicalize(), expected.canonicalize()) {
        (Ok(candidate), Ok(expected)) => candidate == expected,
        _ => false,
    }
}

/// The external updater: applies this profile's transaction.
pub(crate) fn run_updater(paths: &ConfigPaths, transaction_path: &Path) -> Result<String, String> {
    if !is_transaction(paths, transaction_path) {
        return Err(format!(
            "{} is not this profile's update",
            transaction_path.display()
        ));
    }
    let lock_path = paths.updates().join(transaction::UPDATER_LOCK);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| error.to_string())?;
    if lock.try_lock().is_err() {
        return Err("another updater is running".into());
    }
    let outcome = transaction::apply(transaction_path, &mut transaction::OsSystem)
        .map_err(|error| error.to_string())?;
    drop(lock);
    Ok(format!("{outcome:?}"))
}

/// `--update-self-test`: prints the version and checks that the configuration is readable.
pub(crate) fn self_test(paths: &ConfigPaths) -> std::process::ExitCode {
    println!("ScreenGlow {VERSION}");
    match screenglow_core::config::read_versioned(&paths.config) {
        Err(error @ screenglow_core::config::ConfigError::UnsupportedVersion { .. }) => {
            eprintln!("screenglow: {error}");
            std::process::ExitCode::from(3)
        }
        // A missing or invalid document is handled at startup exactly as before the update.
        _ => std::process::ExitCode::SUCCESS,
    }
}

/// Removes what no transaction needs any more: the updater copy and the downloads of the
/// installed or older versions. Called only while no updater runs.
fn clean_stale(updates: &Path, running: &Version) {
    let Ok(entries) = fs::read_dir(updates) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stale = name == "updater" || Version::parse(&name).is_ok_and(|version| &version <= running);
        if stale && entry.path().is_dir() && fs::remove_dir_all(entry.path()).is_err() {
            tracing::debug!(directory = %entry.path().display(), "an old update folder remains");
        }
    }
}

/// Finishes or reverts an interrupted update and returns a message for the status bar.
pub(crate) fn recover(paths: &ConfigPaths) -> Option<String> {
    let updates = paths.updates();
    let outcome = recover_transaction(&updates);
    if !updates.join(TRANSACTION_FILE).exists() {
        clean_stale(
            &updates,
            &Version::parse(VERSION).unwrap_or_else(|_| Version::new(0, 0, 0)),
        );
    }
    outcome
}

fn recover_transaction(updates: &Path) -> Option<String> {
    if let Some(outcome) = transaction::recover(updates, VERSION) {
        tracing::info!(?outcome, "update transaction recovered");
        if let transaction::Outcome::Completed(version) = outcome {
            return Some(format!("Updated to ScreenGlow {version}"));
        }
    }
    History::take_message(updates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_downloads_and_the_updater_copy_are_removed() {
        let root = std::env::temp_dir().join(format!("screenglow-updates-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for name in ["0.0.9", "0.1.0", "9.9.9", "updater", "notes"] {
            fs::create_dir_all(root.join(name)).expect("directory");
        }
        fs::write(root.join(HISTORY), "{}").expect("history");
        clean_stale(&root, &Version::new(0, 1, 0));
        let mut left: Vec<String> = fs::read_dir(&root)
            .expect("list")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["9.9.9", HISTORY, "notes"]);
        let _ = fs::remove_dir_all(&root);
    }

    const HISTORY: &str = transaction::HISTORY_FILE;

    #[test]
    fn internal_options_accept_only_the_profiles_transaction() {
        let root = std::env::temp_dir().join(format!("screenglow-updates-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = ConfigPaths::under(&root);
        fs::create_dir_all(paths.updates()).expect("directory");
        let path = paths.updates().join(TRANSACTION_FILE);
        fs::write(&path, "{}").expect("transaction");
        let elsewhere = root.join("transaction.json");
        fs::write(&elsewhere, "{}").expect("other");
        assert!(is_transaction(&paths, &path));
        assert!(!is_transaction(&paths, &elsewhere));
        assert!(!is_transaction(&paths, &root.join("missing.json")));
        assert!(run_updater(&paths, &elsewhere).is_err());
        assert!(!updater_running(&paths, Duration::ZERO));
        let held = fs::File::create(paths.updates().join(transaction::UPDATER_LOCK)).expect("lock");
        held.lock().expect("locked");
        assert!(updater_running(&paths, Duration::ZERO));
        drop(held);
        let _ = fs::remove_dir_all(&root);
    }
}
