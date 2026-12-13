//! The engine and its platform boundaries.
//!
//! [`Engine`] schedules capture, audio, composition, link status and preview at independent
//! rates; [`backend`] defines the platform traits; [`runner`] hosts an engine on its own
//! thread and exchanges latest-state messages with the user interface.

pub mod backend;
#[expect(
    clippy::module_inception,
    reason = "the engine module's main item lives in engine.rs"
)]
mod engine;
pub mod runner;

pub use engine::{
    AUDIO_OUTPUT_EVENT, CONNECTION_EVENT, CalibrationRequest, Command, EVENT_NAMES, Engine, EngineView,
    EventReport, EventStatus, GameSessionState, GameSessionView, GameView, Metrics, Presence, event_defaults,
};
