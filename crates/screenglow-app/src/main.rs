//! `screenglow`: the ScreenGlow desktop application.
//!
//! On Windows this executable uses the GUI subsystem, so starting it never opens a console
//! window. Use `screenglow-cli` for headless runs and diagnostics in a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    screenglow_app::run_main(screenglow_app::Entry::Gui)
}
