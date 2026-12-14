//! The external updater with real processes: the console executable applies a prepared
//! transaction to a disposable program folder, runs the new program's self-test, restarts it
//! headless, waits for its confirmation, and rolls back when the new version fails.
//!
//! Linux only, and never against a real installation: every file lives in a temporary
//! profile (`--config-root`) and a temporary program folder.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use screenglow_core::config::ConfigPaths;
use screenglow_update::manifest::DistFile;
use screenglow_update::transaction::{History, Phase, ProfileFiles, TRANSACTION_FILE, Transaction};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CLI: &str = env!("CARGO_BIN_EXE_screenglow-cli");
/// A light the user switched off must stay off across the update.
const STATE: &str = r#"{"format_version":1,"lighting_running":false,"powered_off":[{"transport":"ble","value":"02:00:00:00:00:09"}]}"#;

struct Scenario {
    root: PathBuf,
    app: PathBuf,
    paths: ConfigPaths,
    transaction: PathBuf,
}

impl Drop for Scenario {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn file(path: &Path, executable: bool) -> DistFile {
    let bytes = fs::read(path).expect("staged file");
    DistFile {
        path: path.file_name().expect("name").to_string_lossy().into_owned(),
        size: bytes.len() as u64,
        sha256: screenglow_update::sha256_hex(&bytes),
        executable,
    }
}

/// A program folder with the "old" distribution and a staged "new" one whose console
/// program is `new_cli` (the real program, or a script that fails its self-test).
fn scenario(name: &str, new_cli: Option<&str>, restart: Option<Vec<String>>) -> Scenario {
    let root = std::env::temp_dir().join(format!("sg updater {name} ✓ {}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let app = root.join("Apps with spaces").join("ScreenGlow");
    fs::create_dir_all(&app).expect("program folder");
    for program in ["screenglow", "screenglow-cli"] {
        fs::copy(CLI, app.join(program)).expect("old program");
    }
    fs::write(app.join("README.txt"), "old readme").expect("old readme");
    fs::write(app.join("my-notes.txt"), "the user's file").expect("user file");

    let paths = ConfigPaths::under(&root.join("profile"));
    fs::create_dir_all(paths.config_dir()).expect("config directory");
    fs::write(&paths.config, r#"{"format_version":3,"brightness":0.42}"#).expect("config");
    fs::create_dir_all(&paths.credentials).expect("credentials");
    fs::write(paths.sglp_token(), "b".repeat(64)).expect("token");
    fs::create_dir_all(&paths.state).expect("state directory");
    fs::write(paths.state_file(), STATE).expect("state");
    let staging = paths.updates().join(VERSION).join("staging");
    fs::create_dir_all(&staging).expect("staging");
    fs::copy(CLI, staging.join("screenglow")).expect("new gui");
    match new_cli {
        Some(script) => fs::write(staging.join("screenglow-cli"), script).expect("script"),
        None => fs::copy(CLI, staging.join("screenglow-cli"))
            .map(drop)
            .expect("new cli"),
    }
    fs::set_permissions(staging.join("screenglow-cli"), fs::Permissions::from_mode(0o755)).expect("mode");
    fs::write(staging.join("README.txt"), "new readme").expect("new readme");
    let files = vec![
        file(&staging.join("screenglow"), true),
        file(&staging.join("screenglow-cli"), true),
        file(&staging.join("README.txt"), false),
    ];
    let transaction = paths.updates().join(TRANSACTION_FILE);
    Transaction {
        from_version: "0.0.1".into(),
        to_version: VERSION.into(),
        app_dir: app.clone(),
        staging,
        files,
        gui: "screenglow".into(),
        cli: "screenglow-cli".into(),
        profile: ProfileFiles {
            config: paths.config.clone(),
            state: paths.state_file(),
            backups: paths.backups.clone(),
            config_format: screenglow_core::config::FORMAT_VERSION,
            config_root: Some(root.join("profile")),
        },
        restart,
        instance_lock: paths.state.join("instance-test.lock"),
        phase: Phase::Prepared,
        swapped: Vec::new(),
        message: None,
    }
    .save(&transaction)
    .expect("prepared");
    Scenario {
        root,
        app,
        paths,
        transaction,
    }
}

impl Scenario {
    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", &self.root)
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .current_dir("/");
        command
    }

    /// Runs the updater from a copy outside the program folder, as the application does.
    fn run_updater(&self) -> String {
        fs::create_dir_all(self.root.join("run")).expect("runtime directory");
        fs::set_permissions(self.root.join("run"), fs::Permissions::from_mode(0o700)).expect("mode");
        let updater = self.paths.updates().join("updater").join("screenglow-updater");
        fs::create_dir_all(updater.parent().expect("directory")).expect("updater directory");
        fs::copy(CLI, &updater).expect("updater copy");
        let output = self
            .command(&updater)
            .arg("--apply-update")
            .arg(&self.transaction)
            .arg("--config-root")
            .arg(self.root.join("profile"))
            .output()
            .expect("updater runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::read_to_string(self.paths.logs.join("updater.log")).unwrap_or_default()
    }

    fn listing(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.app)
            .expect("list")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn assert_profile_kept(&self) {
        assert_eq!(
            fs::read_to_string(&self.paths.config).expect("config"),
            r#"{"format_version":3,"brightness":0.42}"#
        );
        assert_eq!(
            fs::read_to_string(self.paths.sglp_token()).expect("token"),
            "b".repeat(64)
        );
        assert_eq!(fs::read_to_string(self.paths.state_file()).expect("state"), STATE);
        assert_eq!(
            fs::read_to_string(self.app.join("my-notes.txt")).expect("user file"),
            "the user's file"
        );
    }
}

#[test]
fn a_headless_restart_confirms_and_completes_the_update() {
    let profile = std::env::temp_dir()
        .join(format!("sg updater restart ✓ {}", std::process::id()))
        .join("profile");
    let restart = ["--headless", "--no-bluetooth", "--seconds", "1", "--config-root"]
        .map(str::to_owned)
        .into_iter()
        .chain([profile.display().to_string()])
        .collect();
    let scenario = scenario("restart", None, Some(restart));
    let log = scenario.run_updater();
    assert!(log.contains("Completed"), "{log}");
    assert_eq!(
        fs::read_to_string(scenario.app.join("README.txt")).expect("readme"),
        "new readme"
    );
    assert_eq!(
        scenario.listing(),
        ["README.txt", "my-notes.txt", "screenglow", "screenglow-cli"]
    );
    let mode = fs::metadata(scenario.app.join("screenglow-cli"))
        .expect("mode")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o755);
    assert!(!scenario.transaction.exists());
    assert_eq!(
        History::load(&scenario.paths.updates()).installed.as_deref(),
        Some(VERSION)
    );
    scenario.assert_profile_kept();
}

#[test]
fn a_failing_self_test_rolls_back_to_the_previous_files() {
    let scenario = scenario("self-test", Some("#!/bin/sh\nexit 1\n"), None);
    let log = scenario.run_updater();
    assert!(log.contains("RolledBack"), "{log}");
    assert_eq!(
        fs::read_to_string(scenario.app.join("README.txt")).expect("readme"),
        "old readme"
    );
    assert_eq!(
        fs::read(scenario.app.join("screenglow-cli")).expect("cli"),
        fs::read(CLI).expect("original"),
        "the previous program is back"
    );
    assert_eq!(
        scenario.listing(),
        ["README.txt", "my-notes.txt", "screenglow", "screenglow-cli"]
    );
    assert_eq!(History::load(&scenario.paths.updates()).failed, [VERSION]);
    scenario.assert_profile_kept();
}

#[test]
fn an_install_on_quit_is_confirmed_by_the_next_start() {
    let scenario = scenario("install", None, None);
    let log = scenario.run_updater();
    assert!(log.contains("Installed"), "{log}");
    assert!(
        scenario.app.join(".screenglow.sg-update-old").exists(),
        "kept until confirmed"
    );
    let output = scenario
        .command(&scenario.app.join("screenglow-cli"))
        .args([
            "--headless",
            "--no-bluetooth",
            "--metrics",
            "--seconds",
            "0.2",
            "--config-root",
        ])
        .arg(scenario.root.join("profile"))
        .output()
        .expect("next start");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("update transaction recovered"), "{stderr}");
    assert_eq!(
        scenario.listing(),
        ["README.txt", "my-notes.txt", "screenglow", "screenglow-cli"]
    );
    scenario.assert_profile_kept();
}

#[test]
fn the_updater_refuses_a_foreign_transaction_file() {
    let scenario = scenario("foreign", None, None);
    let foreign = scenario.root.join("transaction.json");
    fs::copy(&scenario.transaction, &foreign).expect("copy");
    let output = scenario
        .command(Path::new(CLI))
        .arg("--apply-update")
        .arg(&foreign)
        .arg("--config-root")
        .arg(scenario.root.join("profile"))
        .output()
        .expect("runs");
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(scenario.app.join("README.txt")).expect("readme"),
        "old readme"
    );
}

#[test]
fn a_normal_launch_waits_out_a_running_updater_and_never_takes_the_profile() {
    let scenario = scenario("busy", None, None);
    fs::create_dir_all(scenario.root.join("run")).expect("runtime directory");
    fs::set_permissions(scenario.root.join("run"), fs::Permissions::from_mode(0o700)).expect("mode");
    let lock = fs::File::create(scenario.paths.updates().join("updater.lock")).expect("lock");
    lock.lock().expect("updater lock held");
    let started = std::time::Instant::now();
    let output = scenario
        .command(Path::new(CLI))
        .args([
            "--headless",
            "--no-bluetooth",
            "--seconds",
            "0.2",
            "--config-root",
        ])
        .arg(scenario.root.join("profile"))
        .output()
        .expect("runs");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("being updated"));
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(9),
        "it waited for the updater"
    );
    assert!(
        !scenario.paths.logs.join("screenglow.log").exists(),
        "no instance started: nothing was logged, migrated or connected"
    );
    // Once the updater is gone, the same launch starts normally.
    drop(lock);
    let output = scenario
        .command(Path::new(CLI))
        .args([
            "--headless",
            "--no-bluetooth",
            "--seconds",
            "0.2",
            "--config-root",
        ])
        .arg(scenario.root.join("profile"))
        .output()
        .expect("runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(scenario.paths.logs.join("screenglow.log").exists());
    scenario.assert_profile_kept();
}
