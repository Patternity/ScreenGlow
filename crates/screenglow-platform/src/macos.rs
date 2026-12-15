//! macOS backends: ScreenCaptureKit for displays, windows and playback audio, Core Graphics for the
//! list of displays and windows, Core Audio for the name of the output.
//!
//! ScreenCaptureKit needs the user's permission ("Screen & System Audio Recording"). Without it every
//! capture reports how to give it.

mod audio;
mod display;
mod process;
mod stream;

pub use audio::CoreAudioMonitor;
pub use display::QuartzDisplay;
pub use process::resource_usage;
