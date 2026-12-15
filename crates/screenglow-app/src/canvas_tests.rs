//! The canvas and the settings window, driven through the complete application.

use std::time::Duration;

use eframe::egui::{self, pos2};
use screenglow_core::calibration::Pattern;
use screenglow_core::engine::{CalibrationRequest, Command};
use screenglow_core::model::{BaseSource, DeviceId, ImageSource, Light, Screen, Settings, Transport};
use screenglow_core::scenario::Scenario;
use screenglow_core::state::AppState;
use screenglow_devices::surplife::{SimulatedNetwork, emulated_light};
use screenglow_devices::{DriverOptions, builtin_drivers};

use crate::app::Dialog;
use crate::harness::TestApp;
use crate::room::Selection;
use crate::settings_window::{Page, SettingsWindow};
use crate::tray::{Tray, TrayAction};

/// A repaint delay that means "nothing is animated".
const STILL: Duration = Duration::from_secs(1);

fn room() -> Settings {
    let mut settings = Settings::default();
    let mut screen = Screen::new("", 3.0, 0.6, 1.4);
    screen.id = "main".into();
    settings.room.screens.push(screen);
    settings.active = "main".into();
    let mut lamp = Light::new("lamp", "Lamp", 1.5, 2.0);
    lamp.device = Some(emulated_light(1));
    settings.room.lights.push(lamp);
    settings
}

fn start(settings: Settings) -> TestApp {
    let drivers = builtin_drivers(&DriverOptions {
        simulated: SimulatedNetwork::new(),
        bluetooth: false,
    });
    TestApp::new(settings, AppState::default(), drivers)
}

#[test]
fn the_power_symbol_starts_and_stops_only_the_engine() {
    let mut test = start(room());
    assert!(!test.app.view.running);
    test.click("power");
    test.wait("lighting starts", |app| app.view.running);
    assert!(test.app.state.lighting_running, "remembered for the next start");
    test.click("power");
    test.wait("lighting stops", |app| !app.view.running);
    assert!(test.app.state.powered_off.is_empty());
}

#[test]
fn every_mode_can_be_chosen_and_keeps_its_own_values() {
    let mut test = start(room());
    for mode in Scenario::ALL {
        test.click(mode.name());
        assert_eq!(test.app.settings.scenarios.active(), Some(mode));
        // Exactly what choosing the mode means to the engine settings, nothing else.
        let mut expected = room();
        expected.select_scenario(mode);
        assert_eq!(test.app.settings.saturation, expected.saturation);
        assert_eq!(test.app.settings.smoothing, expected.smoothing);
        assert_eq!(test.app.settings.base_source, expected.base_source);
        assert_eq!(test.app.settings.room, expected.room);
    }
    test.click(Scenario::Gaming.name());
    test.app.settings.brightness = 0.4;
    test.app.changed();
    test.click(Scenario::Cinema.name());
    assert_ne!(test.app.settings.brightness, 0.4);
    test.click(Scenario::Gaming.name());
    assert_eq!(
        test.app.settings.brightness, 0.4,
        "a customized mode is remembered"
    );
}

#[test]
fn every_mode_is_within_reach_in_the_smallest_window() {
    let mut test = start(room());
    test.size = egui::vec2(760.0, 520.0);
    for mode in [Scenario::Ambient, Scenario::Cinema, Scenario::Notifications] {
        test.click(mode.name());
        assert_eq!(test.app.settings.scenarios.active(), Some(mode));
    }
    let mut right = 0.0;
    for name in Scenario::ALL.map(Scenario::name).into_iter().chain(["settings"]) {
        let rect = test
            .context
            .read_response(crate::canvas_ui::control_id(name))
            .expect("on the canvas")
            .rect;
        assert!(
            rect.left() >= right - 0.5 && rect.right() <= 760.0,
            "{name}: {rect:?}"
        );
        right = rect.right();
    }
}

#[test]
fn brightness_follows_the_pointer_on_its_line() {
    let mut test = start(room());
    test.idle(2);
    let line = test
        .context
        .read_response(crate::canvas_ui::control_id("brightness"))
        .expect("on the canvas")
        .rect;
    test.click_at(line.left_center() + egui::vec2(1.0, 0.0));
    assert_eq!(test.app.settings.brightness, 0.0);
    test.click_at(line.center());
    assert_eq!(test.app.settings.brightness, 0.5);
}

#[test]
fn the_view_is_zoomed_and_fitted_on_the_canvas() {
    let mut test = start(room());
    test.click("zoom-in");
    test.click("zoom-in");
    assert!((test.app.canvas.zoom - 1.5625).abs() < 1e-6);
    test.click("zoom-out");
    assert!((test.app.canvas.zoom - 1.25).abs() < 1e-6);
    test.app.canvas.pan = egui::vec2(1.0, -0.5);
    test.click("fit");
    assert_eq!(
        (test.app.canvas.zoom, test.app.canvas.pan),
        (1.0, egui::Vec2::ZERO)
    );
    for _ in 0..40 {
        test.click("zoom-in");
    }
    assert_eq!(test.app.canvas.zoom, 8.0);
}

#[test]
fn the_gear_opens_one_settings_window_that_closes_by_itself() {
    let mut test = start(room());
    assert!(!test.idle(2).settings_window);
    test.click("settings");
    assert!(test.idle(2).settings_window);
    assert!(test.app.presence.window_visible);
    // Asking again keeps the window and the page.
    test.app.settings_window.page = Page::Audio;
    test.click("settings");
    assert!(test.app.settings_window.is_open());
    test.idle(2);
    assert!(
        test.app.presence.audio_tab_visible,
        "the level meter is on the screen"
    );
    test.close_settings = true;
    test.idle(2);
    assert!(!test.app.settings_window.is_open());
    assert!(!test.idle(1).settings_window, "the native window is gone");
    assert!(!test.app.presence.audio_tab_visible);
    // The rest of the application does not notice.
    test.click("power");
    test.wait("lighting starts", |app| app.view.running);
}

#[test]
fn every_settings_page_can_be_shown() {
    let mut test = start(room());
    test.app.selection = Some(Selection::Screen("main".into()));
    test.app.open_settings(&test.context.clone(), None);
    for page in [
        Page::Room,
        Page::Lights,
        Page::Calibrate,
        Page::Lighting,
        Page::Source,
        Page::Audio,
        Page::Events,
        Page::Game,
        Page::Startup,
        Page::Updates,
        Page::Storage,
        Page::Advanced,
        Page::Diagnostics,
    ] {
        test.app.settings_window.page = page;
        assert!(test.idle(3).settings_window, "{page:?}");
    }
    let settings = test.app.settings.clone();
    assert_eq!(settings, room(), "looking at the settings changes nothing");
}

#[test]
fn a_dialog_stays_with_the_window_it_was_opened_in() {
    let mut test = start(room());
    let context = test.context.clone();
    test.app.open_settings(&context, None);
    test.idle(2);
    test.app.dialog = Some((Dialog::AddLight, SettingsWindow::id()));
    test.idle(3);
    assert!(test.app.dialog.is_some(), "shown in the settings window");
    test.close_settings = true;
    test.idle(2);
    assert!(test.app.dialog.is_none(), "closed together with its window");
}

#[test]
fn an_object_is_edited_in_the_settings_window() {
    let mut test = start(room());
    test.app.settings_window.page = Page::Storage;
    test.app.selection = Some(Selection::Light(test.app.settings.room.lights[0].id.clone()));
    test.click("edit");
    assert!(test.app.settings_window.is_open());
    assert_eq!(test.app.settings_window.page, Page::Room);
}

#[test]
fn an_empty_room_offers_to_add_a_light() {
    let mut settings = room();
    settings.room.lights.clear();
    let mut test = start(settings);
    test.click("add-light");
    assert!(test.app.settings_window.is_open());
    assert!(matches!(test.app.dialog, Some((Dialog::AddLight, _))));
}

#[test]
fn following_the_active_window_is_kept_after_its_move() {
    let mut settings = room();
    settings.room.screens[0].image_source = Some(ImageSource::ActiveWindow);
    let mut test = start(settings.clone());
    let context = test.context.clone();
    test.app.open_settings(&context, Some(Page::Source));
    test.idle(4);
    assert_eq!(test.app.settings, settings);
    test.quit();
    let stored = test.stored_settings();
    assert_eq!(
        stored.room.screens[0].image_source,
        Some(ImageSource::ActiveWindow)
    );
}

#[test]
fn the_panel_states_of_older_versions_stay_in_the_profile() {
    let mut settings = room();
    settings.controls_expanded = true;
    settings.inspector_visible = true;
    let mut test = start(settings);
    test.click("settings");
    test.click("settings");
    test.close_settings = true;
    test.idle(2);
    test.quit();
    let stored = test.stored_settings();
    assert!(stored.controls_expanded && stored.inspector_visible);
}

#[test]
fn decoration_rests_while_nobody_can_see_it() {
    let mut test = start(room());
    let visible = test.idle(40);
    assert!(visible.shapes > 100);
    assert!(
        visible.repaint_after < Duration::from_millis(50),
        "the canvas is alive"
    );

    test.minimized = true;
    test.idle(3);
    assert!(!test.app.presence.window_visible, "the engine stops its preview");

    test.minimized = false;
    let restored = test.idle(3);
    assert!(restored.shapes > 100);
    assert!(restored.repaint_after < Duration::from_millis(50));
    assert!(test.app.presence.window_visible);
}

#[test]
fn a_minimized_canvas_rests_but_hosts_the_settings() {
    let mut test = start(room());
    let context = test.context.clone();
    test.app.open_settings(&context, Some(Page::Audio));
    test.idle(3);
    test.minimized = true;
    let minimized = test.idle(4);
    assert!(minimized.settings_window);
    assert_eq!(minimized.shapes, 0, "the canvas is not painted");
    assert!(minimized.repaint_after > STILL, "{:?}", minimized.repaint_after);
    assert!(test.app.presence.window_visible && test.app.presence.audio_tab_visible);
}

#[test]
fn the_tray_hides_both_windows_and_brings_them_back() {
    let mut test = start(room());
    let (tray, desktop, _host) = Tray::detached();
    test.app.tray = Some(tray);
    test.click("power");
    test.wait("lighting starts", |app| app.view.running);
    let context = test.context.clone();
    test.app.open_settings(&context, Some(Page::Audio));
    assert!(test.idle(3).settings_window);

    desktop
        .send(TrayAction::ToggleWindow)
        .expect("the application listens");
    let hidden = test.idle(4);
    assert!(test.app.hidden);
    assert_eq!(hidden.shapes, 0, "nothing is painted");
    assert!(!hidden.settings_window);
    assert!(hidden.repaint_after > STILL, "{:?}", hidden.repaint_after);
    assert!(!test.app.presence.window_visible && !test.app.presence.audio_tab_visible);
    assert!(test.app.view.running, "lighting goes on");
    // The tray menu works without a window.
    desktop
        .send(TrayAction::SetLighting(false))
        .expect("the application listens");
    test.wait("lighting stops", |app| !app.view.running);
    assert!(!test.app.tray.as_ref().expect("tray").state().running);

    desktop
        .send(TrayAction::ToggleWindow)
        .expect("the application listens");
    let shown = test.idle(3);
    assert!(!test.app.hidden);
    assert!(shown.shapes > 100 && shown.repaint_after < Duration::from_millis(50));
    assert!(shown.settings_window, "the settings return where they were");
    assert_eq!(test.app.settings_window.page, Page::Audio);
}

#[test]
fn minimizing_hides_in_the_tray_only_if_the_user_wants_it() {
    let mut settings = room();
    settings.minimize_to_tray = false;
    let mut test = start(settings);
    let (tray, _desktop, host) = Tray::detached();
    test.app.tray = Some(tray);
    test.minimized = true;
    test.idle(2);
    assert!(!test.app.hidden);
    test.app.settings.minimize_to_tray = true;
    test.idle(2);
    assert!(test.app.hidden);
    // Without a tray host the window must not stay out of reach.
    test.minimized = false;
    host.store(false, std::sync::atomic::Ordering::Relaxed);
    test.idle(2);
    assert!(!test.app.hidden);
}

#[test]
fn a_light_that_cannot_show_the_lighting_is_marked_except_during_a_calibration() {
    let mut settings = room();
    // Lit without a display to capture.
    settings.base_source = BaseSource::Static;
    let mut lamp = Light::new("ble", "Bluetooth lamp", 4.0, 2.0);
    lamp.device = Some(DeviceId::new(Transport::Ble, "02:00:00:00:00:0A"));
    let id = lamp.id.clone();
    settings.room.lights.push(lamp);
    let mut test = start(settings);
    assert!(test.app.light_notes().is_empty(), "nothing is expected of it yet");
    test.click("power");
    // Bluetooth is not available in this test.
    test.wait("a note", |app| app.light_notes().contains_key(&id));
    test.wait("the emulated light", |app| app.light_notes().len() == 1);
    test.app.send(Command::Calibrate(Some(CalibrationRequest {
        pattern: Pattern::VerticalBands,
        send_to_lights: false,
    })));
    test.wait("calibration", |app| app.view.calibration.is_some());
    assert!(test.app.light_notes().is_empty());
    test.click("calibration-finish");
    test.wait("the end of it", |app| app.view.calibration.is_none());
}

#[test]
fn controls_do_not_move_the_room_below_them() {
    let mut test = start(room());
    let before = test.app.settings.room.clone();
    test.click("power");
    test.click("zoom-in");
    test.click("fit");
    test.click_at(pos2(78.0, 600.0));
    assert_eq!(test.app.settings.room, before);
    assert_eq!(test.app.selection, None);
}
