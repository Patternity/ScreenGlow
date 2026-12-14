//! The desktop launcher on Linux: an application entry and hicolor theme icons in the user's
//! data directory, so the application menu, the dock and the window switcher show ScreenGlow
//! with its icon and associate its window with the entry.
//!
//! Registration needs no installer and no administrator. Each start of the desktop
//! application with the standard profile writes `screenglow.desktop` into
//! `$XDG_DATA_HOME/applications` (default `~/.local/share/applications`) and the icon into
//! `$XDG_DATA_HOME/icons/hicolor/<size>/apps`, pointing at the executable that actually runs;
//! files that already match are left untouched. A moved copy therefore registers its new
//! location at its next start, and until then the desktop hides an entry whose executable is
//! gone (`TryExec`). An update replaces the executable in place, so the entry stays valid.
//!
//! The launcher is independent of login autostart (`autostart.rs`): neither creates,
//! changes or removes the other. `--remove-launcher` deletes the entry and its icons and
//! records that in the profile's state directory, so later starts do not restore them until
//! `--install-launcher`. An entry ScreenGlow did not write is never changed.

use std::io;
use std::path::{Path, PathBuf};

use crate::autostart::xdg::{escape_string, exec_value};
use crate::icon;

/// Marks the application entry ScreenGlow wrote.
const OWNER_KEY: &str = "X-ScreenGlow-Launcher";

/// In the profile's state directory: the user removed the launcher.
const REMOVED_MARKER: &str = "launcher-removed";

/// What a registration did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The entry and the icons already matched.
    Unchanged,
    /// The entry or an icon was written or removed.
    Changed,
    /// The user removed the launcher; nothing was written.
    Removed,
    /// Another program's `screenglow.desktop` exists; nothing was written.
    Foreign,
}

/// Who wrote the existing application entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Existing {
    Absent,
    Owned,
    Foreign,
}

/// The user's launcher locations.
#[derive(Debug, Clone)]
pub(crate) struct Launcher {
    data_home: PathBuf,
    state: PathBuf,
}

impl Launcher {
    /// A launcher below `data_home` whose removal is recorded in `state`.
    pub(crate) fn new(data_home: PathBuf, state: PathBuf) -> Self {
        Self { data_home, state }
    }

    /// The standard locations: `$XDG_DATA_HOME`, or `~/.local/share` when it is unset.
    pub(crate) fn for_user(state: PathBuf) -> Option<Self> {
        let base = screenglow_core::config::BaseDirectories::from_environment();
        let data_home = base
            .data_home
            .or_else(|| base.home.map(|home| home.join(".local").join("share")))?;
        Some(Self::new(data_home, state))
    }

    /// `applications/screenglow.desktop`.
    pub(crate) fn entry_path(&self) -> PathBuf {
        self.data_home
            .join("applications")
            .join(format!("{}.desktop", icon::APP_ID))
    }

    fn hicolor(&self) -> PathBuf {
        self.data_home.join("icons").join("hicolor")
    }

    fn icon_path(&self, size: u32) -> PathBuf {
        self.hicolor()
            .join(format!("{size}x{size}"))
            .join("apps")
            .join(format!("{}.png", icon::APP_ID))
    }

    fn marker(&self) -> PathBuf {
        self.state.join(REMOVED_MARKER)
    }

    /// Registers `executable` at a start of the desktop application, unless the user removed
    /// the launcher.
    pub(crate) fn refresh(&self, executable: &Path) -> io::Result<Outcome> {
        if self.marker().exists() {
            return Ok(Outcome::Removed);
        }
        self.write(executable)
    }

    /// Registers `executable` and forgets an earlier removal.
    pub(crate) fn install(&self, executable: &Path) -> io::Result<Outcome> {
        let outcome = self.write(executable)?;
        if outcome != Outcome::Foreign {
            remove_if_present(&self.marker())?;
        }
        Ok(outcome)
    }

    /// Removes ScreenGlow's entry and icons and keeps them removed.
    pub(crate) fn remove(&self) -> io::Result<Outcome> {
        let existing = existing(&self.entry_path())?;
        let mut changed = false;
        if existing == Existing::Owned {
            changed |= remove_if_present(&self.entry_path())?;
        }
        for image in icon::HICOLOR {
            let path = self.icon_path(image.size);
            // Without ScreenGlow's entry an icon file is removed only if it is ScreenGlow's.
            let ours =
                existing == Existing::Owned || std::fs::read(&path).is_ok_and(|bytes| bytes == image.png);
            if ours {
                changed |= remove_if_present(&path)?;
            }
        }
        if changed {
            invalidate_icon_cache(&self.hicolor());
        }
        screenglow_core::config::create_private_dir(&self.state)?;
        std::fs::write(
            self.marker(),
            "The desktop launcher was removed; `screenglow --install-launcher` restores it.\n",
        )?;
        Ok(match existing {
            Existing::Foreign => Outcome::Foreign,
            _ if changed => Outcome::Changed,
            _ => Outcome::Unchanged,
        })
    }

    fn write(&self, executable: &Path) -> io::Result<Outcome> {
        let contents = entry(executable)?;
        let path = self.entry_path();
        if existing(&path)? == Existing::Foreign {
            return Ok(Outcome::Foreign);
        }
        // Icons first: the desktop picks the entry up as soon as it appears.
        let mut icons_changed = false;
        for image in icon::HICOLOR {
            icons_changed |= write_if_changed(&self.icon_path(image.size), image.png)?;
        }
        if icons_changed {
            invalidate_icon_cache(&self.hicolor());
        }
        let entry_changed = write_if_changed(&path, contents.as_bytes())?;
        Ok(if icons_changed || entry_changed {
            Outcome::Changed
        } else {
            Outcome::Unchanged
        })
    }
}

/// The application entry starting `executable`.
fn entry(executable: &Path) -> io::Result<String> {
    let invalid = |message: &str| io::Error::new(io::ErrorKind::InvalidInput, message.to_owned());
    let text = executable
        .to_str()
        .ok_or_else(|| invalid("the executable path is not valid UTF-8"))?;
    if !executable.is_absolute() || text.chars().any(char::is_control) {
        return Err(invalid(
            "the executable path must be absolute and free of control characters",
        ));
    }
    // X11 windows take their class from the program name, so a renamed executable still
    // matches its entry.
    let class = executable
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("the executable path has no file name"))?;
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.5\n\
         Name=ScreenGlow\n\
         GenericName=Room Lighting\n\
         Comment=Spatial room lighting from the screen, audio and games\n\
         Exec={exec}\n\
         TryExec={try_exec}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories=Utility;\n\
         Keywords=lighting;ambient;LED;Bluetooth;\n\
         StartupWMClass={class}\n\
         SingleMainWindow=true\n\
         {OWNER_KEY}=true\n",
        exec = exec_value(&[text]),
        try_exec = escape_string(text),
        icon = icon::APP_ID,
        class = escape_string(class),
    ))
}

/// Reads who wrote the entry at `path`; a file that is not UTF-8 text is not ScreenGlow's.
fn existing(path: &Path) -> io::Result<Existing> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Existing::Absent),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(Existing::Foreign),
        Err(error) => return Err(error),
    };
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == OWNER_KEY
            && value.trim() == "true"
        {
            return Ok(Existing::Owned);
        }
    }
    Ok(Existing::Foreign)
}

/// Writes `contents` atomically unless the file already holds them; true when written.
fn write_if_changed(path: &Path, contents: &[u8]) -> io::Result<bool> {
    if std::fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(false);
    }
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path has no file name",
        ));
    };
    std::fs::create_dir_all(directory)?;
    let pending = directory.join(format!(".{}.{}.tmp", name.to_string_lossy(), std::process::id()));
    let result = std::fs::write(&pending, contents).and_then(|()| std::fs::rename(&pending, path));
    if result.is_err() {
        let _removed = std::fs::remove_file(&pending);
    }
    result.map(|()| true)
}

/// Removes a file; true when it existed.
fn remove_if_present(path: &Path) -> io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// GTK ignores a theme's `icon-theme.cache` that is older than the theme directory, so a
/// newer directory time makes it look for the changed icons (as `xdg-icon-resource` does).
fn invalidate_icon_cache(hicolor: &Path) {
    let touched = std::fs::File::open(hicolor)
        .and_then(|directory| directory.set_modified(std::time::SystemTime::now()));
    if let Err(error) = touched {
        tracing::debug!(%error, "the icon theme directory time was not updated");
    }
}

/// Registers the running desktop executable for the standard profile, off the UI thread.
pub(crate) fn refresh_in_background(state: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("screenglow-launcher".into())
        .spawn(move || {
            let Some(launcher) = Launcher::for_user(state) else {
                tracing::info!("no home directory; the desktop launcher is not registered");
                return;
            };
            let executable = match crate::autostart::gui_executable() {
                Ok(executable) => executable,
                Err(error) => {
                    tracing::warn!(%error, "the desktop launcher was not registered");
                    return;
                }
            };
            let entry = launcher.entry_path();
            match launcher.refresh(&executable) {
                Ok(Outcome::Changed) => tracing::info!(
                    entry = %entry.display(),
                    executable = %executable.display(),
                    "desktop launcher registered"
                ),
                Ok(Outcome::Foreign) => tracing::info!(
                    entry = %entry.display(),
                    "the desktop launcher belongs to another program and was left unchanged"
                ),
                Ok(Outcome::Unchanged | Outcome::Removed) => {}
                Err(error) => tracing::warn!(%error, "the desktop launcher could not be registered"),
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the desktop launcher was not registered");
    }
}

/// Runs `--install-launcher` (`install`) or `--remove-launcher` for the standard profile.
pub(crate) fn run_command(install: bool, state: PathBuf) -> Result<String, String> {
    let launcher = Launcher::for_user(state).ok_or("the home directory is unknown")?;
    let entry = launcher.entry_path();
    let foreign = || {
        Err(format!(
            "{} belongs to another program and was left unchanged",
            entry.display()
        ))
    };
    if install {
        let executable = crate::autostart::gui_executable()?;
        match launcher.install(&executable).map_err(|error| error.to_string())? {
            Outcome::Foreign => foreign(),
            _ => Ok(format!(
                "ScreenGlow is in the application menu: {} starts {}",
                entry.display(),
                executable.display()
            )),
        }
    } else {
        match launcher.remove().map_err(|error| error.to_string())? {
            Outcome::Foreign => foreign(),
            _ => Ok(format!(
                "ScreenGlow was removed from the application menu ({}); \
                 --install-launcher adds it again",
                entry.display()
            )),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("screenglow-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("sandbox");
        root
    }

    fn launcher(root: &Path) -> Launcher {
        Launcher::new(root.join("data"), root.join("state"))
    }

    fn executable(root: &Path, directory: &str) -> PathBuf {
        let directory = root.join(directory);
        std::fs::create_dir_all(&directory).expect("directory");
        let path = directory.join("screenglow");
        std::fs::write(&path, "#!/bin/sh\n").expect("executable");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    #[test]
    fn the_entry_starts_the_executable_with_the_theme_icon() {
        let text = entry(Path::new("/home/user/Apps/Screen Glow 100%/screenglow")).expect("entry");
        assert!(text.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(
            text.contains("\nExec=\"/home/user/Apps/Screen Glow 100%%/screenglow\"\n"),
            "{text}"
        );
        assert!(
            text.contains("\nTryExec=/home/user/Apps/Screen Glow 100%/screenglow\n"),
            "{text}"
        );
        assert!(text.contains("\nIcon=screenglow\n"));
        assert!(text.contains("\nStartupWMClass=screenglow\n"));
        assert!(text.contains("\nX-ScreenGlow-Launcher=true\n"));
        assert!(!text.contains("--autostart") && !text.contains("Autostart"));
        let renamed = entry(Path::new("/opt/ScreenGlow-x86_64")).expect("entry");
        assert!(renamed.contains("\nStartupWMClass=ScreenGlow-x86_64\n"));
        assert!(entry(Path::new("relative/screenglow")).is_err());
        assert!(entry(Path::new("/opt/screen\nglow")).is_err());
    }

    #[test]
    fn registration_installs_icons_follows_relocation_and_respects_removal() {
        let root = sandbox("cycle");
        let launcher = launcher(&root);
        let first = executable(&root, "first place");
        assert_eq!(launcher.refresh(&first).expect("register"), Outcome::Changed);
        let text = std::fs::read_to_string(launcher.entry_path()).expect("entry");
        assert!(text.contains(&format!("TryExec={}\n", first.display())));
        for image in icon::HICOLOR {
            let path = launcher.icon_path(image.size);
            assert_eq!(
                std::fs::read(&path).expect("icon"),
                image.png,
                "{}",
                path.display()
            );
        }
        assert!(
            root.join("data/icons/hicolor/256x256/apps/screenglow.png")
                .is_file()
        );
        assert_eq!(launcher.refresh(&first).expect("again"), Outcome::Unchanged);

        // A moved copy points the entry at its new location; the icons stay.
        let moved = executable(&root, "moved");
        assert_eq!(launcher.refresh(&moved).expect("relocated"), Outcome::Changed);
        let text = std::fs::read_to_string(launcher.entry_path()).expect("entry");
        assert!(text.contains(&format!("TryExec={}\n", moved.display())));

        assert_eq!(launcher.remove().expect("remove"), Outcome::Changed);
        assert!(!launcher.entry_path().exists());
        assert!(!launcher.icon_path(48).exists());
        assert_eq!(launcher.refresh(&moved).expect("stays removed"), Outcome::Removed);
        assert!(!launcher.entry_path().exists());
        assert_eq!(launcher.install(&moved).expect("install"), Outcome::Changed);
        assert!(launcher.entry_path().is_file() && !launcher.marker().exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn foreign_entries_and_icons_are_left_alone() {
        let root = sandbox("foreign");
        let launcher = launcher(&root);
        let foreign = "[Desktop Entry]\nType=Application\nName=Other\nExec=/usr/bin/screenglow\n";
        std::fs::create_dir_all(launcher.entry_path().parent().expect("parent")).expect("dir");
        std::fs::write(launcher.entry_path(), foreign).expect("foreign entry");
        let other_icon = launcher.icon_path(48);
        std::fs::create_dir_all(other_icon.parent().expect("parent")).expect("dir");
        std::fs::write(&other_icon, b"not ScreenGlow's").expect("foreign icon");

        let program = executable(&root, "bin");
        assert_eq!(launcher.refresh(&program).expect("refresh"), Outcome::Foreign);
        assert_eq!(launcher.install(&program).expect("install"), Outcome::Foreign);
        assert_eq!(launcher.remove().expect("remove"), Outcome::Foreign);
        assert_eq!(
            std::fs::read_to_string(launcher.entry_path()).expect("kept"),
            foreign
        );
        assert_eq!(std::fs::read(&other_icon).expect("kept"), b"not ScreenGlow's");
        assert!(!launcher.icon_path(256).exists(), "no icons were installed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn registration_leaves_login_autostart_alone() {
        let root = sandbox("autostart");
        let launcher = launcher(&root);
        let program = executable(&root, "bin");
        launcher.refresh(&program).expect("register");
        launcher.remove().expect("remove");
        let entries: Vec<_> = std::fs::read_dir(root.join("data"))
            .expect("data")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert!(
            entries
                .iter()
                .all(|name| name == "applications" || name == "icons")
        );
        assert!(!root.join("data/autostart").exists() && !root.join("config").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
