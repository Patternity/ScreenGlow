//! One ScreenCaptureKit stream: a display, a window or the playback audio.
//!
//! Opening a stream takes several asynchronous steps, so [`open`] blocks and is meant for a thread of
//! its own. Samples arrive on a private dispatch queue.
#![expect(
    unsafe_code,
    reason = "ScreenCaptureKit calls and callbacks are isolated here"
)]

use std::fmt;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AllocAnyThread as _, DefinedClass as _, define_class, msg_send};
use objc2_core_graphics::{CGDirectDisplayID, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use objc2_core_media::CMSampleBuffer;
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamOutput,
    SCStreamOutputType, SCWindow,
};

/// Waiting for one answer of the system.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) const NOT_PERMITTED: &str = "Allow ScreenGlow to record the screen in System Settings → Privacy & Security → \
     Screen & System Audio Recording, then start ScreenGlow again";

/// Whether the user allowed screen capture. The first refusal makes macOS ask the user.
pub(super) fn permission() -> Result<(), String> {
    static ASKED: std::sync::Once = std::sync::Once::new();
    if CGPreflightScreenCaptureAccess() {
        return Ok(());
    }
    ASKED.call_once(|| {
        CGRequestScreenCaptureAccess();
    });
    Err(NOT_PERMITTED.to_owned())
}

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Display(CGDirectDisplayID),
    Window(u32),
    /// The sound of the whole system; the stream needs some display but ignores its picture.
    Playback,
}

/// Receives the samples on the queue of the stream.
pub(super) type OnSample = Box<dyn Fn(&CMSampleBuffer) + Send + Sync>;
/// Receives the reason when the system ends the stream.
pub(super) type OnEnd = Box<dyn Fn(String) + Send + Sync>;

struct Handlers {
    kind: SCStreamOutputType,
    sample: OnSample,
    end: OnEnd,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "ScreenGlowStreamReceiver"]
    #[ivars = Handlers]
    struct Receiver;

    // SAFETY: the protocol has no requirements of its own.
    unsafe impl NSObjectProtocol for Receiver {}

    // SAFETY: the signature is that of the protocol.
    unsafe impl SCStreamOutput for Receiver {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn sample(&self, _stream: &SCStream, buffer: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == self.ivars().kind {
                (self.ivars().sample)(buffer);
            }
        }
    }

    // SAFETY: the signature is that of the protocol.
    unsafe impl SCStreamDelegate for Receiver {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _stream: &SCStream, error: &NSError) {
            (self.ivars().end)(error.localizedDescription().to_string());
        }
    }
);

impl Receiver {
    fn new(handlers: Handlers) -> Retained<Self> {
        let this = Self::alloc().set_ivars(handlers);
        // SAFETY: the initializer of NSObject, for a fully initialized instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// A running stream; dropping it stops it.
pub(super) struct Stream {
    running: Retained<SCStream>,
    /// The stream keeps only a weak reference to its delegate.
    _receiver: Retained<Receiver>,
    _queue: DispatchRetained<DispatchQueue>,
}

// SAFETY: Apple declares SCStream as sendable. The receiver is only kept alive here: its handlers are
// `Send + Sync`, and it is called by the stream, not through this value.
unsafe impl Send for Stream {}

impl fmt::Debug for Stream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: allowed in any state; an error only means that it has already stopped.
        unsafe { self.running.stopCaptureWithCompletionHandler(None) };
    }
}

/// Moves an immutable answer of the system from its callback to the waiting thread.
struct Answer<T>(T);
// SAFETY: only used for `SCShareableContent`, an immutable snapshot, and for plain strings.
unsafe impl<T> Send for Answer<T> {}

fn describe(error: *mut NSError) -> Option<String> {
    // SAFETY: the system passes either null or an error that is valid during the callback.
    unsafe { error.as_ref() }.map(|error| error.localizedDescription().to_string())
}

fn wait<T>(answers: &std::sync::mpsc::Receiver<Answer<T>>) -> Result<T, String> {
    match answers.recv_timeout(ANSWER_TIMEOUT) {
        Ok(Answer(answer)) => Ok(answer),
        Err(RecvTimeoutError::Timeout) => Err("ScreenCaptureKit does not answer".to_owned()),
        Err(RecvTimeoutError::Disconnected) => Err("ScreenCaptureKit gave no answer".to_owned()),
    }
}

/// The displays and windows that can be captured now.
fn content() -> Result<Retained<SCShareableContent>, String> {
    let (sender, answers) = channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: null or a valid object, which is retained before the callback returns.
        let content = unsafe { Retained::retain(content) };
        let result = content.ok_or_else(|| {
            describe(error).unwrap_or_else(|| "the list of displays is unavailable".to_owned())
        });
        let _gone = sender.send(Answer(result));
    });
    // SAFETY: the block has the documented signature and is copied by the system.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    wait(&answers)?
}

fn filter(source: Source) -> Result<Retained<SCContentFilter>, String> {
    let content = content()?;
    // SAFETY: plain property reads of the snapshot, and initializers that are given its objects.
    unsafe {
        if let Source::Window(id) = source {
            let window = content.windows().iter().find(|window| window.windowID() == id);
            let window = window.ok_or("the window is gone")?;
            return Ok(SCContentFilter::initWithDesktopIndependentWindow(
                SCContentFilter::alloc(),
                &window,
            ));
        }
        let displays = content.displays();
        let display = match source {
            Source::Display(id) => displays.iter().find(|display| display.displayID() == id),
            _ => displays.firstObject(),
        };
        let display = display.ok_or("the display is gone")?;
        Ok(SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::<SCWindow>::new(),
        ))
    }
}

/// Opens and starts a stream. Blocks until the system answered; not for the engine or main thread.
pub(super) fn open(
    source: Source,
    configuration: &SCStreamConfiguration,
    sample: OnSample,
    end: OnEnd,
) -> Result<Stream, String> {
    permission()?;
    let filter = filter(source)?;
    let kind = if source == Source::Playback {
        SCStreamOutputType::Audio
    } else {
        SCStreamOutputType::Screen
    };
    let receiver = Receiver::new(Handlers { kind, sample, end });
    let queue = DispatchQueue::new("org.patternity.screenglow.capture", DispatchQueueAttr::SERIAL);
    let (sender, answers) = channel();
    let started = RcBlock::new(move |error: *mut NSError| {
        let _gone = sender.send(Answer(describe(error)));
    });
    // SAFETY: all objects are valid, the receiver implements both protocols and is kept alive by the
    // returned value, and the block has the documented signature.
    let stream = unsafe {
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            configuration,
            Some(ProtocolObject::from_ref(&*receiver)),
        );
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*receiver),
                kind,
                Some(&queue),
            )
            .map_err(|error| error.localizedDescription().to_string())?;
        stream.startCaptureWithCompletionHandler(Some(&started));
        stream
    };
    // From here on every error also stops the stream.
    let stream = Stream {
        running: stream,
        _receiver: receiver,
        _queue: queue,
    };
    match wait(&answers)? {
        Some(error) => Err(error),
        None => Ok(stream),
    }
}
