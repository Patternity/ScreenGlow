//! The pages of the settings window about light, audio, devices and the application itself.

use eframe::egui::{self, RichText, Ui};
use screenglow_core::color::{format_hex, parse_hex};
use screenglow_core::engine::backend::{LinkState, LinkStatus};
use screenglow_core::model::{
    BaseSource, DisplayMode, LightingMode, ProjectionModel, SamplingModel, StartupLighting,
};
use screenglow_core::projection::SPHERE_WIDTHS;
use screenglow_core::scenario::Scenario;

use crate::app::ScreenGlowApp;
use crate::names::{light_title, output_name_title, point_count, shorten};
use crate::theme;
use crate::widgets;

/// A labeled slider; returns whether it changed.
fn slider(
    ui: &mut Ui,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
) -> bool {
    ui.label(label);
    let changed = ui
        .add(egui::Slider::new(value, range).suffix(suffix).fixed_decimals(2))
        .changed();
    ui.end_row();
    changed
}

/// A labeled percentage slider over a 0–`max` fraction.
fn percent(ui: &mut Ui, label: &str, value: &mut f64, max: f64) -> bool {
    ui.label(label);
    let mut shown = (*value * 100.0).round();
    let changed = ui
        .add(
            egui::Slider::new(&mut shown, 0.0..=max * 100.0)
                .suffix(" %")
                .fixed_decimals(0),
        )
        .changed();
    if changed {
        *value = shown / 100.0;
    }
    ui.end_row();
    changed
}

fn rate(ui: &mut Ui, label: &str, value: &mut u32, range: std::ops::RangeInclusive<u32>) -> bool {
    ui.label(label);
    let changed = ui.add(egui::Slider::new(value, range).suffix(" Hz")).changed();
    ui.end_row();
    changed
}

fn color_setting(ui: &mut Ui, value: &mut String) -> bool {
    let mut color = parse_hex(value).unwrap_or([0, 0, 0]);
    if ui.color_edit_button_srgb(&mut color).changed() {
        *value = format_hex(color);
        return true;
    }
    false
}

impl ScreenGlowApp {
    /// Where this instance keeps its files, with buttons that open the folders.
    pub(crate) fn storage_section(&mut self, ui: &mut Ui) {
        let Some(paths) = self.paths().cloned() else {
            return;
        };
        let log_dir = self
            .log_path()
            .and_then(std::path::Path::parent)
            .map_or_else(|| paths.logs.clone(), std::path::Path::to_owned);
        let mut open = None;
        for (label, button, folder, shown) in [
            (
                "Configuration",
                "Open configuration folder",
                paths.config_dir().to_owned(),
                paths.config.clone(),
            ),
            ("Logs", "Open logs folder", log_dir.clone(), log_dir),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).strong());
                if ui.small_button(button).clicked() {
                    open = Some(folder);
                }
                if ui.small_button("Copy path").clicked() {
                    ui.ctx().copy_text(shown.display().to_string());
                }
            });
            ui.add(egui::Label::new(RichText::new(shown.display().to_string()).small().monospace()).wrap());
        }
        egui::CollapsingHeader::new("More locations")
            .id_salt("storage-more")
            .show(ui, |ui| {
                for (label, path) in [
                    ("State", &paths.state),
                    ("Credentials", &paths.credentials),
                    ("Backups", &paths.backups),
                    ("Cache", &paths.cache),
                    ("Data", &paths.data),
                ] {
                    ui.label(label);
                    ui.add(
                        egui::Label::new(RichText::new(path.display().to_string()).small().monospace())
                            .wrap(),
                    );
                }
            });
        if let screenglow_core::config::Profile::Override(root) = &paths.profile {
            widgets::hint(
                ui,
                &format!(
                    "Isolated profile below {} (--config-root); the standard locations are not used.",
                    root.display()
                ),
            );
        } else if let Some(legacy) = paths
            .legacy
            .as_ref()
            .filter(|legacy| legacy.join("config.json").is_file())
            && paths.config.parent() != Some(legacy.as_path())
        {
            widgets::hint(
                ui,
                &format!(
                    "Settings of an earlier build remain in {} for older versions; this version does not use them.",
                    legacy.display()
                ),
            );
        }
        if let Some(folder) = open
            && let Err(error) = crate::storage::open_folder(&folder)
        {
            self.notify(format!("Could not open {}: {error}", folder.display()));
        }
    }

    fn display_blend_setting(&mut self, ui: &mut Ui) -> bool {
        if self.settings.lighting_mode != LightingMode::Virtual {
            return false;
        }
        let changed = ui
            .checkbox(&mut self.settings.blend_room_displays, "Blend room displays")
            .changed();
        ui.end_row();
        changed
    }

    /// The active mode and everything it remembers about the light.
    pub(crate) fn lighting_section(&mut self, ui: &mut Ui) {
        let mut changed = self.mode_setting(ui);
        ui.separator();
        egui::Grid::new("lighting")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                changed |= percent(ui, "Brightness", &mut self.settings.brightness, 1.0);
                ui.label("Light from");
                let mut source = self.settings.source_kind();
                if widgets::segmented(
                    ui,
                    &mut source,
                    &[
                        (BaseSource::Screen, "Display"),
                        (BaseSource::Static, "Fixed color"),
                        (BaseSource::Events, "Events only"),
                    ],
                ) {
                    self.settings.set_base_source(source);
                    changed = true;
                }
                ui.end_row();
                if self.settings.source_kind() == BaseSource::Static {
                    ui.label("Fixed color");
                    changed |= color_setting(ui, &mut self.settings.static_hex);
                    ui.end_row();
                }
                ui.label("Virtual sources");
                let mut virtual_sources = self.settings.lighting_mode == LightingMode::Virtual;
                if ui
                    .checkbox(&mut virtual_sources, "")
                    .on_hover_text(
                        "Blend virtual light sources into nearby lights (and enable the Spatial Audio Field)",
                    )
                    .changed()
                {
                    self.settings.lighting_mode = if virtual_sources {
                        LightingMode::Virtual
                    } else {
                        LightingMode::Direct
                    };
                    changed = true;
                }
                ui.end_row();
                changed |= self.display_blend_setting(ui);
                let s = &mut self.settings;
                changed |= percent(ui, "Saturation", &mut s.saturation, 2.0);
                changed |= percent(ui, "Color vibrance", &mut s.color_vibrance, 1.0);
                changed |= percent(ui, "Shadow depth", &mut s.shadow_depth, 1.0);
                ui.label("Compare");
                changed |= ui
                    .checkbox(&mut self.compare_natural, "Natural colors (A/B)")
                    .on_hover_text(
                        "While checked, the lights show the natural screen colors; the vibrance and \
                         shadow sliders keep their values",
                    )
                    .changed();
                ui.end_row();
                let s = &mut self.settings;
                changed |= slider(ui, "Smoothing", &mut s.smoothing, 0.0..=2.0, " s");
                ui.label("Gentle effect");
                changed |= ui
                    .checkbox(&mut s.decorative, "")
                    .on_hover_text("A slow decorative tint over the light")
                    .changed();
                ui.end_row();
            });
        widgets::hint(
            ui,
            "Color vibrance strengthens clear color accents of the picture; shadow depth deepens dark \
             scenes. Both are SDR color enhancement of screen light, take effect immediately, and keep \
             the natural colors at 0 %. Glow Events and the manual override keep their exact colors.",
        );
        if changed {
            self.changed();
        }
    }

    /// The modes of the canvas, here with the reset of a customized one; returns whether the
    /// settings changed.
    fn mode_setting(&mut self, ui: &mut Ui) -> bool {
        let active = self.settings.scenarios.active();
        let mut choice = active;
        ui.horizontal_wrapped(|ui| {
            ui.label("Mode");
            let modes = Scenario::ALL.map(|mode| (Some(mode), mode.name()));
            widgets::segmented(ui, &mut choice, &modes);
        });
        if let Some(mode) = choice.filter(|_| choice != active) {
            self.settings.select_scenario(mode);
            return true;
        }
        let Some(mode) = active else {
            widgets::hint(
                ui,
                "No mode is selected: the values below belong to this room only.",
            );
            return false;
        };
        widgets::hint(ui, mode.description());
        if self.settings.scenarios.is_customized(mode) {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Customized preset").color(theme::MUTED));
                self.reset_mode_menu(ui, mode);
            });
        }
        false
    }

    /// Where the picture comes from: screen or game, which display, and which window.
    pub(crate) fn source_section(&mut self, ui: &mut Ui) {
        self.lighting_source_controls(ui);
        widgets::section(ui, "Display");
        let mut changed = false;
        egui::Grid::new("capture-display")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Display");
                changed |= self.display_choice(ui);
                ui.end_row();
                ui.label("Follow the mouse");
                let mut follow = self.settings.mode == DisplayMode::FollowCursor;
                if ui
                    .checkbox(&mut follow, "")
                    .on_hover_text("Light from whichever display the mouse pointer is on")
                    .changed()
                {
                    self.settings.mode = if follow {
                        DisplayMode::FollowCursor
                    } else {
                        DisplayMode::Manual
                    };
                    changed = true;
                }
                ui.end_row();
            });
        if changed {
            self.changed();
        }
        widgets::section(ui, "Window");
        if self.view.window_capture_supported {
            widgets::hint(
                ui,
                "Light from one window instead of the complete display: the active one, or one you pin \
                 until ScreenGlow closes.",
            );
        } else {
            widgets::hint(ui, "This system does not offer the capture of single windows.");
        }
        self.window_source_controls(ui);
    }

    /// Login autostart, start minimized and the lighting state at startup.
    pub(crate) fn startup_section(&mut self, ui: &mut Ui) {
        self.autostart_controls(ui);
        let mut changed = ui
            .checkbox(
                &mut self.settings.startup.start_minimized,
                "Start minimized to system tray",
            )
            .on_hover_text(
                "Applies when ScreenGlow starts at login; opening it yourself always shows the window",
            )
            .changed();
        ui.horizontal(|ui| {
            ui.label("Lighting on startup");
            egui::ComboBox::from_id_salt("startup-lighting")
                .selected_text(self.settings.startup.lighting.as_str())
                .show_ui(ui, |ui| {
                    for choice in StartupLighting::ALL {
                        changed |= ui
                            .selectable_value(&mut self.settings.startup.lighting, *choice, choice.as_str())
                            .changed();
                    }
                });
        });
        widgets::hint(
            ui,
            "Lights you switched off stay off after a restart, unless automatic power (Lights & Power) turns \
             them on. Screen capture starts only with lighting.",
        );
        if changed {
            self.changed();
        }
    }

    /// The login autostart switch with the registration's actual state and repair.
    fn autostart_controls(&mut self, ui: &mut Ui) {
        use crate::autostart::{self, Registration, Status};

        let refresh = self
            .autostart_status
            .as_ref()
            .is_none_or(|(read, _)| read.elapsed() >= std::time::Duration::from_secs(2));
        let backend = self
            .services
            .as_ref()
            .and_then(|services| services.autostart.as_deref());
        if refresh && let Some(backend) = backend {
            let status =
                Status::read(backend, autostart::gui_executable()).map_err(|error| error.to_string());
            self.autostart_status = Some((std::time::Instant::now(), status));
        }
        let status = self.autostart_status.as_ref().map(|(_, status)| status.clone());
        let mut request = None;
        match (backend, status) {
            (None, _) => {
                ui.add_enabled(
                    false,
                    egui::Checkbox::new(&mut false, "Launch ScreenGlow at system startup"),
                );
                widgets::hint(
                    ui,
                    "Unavailable for an isolated --config-root profile; use the standard profile.",
                );
            }
            (Some(_), None) => {}
            (Some(_), Some(Err(error))) => {
                ui.add_enabled(
                    false,
                    egui::Checkbox::new(&mut false, "Launch ScreenGlow at system startup"),
                );
                ui.colored_label(
                    theme::WARNING,
                    format!("Startup registration could not be read: {error}"),
                );
            }
            (Some(backend), Some(Ok(status))) => {
                let mut active = status.active();
                let foreign = status.registration == Registration::Foreign;
                if ui
                    .add_enabled(
                        !foreign && (active || status.executable.is_ok()),
                        egui::Checkbox::new(&mut active, "Launch ScreenGlow at system startup"),
                    )
                    .on_hover_text(
                        "Starts ScreenGlow when you sign in; no installation or administrator rights",
                    )
                    .changed()
                {
                    request = Some(active);
                }
                if autostart_status_hint(
                    ui,
                    &status,
                    &backend.location(),
                    self.settings.startup.launch_at_login,
                ) {
                    request = Some(true);
                }
            }
        }
        if let (Some(enable), Some(backend)) = (request, backend) {
            let result = if enable {
                match autostart::gui_executable() {
                    Ok(executable) => {
                        autostart::enable(backend, &executable).map_err(|error| error.to_string())
                    }
                    Err(reason) => Err(reason),
                }
            } else {
                autostart::disable(backend).map_err(|error| error.to_string())
            };
            self.autostart_status = None;
            match result {
                Ok(()) => {
                    self.settings.startup.launch_at_login = enable;
                    self.changed();
                }
                Err(error) => self.notify(format!("Startup registration failed: {error}")),
            }
        }
    }

    pub(crate) fn window_section(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Window");
        let available = self.tray_available();
        let mut changed = false;
        ui.add_enabled_ui(available, |ui| {
            changed |= ui
                .checkbox(&mut self.settings.minimize_to_tray, "Minimize to the system tray")
                .on_hover_text("Minimizing hides the window; lighting keeps running")
                .changed();
            changed |= ui
                .checkbox(&mut self.settings.close_to_tray, "Close button hides to the tray")
                .on_hover_text("Quit from the tray menu instead")
                .changed();
        });
        widgets::hint(
            ui,
            if available {
                "The tray icon shows or hides the window; its menu starts or stops lighting and quits."
            } else {
                "No system tray is available on this desktop; minimizing works normally."
            },
        );
        if changed {
            self.changed();
        }
    }

    /// The display choice by friendly name; returns whether it changed.
    fn display_choice(&mut self, ui: &mut Ui) -> bool {
        let titles = self.titles();
        let selected = output_name_title(
            &self.settings.active,
            &self.settings.room.screens,
            &self.view.outputs,
        );
        let mut changed = false;
        egui::ComboBox::from_id_salt("active-display")
            .selected_text(shorten(&selected, 30))
            .width(220.0)
            .show_ui(ui, |ui| {
                for screen in &self.settings.room.screens {
                    let id = screen.key();
                    let title = titles.get(id).map_or(id, String::as_str);
                    if ui
                        .selectable_label(self.settings.active == id, shorten(title, 44))
                        .clicked()
                        && self.settings.active != id
                    {
                        id.clone_into(&mut self.settings.active);
                        changed = true;
                    }
                }
            });
        changed
    }

    pub(crate) fn audio_section(&mut self, ui: &mut Ui) {
        let mut changed = ui
            .checkbox(&mut self.settings.audio_effects, "React to playing audio")
            .changed();
        egui::Grid::new("audio")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                let s = &mut self.settings;
                changed |= percent(ui, "Sensitivity", &mut s.audio_sensitivity, 1.0);
                changed |= percent(ui, "Effect strength", &mut s.audio_strength, 1.0);
                changed |= slider(ui, "Decay", &mut s.audio_decay, 0.12..=1.2, " s");
                ui.label("Audio reaches");
                let sink = self.view.audio_sink.clone();
                let current = self.settings.audio_route(sink.as_deref()).to_owned();
                let (target, mask) = current.split_once('|').unwrap_or((current.as_str(), ""));
                let mut choice = match target.trim() {
                    "Disabled" => "Disabled",
                    "Physical" => "Physical",
                    "Virtual" => "Virtual",
                    "" | "All" => "All",
                    _ => "Custom",
                };
                let before = choice;
                let mut options = vec![
                    ("All", "All lights"),
                    ("Physical", "Physical"),
                    ("Virtual", "Virtual"),
                    ("Disabled", "Off"),
                ];
                if before == "Custom" {
                    options.push(("Custom", "Custom"));
                }
                if widgets::segmented(ui, &mut choice, &options) && choice != before {
                    let mask = mask.trim();
                    let value = if mask.is_empty() || choice == "Disabled" {
                        choice.to_owned()
                    } else {
                        format!("{choice}|{mask}")
                    };
                    let key = sink.unwrap_or_else(|| "*".to_owned());
                    self.settings.audio_routes.insert(key, value);
                    changed = true;
                }
                ui.end_row();
                ui.label("Level");
                #[expect(clippy::cast_possible_truncation, reason = "a 0–1 meter drawn as f32")]
                let meter = self.view.audio_meter as f32;
                ui.add(egui::ProgressBar::new(meter).desired_width(180.0));
                ui.end_row();
            });
        if let Some(sink) = &self.view.audio_sink {
            widgets::truncated(ui, RichText::new(format!("Output: {sink}")).color(theme::MUTED));
        }
        if !self.view.audio_status.is_empty() {
            widgets::truncated(ui, RichText::new(&self.view.audio_status).color(theme::MUTED));
        }
        egui::CollapsingHeader::new("Advanced audio").id_salt("audio-advanced").show(ui, |ui| {
            egui::Grid::new("audio-advanced-grid").num_columns(2).show(ui, |ui| {
                ui.label("Route for this output");
                let sink = self.view.audio_sink.clone();
                let current = self.settings.audio_route(sink.as_deref()).to_owned();
                if let Some(value) = self.entry(ui, "audio-route", &current, "All") {
                    let value = if value.is_empty() { "All".to_owned() } else { value };
                    let key = sink.unwrap_or_else(|| "*".to_owned());
                    self.settings.audio_routes.insert(key, value);
                    changed = true;
                }
                ui.end_row();
                ui.label("Spatial Audio Field");
                changed |= ui
                    .checkbox(&mut self.settings.spatial_audio, "with virtual sources")
                    .changed();
                ui.end_row();
            });
            widgets::hint(
                ui,
                "Routes: All, Disabled, Physical, Virtual, group:Name, tag:Name, device:Name, region:X,Y,Z,R; \
                 append |Top or |pixels:0,1. Press Enter or leave the field to apply.",
            );
        });
        if changed {
            self.changed();
        }
    }

    /// The lights of the room, their automatic power and their confirmations.
    pub(crate) fn devices_section(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Lights in the room");
        let lights: Vec<(String, Option<LinkStatus>)> = self
            .settings
            .room
            .lights
            .iter()
            .filter_map(|light| {
                let device = light.device.as_ref()?;
                Some((light_title(light), self.view.statuses.get(device).cloned()))
            })
            .collect();
        if lights.is_empty() {
            widgets::hint(ui, "No physical lights in the room.");
        }
        for (name, status) in lights {
            let status = status.unwrap_or_else(|| LinkStatus::new(LinkState::Disconnected));
            let color = if status.is_connected() {
                theme::ACCENT
            } else {
                theme::MUTED
            };
            let power = match status.power {
                Some(true) => " · on",
                Some(false) => " · off",
                None => "",
            };
            widgets::truncated(
                ui,
                RichText::new(format!("{} · {}{power}", shorten(&name, 30), status.state)).color(color),
            )
            .on_hover_text(name);
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Search for lights").clicked() {
                self.search_lights();
                self.open_dialog(ui.ctx(), crate::app::Dialog::AddLight);
            }
            if ui.button("Add emulated light").clicked() {
                self.add_emulated();
            }
        });
        self.automatic_power(ui);
        widgets::section(ui, "Confirmations");
        let mut changed = ui
            .checkbox(
                &mut self.settings.lamp_confirmations,
                "Confirm connections and audio output changes",
            )
            .changed();
        egui::Grid::new("confirmations").num_columns(2).show(ui, |ui| {
            ui.label("Connection color");
            changed |= color_setting(ui, &mut self.settings.connection_color);
            ui.end_row();
            ui.label("Audio output change color");
            changed |= color_setting(ui, &mut self.settings.audio_output_color);
            ui.end_row();
        });
        if changed {
            self.changed();
        }
    }

    /// Consent to switching the lamps themselves, not only the lighting.
    fn automatic_power(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Automatic power");
        let power = &mut self.settings.power;
        let mut changed = false;
        for (value, label, hint) in [
            (
                &mut power.on_at_start,
                "Turn on lights when ScreenGlow starts",
                "Lights that cannot be reached yet are switched on as soon as they answer",
            ),
            (
                &mut power.off_at_exit,
                "Turn off lights when ScreenGlow exits",
                "Quitting waits up to 8 seconds for the lights. Hiding or minimizing the window is not \
                 an exit, and neither is the restart of an update",
            ),
            (
                &mut power.follow_lighting,
                "Synchronize light power with the master lighting control",
                "Starting the lighting also switches the lights on, stopping it switches them off",
            ),
        ] {
            changed |= ui.checkbox(value, label).on_hover_text(hint).changed();
        }
        widgets::hint(
            ui,
            "Without these options ScreenGlow switches no light by itself. They apply to the real lights in \
             the room. An automatic \u{201c}on\u{201d} includes lights you switched off yourself; a light you switch \
             by hand afterwards stays that way until the next automatic action.",
        );
        if changed {
            self.changed();
        }
    }

    #[expect(clippy::too_many_lines, reason = "one settings form with its hints")]
    pub(crate) fn advanced_section(&mut self, ui: &mut Ui) {
        let mut changed = false;
        egui::Grid::new("advanced")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Screen sampling");
                changed |= widgets::segmented(
                    ui,
                    &mut self.settings.sampling,
                    &[
                        (SamplingModel::Physical, SamplingModel::Physical.label()),
                        (SamplingModel::Ambilight, SamplingModel::Ambilight.label()),
                    ],
                );
                ui.end_row();
                ui.label("Black bars");
                let ambilight = self.settings.sampling == SamplingModel::Ambilight;
                changed |= ui
                    .add_enabled(
                        ambilight,
                        egui::Checkbox::new(&mut self.settings.black_bars, "Detect and ignore automatically"),
                    )
                    .on_disabled_hover_text("Physical sampling always uses the complete display.")
                    .changed();
                ui.end_row();
                ui.label("Projection model");
                egui::ComboBox::from_id_salt("projection")
                    .selected_text(self.settings.projection.label())
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for model in ProjectionModel::ALL {
                            changed |= ui
                                .selectable_value(&mut self.settings.projection, *model, model.label())
                                .changed();
                        }
                    });
                ui.end_row();
                let s = &mut self.settings;
                changed |= slider(ui, "Horizontal spread", &mut s.spread, 0.25..=4.0, "");
                changed |= slider(ui, "Distance attenuation", &mut s.attenuation, 0.0..=3.0, "");
                changed |= slider(ui, "Cursor delay", &mut s.cursor_delay, 0.0..=2.0, " s");
                changed |= rate(ui, "Light updates", &mut s.update_rate, 1..=40);
                changed |= rate(ui, "Screen capture", &mut s.capture_rate, 5..=60);
                changed |= rate(ui, "Composition", &mut s.composition_rate, 5..=60);
                ui.label("Directional resolution");
                egui::ComboBox::from_id_salt("sphere")
                    .selected_text(format!("{}×{}", s.sphere_width, s.sphere_width / 2))
                    .show_ui(ui, |ui| {
                        for width in SPHERE_WIDTHS {
                            changed |= ui
                                .selectable_value(
                                    &mut s.sphere_width,
                                    width,
                                    format!("{width}×{}", width / 2),
                                )
                                .changed();
                        }
                    });
                ui.end_row();
                changed |= rate(ui, "Directional field", &mut s.field_rate, 5..=60);
                ui.label("Live light preview");
                changed |= ui.checkbox(&mut s.room_preview, "on the plan").changed();
                ui.end_row();
                ui.label("Manual override color");
                let current = s.manual_color.clone();
                ui.horizontal(|ui| {
                    let mut enabled = !current.is_empty();
                    if ui.checkbox(&mut enabled, "").changed() {
                        s.manual_color = if enabled {
                            "#FF0000".to_owned()
                        } else {
                            String::new()
                        };
                        changed = true;
                    }
                    if enabled {
                        changed |= color_setting(ui, &mut s.manual_color);
                    }
                });
                ui.end_row();
                ui.label("Override target");
                let target = self.settings.manual_target.clone();
                if let Some(value) = self.entry(ui, "manual-target", &target, "All") {
                    self.settings.manual_target = value;
                    changed = true;
                }
                ui.end_row();
            });
        widgets::hint(
            ui,
            match self.settings.sampling {
                SamplingModel::Physical => {
                    "Physical surface: the complete display is light. Dark areas stay dark and never move or \
                     resize what a light samples; every point reads its own window of the image."
                }
                SamplingModel::Ambilight => {
                    "Traditional Ambilight: each light blends the left, center and right colors of the image. \
                     Black bars at the image edges (letterboxed and pillarboxed video) can be ignored."
                }
            },
        );
        widgets::hint(
            ui,
            match self.settings.projection {
                ProjectionModel::Physical => {
                    "Physical display: image rows spread horizontally at their height; distance only blurs and dims."
                }
                ProjectionModel::Cone => {
                    "Reference cone (v1 Direct): the image row also depends on distance and spread."
                }
                ProjectionModel::Directional => {
                    "Directional field: colors come from a sphere around the display; rows follow the elevation \
                     angle, so they change with distance."
                }
            },
        );
        if changed {
            self.changed();
        }
    }

    pub(crate) fn diagnostics_section(&mut self, ui: &mut Ui) {
        let metrics = self.view.metrics;
        egui::Grid::new("diagnostics")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                for (label, value) in [
                    (
                        "Capture",
                        format!("{:.1} FPS · {:.2} ms", metrics.capture_fps, metrics.capture_ms),
                    ),
                    ("Sampling", format!("{:.3} ms", metrics.sampling_ms)),
                    (
                        "Composition",
                        format!(
                            "{:.1} FPS · {:.3} ms",
                            metrics.composition_fps, metrics.compose_ms
                        ),
                    ),
                    ("Spatial render", format!("{:.3} ms", metrics.spatial_ms)),
                    ("Last bake", format!("{:.2} ms", metrics.bake_ms)),
                    ("Process CPU", format!("{:.1} %", metrics.cpu_percent)),
                    ("Memory", format!("{:.1} MiB", metrics.rss_mib)),
                    ("Palette bands", format!("{}", self.view.bands)),
                ] {
                    ui.label(label);
                    ui.label(RichText::new(value).monospace());
                    ui.end_row();
                }
            });
        egui::CollapsingHeader::new("Sampling visualization")
            .id_salt("diagnostics-sampling")
            .show(ui, |ui| self.sampling_visualization(ui));
        widgets::section(ui, "Links");
        for light in &self.settings.room.lights {
            let Some(device) = &light.device else {
                continue;
            };
            let status = self
                .view
                .statuses
                .get(device)
                .cloned()
                .unwrap_or_else(|| LinkStatus::new(LinkState::Disconnected));
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} [{device}] {} · {} points · {:.0} Hz · write {:.2} ms · wait {:.2} ms · replaced {} · pending {}",
                        shorten(&light_title(light), 24),
                        status.state,
                        point_count(status.zones),
                        status.hz,
                        status.write_ms,
                        status.wait_ms,
                        status.coalesced,
                        u8::from(status.pending)
                    ))
                    .small()
                    .monospace(),
                )
                .wrap(),
            );
        }
        if !self.view.status_line.is_empty() {
            widgets::truncated(
                ui,
                RichText::new(&self.view.status_line).small().color(theme::MUTED),
            );
        }
    }
}

/// Explains the login registration below the switch; returns whether Repair was clicked.
fn autostart_status_hint(
    ui: &mut Ui,
    status: &crate::autostart::Status,
    location: &str,
    launch_at_login: bool,
) -> bool {
    use crate::autostart::Registration;

    match (&status.registration, status.stale(), &status.executable) {
        (Registration::Foreign, ..) => {
            widgets::hint(
                ui,
                &format!("{location} belongs to another program; ScreenGlow leaves it unchanged."),
            );
        }
        (Registration::Registered { .. }, Some(stale), Ok(_)) => {
            ui.colored_label(
                theme::WARNING,
                format!(
                    "Starts {}{}, not this copy of ScreenGlow.",
                    stale.display(),
                    if stale.exists() { "" } else { " (missing)" }
                ),
            );
            if ui
                .button("Repair")
                .on_hover_text("Start this copy at login instead")
                .clicked()
            {
                return true;
            }
        }
        (Registration::Registered { enabled: false, .. }, ..) => {
            widgets::hint(
                ui,
                if cfg!(windows) {
                    "Disabled in Windows startup settings; enable ScreenGlow in Task Manager → Startup apps."
                } else {
                    "Disabled in the desktop's startup settings; turning it on here re-enables ScreenGlow's entry."
                },
            );
        }
        (Registration::Absent, ..) if launch_at_login => {
            widgets::hint(
                ui,
                "ScreenGlow was removed from login startup outside ScreenGlow.",
            );
        }
        (_, _, Err(reason)) => widgets::hint(ui, &format!("Cannot register this copy: {reason}")),
        (Registration::Registered { executable, .. }, None, Ok(_)) => {
            widgets::hint(ui, &format!("Starts {} at login.", executable.display()));
        }
        (Registration::Absent, ..) => {}
    }
    false
}
