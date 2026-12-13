//! Native game lighting: SGLP directional fields and events mapped into the room.
//!
//! A game describes light relative to its camera in the SGLP canonical basis (+X right,
//! +Y forward, +Z up). The room maps that basis onto the Listener Anchor: forward points from
//! the listener toward the associated display, right is forward turned a quarter turn
//! clockwise in plan view, and up is the room's +Z. Receiver points are converted with three
//! dot products of their offset from the anchor ([`ListenerBasis::canonical`]) and sampled on
//! the SGLP grid ([`field_taps`]) during Spatial Baking; game frames only refresh colors.
//!
//! The plan uses X across and Y down the page with Z up, so the screen's `right`/`forward`
//! pair is not a right-handed viewing basis. [`ListenerBasis`] derives a proper one, which
//! the tests pin against the SGLP conformance directions.

use std::collections::HashMap;

use sglp_core::{Dimensions, Direction, EventTrigger, FORWARD};

use crate::color::{Rgb, from_rgb8, mix, parse_hex, scale};
use crate::frames::FrameKind;
use crate::geometry::Zone;
use crate::model::{Light, LightIndex, LightingSource, Listener, Room, Settings};
use crate::numeric::index_from_f64;
use crate::projection::Tap;
use crate::routing::Target;
use crate::spatial::SpatialPlan;

/// Seconds over which an admitted game event fades in (at most 20% of its duration).
const EVENT_FADE_IN: f64 = 0.08;
/// Seconds over which a game event fades out at its end, on cancellation or on disconnect
/// (at most 30% of its duration).
const EVENT_FADE_OUT: f64 = 0.15;
/// Upper bound on overlaid game events (the protocol allows 4 sessions × 32 events).
pub const MAX_GAME_EVENTS: usize = 128;

/// Topology (width × height) of a native directional field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldShape {
    /// Columns around the azimuth (16, 32, 64 or 128).
    pub width: u16,
    /// Rows from the north to the south pole (half the width).
    pub height: u16,
}

impl FieldShape {
    /// The SGLP dimensions, when the shape is a supported v1 size.
    pub fn dimensions(self) -> Option<Dimensions> {
        Dimensions::new(self.width, self.height).ok()
    }

    /// Payload bytes of one RGB8 frame.
    pub fn bytes(self) -> usize {
        usize::from(self.width) * usize::from(self.height) * 3
    }
}

impl std::fmt::Display for FieldShape {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}×{}", self.width, self.height)
    }
}

/// The SGLP viewing basis of the Listener Anchor in room coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListenerBasis {
    /// Anchor position (X, Y, height).
    pub origin: [f64; 3],
    /// Horizontal unit vector of the listener's right (SGLP +X).
    pub right: [f64; 2],
    /// Horizontal unit vector of the listener's forward (SGLP +Y).
    pub forward: [f64; 2],
}

impl ListenerBasis {
    /// The basis of a listener at `origin` with a heading in degrees (clockwise in plan view,
    /// 0 facing up the plan).
    pub fn new(origin: [f64; 3], yaw: f64) -> Self {
        let angle = yaw.to_radians();
        let (sin, cos) = angle.sin_cos();
        Self {
            origin,
            right: [cos, sin],
            forward: [sin, -cos],
        }
    }

    /// Heading in degrees, clockwise in plan view, 0 facing up the plan.
    pub fn yaw(&self) -> f64 {
        self.forward[0].atan2(-self.forward[1]).to_degrees()
    }

    /// The canonical SGLP direction of a room point, or `None` at the anchor itself.
    ///
    /// The result is not normalized; SGLP sampling and event weights scale it.
    pub fn canonical(&self, point: [f64; 3]) -> Option<Direction> {
        let delta = [
            point[0] - self.origin[0],
            point[1] - self.origin[1],
            point[2] - self.origin[2],
        ];
        let x = delta[0] * self.right[0] + delta[1] * self.right[1];
        let y = delta[0] * self.forward[0] + delta[1] * self.forward[1];
        let z = delta[2];
        let extent = x.abs().max(y.abs()).max(z.abs());
        (extent > 1e-9 && extent.is_finite()).then_some([x, y, z])
    }
}

/// Resolves the Listener Anchor of `room` while `active` is the captured display.
///
/// An explicit anchor keeps its position; with Face Display it turns toward its associated
/// display (or the active one), falling back to the display's viewing orientation when it
/// stands exactly above the display center. Without an anchor, the default sits in front
/// of the display ([`Listener::in_front_of`]); without any display, at the room center.
pub fn associated_display<'a>(room: &'a Room, preferred: &str) -> Option<&'a crate::model::Screen> {
    let associated = room
        .listener
        .as_ref()
        .map(|listener| listener.display.as_str())
        .filter(|display| !display.is_empty())
        .unwrap_or(preferred);
    room.screen(associated).or_else(|| room.screens.first())
}

/// Resolves the anchor against the associated display.
pub fn resolve_listener(room: &Room, preferred: &str) -> ListenerBasis {
    let screen = associated_display(room, preferred);
    let listener: Option<Listener> = room
        .listener
        .clone()
        .or_else(|| screen.map(|screen| Listener::in_front_of(screen, room.width, room.height)));
    let Some(listener) = listener else {
        return ListenerBasis::new([room.width / 2.0, room.height / 2.0, 0.0], 0.0);
    };
    let yaw = match screen.filter(|_| listener.face_display) {
        Some(screen) => {
            let dx = screen.x - listener.x;
            let dy = screen.y - listener.y;
            if dx.hypot(dy) > 1e-9 {
                dx.atan2(-dy).to_degrees()
            } else {
                screen.rotation
            }
        }
        None => listener.yaw,
    };
    ListenerBasis::new([listener.x, listener.y, listener.z], yaw)
}

/// Baked bilinear taps of a direction on the SGLP grid (grid index `row * width + column`).
///
/// Coordinates come from [`Dimensions::coordinates`]; the taps wrap horizontally, clamp
/// vertically and read column zero on the pole rows, exactly like
/// [`sglp_core::RgbField::sample`]. `None` (a point at the anchor) samples forward on the
/// equator. Coincident taps are merged and zero weights dropped.
pub fn field_taps(dimensions: Dimensions, direction: Option<Direction>) -> Box<[Tap]> {
    let [u, v] = dimensions
        .coordinates(direction.unwrap_or(FORWARD))
        .or_else(|_| dimensions.coordinates(FORWARD))
        .unwrap_or([0.0, 0.0]);
    let width = dimensions.width();
    let last = dimensions.height() - 1;
    let left = index_from_f64(u.floor()) % width;
    let right = (left + 1) % width;
    let top = index_from_f64(v.floor()).min(last);
    let bottom = (top + 1).min(last);
    let (across, down) = (u.fract(), v.fract());
    let cell = |column: usize, row: usize| row * width + if row == 0 || row == last { 0 } else { column };
    let mut taps: Vec<Tap> = Vec::with_capacity(4);
    for (index, weight) in [
        (cell(left, top), (1.0 - across) * (1.0 - down)),
        (cell(right, top), across * (1.0 - down)),
        (cell(left, bottom), (1.0 - across) * down),
        (cell(right, bottom), across * down),
    ] {
        match taps.iter_mut().find(|tap| tap.index == index) {
            Some(tap) => tap.weight += weight,
            None => taps.push(Tap { index, weight }),
        }
    }
    taps.retain(|tap| tap.weight != 0.0);
    taps.into_boxed_slice()
}

/// One live game session as reported by the protocol layer, in authorization order.
#[derive(Debug, Clone, PartialEq)]
pub struct GameSession {
    /// Opaque session identifier.
    pub id: String,
    /// Self-declared application ID (metadata, not proof of identity).
    pub application_id: String,
    /// Self-declared application name.
    pub application_name: String,
    /// Negotiated field topology; `None` for events-only sessions.
    pub field: Option<FieldShape>,
    /// Negotiated maximum field rate.
    pub max_fps: u32,
    /// The latest complete field.
    pub frame: Option<GameFrame>,
    /// Fields received since the session started.
    pub fields_received: u64,
    /// Whether the session may send events.
    pub events_granted: bool,
    /// Accepted events that have not expired or been cancelled.
    pub events: Vec<GameEvent>,
}

/// The latest field of a session.
#[derive(Debug, Clone, PartialEq)]
pub struct GameFrame {
    /// Wire sequence number of the frame.
    pub sequence: u32,
    /// RGB8 bytes, row-major from the north pole.
    pub rgb: std::sync::Arc<[u8]>,
    /// Whether the field is younger than the negotiated staleness limit.
    pub fresh: bool,
    /// Seconds the session has delivered fresh fields without interruption.
    pub fresh_for: f64,
}

/// An accepted game event.
#[derive(Debug, Clone, PartialEq)]
pub struct GameEvent {
    /// The validated trigger.
    pub trigger: EventTrigger,
    /// Seconds until the protocol layer expires it.
    pub remaining: f64,
}

/// Why the base source is what it is; shown in the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceReason {
    /// Game integration is off or the source mode is Screen Capture.
    Configured,
    /// A game field drives the base light.
    Native,
    /// Native Game Lighting waits for a game; no base light meanwhile.
    WaitingDark,
    /// Native Game Lighting waits for a game and shows the configured base meanwhile.
    WaitingFallback,
    /// Automatic: no game field, so the configured base is used.
    Fallback,
    /// Game lighting is not allowed by the user.
    NotAllowed,
}

impl SourceReason {
    /// A short user-facing description.
    pub fn label(self) -> &'static str {
        match self {
            SourceReason::Configured => "Configured base",
            SourceReason::Native => "Native game lighting",
            SourceReason::WaitingDark => "Waiting for a game (no base light)",
            SourceReason::WaitingFallback => "Waiting for a game (configured base)",
            SourceReason::Fallback => "Automatic: configured base",
            SourceReason::NotAllowed => "Game lighting not allowed",
        }
    }
}

/// Chooses at most one native producer, keeping ownership stable.
///
/// The rules follow SGLP §7.2: an explicit choice wins and never switches to another
/// application; a healthy owner is never preempted; initially the producer that has been
/// fresh the longest (first to deliver) wins; after a loss the next fresh producer in
/// authorization order is promoted. Events-only sessions never own the base.
#[derive(Debug, Clone, Default)]
pub struct Arbiter {
    owner: Option<String>,
}

impl Arbiter {
    /// An arbiter without an owner.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current owner session.
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Re-evaluates ownership for `sessions` (authorization order) under `settings`.
    pub fn decide<'a>(
        &mut self,
        settings: &Settings,
        sessions: &'a [GameSession],
    ) -> Option<&'a GameSession> {
        let game = &settings.game;
        let enabled = game.enabled && game.allow_lighting && game.source != LightingSource::ScreenCapture;
        let selected = (!game.selected_application.is_empty()).then_some(game.selected_application.as_str());
        let eligible = |session: &GameSession| {
            enabled
                && session.field.is_some()
                && session.frame.as_ref().is_some_and(|frame| frame.fresh)
                && game
                    .applications
                    .get(&session.application_id)
                    .is_none_or(|application| application.allowed)
                && selected.is_none_or(|selected| selected == session.application_id)
        };
        let current = self
            .owner
            .as_deref()
            .and_then(|owner| sessions.iter().find(|session| session.id == owner))
            .filter(|session| eligible(session));
        let chosen = match current {
            Some(session) => Some(session),
            // After a loss, promote in authorization order.
            None if self.owner.is_some() => sessions.iter().find(|session| eligible(session)),
            // Initially, the producer that has delivered fresh fields the longest; ties keep
            // authorization order.
            None => {
                let age = |session: &GameSession| session.frame.as_ref().map_or(0.0, |frame| frame.fresh_for);
                let mut first: Option<&GameSession> = None;
                for session in sessions.iter().filter(|session| eligible(session)) {
                    if first.is_none_or(|best| age(session) > age(best)) {
                        first = Some(session);
                    }
                }
                first
            }
        };
        self.owner = chosen.map(|session| session.id.clone());
        chosen
    }

    /// Forgets the owner.
    pub fn clear(&mut self) {
        self.owner = None;
    }
}

/// Per-point weights of one game event on one frame.
#[derive(Debug, Clone, PartialEq)]
enum Weights {
    /// Every point of the frame.
    Uniform,
    /// One weight per point.
    Points(Box<[f32]>),
}

#[derive(Debug, Clone)]
struct OverlayEvent {
    session: String,
    trigger: EventTrigger,
    color: Rgb,
    order: u64,
    started: f64,
    ends: f64,
    released: Option<f64>,
    weights: HashMap<FrameKind, Weights>,
}

impl OverlayEvent {
    /// Envelope from 0 to 1 at `now`, before intensity.
    fn envelope(&self, now: f64) -> f64 {
        let duration = (self.ends - self.started).max(1e-6);
        let fade_in = (0.2 * duration).min(EVENT_FADE_IN);
        let fade_out = (0.3 * duration).min(EVENT_FADE_OUT);
        let mut ramp = ((now - self.started) / fade_in).min((self.ends - now) / fade_out);
        if let Some(released) = self.released {
            ramp = ramp.min(1.0 - (now - released) / fade_out);
        }
        let ramp = ramp.clamp(0.0, 1.0);
        ramp * ramp * (3.0 - 2.0 * ramp)
    }

    fn finished(&self, now: f64) -> bool {
        let fade_out = (0.3 * (self.ends - self.started)).min(EVENT_FADE_OUT);
        now >= self.ends || self.released.is_some_and(|released| now >= released + fade_out)
    }
}

/// Counts of the event layer, for the interface and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverlayStats {
    /// Events overlaid now (including fading ones).
    pub active: usize,
    /// Events admitted since start.
    pub admitted: u64,
    /// Events released early by cancellation, revocation or disconnect.
    pub released: u64,
}

/// SGLP events overlaid on the live base.
///
/// Events are keyed by session and event ID. A new event fades in; an event that disappears
/// from its session (cancelled, revoked, disconnected) fades out; expiry ends it. Weights per
/// point are computed once on admission from the Listener Anchor and recomputed only when the
/// plan or the anchor changes. The overlay blends a solid color into the composed frame by
/// `intensity × weight × envelope × user limit`, after audio and decorative layers and before
/// local Glow Events and Manual Override, so local priorities and overrides always win.
#[derive(Debug, Clone, Default)]
pub struct GameOverlay {
    events: Vec<OverlayEvent>,
    plan: Option<u64>,
    basis: Option<ListenerBasis>,
    target: String,
    next_order: u64,
    stats: OverlayStats,
}

impl GameOverlay {
    /// An empty overlay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether any event is overlaid.
    pub fn is_active(&self) -> bool {
        !self.events.is_empty()
    }

    /// Counters for the interface.
    pub fn stats(&self) -> OverlayStats {
        OverlayStats {
            active: self.events.len(),
            ..self.stats
        }
    }

    /// Releases every event (fade out), for example when events are disallowed.
    pub fn release_all(&mut self, now: f64) {
        for event in &mut self.events {
            if event.released.is_none() {
                event.released = Some(now);
                self.stats.released += 1;
            }
        }
    }

    /// Removes events whose lifetime or fade-out has finished; returns whether any did.
    pub fn expire(&mut self, now: f64) -> bool {
        let before = self.events.len();
        self.events.retain(|event| !event.finished(now));
        before != self.events.len()
    }

    /// Drops every event immediately.
    pub fn clear(&mut self) {
        self.events.clear();
    }

    /// Reconciles the overlay with the sessions' current events.
    ///
    /// New `(session, id)` pairs are admitted, pairs that disappeared fade out, and finished
    /// events are removed. Returns whether anything changed.
    pub fn sync(&mut self, sessions: &[GameSession], allowed: bool, now: f64) -> bool {
        let mut changed = false;
        for event in &mut self.events {
            let present = allowed
                && sessions.iter().any(|session| {
                    session.id == event.session
                        && session
                            .events
                            .iter()
                            .any(|candidate| candidate.trigger.id == event.trigger.id)
                });
            if !present && event.released.is_none() && now < event.ends {
                event.released = Some(now);
                self.stats.released += 1;
                changed = true;
            }
        }
        if allowed {
            for session in sessions {
                for incoming in &session.events {
                    if self.events.len() >= MAX_GAME_EVENTS {
                        break;
                    }
                    let known = self.events.iter().any(|event| {
                        event.session == session.id
                            && event.trigger.id == incoming.trigger.id
                            && event.released.is_none()
                            && !event.finished(now)
                    });
                    if known || incoming.remaining <= 0.0 {
                        continue;
                    }
                    let Some(color) = parse_hex(&incoming.trigger.color) else {
                        continue;
                    };
                    let duration = f64::from(incoming.trigger.duration_ms) / 1000.0;
                    let ends = now + incoming.remaining.min(duration);
                    self.events.push(OverlayEvent {
                        session: session.id.clone(),
                        trigger: incoming.trigger.clone(),
                        color: from_rgb8(color),
                        order: self.next_order,
                        started: (ends - duration).min(now),
                        ends,
                        released: None,
                        weights: HashMap::new(),
                    });
                    self.next_order += 1;
                    self.stats.admitted += 1;
                    changed = true;
                }
            }
        }
        let before = self.events.len();
        self.events.retain(|event| !event.finished(now));
        changed |= before != self.events.len();
        // Lower priority first, so higher priorities are blended on top.
        self.events
            .sort_by_key(|event| (event.trigger.effective_priority(), event.order));
        changed
    }

    /// Computes per-point weights for `plan` from the anchor; cheap when nothing changed.
    pub fn prepare(
        &mut self,
        plan: &SpatialPlan,
        basis: &ListenerBasis,
        settings: &Settings,
        lights: &LightIndex,
    ) {
        let target_text = settings.game.event_target.as_str();
        if self.plan == Some(plan.generation())
            && self.basis.as_ref() == Some(basis)
            && self.target == target_text
            && self.events.iter().all(|event| !event.weights.is_empty())
        {
            return;
        }
        let target = Target::parse(target_text);
        let reachable = |id| {
            lights
                .get(&settings.room, id)
                .is_some_and(|light: &Light| target.matches(light))
        };
        for event in &mut self.events {
            event.weights.clear();
            for (slot, device) in plan.devices().iter().enumerate() {
                if !reachable(&device.id) {
                    continue;
                }
                let points = device.zones.iter().map(Zone::position);
                if let Some(weights) = weights(&event.trigger, basis, points) {
                    event.weights.insert(FrameKind::Device(slot), weights);
                }
            }
            for (slot, emitter) in plan.emitters().iter().enumerate() {
                if !reachable(&emitter.id) || emitter.retained.is_empty() {
                    continue;
                }
                let points = emitter
                    .retained
                    .iter()
                    .filter_map(|(index, _)| emitter.zones.get(*index))
                    .map(Zone::position);
                if let Some(weights) = weights(&event.trigger, basis, points) {
                    event.weights.insert(FrameKind::Emitter(slot), weights);
                }
            }
            if event.weights.is_empty() {
                // Marks the event as prepared even when it reaches nothing.
                event
                    .weights
                    .insert(FrameKind::Placeholder, Weights::Points(Box::new([])));
            }
        }
        self.plan = Some(plan.generation());
        self.basis = Some(*basis);
        target_text.clone_into(&mut self.target);
    }

    /// Blends the active events into one composed frame.
    pub fn apply(&self, kind: FrameKind, colors: &mut [Rgb], settings: &Settings, now: f64) {
        let limit = settings.game.event_intensity;
        for event in &self.events {
            let Some(weights) = event.weights.get(&kind) else {
                continue;
            };
            let strength = event.trigger.intensity * limit * event.envelope(now);
            if strength <= 0.0 {
                continue;
            }
            let tint = scale(event.color, settings.brightness);
            match weights {
                Weights::Uniform => {
                    for color in colors.iter_mut() {
                        *color = mix(*color, tint, strength);
                    }
                }
                Weights::Points(points) => {
                    for (color, weight) in colors.iter_mut().zip(points.iter()) {
                        if *weight > 0.0 {
                            *color = mix(*color, tint, strength * f64::from(*weight));
                        }
                    }
                }
            }
        }
    }
}

/// Reference angular weights of `trigger` on `points`; `None` when no point is reached.
fn weights(
    trigger: &EventTrigger,
    basis: &ListenerBasis,
    points: impl Iterator<Item = [f64; 3]>,
) -> Option<Weights> {
    let omnidirectional = trigger.direction.is_none() || trigger.spread_degrees == Some(360.0);
    if omnidirectional {
        return Some(Weights::Uniform);
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "weights in [0, 1] stored compactly"
    )]
    let values: Box<[f32]> = points
        .map(|point| trigger.weight(basis.canonical(point)).unwrap_or(0.0) as f32)
        .collect();
    values
        .iter()
        .any(|weight| *weight > 0.0)
        .then_some(Weights::Points(values))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Screen;

    fn approx(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    /// A display at the top of the plan facing down; the listener below it faces up.
    fn room() -> Room {
        let mut room = Room::default();
        room.screens.push(Screen::new("DP-1", 3.0, 0.5, 1.0));
        room.listener = Some(Listener {
            x: 3.0,
            y: 2.0,
            z: 1.0,
            yaw: 0.0,
            face_display: true,
            display: String::new(),
        });
        room
    }

    #[test]
    fn room_points_map_to_the_canonical_axes() {
        let basis = resolve_listener(&room(), "DP-1");
        let origin = basis.origin;
        let at =
            |dx: f64, dy: f64, dz: f64| basis.canonical([origin[0] + dx, origin[1] + dy, origin[2] + dz]);
        // Toward the display (up the plan) is forward; +X on the plan is the viewer's right.
        assert!(approx(at(0.0, -1.0, 0.0).expect("forward"), [0.0, 1.0, 0.0]));
        assert!(approx(at(1.0, 0.0, 0.0).expect("right"), [1.0, 0.0, 0.0]));
        assert!(approx(at(-1.0, 0.0, 0.0).expect("left"), [-1.0, 0.0, 0.0]));
        assert!(approx(at(0.0, 1.0, 0.0).expect("behind"), [0.0, -1.0, 0.0]));
        assert!(approx(at(0.0, 0.0, 1.0).expect("up"), [0.0, 0.0, 1.0]));
        assert!(approx(at(0.0, 0.0, -1.0).expect("down"), [0.0, 0.0, -1.0]));
        assert_eq!(basis.canonical(origin), None);
        assert!((basis.yaw()).abs() < 1e-9);
    }

    #[test]
    fn the_basis_is_right_handed_for_every_heading() {
        for yaw in [-170.0, -90.0, 0.0, 33.0, 90.0, 180.0] {
            let basis = ListenerBasis::new([0.0; 3], yaw);
            // Physical up = right × forward, with the plan's Y pointing down the page.
            let [rx, ry] = basis.right;
            let [fx, fy] = basis.forward;
            let up = -(rx * fy - ry * fx);
            assert!((up - 1.0).abs() < 1e-12, "yaw {yaw}");
            assert!((basis.yaw() - yaw).abs() < 1e-9 || (basis.yaw() - yaw).abs() > 359.0);
        }
    }

    #[test]
    fn a_listener_facing_a_display_head_on_has_its_rotation() {
        for rotation in [0.0, 30.0, 90.0, -120.0] {
            let mut screen = Screen::new("DP-1", 3.0, 2.0, 1.0);
            screen.rotation = rotation;
            let mut room = Room::default();
            room.screens.push(screen.clone());
            let basis = resolve_listener(&room, "DP-1");
            let toward = [screen.x - basis.origin[0], screen.y - basis.origin[1], 0.0];
            let direction = basis
                .canonical([screen.x, screen.y, basis.origin[2]])
                .expect("display");
            assert!(
                direction[0].abs() < 1e-9,
                "display straight ahead at rotation {rotation}"
            );
            assert!(direction[1] > 0.0);
            assert!(
                toward[0].hypot(toward[1]) > 0.5,
                "default anchor in front of the display"
            );
        }
    }

    #[test]
    fn field_taps_match_the_sglp_reference_sampler() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        for dimensions in Dimensions::SUPPORTED {
            let mut field = Vec::with_capacity(dimensions.payload_len());
            for index in 0..dimensions.payload_len() {
                field.push(u8::try_from((index * 37 + 11) % 256).expect("byte"));
            }
            // Producers must keep pole rows uniform.
            let width = dimensions.width();
            let last = dimensions.height() - 1;
            for row in [0, last] {
                let pole = [
                    field[row * width * 3],
                    field[row * width * 3 + 1],
                    field[row * width * 3 + 2],
                ];
                for column in 0..width {
                    field[(row * width + column) * 3..(row * width + column) * 3 + 3].copy_from_slice(&pole);
                }
            }
            let reference = sglp_core::RgbField::new(dimensions, &field).expect("field");
            let mut directions = vec![
                sglp_core::FORWARD,
                sglp_core::BEHIND,
                sglp_core::UP,
                sglp_core::DOWN,
            ];
            directions.extend((0..300).map(|_| [next(), next(), next()]));
            directions.push([-1e-12, -1.0, 0.0]);
            for direction in directions {
                let Ok(expected) = reference.sample(direction) else {
                    continue;
                };
                let taps = field_taps(dimensions, Some(direction));
                let total: f64 = taps.iter().map(|tap| tap.weight).sum();
                assert!((total - 1.0).abs() < 1e-9);
                for (channel, expected) in expected.iter().enumerate() {
                    let value: f64 = taps
                        .iter()
                        .map(|tap| f64::from(field[tap.index * 3 + channel]) * tap.weight / 255.0)
                        .sum();
                    assert!((value - expected).abs() < 1e-9, "{direction:?} {dimensions:?}");
                }
            }
        }
    }

    #[test]
    fn arbiter_keeps_a_healthy_owner_and_promotes_in_authorization_order() {
        let mut settings = Settings::default();
        settings.game.enabled = true;
        let session = |id: &str, fresh: bool, fresh_for: f64| GameSession {
            id: id.to_owned(),
            application_id: format!("org.example.{id}"),
            application_name: id.to_owned(),
            field: Some(FieldShape { width: 16, height: 8 }),
            max_fps: 30,
            frame: Some(GameFrame {
                sequence: 1,
                rgb: std::sync::Arc::from(vec![0; 384]),
                fresh,
                fresh_for,
            }),
            fields_received: 1,
            events_granted: false,
            events: Vec::new(),
        };
        let mut arbiter = Arbiter::new();
        // Initially the producer that delivered first wins, not authorization order.
        let sessions = vec![session("a", true, 0.1), session("b", true, 2.0)];
        assert_eq!(
            arbiter.decide(&settings, &sessions).map(|s| s.id.as_str()),
            Some("b")
        );
        // A newly connected producer never preempts a healthy owner.
        let sessions = vec![
            session("a", true, 5.0),
            session("b", true, 2.1),
            session("c", true, 9.0),
        ];
        assert_eq!(
            arbiter.decide(&settings, &sessions).map(|s| s.id.as_str()),
            Some("b")
        );
        // After a loss, promotion follows authorization order.
        let sessions = vec![
            session("a", true, 5.0),
            session("b", false, 0.0),
            session("c", true, 9.0),
        ];
        assert_eq!(
            arbiter.decide(&settings, &sessions).map(|s| s.id.as_str()),
            Some("a")
        );
        // An explicit choice never switches to another application.
        settings.game.selected_application = "org.example.c".to_owned();
        let sessions = vec![session("a", true, 5.0), session("c", false, 0.0)];
        assert_eq!(arbiter.decide(&settings, &sessions), None);
        let sessions = vec![session("a", true, 5.0), session("c", true, 0.1)];
        assert_eq!(
            arbiter.decide(&settings, &sessions).map(|s| s.id.as_str()),
            Some("c")
        );
        // Screen Capture and disallowed lighting never select a producer.
        settings.game.selected_application.clear();
        settings.game.source = LightingSource::ScreenCapture;
        assert_eq!(arbiter.decide(&settings, &sessions), None);
        settings.game.source = LightingSource::Automatic;
        settings.game.allow_lighting = false;
        assert_eq!(arbiter.decide(&settings, &sessions), None);
    }
}
