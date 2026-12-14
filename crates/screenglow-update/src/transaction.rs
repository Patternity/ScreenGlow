//! The update transaction: replacing the distribution files with rollback and recovery.
//!
//! The application prepares a [`Transaction`] (verified files already extracted to a staging
//! directory), saves its state, releases devices, starts the external updater (a copy of the
//! running executable outside the program folder, so Windows can replace the original) and
//! exits. The updater ([`apply`]):
//!
//! 1. waits until the application released its single-instance lock, so two processes never
//!    talk to one Bluetooth lamp;
//! 2. checks that the program folder is writable and has room;
//! 3. snapshots the configuration and state documents (for a compatible rollback);
//! 4. copies every new file next to its target as `.<name>.sg-update-new` and verifies it;
//! 5. renames each current file to `.<name>.sg-update-old` and the new one into place,
//!    persisting the transaction after every step;
//! 6. runs the new console program's `--update-self-test`, which must report the new version;
//! 7. restarts the application with `--update-confirm` and waits for the confirmation it
//!    writes after a successful start (or, for an install on quit, stops at `Installed`).
//!
//! Any failure restores the previous files ([`rollback`]); a configuration document the
//! previous version cannot read is moved to the backups folder and the pre-update snapshot is
//! restored. Only files the signed manifest names are ever replaced; other files in the
//! program folder are never touched. [`recover`] finishes or reverts a transaction that was
//! interrupted (power loss, killed updater) at the next start. A failed version is recorded
//! and never installed automatically again.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::manifest::DistFile;

/// The active transaction document inside the updates directory.
pub const TRANSACTION_FILE: &str = "transaction.json";
/// Held by the updater process while it works.
pub const UPDATER_LOCK: &str = "updater.lock";
/// Update history (failed versions are not installed automatically again).
pub const HISTORY_FILE: &str = "history.json";
/// How long the updater waits for the application to exit.
pub const EXIT_TIMEOUT: Duration = Duration::from_mins(2);
/// How long the updater waits for the restarted application to confirm.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_mins(2);
/// Extra free space required beyond the new files.
const SPACE_MARGIN: u64 = 16 * 1024 * 1024;

/// Where a transaction stands; persisted after every step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Written by the application; nothing changed yet.
    Prepared,
    /// Files are being swapped.
    Replacing,
    /// All files swapped; the self-test runs next.
    Replaced,
    /// Swapped and self-tested; the new version confirms at its next start.
    Installed,
    /// The new version was started and is expected to confirm.
    Launched,
    /// The new version started successfully.
    Confirmed,
    /// Backups and staging files were removed.
    Completed,
    /// The previous version was restored.
    RolledBack,
    /// Nothing was changed because a precondition failed.
    Failed,
}

/// Files of the user's profile that a rollback may need to make compatible again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFiles {
    /// The configuration document.
    pub config: PathBuf,
    /// The application state document.
    pub state: PathBuf,
    /// The configuration backups folder.
    pub backups: PathBuf,
    /// Highest configuration format the previous version reads.
    pub config_format: u64,
    /// `--config-root` of the profile, passed to the self-test and the restarted program.
    pub config_root: Option<PathBuf>,
}

/// One swapped file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Swapped {
    /// File name in the program folder.
    pub name: String,
    /// Whether a previous file was moved aside (otherwise the file is new).
    pub had_previous: bool,
}

/// An update of the program folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    /// The installed version.
    pub from_version: String,
    /// The version being installed.
    pub to_version: String,
    /// The program folder.
    pub app_dir: PathBuf,
    /// Verified files extracted from the release archive.
    pub staging: PathBuf,
    /// The distribution files (from the signed manifest).
    pub files: Vec<DistFile>,
    /// The desktop program's file name.
    pub gui: String,
    /// The console program's file name.
    pub cli: String,
    /// Profile documents for a compatible rollback.
    pub profile: ProfileFiles,
    /// Arguments to restart the desktop program with; `None` installs without restarting.
    pub restart: Option<Vec<String>>,
    /// The application's single-instance lock.
    pub instance_lock: PathBuf,
    /// Progress.
    pub phase: Phase,
    /// Files swapped so far.
    pub swapped: Vec<Swapped>,
    /// Why the transaction failed or was rolled back.
    pub message: Option<String>,
}

/// Why a transaction document could not be used.
#[derive(Debug, Error)]
pub enum TransactionError {
    /// Reading or writing the document failed.
    #[error("update transaction: {0}")]
    Io(#[from] io::Error),
    /// The document is malformed.
    #[error("update transaction is damaged: {0}")]
    Corrupt(String),
    /// The transaction is not in a state this operation accepts.
    #[error("update transaction is {0:?}")]
    Phase(Phase),
}

/// What the updater or a recovery did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The new version runs and the backups are gone.
    Completed(String),
    /// Installed and self-tested; the new version confirms at its next start.
    Installed(String),
    /// Restarted; the confirmation did not arrive in time and is left to the next start.
    AwaitingConfirmation(String),
    /// The previous version was restored.
    RolledBack {
        /// The version that failed.
        version: String,
        /// Why.
        reason: String,
    },
    /// Nothing was changed.
    NotApplied {
        /// The version that was not installed.
        version: String,
        /// Why (for example a read-only folder: update manually).
        reason: String,
    },
}

/// The operating system services the updater needs (replaced by fakes in tests).
pub trait System {
    /// Waits until `lock` can be locked (the application exited); false on timeout.
    fn wait_for_release(&mut self, lock: &Path, timeout: Duration) -> bool;
    /// Free bytes for this user on the volume of `directory`.
    fn available_space(&self, directory: &Path) -> io::Result<u64>;
    /// Whether files can be created in `directory`.
    fn writable(&self, directory: &Path) -> bool;
    /// Runs `cli --update-self-test`; returns the version it reports.
    fn self_test(&mut self, cli: &Path, config_root: Option<&Path>) -> Result<String, String>;
    /// Starts the desktop program detached.
    fn launch(&mut self, program: &Path, arguments: &[String]) -> io::Result<Box<dyn Launched>>;
    /// Pauses between polls.
    fn sleep(&mut self, duration: Duration);
}

/// A process started by [`System::launch`].
pub trait Launched {
    /// `Some(success)` once the process has exited.
    fn exited(&mut self) -> Option<bool>;
}

impl Transaction {
    /// Reads a transaction document.
    pub fn load(path: &Path) -> Result<Self, TransactionError> {
        let mut text = String::new();
        fs::File::open(path)?
            .take(1024 * 1024)
            .read_to_string(&mut text)?;
        serde_json::from_str(&text).map_err(|error| TransactionError::Corrupt(error.to_string()))
    }

    /// Atomically writes the transaction document.
    pub fn save(&self, path: &Path) -> Result<(), TransactionError> {
        let text =
            serde_json::to_vec_pretty(self).map_err(|error| TransactionError::Corrupt(error.to_string()))?;
        write_atomic(path, &text)?;
        Ok(())
    }

    fn new_name(name: &str) -> String {
        format!(".{name}.sg-update-new")
    }

    fn old_name(name: &str) -> String {
        format!(".{name}.sg-update-old")
    }

    fn snapshot_dir(path: &Path) -> PathBuf {
        path.with_file_name("pre-update")
    }
}

/// Writes `bytes` to `path` through a temporary file and a rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no directory"))?;
    fs::create_dir_all(directory)?;
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |name| name.to_string_lossy());
    let pending = directory.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&pending)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&pending, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&pending);
    }
    result
}

/// Copies `source` to `destination` and checks the copy against `expected`.
fn copy_verified(source: &Path, destination: &Path, expected: &DistFile) -> io::Result<()> {
    let _ = fs::remove_file(destination);
    fs::copy(source, destination)?;
    let (digest, size) = crate::sha256_reader(fs::File::open(destination)?)?;
    if digest != expected.sha256 || size != expected.size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} changed after verification", expected.path),
        ));
    }
    crate::archive::set_mode(destination, expected.executable)?;
    // FlushFileBuffers on Windows needs a handle with write access.
    fs::OpenOptions::new().write(true).open(destination)?.sync_all()
}

/// The `format_version` of a configuration document, if it has one.
fn config_format(path: &Path) -> Option<u64> {
    let text = fs::read(path).ok()?;
    serde_json::from_slice::<serde_json::Value>(&text)
        .ok()?
        .get("format_version")?
        .as_u64()
}

/// The update history kept next to the transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// Versions that failed and were rolled back.
    pub failed: Vec<String>,
    /// The last version installed successfully.
    pub installed: Option<String>,
    /// The latest outcome, shown once in the interface.
    pub last_message: Option<String>,
}

impl History {
    /// Reads the history (defaults when absent or unreadable).
    pub fn load(updates: &Path) -> Self {
        fs::read(updates.join(HISTORY_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Returns the latest outcome once, removing it from the history.
    pub fn take_message(updates: &Path) -> Option<String> {
        let mut history = Self::load(updates);
        let message = history.last_message.take()?;
        let _ = history.save(updates);
        Some(message)
    }

    /// Writes the history.
    pub fn save(&self, updates: &Path) -> io::Result<()> {
        write_atomic(
            &updates.join(HISTORY_FILE),
            &serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )
    }

    fn record(updates: &Path, outcome: &Outcome) {
        let mut history = Self::load(updates);
        match outcome {
            Outcome::Completed(version) => {
                // The restarted application announces a successful update itself.
                history.installed = Some(version.clone());
                history.failed.retain(|failed| failed != version);
            }
            Outcome::RolledBack { version, reason } => {
                if !history.failed.contains(version) {
                    history.failed.push(version.clone());
                }
                history.last_message = Some(format!("Update to {version} was rolled back: {reason}"));
            }
            Outcome::NotApplied { version, reason } => {
                history.last_message = Some(format!("Update to {version} was not installed: {reason}"));
            }
            Outcome::Installed(_) | Outcome::AwaitingConfirmation(_) => return,
        }
        if let Err(error) = history.save(updates) {
            tracing::warn!(%error, "the update history could not be saved");
        }
    }
}

/// Runs a prepared transaction (the external updater process).
pub fn apply(path: &Path, system: &mut dyn System) -> Result<Outcome, TransactionError> {
    let mut transaction = Transaction::load(path)?;
    if transaction.phase != Phase::Prepared {
        return Err(TransactionError::Phase(transaction.phase));
    }
    let updates = path.parent().unwrap_or_else(|| Path::new(".")).to_owned();
    if !system.wait_for_release(&transaction.instance_lock, EXIT_TIMEOUT) {
        // The application is still running: change nothing and start nothing.
        return not_applied(&mut transaction, path, None, "ScreenGlow did not exit".into());
    }
    if let Err(reason) = preflight(&transaction, path, system) {
        remove_new_files(&transaction);
        return not_applied(&mut transaction, path, Some(system), reason);
    }
    transaction.phase = Phase::Replacing;
    transaction.save(path)?;
    if let Err(error) = swap(&mut transaction, path) {
        return Ok(roll_back_and_restart(
            &mut transaction,
            path,
            system,
            &format!("cannot replace files: {error}"),
        ));
    }
    transaction.phase = Phase::Replaced;
    transaction.save(path)?;
    let cli = transaction.app_dir.join(&transaction.cli);
    let failure = match system.self_test(&cli, transaction.profile.config_root.as_deref()) {
        Ok(version) if version == transaction.to_version => None,
        Ok(version) => Some(format!("the new program reports version {version}")),
        Err(reason) => Some(format!("the new version failed its self-test: {reason}")),
    };
    if let Some(reason) = failure {
        return Ok(roll_back_and_restart(&mut transaction, path, system, &reason));
    }
    let outcome = restart_and_confirm(&mut transaction, path, system)?;
    History::record(&updates, &outcome);
    Ok(outcome)
}

/// Records a transaction that changed nothing; restarts the previous version when asked.
fn not_applied(
    transaction: &mut Transaction,
    path: &Path,
    system: Option<&mut dyn System>,
    reason: String,
) -> Result<Outcome, TransactionError> {
    transaction.phase = Phase::Failed;
    transaction.message = Some(reason.clone());
    transaction.save(path)?;
    if let Some(system) = system {
        restart_previous(transaction, system);
    }
    let outcome = Outcome::NotApplied {
        version: transaction.to_version.clone(),
        reason,
    };
    if let Some(updates) = path.parent() {
        History::record(updates, &outcome);
    }
    Ok(outcome)
}

/// Checks the folder and free space, snapshots the profile and copies the new files in.
fn preflight(transaction: &Transaction, path: &Path, system: &dyn System) -> Result<(), String> {
    if !system.writable(&transaction.app_dir) {
        return Err(format!(
            "the program folder {} is read-only; replace the files manually with the verified download",
            transaction.app_dir.display()
        ));
    }
    let needed = transaction.files.iter().map(|file| file.size).sum::<u64>() + SPACE_MARGIN;
    match system.available_space(&transaction.app_dir) {
        Ok(available) if available < needed => {
            return Err(format!(
                "not enough free space ({} MiB needed)",
                needed.div_ceil(1024 * 1024)
            ));
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "free space unknown"),
    }
    snapshot_profile(transaction, path)
        .map_err(|error| format!("cannot back up the configuration: {error}"))?;
    copy_in(transaction).map_err(|error| format!("cannot copy the new files: {error}"))
}

/// Starts the new version and waits for its confirmation (or stops at `Installed`).
fn restart_and_confirm(
    transaction: &mut Transaction,
    path: &Path,
    system: &mut dyn System,
) -> Result<Outcome, TransactionError> {
    let Some(mut arguments) = transaction.restart.clone() else {
        transaction.phase = Phase::Installed;
        transaction.save(path)?;
        return Ok(Outcome::Installed(transaction.to_version.clone()));
    };
    transaction.phase = Phase::Launched;
    transaction.save(path)?;
    arguments.extend(["--update-confirm".to_owned(), path.display().to_string()]);
    let mut process = match system.launch(&transaction.app_dir.join(&transaction.gui), &arguments) {
        Ok(process) => process,
        Err(error) => {
            let reason = format!("the new version could not start: {error}");
            return Ok(roll_back_and_restart(transaction, path, system, &reason));
        }
    };
    let confirmed =
        |path: &Path| Transaction::load(path).is_ok_and(|current| current.phase == Phase::Confirmed);
    let poll = Duration::from_millis(250);
    let mut remaining = CONFIRM_TIMEOUT.as_millis() / poll.as_millis();
    loop {
        if confirmed(path) {
            return Ok(complete(Transaction::load(path)?, path));
        }
        if let Some(success) = process.exited() {
            // A last look: the program may have confirmed just before exiting.
            if confirmed(path) {
                return Ok(complete(Transaction::load(path)?, path));
            }
            let reason = if success {
                "the new version exited before it finished starting"
            } else {
                "the new version failed to start"
            };
            return Ok(roll_back_and_restart(transaction, path, system, reason));
        }
        if remaining == 0 {
            return Ok(Outcome::AwaitingConfirmation(transaction.to_version.clone()));
        }
        remaining -= 1;
        system.sleep(poll);
    }
}

fn snapshot_profile(transaction: &Transaction, path: &Path) -> io::Result<()> {
    let snapshot = Transaction::snapshot_dir(path);
    let _ = fs::remove_dir_all(&snapshot);
    fs::create_dir_all(&snapshot)?;
    for (source, name) in [
        (&transaction.profile.config, "config.json"),
        (&transaction.profile.state, "state.json"),
    ] {
        match fs::copy(source, snapshot.join(name)) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn copy_in(transaction: &Transaction) -> io::Result<()> {
    for file in &transaction.files {
        copy_verified(
            &transaction.staging.join(&file.path),
            &transaction.app_dir.join(Transaction::new_name(&file.path)),
            file,
        )?;
    }
    Ok(())
}

fn remove_new_files(transaction: &Transaction) {
    for file in &transaction.files {
        let _ = fs::remove_file(transaction.app_dir.join(Transaction::new_name(&file.path)));
    }
}

#[cfg(test)]
thread_local! {
    /// Simulated power loss: the number of file system steps `swap` may still take.
    static CRASH_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// One durable step of the swap; tests stop the swap here to simulate an interruption.
#[cfg_attr(
    not(test),
    expect(
        clippy::unnecessary_wraps,
        reason = "only tests simulate an interruption here"
    )
)]
fn step() -> io::Result<()> {
    #[cfg(test)]
    if let Some(remaining) = CRASH_AFTER.get() {
        if remaining == 0 {
            return Err(io::Error::other("simulated interruption"));
        }
        CRASH_AFTER.set(Some(remaining - 1));
    }
    Ok(())
}

fn swap(transaction: &mut Transaction, path: &Path) -> io::Result<()> {
    for file in transaction.files.clone() {
        let target = transaction.app_dir.join(&file.path);
        let old = transaction.app_dir.join(Transaction::old_name(&file.path));
        let had_previous = fs::symlink_metadata(&target).is_ok();
        // Record the intent first: an interruption between the two renames is recoverable.
        transaction.swapped.push(Swapped {
            name: file.path.clone(),
            had_previous,
        });
        step()?;
        transaction
            .save(path)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if had_previous {
            step()?;
            let _ = fs::remove_file(&old);
            fs::rename(&target, &old)?;
        }
        step()?;
        fs::rename(
            transaction.app_dir.join(Transaction::new_name(&file.path)),
            &target,
        )?;
    }
    Ok(())
}

/// Restores the previous files and, if needed, a configuration the previous version reads.
pub fn rollback(transaction: &mut Transaction, path: &Path, reason: &str) -> Outcome {
    let mut problems = Vec::new();
    for swapped in transaction.swapped.iter().rev() {
        let target = transaction.app_dir.join(&swapped.name);
        let old = transaction.app_dir.join(Transaction::old_name(&swapped.name));
        let result = if swapped.had_previous {
            if fs::symlink_metadata(&old).is_ok() {
                fs::rename(&old, &target)
            } else {
                // The rename aside never happened; the previous file is still in place.
                Ok(())
            }
        } else {
            match fs::remove_file(&target) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        };
        if let Err(error) = result {
            problems.push(format!("{}: {error}", swapped.name));
        }
    }
    remove_new_files(transaction);
    restore_compatible_config(transaction, path);
    transaction.phase = Phase::RolledBack;
    let reason = if problems.is_empty() {
        reason.to_owned()
    } else {
        format!("{reason}; could not restore {}", problems.join(", "))
    };
    transaction.message = Some(reason.clone());
    let _ = transaction.save(path);
    let outcome = Outcome::RolledBack {
        version: transaction.to_version.clone(),
        reason,
    };
    if let Some(updates) = path.parent() {
        History::record(updates, &outcome);
    }
    outcome
}

/// Moves a configuration written in a format the previous version cannot read to the
/// backups folder and restores the pre-update snapshot; compatible edits are kept.
fn restore_compatible_config(transaction: &Transaction, path: &Path) {
    let profile = &transaction.profile;
    let Some(current) = config_format(&profile.config) else {
        return;
    };
    if current <= profile.config_format {
        return;
    }
    let snapshot = Transaction::snapshot_dir(path).join("config.json");
    if !snapshot.exists() {
        tracing::warn!("no pre-update configuration snapshot to restore");
        return;
    }
    let _ = fs::create_dir_all(&profile.backups);
    let mut aside = profile
        .backups
        .join(format!("config.rollback-from-{}.json", transaction.to_version));
    let mut index = 1;
    while aside.exists() {
        aside = profile.backups.join(format!(
            "config.rollback-from-{}.{index}.json",
            transaction.to_version
        ));
        index += 1;
    }
    match fs::copy(&profile.config, &aside).and_then(|_| fs::copy(&snapshot, &profile.config)) {
        Ok(_) => tracing::info!(kept = %aside.display(), "restored the pre-update configuration"),
        Err(error) => tracing::warn!(%error, "the pre-update configuration could not be restored"),
    }
}

fn roll_back_and_restart(
    transaction: &mut Transaction,
    path: &Path,
    system: &mut dyn System,
    reason: &str,
) -> Outcome {
    let outcome = rollback(transaction, path, reason);
    restart_previous(transaction, system);
    outcome
}

/// Starts the previous version again after a restart-update that did not happen.
fn restart_previous(transaction: &Transaction, system: &mut dyn System) {
    if let Some(arguments) = &transaction.restart
        && let Err(error) = system.launch(&transaction.app_dir.join(&transaction.gui), arguments)
    {
        tracing::warn!(%error, "the previous version could not be restarted");
    }
}

/// Removes backups and staging files after a confirmed start.
fn complete(mut transaction: Transaction, path: &Path) -> Outcome {
    for swapped in &transaction.swapped {
        let old = transaction.app_dir.join(Transaction::old_name(&swapped.name));
        if let Err(error) = fs::remove_file(&old)
            && error.kind() != io::ErrorKind::NotFound
        {
            // Windows keeps a file that is still running; a later start removes it.
            tracing::warn!(%error, file = %old.display(), "an old program file remains");
        }
    }
    let _ = fs::remove_dir_all(&transaction.staging);
    let _ = fs::remove_dir_all(Transaction::snapshot_dir(path));
    transaction.phase = Phase::Completed;
    let _ = transaction.save(path);
    let _ = fs::remove_file(path);
    Outcome::Completed(transaction.to_version)
}

/// Called by the restarted application once it started successfully.
///
/// Returns the outcome when this call finished the transaction (no updater is waiting).
pub fn confirm(
    path: &Path,
    running_version: &str,
    updater_active: bool,
) -> Result<Option<Outcome>, TransactionError> {
    let mut transaction = Transaction::load(path)?;
    if transaction.to_version != running_version {
        return Err(TransactionError::Corrupt(format!(
            "confirmation of {} by version {running_version}",
            transaction.to_version
        )));
    }
    match transaction.phase {
        Phase::Launched | Phase::Installed | Phase::Replaced => {}
        phase => return Err(TransactionError::Phase(phase)),
    }
    transaction.phase = Phase::Confirmed;
    transaction.save(path)?;
    if updater_active {
        return Ok(None);
    }
    let outcome = complete(transaction, path);
    if let Some(updates) = path.parent() {
        History::record(updates, &outcome);
    }
    Ok(Some(outcome))
}

/// Finishes or reverts a transaction left by an interrupted update, at application start.
///
/// Must not be called while an updater holds [`UPDATER_LOCK`].
pub fn recover(updates: &Path, running_version: &str) -> Option<Outcome> {
    let path = updates.join(TRANSACTION_FILE);
    let mut transaction = match Transaction::load(&path) {
        Ok(transaction) => transaction,
        Err(TransactionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(%error, "discarding an unreadable update transaction");
            let _ = fs::rename(&path, updates.join("transaction.damaged.json"));
            return None;
        }
    };
    let outcome = match transaction.phase {
        Phase::Prepared | Phase::Failed | Phase::Completed | Phase::RolledBack => {
            // An updater stopped while copying leaves `.sg-update-new` files; nothing else
            // changed, so they are only removed.
            remove_new_files(&transaction);
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir_all(Transaction::snapshot_dir(&path));
            return None;
        }
        Phase::Replacing => rollback(&mut transaction, &path, "the update was interrupted"),
        Phase::Replaced | Phase::Installed | Phase::Launched | Phase::Confirmed
            if running_version == transaction.to_version =>
        {
            let outcome = complete(transaction, &path);
            History::record(updates, &outcome);
            outcome
        }
        Phase::Replaced | Phase::Installed | Phase::Launched | Phase::Confirmed => rollback(
            &mut transaction,
            &path,
            &format!("version {running_version} started instead of the update"),
        ),
    };
    if matches!(outcome, Outcome::RolledBack { .. }) {
        let _ = fs::remove_file(&path);
    }
    let _ = fs::remove_dir_all(Transaction::snapshot_dir(&path));
    Some(outcome)
}

/// The real operating system.
#[derive(Debug, Default)]
pub struct OsSystem;

struct Child(std::process::Child);

impl Launched for Child {
    fn exited(&mut self) -> Option<bool> {
        match self.0.try_wait() {
            Ok(Some(status)) => Some(status.success()),
            Ok(None) => None,
            Err(_) => Some(false),
        }
    }
}

/// Prepares a command that never opens a console window and survives its parent.
fn detached(program: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.stdin(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`.
        const FLAGS: u32 = 0x0800_0000 | 0x0000_0200;
        command.creation_flags(FLAGS);
    }
    command
}

/// Starts `program` with `arguments` detached from this process (own process group, no
/// console window), for example the external updater.
pub fn spawn_detached(program: &Path, arguments: &[std::ffi::OsString]) -> io::Result<()> {
    detached(program)
        .args(arguments)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

impl System for OsSystem {
    fn wait_for_release(&mut self, lock: &Path, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let free = match fs::OpenOptions::new().read(true).write(true).open(lock) {
                Ok(file) => file.try_lock().is_ok(),
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            };
            if free {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn available_space(&self, directory: &Path) -> io::Result<u64> {
        crate::disk::available_space(directory)
    }

    fn writable(&self, directory: &Path) -> bool {
        crate::disk::writable(directory)
    }

    fn self_test(&mut self, cli: &Path, config_root: Option<&Path>) -> Result<String, String> {
        let mut command = detached(cli);
        command.arg("--update-self-test");
        if let Some(root) = config_root {
            command.arg("--config-root").arg(root);
        }
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let deadline = Instant::now() + Duration::from_mins(1);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("timed out".into());
                }
                Err(error) => return Err(error.to_string()),
            }
        };
        let mut output = String::new();
        if let Some(stdout) = child.stdout.take() {
            let _ = stdout.take(4096).read_to_string(&mut output);
        }
        if !status.success() {
            return Err(format!("exit status {status}: {}", output.trim()));
        }
        output
            .lines()
            .find_map(|line| line.strip_prefix("ScreenGlow "))
            .map(|version| version.trim().to_owned())
            .ok_or_else(|| "no version reported".to_owned())
    }

    fn launch(&mut self, program: &Path, arguments: &[String]) -> io::Result<Box<dyn Launched>> {
        let child = detached(program)
            .args(arguments)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(Box::new(Child(child)))
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[cfg(test)]
mod tests;
