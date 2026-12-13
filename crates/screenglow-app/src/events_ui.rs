//! The Glow Event editor: color, timing, priority, target and point range, with an immediate
//! Test Event that runs the unsaved draft through the real event engine.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use eframe::egui::{self, Color32, RichText, TextEdit, Ui};
use screenglow_core::color::{format_hex, parse_hex};
use screenglow_core::engine::{
    AUDIO_OUTPUT_EVENT, CONNECTION_EVENT, EVENT_NAMES, EventReport, EventStatus, event_defaults,
};
use screenglow_core::events::{DEFAULT_DURATION, DEFAULT_INTENSITY, GlowEvent};
use screenglow_core::geometry::device_zones;
use screenglow_core::masks::{MaskSpec, Masks, pixel_indices, point_masks};
use screenglow_core::model::{EventBlend, EventRule, Light, Screen, Settings};
use screenglow_core::routing::Target;

use crate::names::{light_title, shorten};
use crate::theme;
use crate::widgets::{self, PointAction, PointCell};

/// Named priority levels; the stored value stays the existing integer priority.
pub(crate) const PRIORITY_LEVELS: [(i64, &str); 4] =
    [(0, "Low"), (1, "Normal"), (2, "High"), (3, "Critical")];

/// Ready-made event colors.
const PRESETS: [[u8; 3]; 8] = [
    [255, 40, 40],
    [255, 164, 40],
    [255, 230, 40],
    [57, 218, 112],
    [40, 224, 208],
    [40, 120, 255],
    [170, 70, 255],
    [255, 255, 255],
];

/// An editable copy of one event rule.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EventDraft {
    pub(crate) name: String,
    pub(crate) color: [u8; 3],
    pub(crate) duration: f64,
    pub(crate) intensity: f64,
    pub(crate) priority: i64,
    pub(crate) blend: EventBlend,
    pub(crate) target: String,
    pub(crate) mask: String,
    /// Whether the settings hold a rule for this event.
    pub(crate) saved: bool,
}

impl EventDraft {
    /// The saved rule of `name` with its effective defaults, or the recommended settings
    /// for an event that has no saved rule yet.
    pub(crate) fn load(settings: &Settings, name: &str) -> Self {
        match settings.event_rules.get(name) {
            Some(rule) => Self::from_rule(settings, name, rule, true),
            None => Self::recommended(settings, name, false),
        }
    }

    /// The recommended highlight for `name`: 2 s, full intensity, top two points.
    pub(crate) fn recommended(settings: &Settings, name: &str, saved: bool) -> Self {
        let rule = GlowEvent::new_rule(&event_defaults(settings, name));
        Self::from_rule(settings, name, &rule, saved)
    }

    fn from_rule(settings: &Settings, name: &str, rule: &EventRule, saved: bool) -> Self {
        let defaults = event_defaults(settings, name);
        let color = rule
            .color
            .as_deref()
            .and_then(parse_hex)
            .or_else(|| parse_hex(&defaults.color))
            .unwrap_or([255, 255, 255]);
        Self {
            name: name.to_owned(),
            color,
            duration: rule.duration.unwrap_or(DEFAULT_DURATION),
            intensity: rule.intensity.unwrap_or(DEFAULT_INTENSITY),
            priority: rule.priority.unwrap_or(defaults.priority),
            blend: rule.blend.unwrap_or(EventBlend::Soft),
            target: rule.target.clone().unwrap_or_else(|| "All".to_owned()),
            mask: rule.mask.clone().unwrap_or(defaults.mask),
            saved,
        }
    }

    /// The rule this draft describes, with every field set.
    pub(crate) fn rule(&self) -> EventRule {
        EventRule {
            color: Some(format_hex(self.color)),
            duration: Some(self.duration.clamp(0.1, 5.0)),
            intensity: Some(self.intensity.clamp(0.0, 1.0)),
            priority: Some(self.priority),
            target: Some(self.target.clone()),
            mask: Some(self.mask.clone()),
            blend: Some(self.blend),
        }
    }

    /// Stores the draft as the event's rule.
    pub(crate) fn save(&mut self, settings: &mut Settings) {
        let rule = self.rule();
        match self.name.as_str() {
            CONNECTION_EVENT => settings.connection_color = format_hex(self.color),
            AUDIO_OUTPUT_EVENT => settings.audio_output_color = format_hex(self.color),
            _ => {}
        }
        settings.event_rules.insert(self.name.clone(), rule);
        self.saved = true;
    }
}

/// How the draft's target is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetChoice {
    All,
    Physical,
    Light(String),
    Group(String),
    Tag(String),
    Expression,
}

impl TargetChoice {
    /// Classifies a stored target expression.
    pub(crate) fn of(target: &str) -> Self {
        match Target::parse(target) {
            Target::All => TargetChoice::All,
            Target::Physical => TargetChoice::Physical,
            Target::Group(group) => TargetChoice::Group(group),
            Target::Tag(tag) => TargetChoice::Tag(tag),
            Target::Light(name) if target.starts_with("device:") => TargetChoice::Light(name),
            _ => TargetChoice::Expression,
        }
    }

    /// The stored expression.
    pub(crate) fn expression(&self) -> Option<String> {
        Some(match self {
            TargetChoice::All => "All".to_owned(),
            TargetChoice::Physical => "Physical".to_owned(),
            TargetChoice::Light(id) => format!("device:{id}"),
            TargetChoice::Group(group) => format!("group:{group}"),
            TargetChoice::Tag(tag) => format!("tag:{tag}"),
            TargetChoice::Expression => return None,
        })
    }
}

/// The fixture used to show and pick points: the first physical light the target selects,
/// else the first physical light.
pub(crate) fn reference_light<'a>(settings: &'a Settings, target: &str) -> Option<&'a Light> {
    let target = Target::parse(target);
    let physical = || settings.room.lights.iter().filter(|light| light.is_physical());
    physical()
        .find(|light| target.matches(light))
        .or_else(|| physical().next())
}

/// Hardware indices a mask selects on `masks`, and their contiguous physical rank range.
pub(crate) fn selection_ranks(masks: &Masks, mask: &MaskSpec) -> (BTreeSet<usize>, Option<(usize, usize)>) {
    let order = masks.physical_order();
    let selected: BTreeSet<usize> = pixel_indices(Some(masks), mask, masks.len())
        .to_vec()
        .into_iter()
        .collect();
    let ranks: Vec<usize> = order
        .iter()
        .enumerate()
        .filter(|(_, index)| selected.contains(index))
        .map(|(rank, _)| rank)
        .collect();
    let range = match (ranks.first(), ranks.last()) {
        (Some(&first), Some(&last)) if last - first + 1 == ranks.len() => Some((first, last)),
        _ => None,
    };
    (selected, range)
}

/// The mask for a rank range: named sides for the top or bottom two, everything as `All`,
/// otherwise a normalized physical span.
pub(crate) fn mask_for_ranks(count: usize, low: usize, high: usize) -> String {
    let top = count.saturating_sub(2);
    if low == 0 && high + 1 >= count {
        "All".to_owned()
    } else if count > 2 && low == top && high + 1 == count {
        "Top".to_owned()
    } else if count > 2 && low == 0 && high == 1 {
        "Bottom".to_owned()
    } else {
        MaskSpec::span_for_ranks(count, low, high)
            .to_text()
            .unwrap_or_else(|| "All".to_owned())
    }
}

/// Editor state kept between frames.
#[derive(Debug, Default)]
pub(crate) struct EventEditor {
    pub(crate) choice: usize,
    pub(crate) draft: Option<EventDraft>,
    pub(crate) hex: String,
    pub(crate) mask_text: String,
    pub(crate) target_text: String,
    pub(crate) pick_points: bool,
}

/// What the editor asks the application to do.
#[derive(Debug, Default)]
pub(crate) struct EditorRequests {
    pub(crate) test: Option<EventRule>,
    pub(crate) start: bool,
    pub(crate) changed: bool,
}

/// Everything the editor reads from the application.
pub(crate) struct EditorContext<'a> {
    pub(crate) settings: &'a mut Settings,
    pub(crate) screen: Option<&'a Screen>,
    pub(crate) capacity: &'a dyn Fn(&Light) -> usize,
    pub(crate) colors: &'a dyn Fn(&Light) -> Option<Vec<[u8; 3]>>,
    pub(crate) report: Option<EventReport>,
    pub(crate) running: bool,
}

impl EventEditor {
    pub(crate) fn show(&mut self, ui: &mut Ui, context: &mut EditorContext<'_>) -> EditorRequests {
        let mut requests = EditorRequests::default();
        let name = EVENT_NAMES[self.choice.min(EVENT_NAMES.len() - 1)];
        if self.draft.as_ref().is_none_or(|draft| draft.name != name) {
            self.load(context.settings, name);
        }
        ui.horizontal(|ui| {
            ui.label("Event");
            let mut choice = self.choice;
            egui::ComboBox::from_id_salt("event-choice")
                .selected_text(name)
                .width(200.0)
                .show_ui(ui, |ui| {
                    for (index, event) in EVENT_NAMES.iter().enumerate() {
                        ui.selectable_value(&mut choice, index, *event);
                    }
                });
            if choice != self.choice {
                self.choice = choice;
                self.load(context.settings, EVENT_NAMES[choice]);
            }
        });
        let Some(mut draft) = self.draft.take() else {
            return requests;
        };
        if !draft.saved {
            widgets::hint(
                ui,
                "Recommended settings (not saved yet). Until you save, this event keeps its original soft pulse.",
            );
        }
        self.color_section(ui, &mut draft);
        timing_section(ui, &mut draft);
        priority_section(ui, &mut draft);
        self.target_section(ui, &mut draft, context.settings);
        self.points_section(ui, &mut draft, context);
        self.advanced_section(ui, &mut draft);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let test = egui::Button::new(RichText::new("Test Event").strong())
                .fill(theme::ACCENT.gamma_multiply(0.45));
            if ui
                .add(test)
                .on_hover_text("Shows the current settings on the lights now, without saving")
                .clicked()
            {
                requests.test = Some(draft.rule());
            }
            let modified = EventDraft::load(context.settings, &draft.name) != draft;
            if ui
                .add_enabled(modified || !draft.saved, egui::Button::new("Save"))
                .clicked()
            {
                draft.save(context.settings);
                requests.changed = true;
            }
            if ui.add_enabled(modified, egui::Button::new("Revert")).clicked() {
                draft = EventDraft::load(context.settings, &draft.name);
                self.sync_texts(&draft);
            }
            if ui
                .button("Recommended")
                .on_hover_text("2 s highlight at full intensity on the top two points")
                .clicked()
            {
                draft = EventDraft::recommended(context.settings, &draft.name, draft.saved);
                self.sync_texts(&draft);
                self.pick_points = false;
            }
        });
        if let Some(report) = context.report {
            report_line(ui, &report, context.running, &mut requests);
        } else if !context.running {
            widgets::hint(ui, "Start lighting to see events on the lights.");
        }
        self.draft = Some(draft);
        requests
    }

    fn load(&mut self, settings: &Settings, name: &str) {
        let draft = EventDraft::load(settings, name);
        self.sync_texts(&draft);
        self.pick_points = matches!(MaskSpec::parse(&draft.mask), MaskSpec::Pixels(_));
        self.draft = Some(draft);
    }

    fn sync_texts(&mut self, draft: &EventDraft) {
        self.hex = format_hex(draft.color);
        self.mask_text.clone_from(&draft.mask);
        self.target_text.clone_from(&draft.target);
    }

    fn color_section(&mut self, ui: &mut Ui, draft: &mut EventDraft) {
        widgets::section(ui, "Color");
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
            ui.painter().rect_filled(
                rect,
                6.0,
                Color32::from_rgb(draft.color[0], draft.color[1], draft.color[2]),
            );
            ui.vertical(|ui| {
                if widgets::hsv_picker(ui, ui.scope_id().with("event-color"), &mut draft.color) {
                    self.hex = format_hex(draft.color);
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            for preset in PRESETS {
                let swatch = Color32::from_rgb(preset[0], preset[1], preset[2]);
                if widgets::swatch(ui, swatch, 22.0, draft.color == preset).clicked() {
                    draft.color = preset;
                    self.hex = format_hex(preset);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("HEX").color(theme::MUTED));
            let response = ui.add(
                TextEdit::singleline(&mut self.hex)
                    .desired_width(90.0)
                    .char_limit(9),
            );
            if response.changed()
                && let Some(parsed) = parse_hex(self.hex.trim())
            {
                draft.color = parsed;
            }
            if response.lost_focus() {
                self.hex = format_hex(draft.color);
            }
            if ui
                .small_button("Copy")
                .on_hover_text("Copy the HEX color")
                .clicked()
            {
                ui.ctx().copy_text(format_hex(draft.color));
            }
        });
    }

    #[expect(clippy::too_many_lines, reason = "one form section with its choices")]
    fn target_section(&mut self, ui: &mut Ui, draft: &mut EventDraft, settings: &Settings) {
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            All,
            Physical,
            Light,
            Group,
            Tag,
            Expression,
        }
        widgets::section(ui, "Target");
        let current = TargetChoice::of(&draft.target);
        let physical: Vec<&Light> = settings
            .room
            .lights
            .iter()
            .filter(|light| light.is_physical())
            .collect();
        let mut groups: Vec<String> = settings
            .room
            .lights
            .iter()
            .map(|light| light.group.trim().to_owned())
            .filter(|group| !group.is_empty())
            .collect();
        groups.sort();
        groups.dedup();
        let mut tags: Vec<String> = settings
            .room
            .lights
            .iter()
            .flat_map(|light| light.tag_list().map(str::to_owned).collect::<Vec<_>>())
            .filter(|tag| !tag.is_empty())
            .collect();
        tags.sort();
        tags.dedup();
        let kind = match &current {
            TargetChoice::All => Kind::All,
            TargetChoice::Physical => Kind::Physical,
            TargetChoice::Light(_) => Kind::Light,
            TargetChoice::Group(_) => Kind::Group,
            TargetChoice::Tag(_) => Kind::Tag,
            TargetChoice::Expression => Kind::Expression,
        };
        let mut chosen = kind;
        let mut options = vec![(Kind::All, "All lights"), (Kind::Physical, "Physical only")];
        if !physical.is_empty() {
            options.push((Kind::Light, "One light"));
        }
        if !groups.is_empty() {
            options.push((Kind::Group, "Group"));
        }
        if !tags.is_empty() {
            options.push((Kind::Tag, "Tag"));
        }
        if kind == Kind::Expression {
            options.push((Kind::Expression, "Custom"));
        }
        if widgets::segmented(ui, &mut chosen, &options) {
            let next = match chosen {
                Kind::All => Some(TargetChoice::All),
                Kind::Physical => Some(TargetChoice::Physical),
                Kind::Light => physical
                    .first()
                    .map(|light| TargetChoice::Light(light.id.to_string())),
                Kind::Group => groups.first().cloned().map(TargetChoice::Group),
                Kind::Tag => tags.first().cloned().map(TargetChoice::Tag),
                Kind::Expression => None,
            };
            if let Some(expression) = next.and_then(|choice| choice.expression()) {
                draft.target.clone_from(&expression);
                self.target_text = expression;
            }
        }
        let pick = |ui: &mut Ui, items: Vec<(String, String)>, selected: &str| -> Option<String> {
            let label = items
                .iter()
                .find(|(value, _)| value == selected)
                .map_or_else(|| selected.to_owned(), |(_, label)| label.clone());
            let mut chosen = None;
            egui::ComboBox::from_id_salt("event-target-item")
                .selected_text(shorten(&label, 34))
                .width(240.0)
                .show_ui(ui, |ui| {
                    for (value, label) in items {
                        if ui
                            .selectable_label(value == selected, shorten(&label, 40))
                            .clicked()
                        {
                            chosen = Some(value);
                        }
                    }
                });
            chosen
        };
        let next = match TargetChoice::of(&draft.target) {
            TargetChoice::Light(id) => {
                let items = physical
                    .iter()
                    .map(|light| (light.id.to_string(), light_title(light)))
                    .collect();
                pick(ui, items, &id).map(TargetChoice::Light)
            }
            TargetChoice::Group(group) => {
                let items = groups
                    .iter()
                    .map(|group| (group.clone(), group.clone()))
                    .collect();
                pick(ui, items, &group).map(TargetChoice::Group)
            }
            TargetChoice::Tag(tag) => {
                let items = tags.iter().map(|tag| (tag.clone(), tag.clone())).collect();
                pick(ui, items, &tag).map(TargetChoice::Tag)
            }
            TargetChoice::Expression => {
                widgets::hint(ui, &format!("Custom target: {}", draft.target));
                None
            }
            TargetChoice::All | TargetChoice::Physical => None,
        };
        if let Some(expression) = next.and_then(|choice| choice.expression()) {
            draft.target.clone_from(&expression);
            self.target_text = expression;
        }
    }

    #[expect(clippy::too_many_lines, reason = "one form section with the range selector")]
    fn points_section(&mut self, ui: &mut Ui, draft: &mut EventDraft, context: &EditorContext<'_>) {
        widgets::section(ui, "Points");
        let Some(light) = reference_light(context.settings, &draft.target) else {
            widgets::hint(ui, "Add a physical light to choose points on it.");
            return;
        };
        let count = (context.capacity)(light);
        let zones = device_zones(light, count);
        let axes = context
            .screen
            .map_or_else(|| Screen::new("", 0.0, 0.0, 1.0).axes(), Screen::axes);
        let masks = point_masks(&zones, &axes);
        let mask = MaskSpec::parse(&draft.mask);
        let (selected, range) = selection_ranks(&masks, &mask);
        let order = masks.physical_order();
        let count = order.len();
        ui.horizontal_wrapped(|ui| {
            let mut preset = |ui: &mut Ui, label: &str, mask: &str, tip: &str| {
                let active = draft.mask == mask;
                if ui
                    .add(egui::Button::new(label).selected(active))
                    .on_hover_text(tip)
                    .clicked()
                {
                    mask.clone_into(&mut draft.mask);
                    mask.clone_into(&mut self.mask_text);
                    self.pick_points = false;
                }
            };
            preset(ui, "Top 2", "Top", "The two physically highest points");
            preset(ui, "Bottom 2", "Bottom", "The two physically lowest points");
            preset(ui, "Middle", "span:0.33,0.67", "The middle third of the light");
            preset(ui, "Whole light", "All", "Every point");
            if ui
                .add(egui::Button::new("Pick points").selected(self.pick_points))
                .on_hover_text("Click points on the light to select them one by one")
                .clicked()
            {
                self.pick_points = !self.pick_points;
            }
        });
        if count < 2 {
            widgets::hint(
                ui,
                &format!(
                    "{} has a single color; events light all of it.",
                    light_title(light)
                ),
            );
            return;
        }
        let colors = (context.colors)(light);
        let highlight = Color32::from_rgb(draft.color[0], draft.color[1], draft.color[2]);
        let cells: Vec<PointCell> = order
            .iter()
            .map(|&index| PointCell {
                index,
                color: colors
                    .as_ref()
                    .and_then(|colors| colors.get(index))
                    .map_or(Color32::from_rgb(52, 60, 74), |c| {
                        Color32::from_rgb(c[0], c[1], c[2]).gamma_multiply(0.6)
                    }),
                selected: selected.contains(&index),
            })
            .collect();
        let shown = range.unwrap_or_else(|| {
            let ranks: Vec<usize> = (0..count)
                .filter(|rank| selected.contains(&order[*rank]))
                .collect();
            (
                ranks.first().copied().unwrap_or(0),
                ranks.last().copied().unwrap_or(count - 1),
            )
        });
        let action = widgets::point_range(ui, ui.scope_id().with("event-points"), &cells, shown, highlight);
        match action {
            PointAction::Range(low, high) => {
                draft.mask = mask_for_ranks(count, low, high);
                self.mask_text.clone_from(&draft.mask);
                self.pick_points = false;
            }
            PointAction::Toggle(rank) if self.pick_points => {
                let mut indices = selected;
                let index = order[rank];
                if !indices.remove(&index) {
                    indices.insert(index);
                }
                let list: Vec<String> = indices.iter().map(ToString::to_string).collect();
                draft.mask = format!("pixels:{}", list.join(","));
                self.mask_text.clone_from(&draft.mask);
            }
            PointAction::Toggle(rank) => {
                draft.mask = mask_for_ranks(count, rank, rank);
                self.mask_text.clone_from(&draft.mask);
            }
            PointAction::None => {}
        }
        let (selected, range) = selection_ranks(&masks, &MaskSpec::parse(&draft.mask));
        let summary = match range {
            Some((low, high)) if low == high => format!("Point {} of {count} from the bottom", low + 1),
            Some((low, high)) => {
                let place = if high + 1 == count && low > 0 {
                    " · top of the light"
                } else if low == 0 && high + 1 < count {
                    " · bottom of the light"
                } else if low == 0 {
                    " · whole light"
                } else {
                    ""
                };
                format!(
                    "Points {}–{} of {count}{place} · {} selected",
                    low + 1,
                    high + 1,
                    high - low + 1
                )
            }
            None if selected.is_empty() => "No points selected".to_owned(),
            None => format!("{} individual points of {count}", selected.len()),
        };
        ui.label(RichText::new(summary).color(theme::TEXT));
        widgets::hint(
            ui,
            &format!(
                "Shown on {} ({count} points). Top and ranges follow the physical geometry, so reversed wiring is handled.",
                shorten(&light_title(light), 28)
            ),
        );
    }

    fn advanced_section(&mut self, ui: &mut Ui, draft: &mut EventDraft) {
        egui::CollapsingHeader::new("Advanced event settings")
            .id_salt("event-advanced")
            .show(ui, |ui| {
                egui::Grid::new("event-advanced-grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Exact priority");
                        ui.add(egui::DragValue::new(&mut draft.priority).range(-100..=100));
                        ui.end_row();
                        ui.label("Target expression");
                        let response =
                            ui.add(TextEdit::singleline(&mut self.target_text).desired_width(200.0));
                        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                            self.target_text.trim().clone_into(&mut draft.target);
                        }
                        ui.end_row();
                        ui.label("Point mask");
                        let response = ui.add(
                            TextEdit::singleline(&mut self.mask_text)
                                .desired_width(200.0)
                                .hint_text("Top, span:0.8,1, pixels:16,17"),
                        );
                        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                            let text = self.mask_text.trim().to_owned();
                            if MaskSpec::parse(&text) == MaskSpec::Unknown {
                                self.mask_text.clone_from(&draft.mask);
                            } else {
                                draft.mask = text;
                            }
                        }
                        ui.end_row();
                    });
                widgets::hint(
                    ui,
                    "Targets: All, Physical, Virtual, device:Name, group:Name, tag:Name, region:X,Y,Z,R. \
                     Masks: All, Top, Bottom, Left, Right, Front, Back, span:LOW,HIGH (0 = bottom, 1 = top), \
                     pixels:0,1 (hardware indices). Press Enter to apply.",
                );
            });
    }
}

fn timing_section(ui: &mut Ui, draft: &mut EventDraft) {
    widgets::section(ui, "Timing and strength");
    egui::Grid::new("event-timing")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Duration");
            ui.add(
                egui::Slider::new(&mut draft.duration, 0.1..=5.0)
                    .suffix(" s")
                    .fixed_decimals(1)
                    .step_by(0.1),
            );
            ui.end_row();
            ui.label("Intensity");
            let mut percent = (draft.intensity * 100.0).round();
            if ui
                .add(
                    egui::Slider::new(&mut percent, 0.0..=100.0)
                        .suffix(" %")
                        .fixed_decimals(0),
                )
                .changed()
            {
                draft.intensity = percent / 100.0;
            }
            ui.end_row();
            ui.label("Style");
            widgets::segmented(
                ui,
                &mut draft.blend,
                &[
                    (EventBlend::Replace, "Highlight"),
                    (EventBlend::Soft, "Soft pulse"),
                ],
            );
            ui.end_row();
        });
    let note = match draft.blend {
        EventBlend::Replace => "Fades in, holds the color on the selected points, then fades out.",
        EventBlend::Soft => "A gentle swell that peaks briefly (the original pulse).",
    };
    widgets::hint(ui, note);
}

fn priority_section(ui: &mut Ui, draft: &mut EventDraft) {
    widgets::section(ui, "Priority");
    let mut level = draft.priority;
    let mut options: Vec<(i64, &str)> = PRIORITY_LEVELS.to_vec();
    let custom = format!("Custom ({})", draft.priority);
    if !PRIORITY_LEVELS.iter().any(|(value, _)| *value == draft.priority) {
        options.push((draft.priority, custom.as_str()));
    }
    if widgets::segmented(ui, &mut level, &options) {
        draft.priority = level;
    }
    widgets::hint(
        ui,
        "A higher priority replaces an active lower one; equal or lower ones wait.",
    );
}

fn report_line(ui: &mut Ui, report: &EventReport, running: bool, requests: &mut EditorRequests) {
    let color = match report.status {
        EventStatus::Active => theme::ACCENT,
        EventStatus::Completed => theme::TEXT,
        _ => theme::WARNING,
    };
    let mut text = report.status.label().to_owned();
    if matches!(report.status, EventStatus::Active | EventStatus::Completed) {
        let devices = report.devices + report.emitters;
        let _ = write!(
            text,
            " · {devices} light{} · {} point{}",
            if devices == 1 { "" } else { "s" },
            report.points,
            if report.points == 1 { "" } else { "s" }
        );
    }
    if report.disconnected > 0 && report.status != EventStatus::Disconnected {
        let _ = write!(text, " · {} not connected", report.disconnected);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(text).color(color));
        if report.status == EventStatus::NotRunning && !running && ui.button("Start lighting").clicked() {
            requests.start = true;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use screenglow_core::model::Shape;

    fn bar(reverse: bool) -> (Light, Masks) {
        let mut light = Light::new("lamp", "Lamp", 3.0, 2.0);
        light.shape = Shape::VerticalLightBar;
        light.zone_count = 18;
        light.zone_reverse = reverse;
        let masks = point_masks(&device_zones(&light, 18), &Screen::new("", 0.0, 0.0, 1.0).axes());
        (light, masks)
    }

    #[test]
    fn existing_pixel_mask_is_shown_and_kept() {
        let mut settings = Settings::default();
        settings.event_rules.insert(
            "Warning".into(),
            EventRule {
                mask: Some("pixels:16,17".into()),
                ..EventRule::default()
            },
        );
        let draft = EventDraft::load(&settings, "Warning");
        assert_eq!(draft.mask, "pixels:16,17");
        assert_eq!(draft.blend, EventBlend::Soft, "a saved rule keeps its soft pulse");
        assert_eq!(draft.rule().mask.as_deref(), Some("pixels:16,17"));
        let (_, masks) = bar(false);
        let (selected, range) = selection_ranks(&masks, &MaskSpec::parse(&draft.mask));
        assert_eq!(selected.into_iter().collect::<Vec<_>>(), vec![16, 17]);
        assert_eq!(range, Some((16, 17)));
        let (_, reversed) = bar(true);
        assert_eq!(
            selection_ranks(&reversed, &MaskSpec::parse("pixels:16,17")).1,
            Some((0, 1))
        );
    }

    #[test]
    fn new_events_start_with_the_recommended_highlight() {
        let draft = EventDraft::load(&Settings::default(), "Task completed");
        assert!(!draft.saved);
        assert_eq!((draft.duration, draft.intensity), (2.0, 1.0));
        assert_eq!((draft.mask.as_str(), draft.blend), ("Top", EventBlend::Replace));
    }

    #[test]
    fn rank_ranges_become_masks() {
        assert_eq!(mask_for_ranks(18, 16, 17), "Top");
        assert_eq!(mask_for_ranks(18, 0, 1), "Bottom");
        assert_eq!(mask_for_ranks(18, 0, 17), "All");
        let middle = mask_for_ranks(18, 6, 11);
        let (_, masks) = bar(true);
        let (selected, range) = selection_ranks(&masks, &MaskSpec::parse(&middle));
        assert_eq!(range, Some((6, 11)));
        assert_eq!(selected.len(), 6);
    }

    #[test]
    fn targets_round_trip_through_choices() {
        for text in ["All", "Physical", "device:abc", "group:Desk", "tag:wall"] {
            assert_eq!(TargetChoice::of(text).expression().as_deref(), Some(text));
        }
        assert_eq!(TargetChoice::of("region:1,1,0,2"), TargetChoice::Expression);
    }

    #[test]
    fn saving_a_draft_stores_every_field() {
        let mut settings = Settings::default();
        let mut draft = EventDraft::load(&settings, CONNECTION_EVENT);
        draft.color = [1, 2, 3];
        draft.mask = "span:0.5,1".into();
        draft.save(&mut settings);
        assert_eq!(settings.connection_color, "#010203");
        let rule = &settings.event_rules[CONNECTION_EVENT];
        assert_eq!(rule.mask.as_deref(), Some("span:0.5,1"));
        assert_eq!(rule.blend, Some(EventBlend::Replace));
        assert_eq!(EventDraft::load(&settings, CONNECTION_EVENT), draft);
    }
}
