//! The sound of the default playback output, captured with ScreenCaptureKit.
//!
//! One worker watches which output is the default one and owns the stream. The stream delivers what the
//! system plays; a microphone is never opened.
#![expect(
    unsafe_code,
    reason = "Core Audio property reads and sample buffers are confined to this module"
)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertySelector,
    kAudioDevicePropertyDeviceUID, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal,
    kAudioObjectSystemObject,
};
use objc2_core_audio_types::{kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::{CMAudioFormatDescriptionGetStreamBasicDescription, CMSampleBuffer, CMTime};
use objc2_screen_capture_kit::SCStreamConfiguration;
use screenglow_core::audio::AudioBlock;
use screenglow_core::engine::backend::{AudioMonitor, BackendError};

use super::stream::{self, Source, Stream};
use crate::reduce::{Layout, float_blocks};

/// Between two looks at the default output.
const POLL: Duration = Duration::from_millis(400);
/// Pause after a stream could not be opened or ended.
const RETRY: Duration = Duration::from_secs(2);
/// Blocks kept for a reader that fell behind: two seconds.
const MOST_BLOCKS: usize = 200;

#[derive(Debug, Default)]
struct State {
    sink: Option<String>,
    /// The output the user allowed to react to; the stream runs only for this one.
    permitted: Option<String>,
    status: String,
    generation: u64,
    blocks: VecDeque<AudioBlock>,
    /// The system ended the stream.
    ended: Option<String>,
    stop: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().expect("audio state lock poisoned")
}

/// Captures the sound of the default playback output.
#[derive(Debug, Default)]
pub struct CoreAudioMonitor {
    worker: Option<JoinHandle<()>>,
    state: Arc<Mutex<State>>,
    sink: Option<String>,
    generation: u64,
    status: String,
}

impl CoreAudioMonitor {
    /// An inactive playback monitor.
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioMonitor for CoreAudioMonitor {
    fn start(&mut self) -> Result<(), BackendError> {
        if self.worker.is_none() {
            self.state = Arc::default();
            let state = Arc::clone(&self.state);
            let worker = thread::Builder::new()
                .name("screenglow-audio".to_owned())
                .spawn(move || monitor(&state))
                .map_err(|error| BackendError(error.to_string()))?;
            self.worker = Some(worker);
        }
        Ok(())
    }

    fn read(
        &mut self,
        accepts: &mut dyn FnMut(Option<&str>) -> bool,
    ) -> Result<Vec<AudioBlock>, BackendError> {
        let mut state = lock(&self.state);
        self.sink.clone_from(&state.sink);
        self.status.clone_from(&state.status);
        self.generation = state.generation;
        let enabled = accepts(self.sink.as_deref());
        let permitted = self.sink.clone().filter(|_| enabled);
        if state.permitted != permitted {
            state.permitted = permitted;
            if let Some(worker) = &self.worker {
                worker.thread().unpark();
            }
        }
        let blocks = std::mem::take(&mut state.blocks);
        Ok(if enabled { blocks.into() } else { Vec::new() })
    }

    fn sink(&self) -> Option<&str> {
        self.sink.as_deref()
    }

    fn status(&self) -> &str {
        &self.status
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            lock(&self.state).stop = true;
            worker.thread().unpark();
            let _panicked = worker.join();
        }
        self.sink = None;
    }
}

impl Drop for CoreAudioMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads a property of fixed size.
fn property<T: Copy>(object: AudioObjectID, selector: AudioObjectPropertySelector, empty: T) -> Option<T> {
    let mut address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut value = empty;
    let mut size = u32::try_from(size_of::<T>()).ok()?;
    // SAFETY: all pointers refer to live stack values, and `size` is the size of `value`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast::<c_void>(),
        )
    };
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

fn text(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<String> {
    let string: *const CFString = property(object, selector, std::ptr::null())?;
    // SAFETY: both text properties return a string that the caller has to release.
    let string = unsafe { CFRetained::from_raw(NonNull::new(string.cast_mut())?) };
    Some(string.to_string())
}

/// The stable identifier and the name of the default output.
fn default_output() -> Option<(String, String)> {
    let system = AudioObjectID::try_from(kAudioObjectSystemObject).ok()?;
    let device: AudioObjectID = property(system, kAudioHardwarePropertyDefaultOutputDevice, 0)?;
    if device == 0 {
        return None;
    }
    let identifier = text(device, kAudioDevicePropertyDeviceUID)?;
    let name = text(device, kAudioObjectPropertyName).unwrap_or_else(|| identifier.clone());
    Some((identifier, name))
}

fn configuration() -> Retained<SCStreamConfiguration> {
    // SAFETY: plain property setters with values in their documented ranges.
    unsafe {
        let configuration = SCStreamConfiguration::new();
        configuration.setCapturesAudio(true);
        configuration.setExcludesCurrentProcessAudio(true);
        configuration.setSampleRate(48_000);
        configuration.setChannelCount(2);
        // The picture cannot be switched off, only made small and rare.
        configuration.setWidth(2);
        configuration.setHeight(2);
        configuration.setMinimumFrameInterval(CMTime::new(1, 1));
        configuration
    }
}

fn blocks(sample: &CMSampleBuffer) -> Vec<AudioBlock> {
    // SAFETY: the description belongs to the sample; the destination has the length that is copied.
    unsafe {
        let Some(format) = sample.format_description() else {
            return Vec::new();
        };
        let Some(format) = CMAudioFormatDescriptionGetStreamBasicDescription(&format).as_ref() else {
            return Vec::new();
        };
        if format.mFormatFlags & kAudioFormatFlagIsFloat == 0 || format.mBitsPerChannel != 32 {
            return Vec::new();
        }
        let Some(data) = sample.data_buffer() else {
            return Vec::new();
        };
        let mut samples = vec![0.0_f32; data.data_length() / size_of::<f32>()];
        if samples.is_empty()
            || data.copy_data_bytes(
                0,
                samples.len() * size_of::<f32>(),
                NonNull::from(samples.as_mut_slice()).cast(),
            ) != 0
        {
            return Vec::new();
        }
        let layout = if format.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0 {
            Layout::Interleaved
        } else {
            Layout::Planar
        };
        float_blocks(
            &samples,
            format.mChannelsPerFrame as usize,
            format.mSampleRate,
            layout,
        )
    }
}

fn open(shared: &Arc<Mutex<State>>) -> Result<Stream, String> {
    let samples = Arc::clone(shared);
    let endings = Arc::clone(shared);
    stream::open(
        Source::Playback,
        &configuration(),
        Box::new(move |sample| {
            let blocks = blocks(sample);
            let mut state = lock(&samples);
            state.blocks.extend(blocks);
            let surplus = state.blocks.len().saturating_sub(MOST_BLOCKS);
            state.blocks.drain(..surplus);
        }),
        Box::new(move |reason| lock(&endings).ended = Some(reason)),
    )
}

fn monitor(shared: &Arc<Mutex<State>>) {
    let mut stream: Option<Stream> = None;
    let mut retry = Instant::now();
    loop {
        let output = default_output();
        let wanted = {
            let mut state = lock(shared);
            if state.stop {
                return;
            }
            let identifier = output.as_ref().map(|(identifier, _)| identifier);
            if state.sink.as_ref() != identifier {
                stream = None;
                state.sink = identifier.cloned();
                state.permitted = None;
                state.blocks.clear();
                state.generation += 1;
            }
            if let Some(reason) = state.ended.take() {
                stream = None;
                retry = Instant::now() + RETRY;
                state.status = format!("Playback capture: {reason}");
            }
            if state.sink.is_none() {
                "No default playback output".clone_into(&mut state.status);
            }
            state.sink.is_some() && state.sink == state.permitted
        };
        if !wanted {
            if stream.take().is_some() {
                let mut state = lock(shared);
                state.blocks.clear();
                "Playback capture paused by routing".clone_into(&mut state.status);
            }
        } else if stream.is_none() && Instant::now() >= retry {
            retry = Instant::now() + RETRY;
            // The worker thread has no pool of its own.
            let result = autoreleasepool(|_| open(shared));
            let mut state = lock(shared);
            match result {
                Ok(opened) => {
                    stream = Some(opened);
                    state.ended = None;
                    state.generation += 1;
                    let name = output.map_or_else(String::new, |(_, name)| name);
                    state.status = format!("Monitoring playback: {name}");
                }
                Err(reason) => state.status = format!("Playback capture: {reason}"),
            }
        }
        thread::park_timeout(POLL);
    }
}
