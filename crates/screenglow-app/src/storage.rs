//! Storage locations of this instance: resolution, one-time legacy migration and opening
//! folders with the platform's file manager.

use std::io;
use std::path::Path;

use screenglow_core::config::migration::{self, Migration};
use screenglow_core::config::{BaseDirectories, ConfigPaths, PathError, Platform, create_private_dir};
use screenglow_sglp::Adoption;

/// Resolves every location: an explicit profile root wins over the platform defaults.
///
/// Also returns the environment variables that were ignored because they were not absolute.
pub(crate) fn resolve(config_root: Option<&Path>) -> Result<(ConfigPaths, Vec<&'static str>), PathError> {
    let base = base_directories();
    if let Some(root) = config_root {
        let mut paths = ConfigPaths::under(&absolute(root));
        // Single-instance files of an isolated profile still live in the session's runtime
        // directory (keyed by profile): a deep profile path would exceed the socket limit.
        paths.runtime = ConfigPaths::standard(Platform::current(), &base)
            .ok()
            .and_then(|standard| standard.runtime);
        return Ok((paths, Vec::new()));
    }
    let paths = ConfigPaths::standard(Platform::current(), &base)?;
    Ok((paths, base.ignored))
}

/// An explicit root is resolved once against the launch directory, so nothing later depends
/// on the working directory.
fn absolute(root: &Path) -> std::path::PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_owned())
}

/// The base directories from the environment; on Windows, Local AppData comes from the
/// Known Folder API, which is authoritative even when `%LOCALAPPDATA%` is stale or unset.
fn base_directories() -> BaseDirectories {
    #[cfg_attr(not(windows), expect(unused_mut, reason = "only Windows replaces a value"))]
    let mut base = BaseDirectories::from_environment();
    #[cfg(windows)]
    match known_local_app_data() {
        Ok(path) => base.local_app_data = Some(path),
        Err(error) => tracing::warn!(%error, "the Local AppData known folder is unavailable"),
    }
    base
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "queries the Local AppData known folder")]
fn known_local_app_data() -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    // SAFETY: a documented folder ID with default flags for the current user; the returned
    // string is copied before it is released with CoTaskMemFree, as the API requires.
    unsafe {
        let path =
            SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).map_err(io::Error::other)?;
        let value = std::ffi::OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast_const().cast()));
        Ok(value.into())
    }
}

/// Moves a configuration written before the product rename into the canonical locations.
///
/// Returns a message for the user when something happened. On failure the legacy file stays
/// the active configuration for this session, so the room never silently disappears.
pub(crate) fn migrate(paths: &mut ConfigPaths) -> Option<String> {
    match migration::migrate_legacy(paths) {
        Migration::NotNeeded => None,
        Migration::Kept { legacy } => {
            tracing::info!(legacy = %legacy.display(), "a legacy configuration exists and was left unchanged");
            None
        }
        Migration::Copied { from, files } => {
            tracing::info!(from = %from.display(), to = %paths.config.display(), files, "legacy configuration migrated");
            let mut message = format!(
                "Configuration moved to {} (the previous folder {} was kept)",
                paths.config_dir().display(),
                from.display()
            );
            match screenglow_sglp::adopt_legacy_credential(&from.join("sglp-token"), &paths.sglp_token()) {
                Ok(Adoption::Adopted) => tracing::info!("legacy SGLP pairing token adopted"),
                Ok(Adoption::NotPrivate) => {
                    tracing::warn!(
                        "the legacy SGLP pairing token was readable by others and was not adopted"
                    );
                    message.push_str(
                        "; the old pairing token was not private, re-pair games after enabling them",
                    );
                }
                Ok(Adoption::AlreadyPresent | Adoption::NoLegacy) => {}
                Err(error) => {
                    tracing::warn!(%error, "the legacy SGLP pairing token could not be adopted");
                    message.push_str(
                        "; the old pairing token could not be copied, re-pair games after enabling them",
                    );
                }
            }
            Some(message)
        }
        Migration::Failed { legacy, error } => {
            tracing::error!(%error, legacy = %legacy.display(), "legacy configuration migration failed");
            let message = format!(
                "Could not move the configuration to {} ({error}); using {} for this session",
                paths.config_dir().display(),
                legacy.display()
            );
            if let Some(directory) = legacy.parent() {
                directory.clone_into(&mut paths.backups);
            }
            paths.config = legacy;
            Some(message)
        }
    }
}

/// Opens `directory` in the platform's file manager, creating it if needed.
///
/// The path is passed as a single argument, never through a shell.
pub(crate) fn open_folder(directory: &Path) -> io::Result<()> {
    create_private_dir(directory)?;
    open_with_platform(directory)
}

#[cfg(not(windows))]
fn open_with_platform(directory: &Path) -> io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(opener)
        .arg(directory)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // Reap the opener without blocking the interface.
    std::thread::Builder::new()
        .name("screenglow-open-folder".to_owned())
        .spawn(move || {
            let _status = child.wait();
        })?;
    Ok(())
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "asks the shell to open a folder")]
fn open_with_platform(directory: &Path) -> io::Result<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let file = HSTRING::from(directory.as_os_str());
    // SAFETY: all strings are valid, NUL-terminated wide strings for the duration of the call.
    let result = unsafe { ShellExecuteW(None, w!("open"), &file, None, None, SW_SHOWNORMAL) };
    // ShellExecute reports success with a value greater than 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "the shell could not open the folder (code {})",
            result.0 as usize
        )))
    }
}
