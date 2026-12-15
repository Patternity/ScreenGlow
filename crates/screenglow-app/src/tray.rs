//! The system tray icon: show or hide the window, start or stop lighting, quit.
//!
//! Linux uses a StatusNotifierItem over D-Bus (`ksni`, pure Rust; shown by KDE, by GNOME with
//! the AppIndicator extension that Ubuntu enables, and by most other desktops). Windows uses the
//! notification area and macOS a status item in the menu bar (both with `tray-icon`). The window is only ever hidden while a tray host is
//! actually present, so the application can never become unreachable.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel, sync_channel};

/// A request from the tray icon or its menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayAction {
    /// Show the window if hidden, hide it otherwise (left click, or the first menu item).
    ToggleWindow,
    /// Set lighting to the value shown by the menu item.
    SetLighting(bool),
    /// Request explicit hardware power without changing the engine state.
    SetPower(bool),
    /// Quit the application.
    Quit,
}

/// Wakes the user interface after a tray action.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the tray shows; the application pushes changes with [`Tray::set_state`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TrayState {
    /// The window is shown (not hidden to the tray).
    pub(crate) window_shown: bool,
    /// Lighting is running.
    pub(crate) running: bool,
    /// Whether there are physical devices in the room.
    pub(crate) has_physical_lights: bool,
    /// Latest explicit command progress, including unconfirmed devices.
    pub(crate) power_status: String,
}

impl TrayState {
    fn window_label(&self) -> &'static str {
        if self.window_shown {
            "Hide Window"
        } else {
            "Show Window"
        }
    }

    fn lighting_label(&self) -> &'static str {
        if self.running {
            "Stop Lighting"
        } else {
            "Start Lighting"
        }
    }

    fn tooltip(&self) -> &'static str {
        if self.running {
            "ScreenGlow · lighting on"
        } else {
            "ScreenGlow · lighting off"
        }
    }
}

/// The tray icon and the channel its actions arrive on.
pub(crate) struct Tray {
    /// The icon; none in tests, which play the part of the desktop.
    platform: Option<platform::PlatformTray>,
    actions: Receiver<TrayAction>,
    available: Arc<AtomicBool>,
    state: TrayState,
}

impl std::fmt::Debug for Tray {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Tray")
            .field("available", &self.available())
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl Tray {
    /// Creates the tray icon; `None` when the desktop has no tray host. Must run on the
    /// thread that owns the window's event loop (required on Windows and macOS).
    /// Starts the icon. With `wait_for_host` (a login launch, which can run before the
    /// desktop's tray host), a missing host is not an error: the icon appears when the host
    /// does, and [`available`](Self::available) stays false until then.
    pub(crate) fn start(wake: Wake, state: TrayState, wait_for_host: bool) -> Option<Self> {
        let (sender, actions) = channel();
        // The menu service invokes callbacks under its state lock. Waking egui can
        // take a context lock, so the callback only signals this relay.
        let (poke, wake_requests) = sync_channel(1);
        std::thread::Builder::new()
            .name("screenglow-tray-wake".into())
            .spawn(move || {
                while wake_requests.recv().is_ok() {
                    wake();
                }
            })
            .ok()?;
        let wake = Arc::new(move || {
            let _ = poke.try_send(());
        });
        let available = Arc::new(AtomicBool::new(true));
        match platform::PlatformTray::start(sender, wake, Arc::clone(&available), &state, wait_for_host) {
            Ok(platform) => Some(Self {
                platform: Some(platform),
                actions,
                available,
                state,
            }),
            Err(error) => {
                tracing::info!(%error, "no system tray available; minimizing works normally");
                None
            }
        }
    }

    /// A tray without a desktop: the test sends the actions and decides whether a host exists.
    #[cfg(test)]
    pub(crate) fn detached() -> (Self, std::sync::mpsc::Sender<TrayAction>, Arc<AtomicBool>) {
        let (sender, actions) = channel();
        let available = Arc::new(AtomicBool::new(true));
        let tray = Self {
            platform: None,
            actions,
            available: Arc::clone(&available),
            state: TrayState::default(),
        };
        (tray, sender, available)
    }

    /// The state last pushed to the icon.
    #[cfg(test)]
    pub(crate) fn state(&self) -> &TrayState {
        &self.state
    }

    /// Whether a tray host currently shows the icon.
    pub(crate) fn available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    /// The next pending action, if any.
    pub(crate) fn next_action(&self) -> Option<TrayAction> {
        self.actions.try_recv().ok()
    }

    /// Updates the menu labels and tooltip when the state changed.
    pub(crate) fn set_state(&mut self, state: TrayState) {
        if state != self.state {
            if let Some(platform) = &mut self.platform {
                platform.set_state(&state);
            }
            self.state = state;
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Sender, SyncSender, sync_channel};
    use std::sync::{Arc, Mutex};

    use ksni::blocking::{Handle, TrayMethods as _};
    use ksni::menu::{MenuItem, StandardItem};

    use super::{TrayAction, TrayState, Wake};
    use crate::icon;

    /// The supplied tray renditions as ARGB32 in network byte order, as ksni expects.
    pub(super) fn pixmaps() -> Vec<ksni::Icon> {
        icon::TRAY
            .into_iter()
            .filter_map(|image| match icon::decode(image) {
                Ok(data) => Some(ksni::Icon {
                    width: data.width.cast_signed(),
                    height: data.height.cast_signed(),
                    data: data
                        .rgba
                        .chunks_exact(4)
                        .flat_map(|pixel| [pixel[3], pixel[0], pixel[1], pixel[2]])
                        .collect(),
                }),
                Err(error) => {
                    tracing::warn!(%error, "a tray icon size could not be decoded");
                    None
                }
            })
            .collect()
    }

    struct GlowTray {
        sender: Sender<TrayAction>,
        wake: Wake,
        available: Arc<AtomicBool>,
        state: TrayState,
        icon: Vec<ksni::Icon>,
    }

    impl GlowTray {
        fn send(&self, action: TrayAction) {
            if self.sender.send(action).is_ok() {
                (self.wake)();
            }
        }
    }

    impl ksni::Tray for GlowTray {
        fn id(&self) -> String {
            "screenglow".into()
        }

        fn title(&self) -> String {
            "ScreenGlow".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            self.icon.clone()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.state.tooltip().into(),
                ..ksni::ToolTip::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.send(TrayAction::ToggleWindow);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem {
                    label: self.state.window_label().into(),
                    activate: Box::new(|tray: &mut Self| tray.send(TrayAction::ToggleWindow)),
                    ..StandardItem::default()
                }
                .into(),
                StandardItem {
                    label: self.state.lighting_label().into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.send(TrayAction::SetLighting(!tray.state.running));
                    }),
                    ..StandardItem::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Turn All Lights On".into(),
                    enabled: self.state.has_physical_lights,
                    activate: Box::new(|tray: &mut Self| tray.send(TrayAction::SetPower(true))),
                    ..StandardItem::default()
                }
                .into(),
                StandardItem {
                    label: "Turn All Lights Off".into(),
                    enabled: self.state.has_physical_lights,
                    activate: Box::new(|tray: &mut Self| tray.send(TrayAction::SetPower(false))),
                    ..StandardItem::default()
                }
                .into(),
                StandardItem {
                    label: self.state.power_status.clone(),
                    enabled: false,
                    visible: !self.state.power_status.is_empty(),
                    ..StandardItem::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit ScreenGlow".into(),
                    activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Quit)),
                    ..StandardItem::default()
                }
                .into(),
            ]
        }

        fn watcher_online(&self) {
            self.available.store(true, Ordering::Relaxed);
            (self.wake)();
        }

        fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
            // The window must come back while no tray can show the icon; keep the service so
            // the icon reappears when the host returns.
            self.available.store(false, Ordering::Relaxed);
            (self.wake)();
            true
        }
    }

    pub(super) struct PlatformTray {
        handle: Handle<GlowTray>,
        pending: Arc<Mutex<TrayState>>,
        update: SyncSender<()>,
    }

    impl PlatformTray {
        pub(super) fn start(
            sender: Sender<TrayAction>,
            wake: Wake,
            available: Arc<AtomicBool>,
            state: &TrayState,
            wait_for_host: bool,
        ) -> Result<Self, ksni::Error> {
            let pending = Arc::new(Mutex::new(state.clone()));
            let tray = GlowTray {
                sender,
                wake,
                available,
                state: state.clone(),
                icon: pixmaps(),
            };
            // Without `wait_for_host`, fails when no StatusNotifierWatcher exists, so the window
            // is never hidden then. With it, ksni reports the missing host through
            // `watcher_offline` before returning and `watcher_online` once it appears.
            let handle = tray.assume_sni_available(wait_for_host).spawn()?;
            // The blocking ksni update waits for the D-Bus service to acknowledge
            // the new menu. Keep this round trip off the window event loop.
            let (update, receiver) = sync_channel(1);
            let worker_handle = handle.clone();
            let latest = Arc::clone(&pending);
            std::thread::spawn(move || {
                while receiver.recv().is_ok() {
                    let state = latest.lock().expect("tray state lock poisoned").clone();
                    let _ = worker_handle.update(|tray| tray.state = state);
                }
            });
            Ok(Self {
                handle,
                pending,
                update,
            })
        }

        pub(super) fn set_state(&mut self, state: &TrayState) {
            *self.pending.lock().expect("tray state lock poisoned") = state.clone();
            let _ = self.update.try_send(());
        }
    }

    impl Drop for PlatformTray {
        fn drop(&mut self) {
            let _ = self.handle.shutdown();
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{TrayAction, TrayState, Wake};
    use crate::icon;

    #[cfg(target_os = "macos")]
    fn tray_icon() -> Result<Icon, Box<dyn std::error::Error>> {
        let data = icon::decode(icon::STATUS_ITEM)?;
        Ok(Icon::from_rgba(data.rgba, data.width, data.height)?)
    }

    /// The executable's icon resource at the notification area size of the current DPI; the
    /// embedded PNG where the executable has none (the console executable).
    #[cfg(windows)]
    fn tray_icon() -> Result<Icon, Box<dyn std::error::Error>> {
        Icon::from_resource(icon::RESOURCE_ID, None).or_else(|error| {
            tracing::info!(%error, "no icon resource in this executable; using the embedded tray icon");
            let data = icon::decode(icon::TRAY_FALLBACK)?;
            Ok(Icon::from_rgba(data.rgba, data.width, data.height)?)
        })
    }

    pub(super) struct PlatformTray {
        icon: TrayIcon,
        window_item: MenuItem,
        lighting_item: MenuItem,
        power_on_item: MenuItem,
        power_off_item: MenuItem,
        power_status_item: MenuItem,
        running: Arc<AtomicBool>,
    }

    impl PlatformTray {
        pub(super) fn start(
            sender: Sender<TrayAction>,
            wake: Wake,
            _available: Arc<AtomicBool>,
            state: &TrayState,
            _wait_for_host: bool,
        ) -> Result<Self, Box<dyn std::error::Error>> {
            let window_item = MenuItem::with_id("window", state.window_label(), true, None);
            let lighting_item = MenuItem::with_id("lighting", state.lighting_label(), true, None);
            let power_on_item =
                MenuItem::with_id("power-on", "Turn All Lights On", state.has_physical_lights, None);
            let power_off_item = MenuItem::with_id(
                "power-off",
                "Turn All Lights Off",
                state.has_physical_lights,
                None,
            );
            let power_status_item = MenuItem::new("No pending power request", false, None);
            let running = Arc::new(AtomicBool::new(state.running));
            let menu_running = Arc::clone(&running);
            let quit_item = MenuItem::with_id("quit", "Quit ScreenGlow", true, None);
            let menu = Menu::new();
            menu.append_items(&[
                &window_item,
                &lighting_item,
                &PredefinedMenuItem::separator(),
                &power_on_item,
                &power_off_item,
                &power_status_item,
                &PredefinedMenuItem::separator(),
                &quit_item,
            ])?;
            let icon = TrayIconBuilder::new()
                .with_id("screenglow")
                .with_tooltip(state.tooltip())
                .with_icon(tray_icon()?)
                .with_menu(Box::new(menu))
                // A click on a status item opens its menu on macOS and the window on Windows.
                .with_menu_on_left_click(cfg!(target_os = "macos"))
                .build()?;
            let menu_sender = sender.clone();
            let menu_wake = Arc::clone(&wake);
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let action = match event.id.0.as_str() {
                    "window" => TrayAction::ToggleWindow,
                    "lighting" => TrayAction::SetLighting(!menu_running.load(Ordering::Relaxed)),
                    "power-on" => TrayAction::SetPower(true),
                    "power-off" => TrayAction::SetPower(false),
                    "quit" => TrayAction::Quit,
                    _ => return,
                };
                if menu_sender.send(action).is_ok() {
                    menu_wake();
                }
            })));
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                    && cfg!(windows)
                    && sender.send(TrayAction::ToggleWindow).is_ok()
                {
                    wake();
                }
            }));
            Ok(Self {
                icon,
                window_item,
                lighting_item,
                power_on_item,
                power_off_item,
                power_status_item,
                running,
            })
        }

        pub(super) fn set_state(&mut self, state: &TrayState) {
            self.window_item.set_text(state.window_label());
            self.lighting_item.set_text(state.lighting_label());
            self.running.store(state.running, Ordering::Relaxed);
            self.power_on_item.set_enabled(state.has_physical_lights);
            self.power_off_item.set_enabled(state.has_physical_lights);
            self.power_status_item.set_text(if state.power_status.is_empty() {
                "No pending power request"
            } else {
                &state.power_status
            });
            let _ = self.icon.set_tooltip(Some(state.tooltip()));
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::Sender;

    use super::{TrayAction, TrayState, Wake};

    pub(super) struct PlatformTray;

    impl PlatformTray {
        pub(super) fn start(
            _sender: Sender<TrayAction>,
            _wake: Wake,
            _available: Arc<AtomicBool>,
            _state: &TrayState,
            _wait_for_host: bool,
        ) -> Result<Self, &'static str> {
            Err("no tray implementation on this platform")
        }

        pub(super) fn set_state(&mut self, _state: &TrayState) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn tray_pixmaps_are_argb_in_network_order() {
        let pixmaps = platform::pixmaps();
        let sizes: Vec<i32> = pixmaps.iter().map(|pixmap| pixmap.width).collect();
        assert_eq!(sizes, [16, 22, 24, 32, 48, 64]);
        let rgba = crate::icon::decode(crate::icon::TRAY[3]).expect("decodes").rgba;
        let argb = &pixmaps[3].data;
        assert_eq!(argb.len(), rgba.len());
        let center = (16 * 32 + 16) * 4;
        assert_eq!(
            argb[center..center + 4],
            [rgba[center + 3], rgba[center], rgba[center + 1], rgba[center + 2]]
        );
        assert_eq!(argb[0], 0, "the corner stays transparent");
    }

    #[test]
    fn labels_follow_the_state() {
        let state = TrayState {
            window_shown: false,
            running: true,
            ..TrayState::default()
        };
        assert_eq!(state.window_label(), "Show Window");
        assert_eq!(state.lighting_label(), "Stop Lighting");
    }
}
