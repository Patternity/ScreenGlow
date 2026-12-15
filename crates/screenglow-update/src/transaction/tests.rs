use std::sync::{Arc, Mutex};

use super::*;

/// What the restarted program does in a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// Confirms after the given number of polls.
    Confirms(u32),
    /// Exits with a failure before confirming.
    Crashes,
    /// Writes a configuration in format 4, then crashes.
    MigratesThenCrashes,
    /// Never confirms and never exits.
    Hangs,
}

#[derive(Debug)]
struct Fake {
    released: bool,
    writable: bool,
    space: u64,
    self_test: Result<String, String>,
    start: Start,
    launches: Arc<Mutex<Vec<Vec<String>>>>,
    transaction: PathBuf,
    config: PathBuf,
}

struct FakeProcess {
    start: Start,
    polls: u32,
    transaction: PathBuf,
    config: PathBuf,
    version: String,
}

impl Launched for FakeProcess {
    fn exited(&mut self) -> Option<bool> {
        self.polls += 1;
        match self.start {
            Start::Confirms(after) if self.polls >= after => {
                confirm(&self.transaction, &self.version, true).expect("confirmed");
                None
            }
            Start::Confirms(_) | Start::Hangs => None,
            Start::Crashes => Some(false),
            Start::MigratesThenCrashes => {
                fs::write(&self.config, r#"{"format_version":4,"brightness":0.2}"#).expect("migrated");
                Some(false)
            }
        }
    }
}

impl System for Fake {
    fn wait_for_release(&mut self, _lock: &Path, _timeout: Duration) -> bool {
        self.released
    }

    fn available_space(&self, _directory: &Path) -> io::Result<u64> {
        Ok(self.space)
    }

    fn writable(&self, _directory: &Path) -> bool {
        self.writable
    }

    fn self_test(&mut self, _cli: &Path, _config_root: Option<&Path>) -> Result<String, String> {
        self.self_test.clone()
    }

    fn launch(&mut self, _program: &Path, arguments: &[String]) -> io::Result<Box<dyn Launched>> {
        self.launches.lock().expect("launches").push(arguments.to_vec());
        let confirming = arguments.iter().any(|argument| argument == "--update-confirm");
        Ok(Box::new(FakeProcess {
            start: if confirming { self.start } else { Start::Hangs },
            polls: 0,
            transaction: self.transaction.clone(),
            config: self.config.clone(),
            version: "0.2.0".into(),
        }))
    }

    fn sleep(&mut self, _duration: Duration) {}
}

/// A program folder with version 0.1.0, a user's own file, a profile and staged 0.2.0 files.
struct Setup {
    root: PathBuf,
    app: PathBuf,
    updates: PathBuf,
    transaction: PathBuf,
    profile: ProfileFiles,
    credential: PathBuf,
    autostart: PathBuf,
}

const OLD: [(&str, &str); 3] = [
    ("screenglow", "gui 0.1.0"),
    ("screenglow-cli", "cli 0.1.0"),
    ("README.txt", "readme 0.1.0"),
];
const NEW: [(&str, &str); 4] = [
    ("screenglow", "gui 0.2.0"),
    ("screenglow-cli", "cli 0.2.0"),
    ("README.txt", "readme 0.2.0"),
    ("LICENSE.txt", "license"),
];
const CONFIG: &str = r#"{"format_version":3,"room":{"width":6.0}}"#;
/// Application state with a light the user switched off (device power intent).
const STATE: &str = r#"{"format_version":1,"lighting_running":true,"powered_off":[{"transport":"ble","value":"02:00:00:00:00:09"}]}"#;

fn setup(name: &str, restart: bool) -> Setup {
    let root = std::env::temp_dir().join(format!("screenglow update {name} ✓ {}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let app = root.join("Program Files ✓").join("ScreenGlow");
    let updates = root.join("state").join("updates");
    let staging = updates.join("0.2.0").join("staging");
    for directory in [
        &app,
        &staging,
        &root.join("config").join("backups"),
        &root.join("state").join("credentials"),
    ] {
        fs::create_dir_all(directory).expect("directory");
    }
    for (name, text) in OLD {
        fs::write(app.join(name), text).expect("old file");
    }
    fs::write(app.join("notes.txt"), "the user's own file").expect("user file");
    for (name, text) in NEW {
        fs::write(staging.join(name), text).expect("new file");
    }
    let profile = ProfileFiles {
        config: root.join("config").join("config.json"),
        state: root.join("state").join("state.json"),
        backups: root.join("config").join("backups"),
        config_format: 3,
        config_root: None,
    };
    fs::write(&profile.config, CONFIG).expect("config");
    fs::write(&profile.state, STATE).expect("state");
    let credential = root.join("state").join("credentials").join("sglp-token");
    fs::write(&credential, "a".repeat(64)).expect("token");
    let autostart = root.join("config").join("screenglow.desktop");
    fs::write(
        &autostart,
        format!("Exec=\"{}\" --autostart\n", app.join("screenglow").display()),
    )
    .expect("entry");
    let transaction = updates.join(TRANSACTION_FILE);
    Transaction {
        from_version: "0.1.0".into(),
        to_version: "0.2.0".into(),
        app_dir: app.clone(),
        staging,
        files: NEW
            .iter()
            .map(|(name, text)| DistFile {
                path: (*name).into(),
                size: text.len() as u64,
                sha256: crate::sha256_hex(text.as_bytes()),
                executable: name.starts_with("screenglow"),
            })
            .collect(),
        gui: "screenglow".into(),
        cli: "screenglow-cli".into(),
        profile: profile.clone(),
        restart: restart.then(|| vec!["--start".to_owned()]),
        instance_lock: root.join("instance.lock"),
        phase: Phase::Prepared,
        swapped: Vec::new(),
        message: None,
    }
    .save(&transaction)
    .expect("prepared");
    Setup {
        root,
        app,
        updates,
        transaction,
        profile,
        credential,
        autostart,
    }
}

impl Setup {
    fn system(&self, start: Start) -> (Fake, Arc<Mutex<Vec<Vec<String>>>>) {
        let launches = Arc::new(Mutex::new(Vec::new()));
        (
            Fake {
                released: true,
                writable: true,
                space: u64::MAX,
                self_test: Ok("0.2.0".into()),
                start,
                launches: Arc::clone(&launches),
                transaction: self.transaction.clone(),
                config: self.profile.config.clone(),
            },
            launches,
        )
    }

    fn program(&self) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = fs::read_dir(&self.app)
            .expect("list")
            .map(|entry| {
                let entry = entry.expect("entry");
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(entry.path()).unwrap_or_default(),
                )
            })
            .collect();
        files.sort();
        files
    }

    fn assert_version(&self, files: &[(&str, &str)]) {
        let mut expected: Vec<(String, String)> = files
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect();
        expected.push(("notes.txt".into(), "the user's own file".into()));
        expected.sort();
        assert_eq!(self.program(), expected, "exactly these files, no leftovers");
    }

    fn assert_profile_untouched(&self) {
        assert_eq!(fs::read_to_string(&self.profile.config).expect("config"), CONFIG);
        assert_eq!(
            fs::read_to_string(&self.profile.state).expect("state"),
            STATE,
            "power intent kept"
        );
        assert_eq!(
            fs::read_to_string(&self.credential).expect("token"),
            "a".repeat(64)
        );
        let entry = fs::read_to_string(&self.autostart).expect("autostart");
        assert!(entry.contains(&self.app.join("screenglow").display().to_string()));
        assert!(
            self.app.join("screenglow").is_file(),
            "the registered program still exists"
        );
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_successful_update_replaces_only_distribution_files_and_restarts() {
    let setup = setup("success", true);
    let (mut system, launches) = setup.system(Start::Confirms(3));
    let outcome = apply(&setup.transaction, &mut system).expect("applied");
    assert_eq!(outcome, Outcome::Completed("0.2.0".into()));
    setup.assert_version(&NEW);
    setup.assert_profile_untouched();
    let launches = launches.lock().expect("launches").clone();
    assert_eq!(launches.len(), 1);
    assert_eq!(
        launches[0][0], "--start",
        "the previous lighting state is restored"
    );
    assert_eq!(launches[0][1], "--update-confirm");
    assert!(!setup.transaction.exists(), "the transaction is finished");
    assert!(
        !setup.updates.join("0.2.0").join("staging").exists(),
        "staging is cleaned up"
    );
    let history = History::load(&setup.updates);
    assert_eq!(history.installed.as_deref(), Some("0.2.0"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |name: &str| {
            fs::metadata(setup.app.join(name))
                .expect("mode")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(
            (mode("screenglow"), mode("screenglow-cli"), mode("LICENSE.txt")),
            (0o755, 0o755, 0o644)
        );
    }
    // A finished transaction is never applied again.
    assert!(apply(&setup.transaction, &mut system).is_err());
}

#[test]
fn a_failed_self_test_restores_the_previous_version() {
    let setup = setup("self-test", true);
    let (mut system, launches) = setup.system(Start::Confirms(1));
    system.self_test = Err("exit status 101".into());
    let outcome = apply(&setup.transaction, &mut system).expect("applied");
    assert!(
        matches!(outcome, Outcome::RolledBack { ref version, .. } if version == "0.2.0"),
        "{outcome:?}"
    );
    setup.assert_version(&OLD);
    setup.assert_profile_untouched();
    assert_eq!(
        launches.lock().expect("launches").clone(),
        [vec!["--start".to_owned()]],
        "the previous version is restarted without a confirmation request"
    );
    assert_eq!(History::load(&setup.updates).failed, ["0.2.0"]);
    // A version reporting the wrong number is rejected too.
    let setup = setup_again("self-test-version");
    let (mut system, _) = setup.system(Start::Confirms(1));
    system.self_test = Ok("0.1.0".into());
    assert!(matches!(
        apply(&setup.transaction, &mut system),
        Ok(Outcome::RolledBack { .. })
    ));
    setup.assert_version(&OLD);
}

fn setup_again(name: &str) -> Setup {
    setup(name, true)
}

#[test]
fn a_crashing_new_version_is_rolled_back_and_the_old_one_restarted() {
    let setup = setup("crash", true);
    let (mut system, launches) = setup.system(Start::Crashes);
    assert!(matches!(
        apply(&setup.transaction, &mut system),
        Ok(Outcome::RolledBack { .. })
    ));
    setup.assert_version(&OLD);
    setup.assert_profile_untouched();
    assert_eq!(
        launches.lock().expect("launches").len(),
        2,
        "new version, then the previous one"
    );
}

#[test]
fn a_rollback_restores_a_configuration_the_old_version_can_read() {
    let setup = setup("config", true);
    let (mut system, _) = setup.system(Start::MigratesThenCrashes);
    assert!(matches!(
        apply(&setup.transaction, &mut system),
        Ok(Outcome::RolledBack { .. })
    ));
    assert_eq!(fs::read_to_string(&setup.profile.config).expect("config"), CONFIG);
    let kept = setup.profile.backups.join("config.rollback-from-0.2.0.json");
    assert_eq!(
        fs::read_to_string(kept).expect("newer document kept"),
        r#"{"format_version":4,"brightness":0.2}"#
    );
}

#[test]
fn compatible_configuration_edits_survive_a_rollback() {
    let setup = setup("config-edit", true);
    let edited = r#"{"format_version":3,"room":{"width":7.0}}"#;
    // The user edited the room in the new version before it crashed; format 3 is readable.
    let path = setup.transaction.clone();
    let mut transaction = Transaction::load(&path).expect("load");
    transaction.restart = Some(Vec::new());
    transaction.save(&path).expect("save");
    snapshot_profile(&transaction, &path).expect("snapshot");
    fs::write(&setup.profile.config, edited).expect("edit");
    let mut transaction = Transaction::load(&path).expect("load");
    rollback(&mut transaction, &path, "test");
    assert_eq!(fs::read_to_string(&setup.profile.config).expect("config"), edited);
}

/// Version 0.1.0 and this version write configuration format 4, so a rollback keeps the newer
/// document. Lights of drivers that 0.1.0 does not know are stored in a form it keeps and never
/// operates; `screenglow-core/tests/v0_1_0_compatibility.rs` checks that part.
#[test]
fn a_rollback_to_v0_1_0_keeps_lights_of_newer_drivers() {
    const CORE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../screenglow-core/tests/fixtures/v0.1.0"
    );
    let fixture = |name: &str| fs::read_to_string(Path::new(CORE).join(name)).expect("fixture");
    for room in ["", "newer-drivers/"] {
        let setup = setup(&format!("drivers {}", room.len()), true);
        let path = setup.transaction.clone();
        let mut transaction = Transaction::load(&path).expect("load");
        transaction.profile.config_format = 4;
        fs::write(&setup.profile.config, fixture("config.json")).expect("config before the update");
        fs::write(&setup.profile.state, fixture("state.json")).expect("state before the update");
        snapshot_profile(&transaction, &path).expect("snapshot");
        // The new version ran, the user may have added lights, and then it failed.
        let (config, state) = (
            fixture(&format!("{room}config.json")),
            fixture(&format!("{room}state.json")),
        );
        fs::write(&setup.profile.config, &config).expect("config");
        fs::write(&setup.profile.state, &state).expect("state");
        rollback(&mut transaction, &path, "test");
        assert_eq!(fs::read_to_string(&setup.profile.config).expect("config"), config);
        assert_eq!(fs::read_to_string(&setup.profile.state).expect("state"), state);
        assert_eq!(
            fs::read_dir(&setup.profile.backups).expect("backups").count(),
            0,
            "nothing had to be set aside"
        );
    }
}

#[test]
fn preconditions_leave_everything_unchanged() {
    for (label, configure) in [
        (
            "read-only",
            Box::new(|fake: &mut Fake| fake.writable = false) as Box<dyn Fn(&mut Fake)>,
        ),
        ("no space", Box::new(|fake: &mut Fake| fake.space = 1024)),
    ] {
        let setup = setup(label, true);
        let (mut system, launches) = setup.system(Start::Confirms(1));
        configure(&mut system);
        let outcome = apply(&setup.transaction, &mut system).expect("applied");
        assert!(
            matches!(outcome, Outcome::NotApplied { .. }),
            "{label}: {outcome:?}"
        );
        setup.assert_version(&OLD);
        setup.assert_profile_untouched();
        assert_eq!(
            launches.lock().expect("launches").len(),
            1,
            "{label}: the old version restarts"
        );
        assert!(
            History::load(&setup.updates).failed.is_empty(),
            "{label}: not a failed version"
        );
    }
    let setup = setup("still-running", true);
    let (mut system, launches) = setup.system(Start::Confirms(1));
    system.released = false;
    assert!(matches!(
        apply(&setup.transaction, &mut system),
        Ok(Outcome::NotApplied { .. })
    ));
    setup.assert_version(&OLD);
    assert!(
        launches.lock().expect("launches").is_empty(),
        "a second instance is never started"
    );
}

#[test]
fn an_unconfirmed_start_is_left_for_the_next_launch() {
    let setup = setup("hang", true);
    let (mut system, _) = setup.system(Start::Hangs);
    assert_eq!(
        apply(&setup.transaction, &mut system).expect("applied"),
        Outcome::AwaitingConfirmation("0.2.0".into())
    );
    // The new files run; the previous ones are kept until the start is confirmed.
    assert_eq!(
        fs::read_to_string(setup.app.join("screenglow")).expect("new"),
        "gui 0.2.0"
    );
    assert!(setup.app.join(".screenglow.sg-update-old").exists());
    let outcome = confirm(&setup.transaction, "0.2.0", false).expect("confirmed");
    assert_eq!(outcome, Some(Outcome::Completed("0.2.0".into())));
    setup.assert_version(&NEW);
}

#[test]
fn install_on_quit_is_confirmed_or_reverted_at_the_next_start() {
    let setup = setup("install", false);
    let (mut system, launches) = setup.system(Start::Confirms(1));
    assert_eq!(
        apply(&setup.transaction, &mut system).expect("applied"),
        Outcome::Installed("0.2.0".into())
    );
    assert!(launches.lock().expect("launches").is_empty(), "no restart");
    assert_eq!(
        recover(&setup.updates, "0.2.0"),
        Some(Outcome::Completed("0.2.0".into()))
    );
    setup.assert_version(&NEW);
    assert_eq!(recover(&setup.updates, "0.2.0"), None, "nothing left to recover");

    let setup = setup_install_again("install-old");
    let (mut system, _) = setup.system(Start::Confirms(1));
    apply(&setup.transaction, &mut system).expect("applied");
    assert!(matches!(
        recover(&setup.updates, "0.1.0"),
        Some(Outcome::RolledBack { .. })
    ));
    setup.assert_version(&OLD);
}

fn setup_install_again(name: &str) -> Setup {
    setup(name, false)
}

#[test]
fn an_interrupted_swap_is_reverted_at_the_next_start() {
    let setup = setup("interrupted", true);
    let path = setup.transaction.clone();
    let mut transaction = Transaction::load(&path).expect("load");
    copy_in(&transaction).expect("copied");
    transaction.phase = Phase::Replacing;
    // Power is lost after the first file was swapped and the second was moved aside.
    transaction.swapped = vec![
        Swapped {
            name: "screenglow".into(),
            had_previous: true,
        },
        Swapped {
            name: "screenglow-cli".into(),
            had_previous: true,
        },
    ];
    transaction.save(&path).expect("save");
    fs::rename(
        setup.app.join("screenglow"),
        setup.app.join(".screenglow.sg-update-old"),
    )
    .expect("aside");
    fs::rename(
        setup.app.join(".screenglow.sg-update-new"),
        setup.app.join("screenglow"),
    )
    .expect("in place");
    fs::rename(
        setup.app.join("screenglow-cli"),
        setup.app.join(".screenglow-cli.sg-update-old"),
    )
    .expect("aside");
    let outcome = recover(&setup.updates, "0.1.0").expect("recovered");
    assert!(matches!(outcome, Outcome::RolledBack { .. }), "{outcome:?}");
    setup.assert_version(&OLD);
    assert!(!path.exists());
}

#[test]
fn damaged_or_stale_transactions_never_block_a_start() {
    let setup = setup("damaged", true);
    fs::write(&setup.transaction, "{ not json").expect("damage");
    assert_eq!(recover(&setup.updates, "0.1.0"), None);
    assert!(setup.updates.join("transaction.damaged.json").exists());
    let setup = setup_again("prepared");
    assert_eq!(
        recover(&setup.updates, "0.1.0"),
        None,
        "an unapplied preparation is discarded"
    );
    assert!(!setup.transaction.exists());
    setup.assert_version(&OLD);
}

#[test]
fn the_updater_waits_for_the_running_instance_to_release_its_lock() {
    let root = std::env::temp_dir().join(format!("screenglow-update-lock-{}", std::process::id()));
    fs::create_dir_all(&root).expect("directory");
    let lock = root.join("instance.lock");
    let file = fs::File::create(&lock).expect("lock file");
    file.lock().expect("locked");
    let mut system = OsSystem;
    assert!(
        !system.wait_for_release(&lock, Duration::from_millis(150)),
        "held"
    );
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(file);
    });
    assert!(
        system.wait_for_release(&lock, Duration::from_secs(5)),
        "released on exit"
    );
    holder.join().expect("holder");
    assert!(system.wait_for_release(&root.join("absent.lock"), Duration::ZERO));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_interruption_at_any_swap_step_recovers_a_working_version() {
    // Three steps per file (record, move aside, move in) for four files, plus completion.
    for crash in 0..=12 {
        let setup = setup(&format!("crash-{crash}"), true);
        let path = setup.transaction.clone();
        let mut transaction = Transaction::load(&path).expect("load");
        copy_in(&transaction).expect("copied");
        transaction.phase = Phase::Replacing;
        transaction.save(&path).expect("save");
        CRASH_AFTER.set(Some(crash));
        let interrupted = swap(&mut transaction, &path).is_err();
        CRASH_AFTER.set(None);
        assert_eq!(interrupted, crash < 11, "crash point {crash}");
        // The next start (still the old program on disk or a mix) restores the old version.
        let outcome = recover(&setup.updates, "0.1.0").expect("recovered");
        assert!(
            matches!(outcome, Outcome::RolledBack { .. }),
            "crash point {crash}: {outcome:?}"
        );
        setup.assert_version(&OLD);
        setup.assert_profile_untouched();
    }
}

#[test]
fn an_interrupted_copy_leaves_no_new_files_behind() {
    let setup = setup("copy-interrupted", true);
    let transaction = Transaction::load(&setup.transaction).expect("load");
    copy_in(&transaction).expect("copied");
    // Power is lost before the swap began: the transaction is still prepared.
    assert_eq!(recover(&setup.updates, "0.1.0"), None);
    setup.assert_version(&OLD);
}
