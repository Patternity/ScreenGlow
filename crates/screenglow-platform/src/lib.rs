//! Platform backends for the portable ScreenGlow engine.
//!
//! Each backend implements a trait from `screenglow_core::engine::backend`. Linux provides
//! X11 capture, the PipeWire playback monitor and procfs metrics; Windows DXGI and Windows
//! Graphics Capture with WASAPI loopback; macOS ScreenCaptureKit for both picture and sound.

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(any(target_os = "macos", test))]
mod reduce;

#[cfg(windows)]
pub mod windows;
