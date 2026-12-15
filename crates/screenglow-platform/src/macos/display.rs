//! Displays and windows through ScreenCaptureKit, reduced to the capture size.
#![expect(
    unsafe_code,
    reason = "Core Graphics and ScreenCaptureKit calls are isolated in this adapter"
)]

use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGDisplayModelNumber,
    CGDisplaySerialNumber, CGDisplayVendorNumber, CGError, CGEvent, CGGetActiveDisplayList,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGColorSpaceSRGB, kCGWindowBounds, kCGWindowLayer,
    kCGWindowName, kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use objc2_screen_capture_kit::SCStreamConfiguration;
use screenglow_core::engine::backend::{
    BackendError, CAPTURE_BYTES, CAPTURE_HEIGHT, CAPTURE_WIDTH, DisplayBackend, Output, WindowIdentity,
    WindowTarget,
};

use super::stream::{self, Source, Stream};
use crate::reduce::{Bgra, reduce_bgra};

/// The system scales the picture to this many pixels per capture pixel and side; the rest is averaged
/// here, because its scaler may skip pixels of a large display.
const OVERSAMPLING: usize = 4;
/// Most frames per second the engine can ask for.
const MAX_RATE: i32 = 60;
/// Pause after a stream could not be opened or ended.
const RETRY: Duration = Duration::from_millis(1500);
/// How long the first request waits for a stream, which usually starts at once.
const PATIENCE: Duration = Duration::from_millis(150);
/// Between two looks at the arrangement of the displays.
const TOPOLOGY_POLL: Duration = Duration::from_secs(2);
/// Smaller windows are palettes and indicators, not something to watch.
const MIN_WINDOW: f64 = 100.0;

type Frame = Box<[u8]>;

/// What the callbacks of one stream left for the engine.
#[derive(Debug, Default)]
struct Delivery {
    frame: Option<Frame>,
    /// Why the system ended the stream.
    ended: Option<String>,
}

fn lock(delivery: &Mutex<Delivery>) -> MutexGuard<'_, Delivery> {
    delivery.lock().expect("capture delivery lock poisoned")
}

/// A stream on its way or running.
#[derive(Debug)]
struct Session {
    delivery: Arc<Mutex<Delivery>>,
    opening: Option<Receiver<Result<Stream, String>>>,
    stream: Option<Stream>,
}

impl Session {
    fn start(source: Source) -> Result<Self, String> {
        let delivery = Arc::new(Mutex::new(Delivery::default()));
        let frames = Arc::clone(&delivery);
        let endings = Arc::clone(&delivery);
        let (sender, opening) = sync_channel(1);
        std::thread::Builder::new()
            .name("screenglow-capture".to_owned())
            .spawn(move || {
                let result = stream::open(
                    source,
                    &configuration(),
                    Box::new(move |sample| {
                        if let Some(frame) = read(sample) {
                            lock(&frames).frame = Some(frame);
                        }
                    }),
                    Box::new(move |reason| lock(&endings).ended = Some(reason)),
                );
                let _gone = sender.send(result);
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            delivery,
            opening: Some(opening),
            stream: None,
        })
    }

    /// Copies the newest frame; `false` until the first one arrived.
    fn read(&mut self, rgb: &mut [u8]) -> Result<bool, String> {
        if let Some(opening) = &self.opening {
            match opening.try_recv() {
                Ok(result) => {
                    self.opening = None;
                    self.stream = Some(result?);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return Err("the capture could not be opened".to_owned()),
            }
        }
        let delivery = lock(&self.delivery);
        if let Some(reason) = &delivery.ended {
            return Err(reason.clone());
        }
        // The system sends a frame only when the picture changes; the last one stays valid.
        if let Some(frame) = &delivery.frame {
            rgb.copy_from_slice(frame);
        }
        Ok(delivery.frame.is_some())
    }
}

fn configuration() -> objc2::rc::Retained<SCStreamConfiguration> {
    // SAFETY: plain property setters with values in their documented ranges.
    unsafe {
        let configuration = SCStreamConfiguration::new();
        configuration.setWidth(CAPTURE_WIDTH * OVERSAMPLING);
        configuration.setHeight(CAPTURE_HEIGHT * OVERSAMPLING);
        configuration.setScalesToFit(true);
        // Like the other systems: the whole picture fills the frame, whatever its shape.
        configuration.setPreservesAspectRatio(false);
        configuration.setPixelFormat(kCVPixelFormatType_32BGRA);
        configuration.setColorSpaceName(kCGColorSpaceSRGB);
        configuration.setMinimumFrameInterval(CMTime::new(1, MAX_RATE));
        configuration.setShowsCursor(false);
        configuration.setQueueDepth(3);
        configuration
    }
}

/// Reduces the picture of a sample; `None` for samples that only report that nothing changed.
fn read(sample: &CMSampleBuffer) -> Option<Frame> {
    // SAFETY: the buffer is locked for reading while its memory is used, and the slice covers exactly
    // the rows that the buffer reports.
    unsafe {
        let pixels = sample.image_buffer()?;
        if CVPixelBufferLockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly) != kCVReturnSuccess {
            return None;
        }
        let (width, height) = (CVPixelBufferGetWidth(&pixels), CVPixelBufferGetHeight(&pixels));
        let pitch = CVPixelBufferGetBytesPerRow(&pixels);
        let base = CVPixelBufferGetBaseAddress(&pixels).cast::<u8>();
        let mut frame: Frame = vec![0; CAPTURE_BYTES].into_boxed_slice();
        let complete = !base.is_null()
            && reduce_bgra(
                Bgra {
                    bytes: std::slice::from_raw_parts(base, pitch * height),
                    width,
                    height,
                    pitch,
                },
                &mut frame,
            );
        CVPixelBufferUnlockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly);
        complete.then_some(frame)
    }
}

/// The names of the displays, which AppKit only tells the main thread.
#[derive(Debug, Default)]
struct Names {
    by_display: Mutex<HashMap<CGDirectDisplayID, String>>,
    changed: AtomicBool,
}

impl Names {
    fn read(&self, main: MainThreadMarker) {
        let names: HashMap<_, _> = NSScreen::screens(main)
            .iter()
            .filter_map(|screen| {
                let number = screen
                    .deviceDescription()
                    .objectForKey(&NSString::from_str("NSScreenNumber"))?
                    .downcast::<NSNumber>()
                    .ok()?;
                Some((number.unsignedIntValue(), screen.localizedName().to_string()))
            })
            .collect();
        let mut known = self.by_display.lock().expect("display name lock poisoned");
        if *known != names {
            *known = names;
            self.changed.store(true, Ordering::Release);
        }
    }

    /// Reads the names again: now on the main thread, otherwise as soon as it is free.
    fn refresh(self: &Arc<Self>) {
        if let Some(main) = MainThreadMarker::new() {
            self.read(main);
            return;
        }
        let names = Arc::clone(self);
        DispatchQueue::main().exec_async(move || {
            if let Some(main) = MainThreadMarker::new() {
                names.read(main);
            }
        });
    }
}

fn active_displays() -> Result<Vec<CGDirectDisplayID>, BackendError> {
    const MOST: u32 = 32;
    let mut displays = vec![0; MOST as usize];
    let mut count = 0;
    // SAFETY: the array has room for the stated number of displays.
    let result = unsafe { CGGetActiveDisplayList(MOST, displays.as_mut_ptr(), &raw mut count) };
    if result != CGError::Success {
        return Err(BackendError(format!(
            "The displays could not be listed ({})",
            result.0
        )));
    }
    displays.truncate(count as usize);
    Ok(displays)
}

/// Describes a display. Its name stays the same over restarts and on other ports.
fn describe(display: CGDirectDisplayID, label: Option<String>) -> Output {
    let bounds = CGDisplayBounds(display);
    let mode = CGDisplayCopyDisplayMode(display);
    let mode = mode.as_deref();
    let refresh = CGDisplayMode::refresh_rate(mode);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "desktop coordinates are far below the limits of i32"
    )]
    let whole = |value: f64| value.round() as i32;
    let length = |value: f64| u32::try_from(whole(value)).unwrap_or_default();
    Output {
        name: format!(
            "mac:{:x}-{:x}-{:x}",
            CGDisplayVendorNumber(display),
            CGDisplayModelNumber(display),
            CGDisplaySerialNumber(display)
        ),
        label,
        x: whole(bounds.origin.x),
        y: whole(bounds.origin.y),
        width: length(bounds.size.width),
        height: length(bounds.size.height),
        mode: format!(
            "{}×{}",
            CGDisplayMode::pixel_width(mode),
            CGDisplayMode::pixel_height(mode)
        ),
        // Built-in displays with a variable rate report zero.
        hz: if refresh > 0.0 {
            format!("{refresh:.2}")
        } else {
            String::new()
        },
    }
}

/// One entry of the window list.
struct Window {
    identity: WindowIdentity,
    title: String,
    layer: i64,
    width: f64,
    height: f64,
}

/// The windows on the screen, from front to back.
fn window_list() -> Vec<Window> {
    // Called again and again on the engine thread, which has no pool of its own.
    autoreleasepool(|_| read_window_list())
}

fn read_window_list() -> Vec<Window> {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else {
        return Vec::new();
    };
    let pointer: NonNull<NSArray<NSDictionary<NSString, AnyObject>>> = CFRetained::as_ptr(&list).cast();
    // SAFETY: CFArray, CFDictionary and CFString are toll-free bridged to these classes, and the
    // documentation of the function states this content. `list` outlives the reference.
    let list = unsafe { pointer.as_ref() };
    list.iter().filter_map(|entry| window(&entry)).collect()
}

fn window(entry: &NSDictionary<NSString, AnyObject>) -> Option<Window> {
    let value = |key: &CFString| {
        let key: *const CFString = key;
        // SAFETY: CFString is toll-free bridged to NSString.
        entry.objectForKey(unsafe { &*key.cast::<NSString>() })
    };
    let number = |key| Some(value(key)?.downcast::<NSNumber>().ok()?.as_i64());
    let text = |key| {
        let text = value(key)?.downcast::<NSString>().ok()?.to_string();
        (!text.is_empty()).then_some(text)
    };
    // SAFETY: constants of the framework.
    let (id, process, layer, name, owner, bounds) = unsafe {
        (
            number(kCGWindowNumber)?,
            number(kCGWindowOwnerPID)?,
            number(kCGWindowLayer)?,
            text(kCGWindowName),
            text(kCGWindowOwnerName),
            value(kCGWindowBounds)?,
        )
    };
    let bounds = bounds.downcast::<NSDictionary>().ok()?;
    let side = |key: &str| {
        let value = bounds.objectForKey(&*NSString::from_str(key))?;
        Some(value.downcast::<NSNumber>().ok()?.as_f64())
    };
    Some(Window {
        identity: WindowIdentity {
            handle: u64::try_from(id).ok()?,
            process: u32::try_from(process).ok()?,
        },
        // Without the permission to record the screen macOS hides the titles.
        title: name.or(owner)?,
        layer,
        width: side("Width")?,
        height: side("Height")?,
    })
}

impl Window {
    /// An ordinary window of another application, not a menu, the Dock or an overlay.
    fn is_ordinary(&self) -> bool {
        self.layer == 0 && self.width >= MIN_WINDOW && self.height >= MIN_WINDOW
    }

    fn is_own(&self) -> bool {
        self.identity.process == std::process::id()
    }

    fn target(self) -> WindowTarget {
        WindowTarget {
            identity: self.identity,
            title: self.title,
        }
    }
}

/// Capture of displays and windows.
#[derive(Debug)]
pub struct QuartzDisplay {
    displays: Vec<(CGDirectDisplayID, Output)>,
    names: Arc<Names>,
    sessions: HashMap<String, Session>,
    window: Option<(WindowIdentity, Session)>,
    /// Outputs that failed, until when, and why.
    failures: HashMap<String, (Instant, String)>,
    next_poll: Instant,
}

impl QuartzDisplay {
    /// Prepares the list of displays; streams are opened by the first capture. Call this on the main
    /// thread, or the names of the displays follow later.
    pub fn open() -> Result<Self, BackendError> {
        let names = Arc::new(Names::default());
        names.refresh();
        Ok(Self {
            displays: Vec::new(),
            names,
            sessions: HashMap::new(),
            window: None,
            failures: HashMap::new(),
            next_poll: Instant::now(),
        })
    }

    /// Reads the arrangement again and returns whether it changed.
    fn refresh(&mut self) -> Result<bool, BackendError> {
        let names = self
            .names
            .by_display
            .lock()
            .expect("display name lock poisoned")
            .clone();
        let mut displays: Vec<(CGDirectDisplayID, Output)> = Vec::new();
        for display in active_displays()? {
            let mut output = describe(display, names.get(&display).cloned());
            // Two equal monitors without a serial number.
            let twins = displays
                .iter()
                .filter(|(_, other)| other.name.split('#').next() == Some(&output.name))
                .count();
            if twins > 0 {
                output.name = format!("{}#{}", output.name, twins + 1);
            }
            displays.push((display, output));
        }
        displays.sort_by_key(|(_, output)| (output.x != 0 || output.y != 0, output.y, output.x));
        let changed = displays != self.displays;
        let arrangement = |displays: &[(CGDirectDisplayID, Output)]| {
            let part =
                |(id, output): &(CGDirectDisplayID, Output)| (*id, output.name.clone(), output.mode.clone());
            displays.iter().map(part).collect::<Vec<_>>()
        };
        if arrangement(&displays) != arrangement(&self.displays) {
            self.sessions.clear();
            self.failures.clear();
            self.names.refresh();
        }
        self.displays = displays;
        Ok(changed)
    }

    fn display(&self, name: &str) -> Result<CGDirectDisplayID, String> {
        let found = self.displays.iter().find(|(_, output)| output.name == name);
        found
            .map(|(id, _)| *id)
            .ok_or_else(|| "Selected display is unavailable".to_owned())
    }

    fn read_display(&mut self, name: &str, rgb: &mut [u8]) -> Result<(), String> {
        if let Some((until, reason)) = self.failures.get(name) {
            if Instant::now() < *until {
                return Err(reason.clone());
            }
            self.failures.remove(name);
        }
        let deadline = if self.sessions.contains_key(name) {
            Instant::now()
        } else {
            stream::permission()?;
            let session = Session::start(Source::Display(self.display(name)?))?;
            self.sessions.insert(name.to_owned(), session);
            Instant::now() + PATIENCE
        };
        let Some(session) = self.sessions.get_mut(name) else {
            return Err("Screen capture is starting".to_owned());
        };
        loop {
            if session.read(rgb)? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("Screen capture is starting".to_owned());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl DisplayBackend for QuartzDisplay {
    fn outputs(&mut self) -> Result<Vec<Output>, BackendError> {
        self.refresh()?;
        Ok(self.displays.iter().map(|(_, output)| output.clone()).collect())
    }

    fn outputs_changed(&mut self) -> bool {
        let renamed = self.names.changed.swap(false, Ordering::AcqRel);
        let now = Instant::now();
        if now < self.next_poll && !renamed {
            return false;
        }
        self.next_poll = now + TOPOLOGY_POLL;
        self.refresh().unwrap_or(false)
    }

    fn capture(&mut self, output: &Output, rgb: &mut [u8]) -> Result<(), BackendError> {
        if rgb.len() != CAPTURE_BYTES {
            return Err(BackendError("Invalid reduced frame buffer".into()));
        }
        self.read_display(&output.name, rgb).map_err(|reason| {
            // A stream that failed is gone; one that is still starting is kept.
            let failed = self.sessions.get(&output.name).is_none_or(|session| {
                session.opening.is_none() && session.stream.is_none()
                    || lock(&session.delivery).ended.is_some()
            });
            if failed {
                self.sessions.remove(&output.name);
                self.failures
                    .entry(output.name.clone())
                    .or_insert_with(|| (Instant::now() + RETRY, reason.clone()));
            }
            BackendError(reason)
        })
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        let event = CGEvent::new(None)?;
        let point = CGEvent::location(Some(&event));
        #[expect(clippy::cast_possible_truncation, reason = "desktop coordinates are small")]
        let whole = |value: f64| value.floor() as i32;
        Some((whole(point.x), whole(point.y)))
    }

    fn window_capture_supported(&self) -> bool {
        true
    }

    fn active_window(&mut self) -> Option<WindowTarget> {
        // The list is ordered from front to back. ScreenGlow in front does not count as a choice.
        let front = window_list().into_iter().find(Window::is_ordinary)?;
        (!front.is_own()).then(|| front.target())
    }

    fn windows(&mut self) -> Vec<WindowTarget> {
        window_list()
            .into_iter()
            .filter(|window| window.is_ordinary() && !window.is_own())
            .map(Window::target)
            .collect()
    }

    fn capture_window(&mut self, window: WindowIdentity, rgb: &mut [u8]) -> Result<bool, BackendError> {
        if rgb.len() != CAPTURE_BYTES {
            return Err(BackendError("Invalid reduced frame buffer".into()));
        }
        if self.window.as_ref().is_none_or(|(current, _)| *current != window) {
            self.window = None;
            stream::permission().map_err(BackendError)?;
            let id = u32::try_from(window.handle).map_err(|_| BackendError("Invalid window".into()))?;
            let session = Session::start(Source::Window(id)).map_err(BackendError)?;
            self.window = Some((window, session));
        }
        let Some((_, session)) = &mut self.window else {
            return Ok(false);
        };
        session.read(rgb).map_err(|reason| {
            self.window = None;
            BackendError(format!("Window capture: {reason}"))
        })
    }

    fn retain_capture_outputs(&mut self, outputs: &[&str]) {
        self.sessions.retain(|name, _| outputs.contains(&name.as_str()));
    }

    fn stop_capture(&mut self) {
        self.window = None;
        self.sessions.clear();
        self.failures.clear();
    }
}
