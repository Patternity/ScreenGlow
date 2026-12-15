//! The Room page: the room overview and the properties of the selected display or light.

use eframe::egui::{self, Color32, RichText, Ui};
use screenglow_core::color::{format_hex, parse_hex};
use screenglow_core::engine::Command;
use screenglow_core::engine::backend::{LinkState, LinkStatus};
use screenglow_core::geometry::device_zones;
use screenglow_core::model::{
    DisplayMode, EmitterSource, Light, LightId, MAX_LIGHT_POINTS, Screen, Shape, VerticalFit, ZoneAxis,
};

use crate::alignment;
use crate::app::{Dialog, ScreenGlowApp};
use crate::names::{self, display_title, light_kind, light_title, point_count, shorten};
use crate::room::Selection;
use crate::theme;
use crate::widgets;

/// User-facing names of the universal pixel layouts.
pub(crate) fn layout_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Legacy => "Vertical bar (classic)",
        Shape::SinglePoint => "Single point",
        Shape::LinearStrip => "LED strip",
        Shape::VerticalLightBar => "Vertical light bar",
        Shape::HorizontalLightBar => "Horizontal light bar",
        Shape::AngledLightBar => "Angled light bar",
        Shape::RectanglePerimeter => "Screen perimeter",
        Shape::PixelMatrix => "Matrix",
        Shape::Custom => "Custom layout",
    }
}

/// A labeled numeric field in meters.
fn meters(ui: &mut Ui, label: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>) -> bool {
    ui.label(label);
    let changed = ui
        .add(
            egui::DragValue::new(value)
                .range(range)
                .speed(0.01)
                .suffix(" m")
                .fixed_decimals(2),
        )
        .changed();
    ui.end_row();
    changed
}

/// A labeled angle field with quick turn buttons.
fn degrees(ui: &mut Ui, label: &str, value: &mut f64, step: f64) -> bool {
    ui.label(label);
    let mut changed = false;
    ui.horizontal(|ui| {
        if ui
            .small_button(format!("-{step}°"))
            .on_hover_text(format!("Turn {step}° counterclockwise"))
            .clicked()
        {
            *value -= step;
            changed = true;
        }
        changed |= ui
            .add(
                egui::DragValue::new(value)
                    .range(-360.0..=360.0)
                    .speed(1.0)
                    .suffix("°"),
            )
            .changed();
        if ui
            .small_button(format!("+{step}°"))
            .on_hover_text(format!("Turn {step}° clockwise"))
            .clicked()
        {
            *value += step;
            changed = true;
        }
    });
    if changed {
        *value = (*value + 540.0).rem_euclid(360.0) - 180.0;
    }
    ui.end_row();
    changed
}

impl ScreenGlowApp {
    pub(crate) fn room_page(&mut self, ui: &mut Ui) {
        match self.selection.clone() {
            None => self.room_overview(ui),
            Some(Selection::Screen(output)) => self.screen_inspector(ui, &output),
            Some(Selection::Light(id)) => self.light_inspector(ui, &id),
            Some(Selection::Listener) => {
                if ui.small_button("Back to room").clicked() {
                    self.selection = None;
                }
                widgets::section(ui, "Listener Anchor");
                if self.listener_controls(ui) {
                    self.changed();
                }
            }
        }
    }

    fn room_overview(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Your room");
        widgets::hint(
            ui,
            "The canvas shows the room from above. Drag objects there to place them; heights are set \
             here. Select a display or light to edit it.",
        );
        ui.horizontal_wrapped(|ui| {
            if ui.button("+ Display").clicked() {
                self.open_dialog(ui.ctx(), Dialog::AddDisplay { choice: 0 });
            }
            if ui.button("+ Light").clicked() {
                self.open_dialog(ui.ctx(), Dialog::AddLight);
            }
            if ui.button("+ Virtual display").clicked() {
                self.add_virtual_display();
            }
            if ui.button("+ Virtual source").clicked() {
                self.add_virtual();
            }
        });
        widgets::section(ui, "Displays");
        let titles = self.titles();
        let mut select = None;
        if self.settings.room.screens.is_empty() {
            widgets::hint(ui, "No display yet. Add one to light the room from its picture.");
        }
        for screen in &self.settings.room.screens {
            let title = titles
                .get(screen.key())
                .cloned()
                .unwrap_or_else(|| screen.key().to_owned());
            let active = self
                .active_screen()
                .is_some_and(|active| active.key() == screen.key());
            let text = format!(
                "{}{}",
                shorten(&title, 34),
                if active { "  · active" } else { "" }
            );
            if ui
                .add(egui::Button::new(text).frame(false))
                .on_hover_text(&title)
                .clicked()
            {
                select = Some(Selection::Screen(screen.key().to_owned()));
            }
        }
        widgets::section(ui, "Lights");
        if self.settings.room.lights.is_empty() {
            widgets::hint(ui, "No lights yet. Add a nearby or an emulated light.");
        }
        for light in &self.settings.room.lights {
            let text = format!("{}  ·  {}", shorten(&light_title(light), 28), light_kind(light));
            if ui
                .add(egui::Button::new(text).frame(false))
                .on_hover_text(light_title(light))
                .clicked()
            {
                select = Some(Selection::Light(light.id.clone()));
            }
        }
        if select.is_some() {
            self.selection = select;
        }
        widgets::section(ui, "Room size");
        let mut resized = false;
        egui::Grid::new("room-size")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                resized |= meters(ui, "Width", &mut self.settings.room.width, 2.0..=30.0);
                resized |= meters(ui, "Depth", &mut self.settings.room.height, 2.0..=30.0);
            });
        if resized {
            self.resize_room();
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one form groups every display control by topic"
    )]
    fn screen_inspector(&mut self, ui: &mut Ui, output: &str) {
        let Some(index) = self
            .settings
            .room
            .screens
            .iter()
            .position(|screen| screen.key() == output)
        else {
            self.selection = None;
            return;
        };
        let title = display_title(
            &self.settings.room.screens[index],
            &self.settings.room.screens,
            &self.view.outputs,
        );
        let system = self
            .view
            .outputs
            .iter()
            .enumerate()
            .find(|(_, candidate)| {
                Some(candidate.name.as_str()) == self.settings.room.screens[index].physical_output()
            })
            .map(|(index, found)| (index, found.clone()));
        ui.horizontal(|ui| {
            widgets::truncated(ui, RichText::new(&title).size(17.0).strong().color(theme::ACCENT));
        });
        match &system {
            Some((_, found)) => widgets::hint(ui, &format!("Display · {}", names::output_details(found))),
            None => widgets::hint(ui, "Display · not connected now"),
        }
        let mut changed = false;
        egui::Grid::new("screen-name")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Name");
                let current = self.settings.room.screens[index].name.clone();
                if let Some(value) = self.entry(ui, &format!("screen-name-{output}"), &current, &title) {
                    self.settings.room.screens[index].name = value;
                    changed = true;
                }
                ui.end_row();
            });
        widgets::section(ui, "Size");
        egui::Grid::new("screen-size")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                let screen = &mut self.settings.room.screens[index];
                changed |= meters(ui, "Width", &mut screen.width, 0.2..=15.0);
                ui.label("Aspect ratio");
                ui.horizontal_wrapped(|ui| {
                    for (label, aspect) in [
                        ("16:9", 16.0 / 9.0),
                        ("21:9", 2.37),
                        ("32:9", 32.0 / 9.0),
                        ("4:3", 4.0 / 3.0),
                        ("9:16", 9.0 / 16.0),
                    ] {
                        if ui
                            .add(egui::Button::new(label).selected((screen.aspect - aspect).abs() < 0.02))
                            .clicked()
                        {
                            screen.aspect = aspect;
                            changed = true;
                        }
                    }
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut screen.aspect)
                                .range(0.2..=8.0)
                                .speed(0.01)
                                .fixed_decimals(2),
                        )
                        .changed();
                });
                ui.end_row();
                ui.label("Height");
                ui.label(RichText::new(format!("{:.2} m", screen.height())).color(theme::MUTED));
                ui.end_row();
            });
        if let Some((_, found)) = &system
            && ui.small_button("Use the display's own aspect ratio").clicked()
        {
            self.settings.room.screens[index].aspect = found.aspect();
            changed = true;
        }
        widgets::section(ui, "Height and facing");
        egui::Grid::new("screen-place")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                let screen = &mut self.settings.room.screens[index];
                changed |= meters(ui, "Center height", &mut screen.z, -15.0..=15.0);
                ui.label("Edges");
                ui.label(
                    RichText::new(format!(
                        "bottom {:.2} m · top {:.2} m",
                        screen.z - screen.height() / 2.0,
                        screen.z + screen.height() / 2.0
                    ))
                    .color(theme::MUTED),
                );
                ui.end_row();
                changed |= degrees(ui, "Facing", &mut screen.rotation, 90.0);
            });
        ui.horizontal_wrapped(|ui| {
            let screen = &mut self.settings.room.screens[index];
            if ui
                .button("Stand on a desk")
                .on_hover_text("Bottom edge at 0.75 m")
                .clicked()
            {
                screen.z = alignment::desk_center(screen);
                changed = true;
            }
            if ui
                .button("Turn around")
                .on_hover_text("Face the opposite way")
                .clicked()
            {
                screen.rotation = (screen.rotation + 360.0).rem_euclid(360.0) - 180.0;
                changed = true;
            }
        });
        widgets::hint(
            ui,
            "The bright edge on the plan is the front of the display; the arrow points into the room.",
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Select this room display")
                .on_hover_text("Use this room display and its assigned image source")
                .clicked()
            {
                self.settings.mode = DisplayMode::Manual;
                output.clone_into(&mut self.settings.active);
                changed = true;
            }
            if ui.button("Remove display").clicked() {
                self.remove_selected();
            }
        });
        egui::CollapsingHeader::new("Advanced details")
            .id_salt("screen-advanced")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("System identifier");
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(output.to_owned());
                    }
                });
                ui.add(egui::Label::new(RichText::new(output).monospace().small()).wrap());
                if let Some((_, found)) = &system {
                    widgets::hint(
                        ui,
                        &format!(
                            "Desktop position {}, {} · label {}",
                            found.x,
                            found.y,
                            found.label()
                        ),
                    );
                }
                self.rebind_display(ui, index, output);
            });
        if changed {
            self.changed();
        }
    }

    /// Binds a display placed for another machine to a connected output, keeping geometry.
    fn rebind_display(&mut self, ui: &mut Ui, index: usize, output: &str) {
        use screenglow_core::{calibration::Pattern, model::ImageSource};

        let screen = &self.settings.room.screens[index];
        let mut binding = screen.image_source.clone().or_else(|| {
            screen
                .physical_output()
                .map(|output| ImageSource::PhysicalDisplay {
                    output: output.to_owned(),
                })
        });
        let old = binding.clone();
        let label = match &binding {
            Some(ImageSource::PhysicalDisplay { output }) => format!("Monitor · {output}"),
            Some(ImageSource::CalibrationPattern { pattern }) => format!("Pattern · {}", pattern.name()),
            Some(ImageSource::ActiveWindow) => "Active window".into(),
            Some(ImageSource::PinnedWindow) => "Pinned window".into(),
            None => "No image source".into(),
        };
        egui::ComboBox::from_id_salt("rebind-display")
            .selected_text(label)
            .width(240.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut binding, None, "No image source");
                for candidate in &self.view.outputs {
                    ui.selectable_value(
                        &mut binding,
                        Some(ImageSource::PhysicalDisplay {
                            output: candidate.name.clone(),
                        }),
                        candidate.label(),
                    );
                }
                ui.separator();
                for pattern in Pattern::ALL {
                    ui.selectable_value(
                        &mut binding,
                        Some(ImageSource::CalibrationPattern { pattern }),
                        pattern.name(),
                    );
                }
            });
        if binding != old {
            let screen = &mut self.settings.room.screens[index];
            if screen.id.is_empty() {
                output.clone_into(&mut screen.id);
            }
            if let Some(ImageSource::PhysicalDisplay { output }) = binding {
                screen.bind_output(output);
            } else {
                screen.image_source = binding;
            }
            self.selection = Some(Selection::Screen(output.to_owned()));
            self.changed();
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one form groups every fixture control by topic"
    )]
    fn light_inspector(&mut self, ui: &mut Ui, id: &LightId) {
        let Some(index) = self.settings.room.lights.iter().position(|light| light.id == *id) else {
            self.selection = None;
            return;
        };
        let light = self.settings.room.lights[index].clone();
        let mut edited = light.clone();
        let physical = light.is_physical();
        let screen = self.active_screen().cloned();
        let status = light.device.as_ref().map(|device| {
            self.view
                .statuses
                .get(device)
                .cloned()
                .unwrap_or_else(|| LinkStatus::new(LinkState::Disconnected))
        });
        widgets::truncated(
            ui,
            RichText::new(light_title(&light))
                .size(17.0)
                .strong()
                .color(theme::ACCENT),
        );
        let state = status
            .as_ref()
            .map_or_else(String::new, |status| format!(" · {}", status.state));
        widgets::hint(ui, &format!("{}{state}", light_kind(&light)));
        #[cfg(windows)]
        self.imported_binding(ui, &light, &mut edited);
        self.live_strip(ui, &light);
        egui::Grid::new("light-name")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Name");
                if let Some(value) = self.entry(ui, &format!("light-name-{id}"), &light.name, "Name") {
                    edited.name = value;
                }
                ui.end_row();
            });
        if !physical {
            self.virtual_controls(ui, &mut edited);
        }
        widgets::section(ui, "Placement");
        egui::Grid::new("light-place")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                meters(ui, "X (across)", &mut edited.x, 0.0..=self.settings.room.width);
                meters(ui, "Y (depth)", &mut edited.y, 0.0..=self.settings.room.height);
                ui.label(RichText::new("Height above floor").strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut edited.z)
                            .range(-15.0..=15.0)
                            .speed(0.01)
                            .suffix(" m")
                            .fixed_decimals(2),
                    );
                    if ui.small_button("+5 cm").on_hover_text("Raise 5 cm").clicked() {
                        edited.z += 0.05;
                    }
                    if ui.small_button("-5 cm").on_hover_text("Lower 5 cm").clicked() {
                        edited.z -= 0.05;
                    }
                });
                ui.end_row();
            });
        widgets::hint(
            ui,
            "Dragging on the plan moves X and Y only; the height changes only here.",
        );
        if physical || light.shape != Shape::SinglePoint {
            widgets::section(ui, "Shape and orientation");
            egui::Grid::new("light-shape")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Layout");
                    egui::ComboBox::from_id_salt("layout")
                        .selected_text(layout_name(edited.shape))
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for shape in Shape::ALL {
                                if *shape == Shape::Legacy && edited.shape != Shape::Legacy {
                                    continue;
                                }
                                if ui
                                    .selectable_value(&mut edited.shape, *shape, layout_name(*shape))
                                    .changed()
                                    && *shape == Shape::AngledLightBar
                                    && edited.pitch == 0.0
                                {
                                    edited.pitch = 30.0;
                                }
                            }
                        });
                    ui.end_row();
                    let vertical = matches!(edited.shape, Shape::VerticalLightBar | Shape::Legacy)
                        && !(edited.shape == Shape::Legacy && edited.zone_axis == ZoneAxis::Horizontal);
                    if !matches!(edited.shape, Shape::SinglePoint | Shape::Custom) {
                        if !vertical {
                            meters(ui, "Length", &mut edited.zone_span, 0.05..=15.0);
                        }
                        if vertical || matches!(edited.shape, Shape::PixelMatrix | Shape::RectanglePerimeter)
                        {
                            meters(ui, "Height", &mut edited.pixel_height, 0.05..=15.0);
                        }
                        degrees(ui, "Rotation", &mut edited.zone_rotation, 15.0);
                        ui.label("Tilt");
                        ui.add(
                            egui::Slider::new(&mut edited.pitch, -90.0..=90.0)
                                .suffix("°")
                                .fixed_decimals(0),
                        );
                        ui.end_row();
                    }
                    if edited.shape == Shape::PixelMatrix {
                        ui.label("Rows × columns");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut edited.rows).range(1..=16));
                            ui.label("×");
                            ui.add(egui::DragValue::new(&mut edited.columns).range(1..=16));
                        });
                        ui.end_row();
                    }
                });
            if edited.shape == Shape::Custom && ui.button("Edit XYZ points").clicked() {
                let text = edited
                    .custom_points
                    .iter()
                    .map(|point| format!("{} {} {}", point[0], point[1], point[2]))
                    .collect::<Vec<_>>()
                    .join("\n");
                let points = Dialog::CustomPoints {
                    light: id.clone(),
                    text,
                };
                self.open_dialog(ui.ctx(), points);
            }
        }
        if physical && let Some(screen) = &screen {
            self.alignment_controls(ui, &mut edited, screen);
        }
        if physical && self.canvas.show_mapping {
            widgets::section(ui, "Light mapping");
            widgets::hint(
                ui,
                "Where on the display each point takes its color from (exact baked weights). The side view under \
                 the plan shows the same mapping by height.",
            );
            self.display_mapping(ui);
        }
        if let (Some(device), Some(status)) = (light.device.clone(), status.as_ref()) {
            widgets::section(ui, "Power");
            ui.add_enabled_ui(self.view.running && status.is_connected(), |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Power on").clicked() {
                        self.send(Command::SetPower(device.clone(), true));
                    }
                    if ui.button("Power off").clicked() {
                        self.send(Command::SetPower(device.clone(), false));
                    }
                });
            });
        }
        self.light_advanced(ui, &light, &mut edited, status.as_ref());
        ui.add_space(6.0);
        if ui
            .button(if physical {
                "Remove light"
            } else {
                "Remove virtual source"
            })
            .clicked()
        {
            self.remove_selected();
            return;
        }
        if edited != light {
            self.settings.room.lights[index] = edited;
            self.changed();
        }
    }

    /// The live colors of a light, physically highest first.
    fn live_strip(&self, ui: &mut Ui, light: &Light) {
        let Some(colors) = self.view.preview.get(&light.id).filter(|colors| colors.len() > 1) else {
            return;
        };
        let zones = device_zones(light, colors.len());
        let mut order: Vec<usize> = (0..colors.len()).collect();
        order.sort_by(|&a, &b| {
            zones
                .get(b)
                .map_or(0.0, |z| z.z)
                .total_cmp(&zones.get(a).map_or(0.0, |z| z.z))
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            for index in order {
                let [r, g, b] = colors[index];
                let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
            }
        })
        .response
        .on_hover_text("Live colors, physically highest point first");
    }

    fn alignment_controls(&mut self, ui: &mut Ui, edited: &mut Light, screen: &Screen) {
        widgets::section(ui, "Alignment with the display");
        let zones = device_zones(edited, self.point_count(edited));
        let low = zones.iter().map(|zone| zone.z).fold(f64::INFINITY, f64::min);
        let high = zones.iter().map(|zone| zone.z).fold(f64::NEG_INFINITY, f64::max);
        let bottom = screen.z - screen.height() / 2.0;
        let top = screen.z + screen.height() / 2.0;
        if low.is_finite() {
            widgets::hint(
                ui,
                &format!("Light points {low:.2}–{high:.2} m · display {bottom:.2}–{top:.2} m"),
            );
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Align with display height")
                .on_hover_text("Move the light up or down so its center is level with the display center")
                .clicked()
            {
                alignment::align_with_display_height(edited, screen);
            }
            if ui
                .button("Center on display")
                .on_hover_text("Slide the light onto the display's center line, keeping its distance")
                .clicked()
            {
                alignment::center_on_display(edited, screen);
            }
            if ui
                .button("Reset alignment")
                .on_hover_text("Level with the display center, no tilt, light range matched to the display")
                .clicked()
            {
                alignment::reset_alignment(edited, screen);
            }
        });
        let mut matched = edited.vertical_fit == VerticalFit::Display || edited.shape == Shape::Legacy;
        let response = ui.add_enabled(
            edited.shape != Shape::Legacy,
            egui::Checkbox::new(&mut matched, "Match display vertical span"),
        );
        if response.changed() {
            alignment::match_display_span(edited, matched);
        }
        widgets::hint(
            ui,
            if matched {
                "The light's top and bottom map to the display's top and bottom, whatever its real size. Moving it up \
                 or down still shifts the mapping."
            } else {
                "Physical mapping: each point reads the image row at its real height; points above or below the \
                 display read its top or bottom row."
            },
        );
    }

    fn virtual_controls(&mut self, ui: &mut Ui, edited: &mut Light) {
        widgets::section(ui, "Light source");
        egui::Grid::new("virtual")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Color");
                ui.horizontal(|ui| {
                    widgets::segmented(
                        ui,
                        &mut edited.source,
                        &[
                            (EmitterSource::Screen, "From display"),
                            (EmitterSource::Static, "Fixed"),
                        ],
                    );
                    if edited.source == EmitterSource::Static {
                        let mut color = parse_hex(&edited.color).unwrap_or([255, 128, 64]);
                        if ui.color_edit_button_srgb(&mut color).changed() {
                            edited.color = format_hex(color);
                        }
                    }
                });
                ui.end_row();
                ui.label("Strength");
                let mut percent = (edited.intensity * 100.0).round();
                if ui
                    .add(
                        egui::Slider::new(&mut percent, 0.0..=200.0)
                            .suffix(" %")
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    edited.intensity = percent / 100.0;
                }
                ui.end_row();
                meters(ui, "Reach", &mut edited.radius, 0.1..=15.0);
                ui.label("Falloff");
                ui.add(egui::Slider::new(&mut edited.falloff, 0.25..=4.0).fixed_decimals(2));
                ui.end_row();
            });
        if self.settings.lighting_mode == screenglow_core::model::LightingMode::Direct {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Virtual sources are off.").color(theme::WARNING));
                if ui.button("Turn on virtual sources").clicked() {
                    self.settings.lighting_mode = screenglow_core::model::LightingMode::Virtual;
                    self.changed();
                }
            });
        }
    }

    fn light_advanced(
        &mut self,
        ui: &mut Ui,
        light: &Light,
        edited: &mut Light,
        status: Option<&LinkStatus>,
    ) {
        egui::CollapsingHeader::new("Advanced")
            .id_salt("light-advanced")
            .show(ui, |ui| {
                egui::Grid::new("light-advanced-grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        if edited.shape != Shape::SinglePoint {
                            ui.label("Reverse pixel order");
                            ui.checkbox(&mut edited.zone_reverse, "").on_hover_text(
                                "For lights wired top-to-bottom: renumbers points, the geometry stays",
                            );
                            ui.end_row();
                        }
                        if !matches!(
                            edited.shape,
                            Shape::Custom | Shape::PixelMatrix | Shape::SinglePoint
                        ) {
                            let capacity = light
                                .device
                                .as_ref()
                                .and_then(|device| self.view.capacities.get(device).copied());
                            let limit = if edited.is_physical() {
                                edited.zone_count.max(u32::from(capacity.unwrap_or(1)))
                            } else {
                                u32::MAX
                            }
                            .min(u32::from(MAX_LIGHT_POINTS));
                            ui.label("Layout points");
                            ui.add(egui::DragValue::new(&mut edited.zone_count).range(1..=limit));
                            ui.end_row();
                        }
                        if edited.shape == Shape::Legacy {
                            ui.label("Classic orientation");
                            ui.horizontal(|ui| {
                                for axis in ZoneAxis::ALL {
                                    ui.selectable_value(&mut edited.zone_axis, *axis, axis.as_str());
                                }
                            });
                            ui.end_row();
                        }
                        ui.label("Group");
                        if let Some(value) =
                            self.entry(ui, &format!("group-{}", light.id), &light.group, "Desk")
                        {
                            edited.group = value;
                        }
                        ui.end_row();
                        ui.label("Tags");
                        if let Some(value) =
                            self.entry(ui, &format!("tags-{}", light.id), &light.tags, "wall, left")
                        {
                            edited.tags = value;
                        }
                        ui.end_row();
                        if edited.is_physical() {
                            ui.label("Update rate cap");
                            ui.add(
                                egui::DragValue::new(&mut edited.device_rate)
                                    .range(0..=40)
                                    .suffix(" Hz"),
                            )
                            .on_hover_text("0 uses the global rate");
                            ui.end_row();
                        }
                    });
                if let Some(device) = &light.device {
                    ui.horizontal(|ui| {
                        widgets::truncated(ui, RichText::new(format!("Device {device}")).small().monospace());
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(device.value.clone());
                        }
                    });
                    if let Some(status) = status {
                        widgets::hint(
                            ui,
                            &format!(
                                "{} native points · {:.0} Hz · write {:.1} ms · {} replaced frames",
                                point_count(status.zones),
                                status.hz,
                                status.write_ms,
                                status.coalesced
                            ),
                        );
                    }
                }
                if edited.shape == Shape::Legacy && ui.button("Convert to a vertical light bar").clicked() {
                    edited.shape = Shape::VerticalLightBar;
                    edited.vertical_fit = VerticalFit::Display;
                }
            });
    }

    /// Enables an imported identity once its driver has discovered the device.
    #[cfg(windows)]
    fn imported_binding(&mut self, ui: &mut Ui, light: &Light, edited: &mut Light) {
        if let Some(device) = &light.device
            && device.is_imported()
        {
            ui.label("Search for this light under Add > Light before enabling its imported binding.");
            let found = self.devices.scan_results().devices.into_iter().find(|found| {
                found.device.driver == device.driver && found.device.value.eq_ignore_ascii_case(&device.value)
            });
            if ui
                .add_enabled(found.is_some(), egui::Button::new("Enable discovered device"))
                .clicked()
                && let (Some(target), Some(found)) = (&mut edited.device, found)
            {
                target.transport = found.device.transport;
            }
        }
    }
}
