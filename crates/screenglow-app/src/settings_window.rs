//! The settings window: every technical option, in a window of its own.
//!
//! It is a native window next to the canvas. It exists only while it is open and while the main
//! window is not hidden in the tray; after that it comes back on the page the user left.

use eframe::egui::{self, RichText, Ui, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId};

use crate::app::ScreenGlowApp;
use crate::icon;
use crate::theme;

/// A page of the settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Page {
    #[default]
    Room,
    Lights,
    Calibrate,
    Lighting,
    Source,
    Audio,
    Events,
    Game,
    Startup,
    Updates,
    Storage,
    Advanced,
    Diagnostics,
}

/// The pages by topic, in the order of the sidebar.
const GROUPS: [(&str, &[Page]); 3] = [
    ("Room", &[Page::Room, Page::Lights, Page::Calibrate]),
    (
        "Light",
        &[
            Page::Lighting,
            Page::Source,
            Page::Audio,
            Page::Events,
            Page::Game,
        ],
    ),
    (
        "Application",
        &[
            Page::Startup,
            Page::Updates,
            Page::Storage,
            Page::Advanced,
            Page::Diagnostics,
        ],
    ),
];

impl Page {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Room => "Room & Objects",
            Page::Lights => "Lights & Power",
            Page::Calibrate => "Calibration",
            Page::Lighting => "Lighting",
            Page::Source => "Capture Source",
            Page::Audio => "Audio",
            Page::Events => "Glow Events",
            Page::Game => "Game Integration",
            Page::Startup => "Startup & Behavior",
            Page::Updates => "Software Updates",
            Page::Storage => "Storage",
            Page::Advanced => "Advanced",
            Page::Diagnostics => "Diagnostics",
        }
    }
}

/// Whether the window is open, and what it shows.
#[derive(Debug, Default)]
pub(crate) struct SettingsWindow {
    open: bool,
    pub(crate) page: Page,
    /// Where and how large to open. Fixed while the window is open, or it would fight the user.
    opening: Opening,
    last_size: Option<egui::Vec2>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Opening {
    size: egui::Vec2,
    /// Left to the window manager if the place of the main window is unknown.
    position: Option<egui::Pos2>,
}

impl Default for Opening {
    fn default() -> Self {
        Self {
            size: egui::vec2(900.0, 700.0),
            position: None,
        }
    }
}

impl SettingsWindow {
    pub(crate) fn id() -> ViewportId {
        ViewportId::from_hash_of("settings")
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the window in the middle of the `main` window, on `page` if one is given. Returns
    /// whether it was already open.
    pub(crate) fn open(&mut self, page: Option<Page>, main: Option<egui::Rect>) -> bool {
        if let Some(page) = page {
            self.page = page;
        }
        if !self.open {
            // The next window gets the size the user gave the last one.
            let size = self.last_size.unwrap_or(self.opening.size);
            let position = main.map(|main| (main.center() - size / 2.0).round());
            self.opening = Opening { size, position };
        }
        std::mem::replace(&mut self.open, true)
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    fn builder(&self) -> ViewportBuilder {
        let builder = ViewportBuilder::default()
            .with_title("ScreenGlow Settings")
            .with_app_id(icon::APP_ID)
            .with_inner_size(self.opening.size)
            .with_min_inner_size([620.0, 420.0]);
        match self.opening.position {
            Some(position) => builder.with_position(position),
            None => builder,
        }
    }
}

impl ScreenGlowApp {
    /// Opens the settings window or brings it to the front.
    pub(crate) fn open_settings(&mut self, context: &egui::Context, page: Option<Page>) {
        let main = context.input(|input| {
            let window = input.raw.viewports.get(&ViewportId::ROOT);
            window.and_then(|window| window.outer_rect)
        });
        if self.settings_window.open(page, main) {
            let id = SettingsWindow::id();
            context.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            context.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        context.request_repaint_of(ViewportId::ROOT);
    }

    pub(crate) fn close_settings(&mut self) {
        self.settings_window.close();
        if self
            .dialog
            .as_ref()
            .is_some_and(|(_, host)| *host == SettingsWindow::id())
        {
            self.dialog = None;
        }
    }

    /// Whether the settings window is on the screen.
    pub(crate) fn settings_visible(&self, context: &egui::Context) -> bool {
        self.settings_window.is_open()
            && !self.hidden
            && context.input(|input| {
                let window = input.raw.viewports.get(&SettingsWindow::id());
                window.and_then(egui::ViewportInfo::visible) != Some(false)
            })
    }

    /// Shows the window while it is open. Must run in every pass of the main window's interface.
    pub(crate) fn show_settings(&mut self, context: &egui::Context) {
        if !self.settings_window.is_open() || self.hidden {
            return;
        }
        let builder = self.settings_window.builder();
        context.show_viewport_immediate(SettingsWindow::id(), builder, |ui, class| {
            self.settings_contents(ui, class);
        });
    }

    fn settings_contents(&mut self, ui: &mut Ui, class: ViewportClass) {
        let context = ui.ctx().clone();
        if class == ViewportClass::Immediate {
            let (closing, size) = context.input(|input| {
                let window = input.viewport();
                (
                    window.close_requested(),
                    window.inner_rect.map(|rect| rect.size()),
                )
            });
            self.settings_window.last_size = size.or(self.settings_window.last_size);
            if closing {
                self.close_settings();
                context.request_repaint_of(ViewportId::ROOT);
                return;
            }
        }
        egui::Panel::left("settings-pages")
            .resizable(false)
            .exact_size(184.0)
            .frame(egui::Frame::new().fill(theme::SIDEBAR).inner_margin(12))
            .show(ui, |ui| self.page_list(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin::symmetric(20, 14)),
            )
            .show(ui, |ui| {
                let page = self.settings_window.page;
                ui.label(
                    RichText::new(page.title())
                        .family(crate::neon::display_family())
                        .size(23.0)
                        .color(theme::OUTLINE),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt(("settings-page", page.title()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // A readable column, also in a wide window.
                        ui.set_max_width(660.0);
                        self.page_contents(ui, page);
                        ui.add_space(12.0);
                    });
            });
        self.dialogs(&context);
    }

    fn page_list(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (group, pages) in GROUPS {
                ui.add_space(10.0);
                ui.label(RichText::new(group.to_uppercase()).size(10.5).color(theme::MUTED));
                ui.add_space(2.0);
                for &page in pages {
                    let selected = self.settings_window.page == page;
                    let text = RichText::new(page.title()).size(14.0).color(if selected {
                        theme::ACCENT
                    } else {
                        theme::TEXT
                    });
                    let button = egui::Button::new(text)
                        .selected(selected)
                        .frame_when_inactive(selected)
                        .min_size(egui::vec2(ui.available_width(), 26.0))
                        .right_text("");
                    if ui.add(button).clicked() {
                        self.settings_window.page = page;
                    }
                }
            }
        });
    }

    fn page_contents(&mut self, ui: &mut Ui, page: Page) {
        match page {
            Page::Room => self.room_page(ui),
            Page::Lights => self.devices_section(ui),
            Page::Calibrate => self.calibrate_page(ui),
            Page::Lighting => self.lighting_section(ui),
            Page::Source => self.source_section(ui),
            Page::Audio => self.audio_section(ui),
            Page::Events => self.events_page(ui),
            Page::Game => {
                self.game_integration(ui);
                self.game_field_preview(ui);
            }
            Page::Startup => {
                self.startup_section(ui);
                self.window_section(ui);
            }
            Page::Updates => self.updates_section(ui),
            Page::Storage => self.storage_section(ui),
            Page::Advanced => self.advanced_section(ui),
            Page::Diagnostics => self.diagnostics_section(ui),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_listed_once() {
        let listed: Vec<Page> = GROUPS
            .iter()
            .flat_map(|(_, pages)| pages.iter().copied())
            .collect();
        let mut titles: Vec<&str> = listed.iter().map(|page| page.title()).collect();
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), listed.len());
        // `Diagnostics` is the last variant, so this is the number of pages.
        assert_eq!(listed.len(), Page::Diagnostics as usize + 1);
    }

    #[test]
    fn the_window_reopens_on_the_same_page_and_with_the_size_it_had() {
        let mut window = SettingsWindow::default();
        let main = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(1300.0, 800.0));
        assert!(!window.open(Some(Page::Audio), Some(main)));
        assert_eq!(
            window.opening.position,
            Some(egui::pos2(300.0, 100.0)),
            "centered"
        );
        window.last_size = Some(egui::vec2(700.0, 500.0));
        let opening = window.opening;
        assert!(window.open(None, None), "already open");
        assert_eq!(
            window.opening, opening,
            "an open window stays as the user left it"
        );
        window.close();
        assert!(!window.is_open());
        assert!(!window.open(None, None));
        assert_eq!(window.page, Page::Audio);
        assert_eq!(window.opening.size, egui::vec2(700.0, 500.0));
    }
}
