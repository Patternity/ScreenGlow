//! Compact controls for the embedded listener and the active game source.

use eframe::egui::{self, Color32, Ui};
use screenglow_core::engine::backend::LinkStatus;
use screenglow_core::model::{GameApplication, LightingSource, Listener, NativeFallback};
use screenglow_sglp::{Admission, ServerState};

use crate::app::ScreenGlowApp;

impl ScreenGlowApp {
    pub(crate) fn game_integration(&mut self, ui: &mut Ui) {
        let mut changed = ui
            .checkbox(&mut self.settings.game.enabled, "Enable SGLP Server")
            .changed();
        if self.settings.game.enabled {
            let state = self
                .game_server()
                .map_or(ServerState::Disabled, screenglow_sglp::GameServer::state);
            match state {
                ServerState::Disabled => {
                    ui.label("Listener is starting");
                }
                ServerState::Listening(endpoint) => {
                    ui.label(format!("Listening on {endpoint}"));
                }
                ServerState::Failed(message) => {
                    ui.colored_label(Color32::LIGHT_RED, message);
                }
            }
            ui.collapsing("Listener Anchor", |ui| {
                changed |= self.listener_controls(ui);
            });
        }
        ui.collapsing("Permissions and credentials", |ui| {
            changed |= self.game_permissions(ui);
        });
        if changed {
            self.changed();
        }
    }

    pub(crate) fn lighting_source_controls(&mut self, ui: &mut Ui) {
        use screenglow_core::{game::SourceReason, model::BaseSource};

        let mode = if self.settings.game.enabled {
            self.settings.game.source
        } else {
            LightingSource::ScreenCapture
        };
        let mut selection = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Lighting source");
            for (option, label) in [
                (LightingSource::ScreenCapture, "Ambilight"),
                (LightingSource::Automatic, "Automatic"),
                (LightingSource::NativeGameLighting, "Game"),
            ] {
                if ui.selectable_label(mode == option, label).clicked() {
                    selection = Some(option);
                }
            }
            ui.separator();
            let reason = self.view.game.reason;
            if self.view.calibration.is_some() {
                ui.label("Active: Calibration");
            } else if !self.view.running {
                ui.label("Engine stopped");
            } else if reason == SourceReason::Native {
                let name = self
                    .view
                    .game
                    .sessions
                    .iter()
                    .find(|session| Some(&session.id) == self.view.game.owner.as_ref())
                    .map_or("Game", |session| session.application_name.as_str());
                ui.label(format!("Active: Game · {name}"));
            } else if mode == LightingSource::NativeGameLighting {
                ui.label(if self.settings.game.allow_lighting {
                    "Waiting for a game field"
                } else {
                    "Game lighting permission is disabled"
                });
            } else if self.settings.source_kind() == BaseSource::Screen {
                let title = crate::names::output_name_title(
                    &self.view.active,
                    &self.settings.room.screens,
                    &self.view.outputs,
                );
                if self.view.capture_error.is_empty() {
                    ui.label(format!("Ambilight · {title}"));
                } else {
                    ui.colored_label(
                        Color32::LIGHT_RED,
                        format!("Ambilight · {}", self.view.capture_error),
                    );
                }
            } else {
                ui.label(format!("Active: {}", self.settings.source_kind().as_str()));
            }
            if self.view.running && !self.view.statuses.values().any(LinkStatus::is_connected) {
                ui.label("No connected lights");
            }
        });
        if let Some(selection) = selection {
            self.settings.game.source = selection;
            if selection != LightingSource::ScreenCapture {
                self.settings.game.enabled = true;
            }
            self.settings.game.native_fallback = NativeFallback::NoBaseLight;
            self.settings.set_base_source(BaseSource::Screen);
            self.changed();
        }
    }

    pub(crate) fn listener_controls(&mut self, ui: &mut Ui) -> bool {
        if ui
            .toggle_value(&mut self.canvas.place_listener, "Place on room plan")
            .on_hover_text("Then click the place in the main window")
            .clicked()
            && self.canvas.place_listener
        {
            // The click is awaited in the main window, which may be behind this one.
            ui.ctx()
                .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
        }
        let room = &mut self.settings.room;
        let mut changed = false;
        if ui.button("Place in front of display").clicked() {
            room.listener = Some(
                room.screen(&self.settings.active)
                    .or_else(|| room.screens.first())
                    .map_or(
                        Listener {
                            x: room.width / 2.0,
                            y: room.height / 2.0,
                            z: 1.3,
                            yaw: 0.0,
                            face_display: false,
                            display: String::new(),
                        },
                        |screen| Listener::in_front_of(screen, room.width, room.height),
                    ),
            );
            changed = true;
        }
        if let Some(listener) = room.listener.as_mut() {
            ui.horizontal(|ui| {
                for (value, label, maximum) in [
                    (&mut listener.x, "X ", room.width),
                    (&mut listener.y, "Y ", room.height),
                    (&mut listener.z, "Height ", 30.0),
                ] {
                    changed |= ui
                        .add(
                            egui::DragValue::new(value)
                                .prefix(label)
                                .speed(0.05)
                                .range(0.0..=maximum),
                        )
                        .changed();
                }
            });
            changed |= ui
                .checkbox(&mut listener.face_display, "Face the associated display")
                .changed();
            if !listener.face_display {
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut listener.yaw)
                            .prefix("Heading ")
                            .suffix("°")
                            .range(-360.0..=360.0),
                    )
                    .changed();
            }
            let display = room
                .screens
                .iter()
                .find(|display| display.output == listener.display);
            let name = display.map_or("Configured display", |display| {
                if display.name.is_empty() {
                    &display.output
                } else {
                    &display.name
                }
            });
            egui::ComboBox::from_id_salt("listener-display")
                .selected_text(name)
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut listener.display, String::new(), "Configured display")
                        .changed();
                    for display in &room.screens {
                        let name = if display.name.is_empty() {
                            &display.output
                        } else {
                            &display.name
                        };
                        changed |= ui
                            .selectable_value(&mut listener.display, display.key().to_owned(), name)
                            .changed();
                    }
                });
        }
        changed
    }

    fn game_permissions(&mut self, ui: &mut Ui) -> bool {
        let mut changed = self.game_session_permissions(ui);
        let game = &mut self.settings.game;
        changed |= ui
            .checkbox(&mut game.allow_lighting, "Allow game lighting")
            .changed();
        changed |= ui.checkbox(&mut game.allow_events, "Allow game events").changed();
        changed |= ui
            .checkbox(&mut game.ask_new_games, "Require approval for new games")
            .changed();
        let port_id = ui.make_persistent_id("sglp-port-draft");
        let mut port = ui
            .data_mut(|data| data.get_temp::<u16>(port_id))
            .unwrap_or(game.port);
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut port)
                    .prefix("Loopback port ")
                    .range(1024..=u16::MAX),
            );
            if ui
                .add_enabled(port != game.port, egui::Button::new("Apply port"))
                .clicked()
            {
                game.port = port;
                changed = true;
            }
        });
        ui.data_mut(|data| data.insert_temp(port_id, port));
        changed |= ui
            .add(egui::Slider::new(&mut game.event_intensity, 0.0..=1.0).text("Game event limit"))
            .changed();
        if let Some(server) = self.game_server() {
            ui.label("Pairing credential file");
            ui.label(server.token_path().display().to_string());
            ui.collapsing("Copy token to clipboard", |ui| {
                ui.label("Clipboard history and other applications may retain this token. Prefer the credential file.");
                if ui.button("Copy token anyway").clicked() {
                    match server.credential() {
                        Ok(token) => ui.ctx().copy_text(token.expose_secret().to_owned()),
                        Err(error) => { ui.colored_label(Color32::LIGHT_RED, format!("Could not read the pairing token: {}", error.kind())); }
                    }
                }
            });
            if ui
                .button("Rotate token")
                .on_hover_text("Disconnect every game and issue a new pairing token.")
                .clicked()
                && let Some(server) = self.game_server()
            {
                server.rotate_credential();
            }
            if let Some(result) = self
                .game_server()
                .and_then(screenglow_sglp::GameServer::rotation_result)
            {
                match result {
                    Ok(()) => {
                        ui.label("Pairing token rotated");
                    }
                    Err(error) => {
                        ui.colored_label(Color32::LIGHT_RED, format!("Could not rotate token: {error}"));
                    }
                }
            }
        }
        changed
    }

    fn game_session_permissions(&mut self, ui: &mut Ui) -> bool {
        let mut changed = false;
        let sessions = self.view.game.sessions.clone();
        let mut seen = self
            .game_server()
            .map_or_else(Vec::new, screenglow_sglp::GameServer::seen);
        for (id, application) in &self.settings.game.applications {
            if !seen.iter().any(|entry| &entry.id == id) {
                seen.push(screenglow_sglp::SeenApplication {
                    id: id.clone(),
                    name: application.name.clone(),
                    at: std::time::Instant::now(),
                    admission: if application.allowed {
                        Admission::Allowed
                    } else {
                        Admission::Blocked
                    },
                });
            }
        }
        for session in &sessions {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} · {}",
                    session.application_name,
                    session.state.label()
                ));
                if session.field.is_some()
                    && ui
                        .selectable_label(
                            self.settings.game.selected_application == session.application_id,
                            "Prefer",
                        )
                        .clicked()
                {
                    self.settings
                        .game
                        .selected_application
                        .clone_from(&session.application_id);
                    changed = true;
                }
                if ui.button("Disconnect").clicked()
                    && let Some(server) = self.game_server()
                {
                    server.revoke_session(&session.id);
                }
            });
        }
        if !self.settings.game.selected_application.is_empty()
            && ui.button("Choose game automatically").clicked()
        {
            self.settings.game.selected_application.clear();
            changed = true;
        }
        for application in seen.iter().rev() {
            ui.horizontal_wrapped(|ui| {
                ui.label(&application.name).on_hover_text(&application.id);
                let mut allowed = self
                    .settings
                    .game
                    .applications
                    .get(&application.id)
                    .map_or(application.admission == Admission::Allowed, |entry| entry.allowed);
                if ui.checkbox(&mut allowed, "Allowed").changed() {
                    self.settings.game.applications.insert(
                        application.id.clone(),
                        GameApplication {
                            name: application.name.clone(),
                            allowed,
                        },
                    );
                    changed = true;
                }
            });
        }
        changed
    }

    pub(crate) fn game_field_preview(&self, ui: &mut Ui) {
        let Some((shape, rgb)) = &self.view.game.field else {
            return;
        };
        egui::CollapsingHeader::new("Incoming spherical field")
            .default_open(true)
            .show(ui, |ui| {
                let width = usize::from(shape.width);
                let height = usize::from(shape.height);
                let size = egui::vec2(
                    ui.available_width().min(360.0),
                    ui.available_width().min(360.0) / 2.0,
                );
                let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
                let columns = width.min(64);
                let rows = height.min(32);
                let cell = egui::vec2(size.x / columns as f32, size.y / rows as f32);
                for row in 0..rows {
                    for column in 0..columns {
                        let offset = 3 * ((row * height / rows) * width + column * width / columns);
                        if let Some(rgb) = rgb.get(offset..offset + 3) {
                            let corner =
                                response.rect.min + egui::vec2(column as f32 * cell.x, row as f32 * cell.y);
                            painter.rect_filled(
                                egui::Rect::from_min_size(corner, cell),
                                0.0,
                                Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                            );
                        }
                    }
                }
                ui.label("Rear seam · Left · Forward · Right · Rear seam");
            });
    }
}
