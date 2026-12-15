//! Login autostart: an XDG autostart entry on Linux, the user's Run key on Windows and a launch
//! agent on macOS.
//!
//! The registration lives in the operating system, so its actual state is always read back
//! from there; the configuration only records the user's intent. ScreenGlow changes nothing
//! but its own entry: `screenglow.desktop` carrying `X-ScreenGlow-Autostart`, the `ScreenGlow` Run
//! value that starts `screenglow.exe --autostart`, or the launch agent that carries
//! `ScreenGlowAutostart`. A same-named entry
//! without those marks belongs to someone else and is left alone. An entry the user disabled
//! in the desktop's startup settings is reported as disabled and never re-enabled behind
//! the user's back.

use std::io;
use std::path::{Path, PathBuf};

/// The argument that marks a login launch.
pub(crate) const FLAG: &str = "--autostart";

/// What the operating system has registered under ScreenGlow's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Registration {
    /// No entry.
    Absent,
    /// ScreenGlow's entry, starting `executable`.
    Registered {
        /// The executable the entry starts.
        executable: PathBuf,
        /// False when the user disabled it in the system's startup settings.
        enabled: bool,
    },
    /// An entry with ScreenGlow's name that ScreenGlow did not create.
    Foreign,
}

/// A platform's autostart registry.
pub(crate) trait Backend: Send {
    /// Where the entry lives, for display.
    fn location(&self) -> String;
    /// Reads the current registration.
    fn read(&self) -> io::Result<Registration>;
    /// Creates or replaces ScreenGlow's own entry so it starts `executable`.
    fn write(&self, executable: &Path) -> io::Result<()>;
    /// Removes ScreenGlow's own entry; another program's entry is never removed.
    fn remove(&self) -> io::Result<()>;
}

/// The registration compared with this copy of ScreenGlow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    /// What is registered.
    pub(crate) registration: Registration,
    /// The executable a registration should start, or why it cannot be registered.
    pub(crate) executable: Result<PathBuf, String>,
}

impl Status {
    /// Reads the backend and compares the entry with `executable`.
    pub(crate) fn read(backend: &dyn Backend, executable: Result<PathBuf, String>) -> io::Result<Self> {
        Ok(Self {
            registration: backend.read()?,
            executable,
        })
    }

    /// ScreenGlow's entry exists and the system starts it.
    pub(crate) fn active(&self) -> bool {
        matches!(self.registration, Registration::Registered { enabled: true, .. })
    }

    /// ScreenGlow's entry starts a different or missing executable.
    pub(crate) fn stale(&self) -> Option<&Path> {
        let Registration::Registered { executable, .. } = &self.registration else {
            return None;
        };
        let current = self.executable.as_ref().ok()?;
        (!same_file(executable, current)).then_some(executable.as_path())
    }
}

fn same_file(first: &Path, second: &Path) -> bool {
    match (first.canonicalize(), second.canonicalize()) {
        (Ok(first), Ok(second)) => first == second,
        _ => first == second,
    }
}

/// Registers ScreenGlow; another program's entry is reported instead of replaced.
pub(crate) fn enable(backend: &dyn Backend, executable: &Path) -> io::Result<()> {
    if backend.read()? == Registration::Foreign {
        return Err(foreign(backend));
    }
    backend.write(executable)
}

/// Removes ScreenGlow's registration, if any.
pub(crate) fn disable(backend: &dyn Backend) -> io::Result<()> {
    match backend.read()? {
        Registration::Absent => Ok(()),
        Registration::Foreign => Err(foreign(backend)),
        Registration::Registered { .. } => backend.remove(),
    }
}

fn foreign(backend: &dyn Backend) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "{} belongs to another program and was left unchanged",
            backend.location()
        ),
    )
}

/// The desktop executable to register: this program, or the `screenglow` next to the
/// console tool. A login entry never starts the console tool.
pub(crate) fn gui_executable() -> Result<PathBuf, String> {
    let current =
        std::env::current_exe().map_err(|error| format!("the executable path is unknown: {error}"))?;
    // A replaced or deleted executable cannot be started again from its old path.
    if !current.is_file() {
        return Err(
            "this copy of ScreenGlow was moved, replaced or deleted while running; restart it".to_owned(),
        );
    }
    let name = if cfg!(windows) {
        "screenglow.exe"
    } else {
        "screenglow"
    };
    let is_gui = current
        .file_name()
        .is_some_and(|file| file.to_string_lossy().eq_ignore_ascii_case(name));
    if is_gui {
        return Ok(current);
    }
    let sibling = current.with_file_name(name);
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(format!("{name} was not found next to {}", current.display()))
    }
}

/// The platform backend for the standard profile.
#[cfg(target_os = "macos")]
pub(crate) fn system_backend() -> Option<Box<dyn Backend>> {
    let home = screenglow_core::config::BaseDirectories::from_environment().home?;
    Some(Box::new(launch_agent::LaunchAgent::new(
        &home.join("Library").join("LaunchAgents"),
    )))
}

/// The platform backend for the standard profile.
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn system_backend() -> Option<Box<dyn Backend>> {
    let base = screenglow_core::config::BaseDirectories::from_environment();
    let config_home = base
        .config_home
        .or_else(|| base.home.map(|home| home.join(".config")))?;
    Some(Box::new(xdg::DesktopEntry::new(
        config_home.join("autostart").join("screenglow.desktop"),
    )))
}

/// The platform backend for the standard profile.
#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "shares the signature of the Linux backend, which needs a home directory"
)]
pub(crate) fn system_backend() -> Option<Box<dyn Backend>> {
    Some(Box::new(windows_run::RunKey))
}

/// Launch agents of the user on macOS: launchd starts them at login.
#[cfg(any(target_os = "macos", test))]
mod launch_agent {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{Backend, FLAG, Registration};

    const LABEL: &str = "org.patternity.screenglow";
    /// Marks the agent ScreenGlow wrote. launchd ignores keys it does not know.
    const OWNER_KEY: &str = "ScreenGlowAutostart";

    /// `~/Library/LaunchAgents/org.patternity.screenglow.plist`.
    #[derive(Debug, Clone)]
    pub(super) struct LaunchAgent {
        path: PathBuf,
    }

    impl LaunchAgent {
        pub(super) fn new(directory: &Path) -> Self {
            Self {
                path: directory.join(format!("{LABEL}.plist")),
            }
        }
    }

    impl Backend for LaunchAgent {
        fn location(&self) -> String {
            self.path.display().to_string()
        }

        fn read(&self) -> io::Result<Registration> {
            match std::fs::read_to_string(&self.path) {
                Ok(text) => Ok(parse(&text)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Registration::Absent),
                // A binary property list, which ScreenGlow never writes.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(Registration::Foreign),
                Err(error) => Err(error),
            }
        }

        fn write(&self, executable: &Path) -> io::Result<()> {
            let contents = contents(executable)?;
            let directory = self
                .path
                .parent()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the agent has no directory"))?;
            // The folder belongs to the system's layout: its usual permissions, not private ones.
            std::fs::create_dir_all(directory)?;
            let pending = directory.join(format!(".{LABEL}.{}.tmp", std::process::id()));
            let result =
                std::fs::write(&pending, contents).and_then(|()| std::fs::rename(&pending, &self.path));
            if result.is_err() {
                let _removed = std::fs::remove_file(&pending);
            }
            result
        }

        fn remove(&self) -> io::Result<()> {
            match std::fs::remove_file(&self.path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    fn contents(executable: &Path) -> io::Result<String> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let text = executable
            .to_str()
            .ok_or_else(|| invalid("the executable path is not valid UTF-8"))?;
        if !executable.has_root() || text.chars().any(char::is_control) {
            return Err(invalid(
                "the executable path must be absolute and free of control characters",
            ));
        }
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>{FLAG}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>{OWNER_KEY}</key>
    <true/>
</dict>
</plist>
"#,
            escape(text)
        ))
    }

    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    fn unescape(text: &str) -> String {
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    }

    /// Understands what [`contents`] writes; anything else belongs to somebody else.
    fn parse(text: &str) -> Registration {
        let value = |key: &str| {
            let (_, rest) = text.split_once(&format!("<key>{key}</key>"))?;
            Some(rest.trim_start())
        };
        let owned = value(OWNER_KEY).is_some_and(|value| value.starts_with("<true/>"));
        let executable = value("ProgramArguments").and_then(|value| {
            let (_, argument) = value.strip_prefix("<array>")?.split_once("<string>")?;
            Some(unescape(argument.split_once("</string>")?.0))
        });
        match executable {
            Some(executable) if owned => Registration::Registered {
                executable: PathBuf::from(executable),
                enabled: !value("Disabled").is_some_and(|value| value.starts_with("<true/>")),
            },
            _ => Registration::Foreign,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_agent_is_written_read_and_removed() {
            let directory =
                std::env::temp_dir().join(format!("screenglow-launch-agent-{}", std::process::id()));
            let _removed = std::fs::remove_dir_all(&directory);
            let agent = LaunchAgent::new(&directory);
            assert_eq!(agent.read().expect("readable"), Registration::Absent);
            let executable = Path::new("/Applications/Glow & <Co>.app/Contents/MacOS/screenglow");
            agent.write(executable).expect("written");
            assert_eq!(
                agent.read().expect("readable"),
                Registration::Registered {
                    executable: executable.to_owned(),
                    enabled: true
                }
            );
            let text = std::fs::read_to_string(directory.join(format!("{LABEL}.plist"))).expect("text");
            assert!(text.contains("<string>--autostart</string>") && text.contains("&amp; &lt;Co&gt;"));
            agent.remove().expect("removed");
            agent.remove().expect("nothing left to remove");
            assert_eq!(agent.read().expect("readable"), Registration::Absent);
            assert!(agent.write(Path::new("relative")).is_err());
            let _removed = std::fs::remove_dir_all(&directory);
        }

        #[test]
        fn foreign_and_disabled_agents_are_recognized() {
            let own = contents(Path::new("/a/screenglow")).expect("valid");
            assert_eq!(parse(&own.replace(OWNER_KEY, "Other")), Registration::Foreign);
            assert_eq!(parse("bplist"), Registration::Foreign);
            let disabled = own.replace(
                "<key>RunAtLoad</key>",
                "<key>Disabled</key>\n<true/>\n<key>RunAtLoad</key>",
            );
            assert!(matches!(
                parse(&disabled),
                Registration::Registered { enabled: false, .. }
            ));
        }
    }
}

/// XDG Desktop Application Autostart entries.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
pub(crate) mod xdg {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{Backend, FLAG, Registration};

    /// Marks the desktop entry ScreenGlow wrote.
    pub(super) const OWNER_KEY: &str = "X-ScreenGlow-Autostart";

    /// `~/.config/autostart/screenglow.desktop` (or below `$XDG_CONFIG_HOME`).
    #[derive(Debug, Clone)]
    pub(super) struct DesktopEntry {
        path: PathBuf,
    }

    impl DesktopEntry {
        pub(super) fn new(path: PathBuf) -> Self {
            Self { path }
        }

        pub(super) fn contents(executable: &Path) -> io::Result<String> {
            let text = executable.to_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the executable path is not valid UTF-8",
                )
            })?;
            if !executable.is_absolute() || text.chars().any(char::is_control) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the executable path must be absolute and free of control characters",
                ));
            }
            Ok(format!(
                "[Desktop Entry]\n\
                 Type=Application\n\
                 Name=ScreenGlow\n\
                 Comment=Spatial room lighting from the screen, audio and games\n\
                 Exec={}\n\
                 TryExec={}\n\
                 Terminal=false\n\
                 X-GNOME-Autostart-enabled=true\n\
                 {OWNER_KEY}=true\n",
                exec_value(&[text, FLAG]),
                escape_string(text),
            ))
        }
    }

    impl Backend for DesktopEntry {
        fn location(&self) -> String {
            self.path.display().to_string()
        }

        fn read(&self) -> io::Result<Registration> {
            let text = match std::fs::read_to_string(&self.path) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Registration::Absent),
                Err(error) => return Err(error),
            };
            Ok(parse_entry(&text))
        }

        fn write(&self, executable: &Path) -> io::Result<()> {
            let contents = Self::contents(executable)?;
            let directory = self.path.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "autostart path has no directory")
            })?;
            screenglow_core::config::create_private_dir(directory)?;
            let pending = directory.join(format!(".screenglow.desktop.{}.tmp", std::process::id()));
            let result =
                std::fs::write(&pending, contents).and_then(|()| std::fs::rename(&pending, &self.path));
            if result.is_err() {
                let _removed = std::fs::remove_file(&pending);
            }
            result
        }

        fn remove(&self) -> io::Result<()> {
            match std::fs::remove_file(&self.path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    /// Reads the `[Desktop Entry]` group of an autostart file.
    pub(super) fn parse_entry(text: &str) -> Registration {
        let mut in_entry = false;
        let mut exec = None;
        let mut owned = false;
        let mut enabled = true;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            let Some((key, value)) = line.split_once('=').filter(|_| in_entry) else {
                continue;
            };
            match (key.trim(), value.trim()) {
                ("Exec", value) => exec = parse_exec(value),
                (OWNER_KEY, value) => owned = value == "true",
                // Hidden=true deletes the entry for this user (KDE and the specification);
                // GNOME's startup settings switch X-GNOME-Autostart-enabled instead.
                ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => enabled = false,
                _ => {}
            }
        }
        match exec.and_then(|arguments| arguments.into_iter().next()) {
            Some(executable) if owned => Registration::Registered {
                executable: PathBuf::from(executable),
                enabled,
            },
            _ => Registration::Foreign,
        }
    }

    /// Characters that require quoting in an Exec argument (Desktop Entry Specification).
    pub(super) fn reserved(character: char) -> bool {
        matches!(
            character,
            ' ' | '\t'
                | '\n'
                | '"'
                | '\''
                | '\\'
                | '>'
                | '<'
                | '~'
                | '|'
                | '&'
                | ';'
                | '$'
                | '*'
                | '?'
                | '#'
                | '('
                | ')'
                | '`'
        )
    }

    /// Builds an Exec value: quoted arguments, `%` doubled so no field code is expanded, then
    /// the general string escape (`\` becomes `\\`).
    pub(crate) fn exec_value(arguments: &[&str]) -> String {
        let quoted: Vec<String> = arguments
            .iter()
            .map(|argument| {
                let argument = if argument.is_empty() || argument.chars().any(reserved) {
                    let mut quoted = String::from('"');
                    for character in argument.chars() {
                        if matches!(character, '"' | '`' | '$' | '\\') {
                            quoted.push('\\');
                        }
                        quoted.push(character);
                    }
                    quoted.push('"');
                    quoted
                } else {
                    (*argument).to_owned()
                };
                argument.replace('%', "%%")
            })
            .collect();
        escape_string(&quoted.join(" "))
    }

    /// The general escape rule for string values.
    pub(crate) fn escape_string(value: &str) -> String {
        value.replace('\\', "\\\\")
    }

    /// Splits an Exec value into arguments, undoing [`exec_value`].
    pub(super) fn parse_exec(value: &str) -> Option<Vec<String>> {
        // General string unescape.
        let mut unescaped = String::new();
        let mut characters = value.chars();
        while let Some(character) = characters.next() {
            if character == '\\' {
                match characters.next()? {
                    's' => unescaped.push(' '),
                    'n' => unescaped.push('\n'),
                    't' => unescaped.push('\t'),
                    'r' => unescaped.push('\r'),
                    other => unescaped.push(other),
                }
            } else {
                unescaped.push(character);
            }
        }
        let mut arguments = Vec::new();
        let mut current = String::new();
        let mut started = false;
        let mut characters = unescaped.chars().peekable();
        while let Some(character) = characters.next() {
            match character {
                '"' => {
                    started = true;
                    loop {
                        match characters.next()? {
                            '"' => break,
                            '\\' => current.push(characters.next()?),
                            '%' if characters.peek() == Some(&'%') => {
                                characters.next();
                                current.push('%');
                            }
                            other => current.push(other),
                        }
                    }
                }
                ' ' | '\t' => {
                    if started {
                        arguments.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                '%' if characters.peek() == Some(&'%') => {
                    characters.next();
                    current.push('%');
                    started = true;
                }
                other => {
                    current.push(other);
                    started = true;
                }
            }
        }
        if started {
            arguments.push(current);
        }
        Some(arguments)
    }
}

/// The data format of the Windows Run key.
#[cfg(any(windows, test))]
mod run_key {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{FLAG, Registration};

    /// Commands longer than this may be ignored by the Run key at logon.
    pub(super) const RUN_COMMAND_LIMIT: usize = 260;

    /// The Run value data for `executable`: the quoted path and the login flag.
    pub(super) fn run_command(executable: &Path) -> io::Result<String> {
        let text = executable.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the executable path is not valid Unicode",
            )
        })?;
        // Windows paths cannot contain quotes; a quoted path keeps spaces in one argument.
        if text.contains('"') || text.chars().any(char::is_control) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported characters in the executable path",
            ));
        }
        let command = format!("\"{text}\" {FLAG}");
        if command.encode_utf16().count() > RUN_COMMAND_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the path is too long for the Run key (over {RUN_COMMAND_LIMIT} characters); move ScreenGlow to a shorter path"
                ),
            ));
        }
        Ok(command)
    }

    /// Interprets Run value data: ScreenGlow's entry starts `screenglow.exe` with the login flag.
    pub(super) fn parse_run_command(command: &str) -> Registration {
        let command = command.trim();
        let (executable, rest) = match command.strip_prefix('"') {
            Some(quoted) => match quoted.split_once('"') {
                Some((path, rest)) => (path, rest),
                None => return Registration::Foreign,
            },
            None => command.split_once(' ').unwrap_or((command, "")),
        };
        let executable = PathBuf::from(executable);
        let named = executable
            .to_string_lossy()
            .rsplit(['\\', '/'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("screenglow.exe"));
        if named && rest.split_whitespace().any(|argument| argument == FLAG) {
            Registration::Registered {
                executable,
                enabled: true,
            }
        } else {
            Registration::Foreign
        }
    }

    /// Explorer's StartupApproved data: an odd first byte means the user disabled the entry in
    /// Task Manager or Settings.
    pub(super) fn startup_approved(data: &[u8]) -> bool {
        data.first().is_none_or(|flags| flags & 1 == 0)
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "reads and writes the user's Run registry key")]
mod windows_run {
    use std::io;
    use std::path::Path;

    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
        RegSetKeyValueW,
    };
    use windows::core::{PCWSTR, w};

    use super::run_key::{parse_run_command, run_command, startup_approved};
    use super::{Backend, Registration};

    const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const APPROVED: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
    const VALUE: PCWSTR = w!("ScreenGlow");

    fn check(status: WIN32_ERROR) -> io::Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status.0.cast_signed()))
        }
    }

    /// Reads a value of HKEY_CURRENT_USER into bytes; `None` when it does not exist.
    fn read_value(
        key: PCWSTR,
        flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut size = 0_u32;
        // SAFETY: a size query with valid constant strings and an out pointer.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                VALUE,
                flags,
                None,
                None,
                Some(&raw mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        let mut data = vec![0_u8; size as usize];
        // SAFETY: `data` holds `size` bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                VALUE,
                flags,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&raw mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        data.truncate(size as usize);
        Ok(Some(data))
    }

    /// `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`, value `ScreenGlow`.
    pub(super) struct RunKey;

    impl Backend for RunKey {
        fn location(&self) -> String {
            r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run\ScreenGlow".to_owned()
        }

        fn read(&self) -> io::Result<Registration> {
            let Some(data) = read_value(RUN, RRF_RT_REG_SZ)? else {
                return Ok(Registration::Absent);
            };
            let wide: Vec<u16> = data
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            let registration = parse_run_command(&String::from_utf16_lossy(&wide));
            let Registration::Registered { executable, .. } = registration else {
                return Ok(registration);
            };
            let enabled = read_value(APPROVED, RRF_RT_REG_BINARY)?.is_none_or(|data| startup_approved(&data));
            Ok(Registration::Registered { executable, enabled })
        }

        fn write(&self, executable: &Path) -> io::Result<()> {
            let command = run_command(executable)?;
            let data: Vec<u8> = command
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            let length = u32::try_from(data.len()).map_err(io::Error::other)?;
            // SAFETY: `data` is a NUL-terminated UTF-16 string of `length` bytes.
            check(unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    RUN,
                    VALUE,
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    length,
                )
            })
        }

        fn remove(&self) -> io::Result<()> {
            // SAFETY: constant, NUL-terminated key and value names.
            let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, VALUE) };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            check(status)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::run_key::{parse_run_command, run_command, startup_approved};
    use super::xdg::{DesktopEntry, exec_value, parse_entry, parse_exec};
    use super::*;

    fn directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("screenglow autostart {name} ✓ {}", std::process::id()));
        let _removed = std::fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn exec_arguments_round_trip_through_quoting_and_escaping() {
        for arguments in [
            vec!["/opt/ScreenGlow/screenglow", FLAG],
            vec!["/home/user/My Apps/ScreenGlow 100%/screenglow", FLAG],
            vec!["/media/диск/Свет \"$HOME\" `x` \\ (1)/screenglow", FLAG],
            vec!["/a;b&c|d*e?f#g~h<i>j'k/screenglow", FLAG],
        ] {
            let value = exec_value(&arguments);
            assert!(!value.contains('\n'));
            let parsed = parse_exec(&value).expect("parses");
            assert_eq!(parsed, arguments, "{value}");
        }
        assert_eq!(
            exec_value(&["/opt/sg/screenglow", FLAG]),
            "/opt/sg/screenglow --autostart"
        );
        assert_eq!(
            exec_value(&["/a b/100%/x", FLAG]),
            "\"/a b/100%%/x\" --autostart",
            "a literal percent is doubled so it is not a field code"
        );
        assert_eq!(
            exec_value(&["/a\\b c/x"]),
            "\"/a\\\\\\\\b c/x\"",
            "a backslash in a quoted argument takes four backslashes in the file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn desktop_entry_is_written_read_and_removed() {
        let root = directory("entry");
        let entry = DesktopEntry::new(root.join("autostart").join("screenglow.desktop"));
        assert_eq!(entry.read().expect("read"), Registration::Absent);
        let executable = Path::new("/home/user/Apps/Screen Glow ✓/screenglow");
        enable(&entry, executable).expect("enabled");
        let text = std::fs::read_to_string(root.join("autostart").join("screenglow.desktop")).expect("file");
        assert!(text.starts_with("[Desktop Entry]\n"));
        assert!(
            text.contains("Exec=\"/home/user/Apps/Screen Glow ✓/screenglow\" --autostart\n"),
            "{text}"
        );
        assert!(text.contains("TryExec=/home/user/Apps/Screen Glow ✓/screenglow\n"));
        assert_eq!(
            entry.read().expect("read"),
            Registration::Registered {
                executable: executable.to_owned(),
                enabled: true
            }
        );
        // Enabling again replaces the entry instead of adding a duplicate.
        enable(&entry, Path::new("/opt/screenglow/screenglow")).expect("repaired");
        let files = std::fs::read_dir(root.join("autostart")).expect("list").count();
        assert_eq!(files, 1);
        disable(&entry).expect("disabled");
        assert_eq!(entry.read().expect("read"), Registration::Absent);
        disable(&entry).expect("disabling twice is harmless");
        assert!(DesktopEntry::contents(Path::new("relative/screenglow")).is_err());
        assert!(DesktopEntry::contents(Path::new("/bad\npath/screenglow")).is_err());
        let _removed = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn entries_disabled_by_the_desktop_are_reported_and_foreign_ones_kept() {
        let owned = "[Desktop Entry]\nExec=/opt/sg/screenglow --autostart\nX-ScreenGlow-Autostart=true\n";
        assert!(matches!(
            parse_entry(owned),
            Registration::Registered { enabled: true, .. }
        ));
        for disabled in ["X-GNOME-Autostart-enabled=false", "Hidden=true"] {
            assert!(matches!(
                parse_entry(&format!("{owned}{disabled}\n")),
                Registration::Registered { enabled: false, .. }
            ));
        }
        assert_eq!(
            parse_entry("[Desktop Entry]\nExec=/usr/bin/screenglow\n"),
            Registration::Foreign
        );
        assert_eq!(
            parse_entry("[Other]\nX-ScreenGlow-Autostart=true\n[Desktop Entry]\nExec=/x\n"),
            Registration::Foreign,
            "the mark only counts inside the Desktop Entry group"
        );
        let root = directory("foreign");
        let path = root.join("screenglow.desktop");
        std::fs::create_dir_all(&root).expect("mkdir");
        let foreign = "[Desktop Entry]\nType=Application\nExec=/usr/bin/screenglow --other\n";
        std::fs::write(&path, foreign).expect("write");
        let entry = DesktopEntry::new(path.clone());
        assert_eq!(
            enable(&entry, Path::new("/opt/sg/screenglow"))
                .expect_err("foreign")
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(disable(&entry).is_err());
        assert_eq!(std::fs::read_to_string(&path).expect("kept"), foreign);
        let _removed = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_moved_executable_makes_the_registration_stale() {
        let root = directory("stale");
        std::fs::create_dir_all(root.join("old")).expect("mkdir");
        std::fs::create_dir_all(root.join("new")).expect("mkdir");
        let old = root.join("old").join("screenglow");
        let new = root.join("new").join("screenglow");
        std::fs::write(&new, "binary").expect("write");
        let entry = DesktopEntry::new(root.join("autostart").join("screenglow.desktop"));
        enable(&entry, &old).expect("registered");
        let status = Status::read(&entry, Ok(new.clone())).expect("status");
        assert!(status.active());
        assert_eq!(status.stale(), Some(old.as_path()));
        enable(&entry, &new).expect("repaired");
        let status = Status::read(&entry, Ok(new)).expect("status");
        assert_eq!(status.stale(), None);
        let unregisterable = Status::read(&entry, Err("deleted".into())).expect("status");
        assert_eq!(
            unregisterable.stale(),
            None,
            "no comparison without a current executable"
        );
        let _removed = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_key_commands_quote_the_gui_executable() {
        let path = Path::new(r"C:\Program Files\Screen Glow\screenglow.exe");
        let command = run_command(path).expect("command");
        assert_eq!(
            command,
            "\"C:\\Program Files\\Screen Glow\\screenglow.exe\" --autostart"
        );
        assert_eq!(
            parse_run_command(&command),
            Registration::Registered {
                executable: path.to_owned(),
                enabled: true
            }
        );
        assert_eq!(
            parse_run_command(r"C:\Tools\SCREENGLOW.EXE --autostart"),
            Registration::Registered {
                executable: PathBuf::from(r"C:\Tools\SCREENGLOW.EXE"),
                enabled: true
            }
        );
        for foreign in [
            r#""C:\Tools\other.exe" --autostart"#,
            r#""C:\Tools\screenglow.exe""#,
            r#""C:\Tools\screenglow-cli.exe" --autostart"#,
            r#""C:\unterminated --autostart"#,
        ] {
            assert_eq!(parse_run_command(foreign), Registration::Foreign, "{foreign}");
        }
        let long = PathBuf::from(format!(r"C:\{}\screenglow.exe", "a".repeat(260)));
        assert!(run_command(&long).is_err());
        assert!(startup_approved(&[0x02, 0, 0, 0]));
        assert!(startup_approved(&[0x06]));
        assert!(!startup_approved(&[0x03, 1, 2]));
        assert!(startup_approved(&[]));
    }

    /// Exercises the real Run key. Opt-in only: it changes the current user's registry, so
    /// run it in a disposable Windows profile, virtual machine or Wine prefix with
    /// `cargo test -- --ignored run_key`.
    #[cfg(windows)]
    #[test]
    #[ignore = "changes the current user's Run key; run only in a disposable profile"]
    fn run_key_round_trip_in_a_disposable_profile() {
        let key = windows_run::RunKey;
        assert_eq!(
            key.read().expect("read"),
            Registration::Absent,
            "refusing to touch an existing ScreenGlow entry"
        );
        let executable = Path::new(r"C:\Users\Test User\Apps\Screen Glow ✓\screenglow.exe");
        enable(&key, executable).expect("registered");
        assert_eq!(
            key.read().expect("read"),
            Registration::Registered {
                executable: executable.to_owned(),
                enabled: true
            }
        );
        enable(&key, Path::new(r"D:\ScreenGlow\screenglow.exe")).expect("repaired in place");
        disable(&key).expect("removed");
        assert_eq!(key.read().expect("read"), Registration::Absent);
    }

    /// An in-memory registry for the policy tests.
    struct Memory(Mutex<Registration>);

    impl Backend for Memory {
        fn location(&self) -> String {
            "memory".into()
        }

        fn read(&self) -> io::Result<Registration> {
            Ok(self.0.lock().expect("registry").clone())
        }

        fn write(&self, executable: &Path) -> io::Result<()> {
            *self.0.lock().expect("registry") = Registration::Registered {
                executable: executable.to_owned(),
                enabled: true,
            };
            Ok(())
        }

        fn remove(&self) -> io::Result<()> {
            *self.0.lock().expect("registry") = Registration::Absent;
            Ok(())
        }
    }

    #[test]
    fn enabling_and_disabling_change_only_screenglows_entry() {
        let backend = Memory(Mutex::new(Registration::Absent));
        enable(&backend, Path::new("/x/screenglow")).expect("enabled");
        assert!(
            Status::read(&backend, Ok("/x/screenglow".into()))
                .expect("status")
                .active()
        );
        disable(&backend).expect("disabled");
        assert_eq!(backend.read().expect("read"), Registration::Absent);
        *backend.0.lock().expect("registry") = Registration::Foreign;
        assert!(enable(&backend, Path::new("/x/screenglow")).is_err());
        assert!(disable(&backend).is_err());
        assert_eq!(backend.read().expect("read"), Registration::Foreign);
    }
}
