//! Installer-free operation: the program runs from any directory, writes nothing next to
//! itself and keeps its settings when the executable moves.
//!
//! Linux only: the test points HOME and the XDG variables at a temporary directory. On
//! Windows the standard locations come from the Known Folder API, which a test cannot
//! redirect without touching the real profile.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn sandbox(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("screenglow relocation {name} ✓ {}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("sandbox");
    root
}

/// Copies the console executable into `directory` and makes the directory read-only.
fn install(directory: &Path) -> PathBuf {
    fs::create_dir_all(directory).expect("install directory");
    let executable = directory.join("screenglow-cli");
    fs::copy(env!("CARGO_BIN_EXE_screenglow-cli"), &executable).expect("copy executable");
    fs::set_permissions(directory, fs::Permissions::from_mode(0o555)).expect("read-only");
    executable
}

/// Runs a short headless session with the standard profile of the sandbox's home.
fn run(executable: &Path, home: &Path, working_directory: &Path, save: bool) -> String {
    let mut command = Command::new(executable);
    command
        .args(["--headless", "--no-bluetooth", "--metrics", "--seconds", "0.3"])
        .current_dir(working_directory)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("XDG_RUNTIME_DIR", home.join("run"));
    if save {
        command.arg("--save");
    }
    let output = command.output().expect("runs");
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    log
}

fn entries(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("list")
        .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn settings_survive_moving_the_executable_out_of_a_read_only_directory() {
    let root = sandbox("move");
    let home = root.join("home");
    fs::create_dir_all(home.join("run")).expect("runtime directory");
    fs::set_permissions(home.join("run"), fs::Permissions::from_mode(0o700)).expect("chmod");
    let legacy = home.join(".config").join("screenglow-rs");
    fs::create_dir_all(&legacy).expect("legacy directory");
    fs::write(
        legacy.join("config.json"),
        r#"{"format_version":3,"brightness":0.42,"room":{"width":7.5,"height":4,"screens":[],"lights":[]}}"#,
    )
    .expect("legacy configuration");

    let first_place = root.join("Apps with spaces").join("Свет ✓");
    let executable = install(&first_place);
    let log = run(&executable, &home, Path::new("/"), true);
    assert!(log.contains("legacy configuration migrated"), "{log}");
    let config = home.join(".config").join("screenglow").join("config.json");
    let saved = fs::read_to_string(&config).expect("canonical configuration");
    assert!(saved.contains("\"brightness\": 0.42"), "{saved}");
    assert_eq!(
        entries(&first_place),
        ["screenglow-cli"],
        "nothing is written next to the program"
    );
    assert!(home.join(".local/state/screenglow/logs/screenglow.log").is_file());

    // Move the program elsewhere and start it from another working directory.
    let second_place = root.join("Другой диск").join("ScreenGlow");
    let moved = install(&second_place);
    fs::set_permissions(&first_place, fs::Permissions::from_mode(0o755)).expect("writable");
    fs::remove_file(&executable).expect("old copy removed");
    let log = run(&moved, &home, &root, true);
    assert!(
        !log.contains("legacy configuration migrated"),
        "migrates once: {log}"
    );
    let saved = fs::read_to_string(&config).expect("configuration kept");
    assert!(saved.contains("\"brightness\": 0.42"), "{saved}");
    assert!(saved.contains("\"width\": 7.5"), "{saved}");
    assert_eq!(entries(&second_place), ["screenglow-cli"]);
    assert_eq!(
        fs::read_to_string(legacy.join("config.json")).expect("legacy kept"),
        r#"{"format_version":3,"brightness":0.42,"room":{"width":7.5,"height":4,"screens":[],"lights":[]}}"#
    );

    for directory in [&first_place, &second_place] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).expect("cleanup");
    }
    let _ = fs::remove_dir_all(&root);
}
