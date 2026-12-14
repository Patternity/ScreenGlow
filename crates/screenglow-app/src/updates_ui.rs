//! Settings → Software Updates.

use std::time::{Duration, SystemTime};

use eframe::egui::{self, Color32, RichText, Ui};
use screenglow_core::model::UpdateChannel;

use crate::app::ScreenGlowApp;
use crate::theme;
use crate::updates::{Activity, VERSION};
use crate::widgets;

/// "5 min ago" style age of a timestamp.
fn ago(time: SystemTime) -> String {
    let elapsed = time.elapsed().unwrap_or(Duration::ZERO).as_secs();
    match elapsed {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", elapsed / 60),
        3600..86_400 => format!("{} h ago", elapsed / 3600),
        _ => format!("{} days ago", elapsed / 86_400),
    }
}

impl ScreenGlowApp {
    pub(crate) fn updates_section(&mut self, ui: &mut Ui) {
        let Some(status) = self
            .services
            .as_ref()
            .and_then(|services| services.updates.as_ref())
            .map(crate::updates::UpdateService::status)
        else {
            widgets::hint(ui, "Software updates are unavailable in this session.");
            return;
        };
        egui::Grid::new("updates-versions")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                ui.label("Installed version");
                ui.label(RichText::new(VERSION).monospace());
                ui.end_row();
                ui.label("Latest available");
                let latest = match (&status.offer, status.last_checked) {
                    (Some(offer), _) => offer.version.clone(),
                    (None, Some(_)) if status.error.is_none() => format!("{VERSION} (up to date)"),
                    _ => "unknown".to_owned(),
                };
                ui.label(RichText::new(latest).monospace());
                ui.end_row();
            });
        if !status.configured {
            widgets::hint(
                ui,
                "This build has no official update channel configured; download new versions manually.",
            );
        }
        let busy = status.activity != Activity::Idle;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(status.configured && !busy, egui::Button::new("Check for updates"))
                .clicked()
                && let Some(updates) = self
                    .services
                    .as_ref()
                    .and_then(|services| services.updates.as_ref())
            {
                updates.check_now();
            }
            match (status.activity, status.last_checked) {
                (Activity::Checking, _) => {
                    ui.spinner();
                    ui.label("Checking…");
                }
                (_, Some(checked)) => {
                    ui.label(
                        RichText::new(format!("Checked {}", ago(checked)))
                            .small()
                            .color(theme::MUTED),
                    );
                }
                _ => {}
            }
        });
        self.update_preferences(ui);
        self.update_offer(ui, &status);
        if let Some(error) = &status.error {
            ui.colored_label(Color32::LIGHT_RED, format!("Update error: {error}"));
        }
    }

    fn update_preferences(&mut self, ui: &mut Ui) {
        let mut changed = ui
            .checkbox(
                &mut self.settings.updates.auto_check,
                "Automatically check for updates",
            )
            .on_hover_text("At startup and twice a day; only public release information is requested")
            .changed();
        changed |= ui
            .checkbox(&mut self.settings.updates.auto_install, "Automatically install updates")
            .on_hover_text("Downloads and verifies in the background, installs when you quit ScreenGlow; never restarts on its own")
            .changed();
        ui.horizontal(|ui| {
            ui.label("Release channel");
            egui::ComboBox::from_id_salt("update-channel")
                .selected_text(self.settings.updates.channel.as_str())
                .show_ui(ui, |ui| {
                    for channel in UpdateChannel::ALL {
                        changed |= ui
                            .selectable_value(&mut self.settings.updates.channel, *channel, channel.as_str())
                            .changed();
                    }
                });
        });
        if changed {
            self.changed();
        }
    }

    fn update_offer(&mut self, ui: &mut Ui, status: &crate::updates::UpdateStatus) {
        let busy = status.activity != Activity::Idle;
        if let Activity::Downloading { done, total } = status.activity {
            let fraction = if total == 0 {
                0.0
            } else {
                done as f32 / total as f32
            };
            ui.add(egui::ProgressBar::new(fraction).show_percentage().text(format!(
                "Downloading {:.1} / {:.1} MiB",
                done as f64 / 1_048_576.0,
                total as f64 / 1_048_576.0
            )));
        } else if status.activity == Activity::Verifying {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Verifying the signed release…");
            });
        }
        if let Some(offer) = &status.offer {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "ScreenGlow {} is available ({:.1} MiB)",
                    offer.version,
                    offer.size as f64 / 1_048_576.0
                ))
                .strong(),
            );
            if offer.failed_before {
                ui.colored_label(
                    theme::WARNING,
                    "This version was rolled back before; it is only installed when you choose it.",
                );
            }
            egui::CollapsingHeader::new("Release notes")
                .id_salt("update-notes")
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&offer.notes).small()).wrap());
                    });
                });
            let manual = status.ready.as_ref().filter(|ready| !ready.writable);
            if let Some(ready) = manual {
                ui.colored_label(
                    theme::WARNING,
                    "The program folder is read-only. The verified update was downloaded; replace the program files with its contents yourself.",
                );
                if ui.button("Open the verified download").clicked()
                    && let Some(folder) = ready.archive.parent()
                    && let Err(error) = crate::storage::open_folder(folder)
                {
                    self.notify(format!("Could not open {}: {error}", folder.display()));
                }
            } else {
                let label = if status.restart_requested {
                    "Update & Restart (after the download)"
                } else {
                    "Update & Restart"
                };
                if ui
                    .add_enabled(!busy && !status.restart_requested, egui::Button::new(label))
                    .on_hover_text("Saves everything, releases the lights, installs the verified update and restarts ScreenGlow")
                    .clicked()
                {
                    let context = ui.ctx().clone();
                    self.update_and_restart(&context);
                }
            }
        }
    }
}
