//! Reusable per-light frame buffers passed between the spatial plan and the compositor.

use crate::color::Rgb;
use crate::model::LightId;

/// Which baked layout produced a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// A physical device, by its slot in the plan.
    Device(usize),
    /// A previewed virtual emitter, by its slot in the plan.
    Emitter(usize),
    /// A virtual light previewed as black because local emitters are disabled.
    Placeholder,
}

/// The colors of one light in native index order.
#[derive(Debug, Clone, PartialEq)]
pub struct LightFrame {
    /// The light.
    pub id: LightId,
    /// The layout that produced it.
    pub kind: FrameKind,
    /// Colors in hardware index order.
    pub colors: Vec<Rgb>,
}

/// An ordered set of light frames whose buffers are reused across renders.
#[derive(Debug, Clone, Default)]
pub struct FrameSet {
    frames: Vec<LightFrame>,
    active: usize,
}

impl PartialEq for FrameSet {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl FrameSet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes every frame while keeping the buffers for reuse.
    pub fn clear(&mut self) {
        self.active = 0;
    }

    /// Appends a frame, reusing a spare buffer, and returns its colors for filling.
    pub fn push(&mut self, id: &LightId, kind: FrameKind) -> &mut Vec<Rgb> {
        if self.active == self.frames.len() {
            self.frames.push(LightFrame {
                id: id.clone(),
                kind,
                colors: Vec::new(),
            });
        }
        let frame = &mut self.frames[self.active];
        if frame.id != *id {
            frame.id.clone_from(id);
        }
        frame.kind = kind;
        frame.colors.clear();
        self.active += 1;
        &mut frame.colors
    }

    pub(crate) fn average_toward(&mut self, other: &Self, samples: u32) {
        let fraction = 1.0 / f64::from(samples);
        for (frame, other) in self.frames[..self.active].iter_mut().zip(other.iter()) {
            debug_assert_eq!(frame.id, other.id);
            for (color, other) in frame.colors.iter_mut().zip(&other.colors) {
                *color = crate::color::mix(*color, *other, fraction);
            }
        }
    }

    /// The frames in order.
    pub fn as_slice(&self) -> &[LightFrame] {
        &self.frames[..self.active]
    }

    /// Iterates over the frames in order.
    pub fn iter(&self) -> std::slice::Iter<'_, LightFrame> {
        self.as_slice().iter()
    }

    /// The frame of one light.
    pub fn get(&self, id: &LightId) -> Option<&LightFrame> {
        self.iter().find(|frame| frame.id == *id)
    }

    /// Number of frames.
    pub fn len(&self) -> usize {
        self.active
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.active == 0
    }
}

impl<'a> IntoIterator for &'a FrameSet {
    type Item = &'a LightFrame;
    type IntoIter = std::slice::Iter<'a, LightFrame>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
