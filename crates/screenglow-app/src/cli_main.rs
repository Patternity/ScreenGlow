//! `screenglow-cli`: ScreenGlow as a console application.
//!
//! Same options as `screenglow`; shells wait for it, it prints diagnostics to the console,
//! returns a meaningful exit code and stops cleanly on Ctrl+C. Without `--headless` it opens
//! the same window.

fn main() -> std::process::ExitCode {
    screenglow_app::run_main(screenglow_app::Entry::Console)
}
