# Contextual object actions

Right-clicking a fixture, emitter, display or Listener Anchor opens one compact overlay in the plan. egui's click/drag recognition distinguishes the gesture from panning. A drag, outside click or Escape dismisses the overlay. It clamps to the plan bounds, works with the inspector closed and leaves the normal selection and camera controls intact.

- Power submits the existing per-device command for physical fixtures. The tooltip exposes pending and unconfirmed results. It affects neither other fixtures nor the lighting engine. Emitter and display power changes their participation in the model. The Listener Anchor has no power action.
- Settings opens the existing Room inspector on the object.
- Delete asks for confirmation, then removes the object. Display removal repairs active and listener associations. Explicit object-target routes that no longer resolve are disabled. Broad group, tag and region targets retain their meaning. Removing a physical fixture releases its frame target through normal engine reconciliation and does not unpair it.

Tests cover clamping, deletion references, normal click behavior, and geometry preservation. The existing per-device power scheduler tests cover stale and disabled frames. Visually confirm the overlay placement and glyphs on native Windows and at unusual DPI scales.
