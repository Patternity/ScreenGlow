//! One ScreenGlow per profile: a second launch hands over to the running instance.
//!
//! The first instance holds an exclusive lock on `instance-<profile key>.lock` in the
//! runtime directory (the state directory where the platform has none). The lock is
//! released by the operating system when the process ends, even after a crash, so a stale
//! file never blocks a start. Launches that share a configuration file share the key, so a
//! manual start, a login start and a start from another directory (after the executable was
//! moved) all find the same instance, while isolated `--config-root` profiles keep their
//! own. Only the lock holder talks to Bluetooth lights, so two ordinary instances never
//! connect to the same lamp.
//!
//! A manual second launch asks the running instance to show its window: over a Unix socket
//! next to the lock on Linux and macOS, through a named event in the session namespace on Windows.
//! Unix limits the path of a socket to about a hundred bytes. In a profile with a longer path the
//! second launch still ends, but the window does not come to the front.
//! Login and tray launches exit without taking focus.

use std::fs::{File, TryLockError};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use screenglow_core::config::{ConfigPaths, create_private_dir};

/// Called on the listener thread when another launch asks for the window.
pub(crate) type Activate = Arc<dyn Fn() + Send + Sync>;

/// The outcome of claiming the profile.
#[derive(Debug)]
pub(crate) enum Claim {
    /// This process is the instance for the profile.
    Primary(Guard),
    /// Another process already is.
    Running,
}

/// Holds the profile lock for the life of the process.
#[derive(Debug)]
pub(crate) struct Guard {
    _lock: File,
    key: String,
    #[cfg_attr(windows, expect(dead_code, reason = "the socket exists only on Unix"))]
    directory: PathBuf,
}

/// The lock file of the profile of `paths` (the updater waits for it to be released).
pub(crate) fn lock_path(paths: &ConfigPaths) -> PathBuf {
    paths
        .instance_dir()
        .join(format!("instance-{}.lock", paths.profile_key()))
}

/// Claims the profile of `paths`.
pub(crate) fn claim(paths: &ConfigPaths) -> io::Result<Claim> {
    let directory = paths.instance_dir().to_owned();
    create_private_dir(&directory)?;
    let key = paths.profile_key();
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    // The lock file is never deleted: removing it could let two processes lock different
    // files of the same name.
    let lock = options.open(lock_path(paths))?;
    match lock.try_lock() {
        Ok(()) => Ok(Claim::Primary(Guard {
            _lock: lock,
            key,
            directory,
        })),
        Err(TryLockError::WouldBlock) => Ok(Claim::Running),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Asks the running instance of the profile to show and focus its window.
pub(crate) fn activate(paths: &ConfigPaths) -> io::Result<()> {
    platform::activate(paths.instance_dir(), &paths.profile_key())
}

#[cfg(not(windows))]
impl Drop for Guard {
    fn drop(&mut self) {
        // Still the lock holder: no other instance can own the socket yet.
        let _removed = std::fs::remove_file(platform::socket(&self.directory, &self.key));
    }
}

impl Guard {
    /// Starts accepting activation requests; `activate` runs on a background thread.
    pub(crate) fn listen(&self, activate: Activate) -> io::Result<()> {
        #[cfg(windows)]
        return platform::listen(&self.key, activate);
        #[cfg(not(windows))]
        platform::listen(&self.directory, &self.key, activate)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::Activate;

    /// The only request a second launch sends.
    const REQUEST: &[u8] = b"activate\n";

    pub(super) fn socket(directory: &Path, key: &str) -> PathBuf {
        directory.join(format!("instance-{key}.sock"))
    }

    pub(super) fn listen(directory: &Path, key: &str, activate: Activate) -> std::io::Result<()> {
        let path = socket(directory, key);
        // Only the lock holder gets here, so an existing socket is left over from a crash.
        let _removed = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::thread::Builder::new()
            .name("screenglow-instance".to_owned())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut request = [0_u8; REQUEST.len()];
                    if (&stream).read_exact(&mut request).is_ok() && request == REQUEST {
                        activate();
                    }
                }
            })?;
        Ok(())
    }

    pub(super) fn activate(directory: &Path, key: &str) -> std::io::Result<()> {
        let mut stream = UnixStream::connect(socket(directory, key))?;
        stream.set_write_timeout(Some(Duration::from_millis(500)))?;
        stream.write_all(REQUEST)
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "named event used to signal the running instance")]
mod platform {
    use std::path::Path;

    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    use super::Activate;

    /// A session-local event name: other logon sessions never see it.
    fn event_name(key: &str) -> HSTRING {
        HSTRING::from(format!(r"Local\ScreenGlow-{key}-activate"))
    }

    /// An event handle that may move to the listener thread.
    struct Event(HANDLE);

    // SAFETY: a kernel event handle may be used from any thread.
    unsafe impl Send for Event {}

    pub(super) fn listen(key: &str, activate: Activate) -> std::io::Result<()> {
        // SAFETY: an auto-reset, initially unsignaled event with default security and a valid
        // name; the handle stays open for the life of the process.
        let event =
            unsafe { CreateEventW(None, false, false, &event_name(key)) }.map_err(std::io::Error::other)?;
        let event = Event(event);
        std::thread::Builder::new()
            .name("screenglow-instance".to_owned())
            .spawn(move || {
                let event = event;
                // SAFETY: the handle is valid for the life of the process.
                while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 {
                    activate();
                }
            })?;
        Ok(())
    }

    pub(super) fn activate(_directory: &Path, key: &str) -> std::io::Result<()> {
        // SAFETY: opens the named event with only the right to signal it.
        let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &event_name(key)) }
            .map_err(std::io::Error::other)?;
        // The launch the user started may pass foreground rights to the running instance.
        // SAFETY: no preconditions; failure only means the window may not come to the front.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        // SAFETY: the handle was opened above and is closed once.
        let result = unsafe { SetEvent(event) };
        // SAFETY: as above.
        let _ = unsafe { CloseHandle(event) };
        result.map_err(std::io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    fn profile(name: &str) -> (PathBuf, ConfigPaths) {
        // The user's temporary directory on macOS is too long for a socket.
        let temporary = if cfg!(target_os = "macos") {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let root = temporary.join(format!("sg-instance-{name}-{}", std::process::id()));
        let _removed = std::fs::remove_dir_all(&root);
        let paths = ConfigPaths::under(&root);
        (root, paths)
    }

    #[test]
    fn a_second_claim_of_the_same_profile_finds_the_running_instance() {
        let (root, paths) = profile("claim");
        let Claim::Primary(guard) = claim(&paths).expect("claimed") else {
            panic!("the first claim owns the profile");
        };
        assert!(matches!(claim(&paths).expect("checked"), Claim::Running));
        // Another profile is independent.
        let (other_root, other) = profile("claim-other");
        assert!(matches!(claim(&other).expect("claimed"), Claim::Primary(_)));
        drop(guard);
        assert!(
            matches!(claim(&paths).expect("claimed"), Claim::Primary(_)),
            "the lock is released with its holder"
        );
        let _removed = std::fs::remove_dir_all(&root);
        let _removed = std::fs::remove_dir_all(&other_root);
    }

    #[test]
    fn a_second_launch_activates_the_running_window() {
        let (root, paths) = profile("activate");
        let Claim::Primary(guard) = claim(&paths).expect("claimed") else {
            panic!("the first claim owns the profile");
        };
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        guard
            .listen(Arc::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }))
            .expect("listening");
        // Requests sent while one is pending may coalesce, so wait for each in turn.
        for expected in 1..=2 {
            activate(&paths).expect("activated");
            let deadline = Instant::now() + Duration::from_secs(5);
            while count.load(Ordering::SeqCst) < expected && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(count.load(Ordering::SeqCst), expected);
        }
        let _removed = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn activation_without_a_running_instance_fails() {
        let (root, paths) = profile("nobody");
        create_private_dir(paths.instance_dir()).expect("mkdir");
        assert!(activate(&paths).is_err());
        let _removed = std::fs::remove_dir_all(&root);
    }
}
