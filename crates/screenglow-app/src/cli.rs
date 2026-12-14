//! Command-line options.

use std::path::PathBuf;

/// Usage text.
pub(crate) const USAGE: &str = "\
Usage: screenglow [OPTIONS]

Options:
  --start                   Start lighting immediately
  --seconds <SECONDS>       Close after the given time
  --metrics                 Log capture, composition, CPU, RSS and device metrics
  --config-root <DIR>       Keep every file in an isolated profile below <DIR>/screenglow
                            instead of the standard per-user locations
  --import-config <FILE>   Import a room.json or ScreenGlow configuration read-only
  --import-python-config    Re-import the Python room.json (it is never modified)
  --no-bluetooth            Do not use the system Bluetooth stack (emulated devices only)
  --headless                Run the engine without a window (with --seconds or until SIGINT)
  --tray                    Start hidden in the system tray (if the desktop has one)
  --autostart               Started at login: apply Startup & Behavior without taking focus
  --save                    In headless mode, save the configuration on exit
  --update-self-test        Print the version and check that the configuration is readable
  --install-launcher        Add ScreenGlow to the application menu (Linux; the desktop
                            application also does this at each start until removed)
  --remove-launcher         Remove ScreenGlow from the application menu and keep it removed
  -h, --help                Show this help

The updater starts ScreenGlow with --apply-update FILE and --update-confirm FILE;
these internal options accept only the profile's own update transaction.";

/// Parsed options.
#[derive(Debug, Default, Clone, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "independent command-line flags")]
pub(crate) struct Options {
    pub(crate) start: bool,
    pub(crate) seconds: Option<f64>,
    pub(crate) metrics: bool,
    pub(crate) config_root: Option<PathBuf>,
    pub(crate) import_python: bool,
    pub(crate) import_config: Option<PathBuf>,
    pub(crate) no_bluetooth: bool,
    pub(crate) headless: bool,
    pub(crate) tray: bool,
    pub(crate) autostart: bool,
    pub(crate) save: bool,
    pub(crate) help: bool,
    pub(crate) update_self_test: bool,
    pub(crate) apply_update: Option<PathBuf>,
    pub(crate) update_confirm: Option<PathBuf>,
    /// `--install-launcher` (true) or `--remove-launcher` (false).
    pub(crate) launcher: Option<bool>,
}

impl Options {
    /// Parses arguments without the program name.
    pub(crate) fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut options = Self::default();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--start" => options.start = true,
                "--metrics" => options.metrics = true,
                "--import-python-config" => options.import_python = true,
                "--import-config" => {
                    options.import_config = Some(PathBuf::from(
                        arguments.next().ok_or("--import-config needs a file")?,
                    ));
                }
                "--no-bluetooth" => options.no_bluetooth = true,
                "--headless" => options.headless = true,
                "--tray" => options.tray = true,
                "--autostart" => options.autostart = true,
                "--save" => options.save = true,
                "--update-self-test" => options.update_self_test = true,
                "--install-launcher" | "--remove-launcher" => {
                    let install = argument == "--install-launcher";
                    if options.launcher.is_some_and(|other| other != install) {
                        return Err("--install-launcher and --remove-launcher exclude each other".to_owned());
                    }
                    options.launcher = Some(install);
                }
                "--apply-update" => {
                    options.apply_update = Some(PathBuf::from(
                        arguments.next().ok_or("--apply-update needs a file")?,
                    ));
                }
                "--update-confirm" => {
                    options.update_confirm = Some(PathBuf::from(
                        arguments.next().ok_or("--update-confirm needs a file")?,
                    ));
                }
                "-h" | "--help" => options.help = true,
                "--seconds" => {
                    let value = arguments.next().ok_or("--seconds needs a value")?;
                    let seconds: f64 = value
                        .parse()
                        .map_err(|_| format!("invalid --seconds value {value:?}"))?;
                    if seconds <= 0.0 || std::time::Duration::try_from_secs_f64(seconds).is_err() {
                        return Err(format!("invalid --seconds value {value:?}"));
                    }
                    options.seconds = Some(seconds);
                }
                "--config-root" => {
                    options.config_root = Some(PathBuf::from(
                        arguments.next().ok_or("--config-root needs a directory")?,
                    ));
                }
                other => return Err(format!("unknown option {other:?}")),
            }
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Options, String> {
        Options::parse(arguments.iter().map(|argument| (*argument).to_owned()))
    }

    #[test]
    fn parses_flags_and_values() {
        let options = parse(&[
            "--start",
            "--seconds",
            "2.5",
            "--config-root",
            "/tmp/x",
            "--metrics",
        ])
        .expect("valid");
        assert!(options.start && options.metrics && !options.autostart);
        assert!(parse(&["--autostart"]).expect("valid").autostart);
        let update = parse(&["--update-confirm", "/s/t.json", "--update-self-test"]).expect("valid");
        assert_eq!(update.update_confirm, Some(PathBuf::from("/s/t.json")));
        assert!(update.update_self_test);
        assert!(parse(&["--apply-update"]).is_err());
        assert_eq!(options.seconds, Some(2.5));
        assert_eq!(options.config_root, Some(PathBuf::from("/tmp/x")));
        assert!(parse(&["--seconds"]).is_err());
        assert!(parse(&["--seconds", "-1"]).is_err());
        assert!(parse(&["--seconds", "1e300"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        assert_eq!(
            parse(&["--install-launcher"]).expect("valid").launcher,
            Some(true)
        );
        assert_eq!(
            parse(&["--remove-launcher"]).expect("valid").launcher,
            Some(false)
        );
        assert!(parse(&["--install-launcher", "--remove-launcher"]).is_err());
        assert_eq!(options.launcher, None);
    }
}
