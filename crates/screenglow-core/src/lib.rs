//! Portable ScreenGlow lighting core.
//!
//! Everything here is platform independent and testable without a display, audio device
//! or Bluetooth adapter: the room model and its configuration files, universal pixel
//! layouts, screen color sampling, Spatial Baking (Direct projection, directional field,
//! local emitters), composition layers, Glow Events, audio analysis, the SurpLife protocol
//! encoder, and the [`engine`] that schedules them behind platform traits.

pub mod audio;
pub mod calibration;
pub mod color;
pub mod compositor;
pub mod config;
pub mod engine;
pub mod enhance;
pub mod events;
pub mod frames;
pub mod game;
pub mod geometry;
pub mod masks;
pub mod model;
pub mod numeric;
pub mod projection;
pub mod protocol;
pub mod routing;
pub mod sampling;
pub mod sampling_map;
pub mod scenario;
pub mod spatial;
pub mod state;
pub mod surface;
