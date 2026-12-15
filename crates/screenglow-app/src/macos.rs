//! What the window toolkit leaves to the application on macOS: the Dock icon while the window is
//! hidden, opening the running application again, and full speed while nothing is visible.
#![expect(unsafe_code, reason = "registers an observer with the notification center")]

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use eframe::egui;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationDidBecomeActiveNotification};
use objc2_foundation::{NSActivityOptions, NSNotification, NSNotificationCenter, NSProcessInfo, ns_string};

/// Hiding the window and starting hidden also activate the application; that is not a request.
const SETTLING: Duration = Duration::from_secs(1);

/// Whether ScreenGlow has an icon in the Dock, and whether it was activated while hidden.
#[derive(Debug)]
pub(crate) struct Dock {
    activated: Arc<AtomicBool>,
    hidden_since: Option<Instant>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Dock {
    pub(crate) fn new(context: &egui::Context) -> Self {
        let activated = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&activated);
        let context = context.clone();
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            flag.store(true, Ordering::Relaxed);
            context.request_repaint();
        });
        // SAFETY: the block has the documented signature, is copied by the center and may run on any
        // thread. The name is a constant of AppKit.
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidBecomeActiveNotification),
                None,
                None,
                &block,
            )
        };
        Self {
            activated,
            hidden_since: None,
            observer,
        }
    }

    /// The window is hidden: ScreenGlow lives in the menu bar only.
    pub(crate) fn hide(&mut self) {
        self.hidden_since = Some(Instant::now());
        set_policy(NSApplicationActivationPolicy::Accessory);
    }

    /// The window is shown again.
    pub(crate) fn show(&mut self) {
        self.hidden_since = None;
        set_policy(NSApplicationActivationPolicy::Regular);
    }

    /// Whether the user opened the application again while it was hidden.
    pub(crate) fn activated(&self) -> bool {
        self.activated.swap(false, Ordering::Relaxed)
            && self.hidden_since.is_some_and(|since| since.elapsed() >= SETTLING)
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        // SAFETY: the observer was returned by this center and is removed once.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(self.observer.as_ref()) };
    }
}

/// Keeps macOS from slowing down the timers ("App Nap") while the window is hidden: the lights still
/// follow the screen then. The computer may go to sleep as usual.
#[derive(Debug)]
pub(crate) struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

impl Activity {
    pub(crate) fn begin() -> Self {
        Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
            ns_string!("Lights follow the screen"),
        ))
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: this is the object that began the activity, and it is ended once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

fn set_policy(policy: NSApplicationActivationPolicy) {
    // Tests run the application without AppKit and outside the main thread.
    if let Some(main) = MainThreadMarker::new() {
        NSApplication::sharedApplication(main).setActivationPolicy(policy);
    }
}
