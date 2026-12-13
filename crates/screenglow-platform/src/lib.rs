//! Platform backends for the portable ScreenGlow engine.
//!
//! Each backend implements a trait from `screenglow_core::engine::backend`. Linux provides
//! X11 capture, the PipeWire playback monitor and procfs metrics; a Windows port adds a
//! sibling module (for example DXGI capture and WASAPI loopback) behind the same traits.

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(windows)]
pub mod windows;
