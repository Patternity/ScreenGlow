//! Linux backends: X11 (RandR + XRender) capture, PipeWire playback monitor, procfs metrics.

mod pipewire;
mod process;
mod x11;

pub use pipewire::{PipeWireMonitor, default_sink_events};
pub use process::resource_usage;
pub use x11::X11Display;
