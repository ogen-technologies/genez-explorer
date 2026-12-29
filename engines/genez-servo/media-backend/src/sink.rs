#![forbid(unsafe_code)]
//! Web Audio admits rendering without waiting for an audio device. Only the
//! output worker owns GStreamer; Rust PCM plus observed appsrc bytes share one
//! 40 ms budget. Successful admission does not certify an opened output device.
use crate::ffi::{Api, AppSource, Pipeline, SourceAction, SourceCallbacks, PAUSED, PLAYING};
use servo_media_audio::block::{Chunk, FRAMES_PER_BLOCK_USIZE};
use servo_media_audio::render_thread::{AudioRenderThreadMsg, SinkEosCallback};
use servo_media_audio::sink::{AudioSink, AudioSinkError};
use servo_media_streams::MediaSocket;
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Duration;

const QUANTUM_BYTES: usize = FRAMES_PER_BLOCK_USIZE * 2 * 4;
const MAX_SINKS: usize = 32;
const PCM_PER_TURN: usize = 16;
pub(super) static ACTIVE_SINKS: AtomicUsize = AtomicUsize::new(0);
struct SinkPermit;
impl SinkPermit {
    fn acquire() -> Option<Self> {
        let mut count = ACTIVE_SINKS.load(Ordering::Acquire);
        loop {
            if count >= MAX_SINKS {
                return None;
            }
            match ACTIVE_SINKS.compare_exchange_weak(
                count,
                count + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self),
                Err(current) => count = current,
            }
        }
    }
}
impl Drop for SinkPermit {
    fn drop(&mut self) {
        ACTIVE_SINKS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct NativeSink {
    inner: Mutex<Option<Arc<Shared>>>,
}
struct Pcm {
    buffers: VecDeque<Vec<u8>>,
    total_bytes: usize,
    waiting_bytes: usize,
    failed: Option<String>,
}
struct Shared {
    pcm: Mutex<Pcm>,
    budget: usize,
    playing: AtomicBool,
    stop: AtomicBool,
    // A single coalesced wake represents the latest desired state. There are
    // no unbounded control messages and no lost state when the slot is full.
    wake: mpsc::SyncSender<()>,
    render: mpsc::Sender<AudioRenderThreadMsg>,
}
impl Shared {
    fn new(
        sample_rate: f32,
        render: mpsc::Sender<AudioRenderThreadMsg>,
        wake: mpsc::SyncSender<()>,
    ) -> Self {
        let budget =
            ((sample_rate as usize * 8 * 40 / 1000) / QUANTUM_BYTES).max(1) * QUANTUM_BYTES;
        Self {
            pcm: Mutex::new(Pcm {
                buffers: VecDeque::new(),
                total_bytes: 0,
                waiting_bytes: 0,
                failed: None,
            }),
            budget,
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            wake,
            render,
        }
    }
    fn notify(&self) {
        let _ = self.wake.try_send(());
    }
    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.notify();
    }
    fn error(&self) -> Option<String> {
        self.pcm.lock().unwrap().failed.clone()
    }
    fn fail(&self, message: String) {
        {
            let mut pcm = self.pcm.lock().unwrap();
            pcm.failed = Some(message.chars().take(1024).collect());
            pcm.buffers.clear();
            pcm.total_bytes = 0;
        }
        if message.starts_with("No usable audio device:") {
            crate::diagnostics::record("audio-output-error", Some("autoaudiosink"), &message);
        } else {
            crate::diagnostics::record(
                "audio-output-error",
                None,
                "Web Audio output failed to open or play. Check the PulseAudio/PipeWire session, selected device and installed GStreamer plugins.",
            );
        }
        let _ = self.render.send(AudioRenderThreadMsg::SinkNeedData);
        self.cancel();
    }
    fn release(&self, consumed: usize) {
        let wake = {
            let mut pcm = self.pcm.lock().unwrap();
            pcm.total_bytes = pcm.total_bytes.saturating_sub(consumed);
            if pcm.waiting_bytes > 0
                && self.budget.saturating_sub(pcm.total_bytes) >= pcm.waiting_bytes
            {
                pcm.waiting_bytes = 0;
                true
            } else {
                false
            }
        };
        if wake {
            let _ = self.render.send(AudioRenderThreadMsg::SinkNeedData);
        }
    }
}
impl NativeSink {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }
    fn shared(&self) -> Result<Arc<Shared>, AudioSinkError> {
        self.inner
            .lock()
            .unwrap()
            .clone()
            .ok_or(AudioSinkError::StateChangeFailed)
    }
}
impl Default for NativeSink {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for NativeSink {
    fn drop(&mut self) {
        if let Some(shared) = self.inner.get_mut().unwrap().as_ref() {
            shared.cancel();
        }
    }
}

struct OutputWorker {
    pipeline: Pipeline,
    source: AppSource,
    shared: Arc<Shared>,
    native_accounted: usize,
    allow_fake: bool,
    _pipe: Option<std::os::fd::OwnedFd>,
    output_reported: bool,
}
impl OutputWorker {
    fn new(sample_rate: f32, shared: Arc<Shared>) -> Result<Self, String> {
        let api = Api::get()?;
        let (output, pipe) = crate::playback_output()?;
        let pipeline = api.pipeline(&format!(
            "appsrc name=source format=bytes block=false max-bytes={} caps=\"audio/x-raw,format=F32LE,layout=interleaved,rate={},channels=2\" ! \
            rawaudioparse use-sink-caps=true ! audioconvert ! audioresample ! {output} name=output", shared.budget, sample_rate as u32))?;
        let source = pipeline.source()?;
        let callbacks = Arc::downgrade(&shared);
        source.callbacks(SourceCallbacks {
            need: Box::new(move |_| {
                if let Some(shared) = callbacks.upgrade() {
                    shared.notify();
                }
                SourceAction::Wake
            }),
            seek: Box::new(|_| false),
        });
        Ok(Self {
            pipeline,
            source,
            shared,
            native_accounted: 0,
            allow_fake: output.starts_with("fakesink"),
            _pipe: pipe,
            output_reported: false,
        })
    }
    fn refresh_accounting(&mut self) {
        let remaining = self.source.queued() as usize;
        let consumed = self.native_accounted.saturating_sub(remaining);
        self.native_accounted = remaining;
        self.shared.release(consumed);
    }
    fn run(&mut self, wake: mpsc::Receiver<()>) -> Result<(), String> {
        let mut playing = false;
        loop {
            if self.shared.stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let desired = self.shared.playing.load(Ordering::Acquire);
            if desired != playing {
                self.pipeline
                    .state(if desired { PLAYING } else { PAUSED })?;
                playing = desired;
            }
            if let Some(error) = self.pipeline.error() {
                return Err(error);
            }
            if playing {
                self.refresh_accounting();
                for _ in 0..PCM_PER_TURN {
                    if self.shared.stop.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let next = self.shared.pcm.lock().unwrap().buffers.pop_front();
                    let Some(bytes) = next else {
                        break;
                    };
                    // Moving Rust PCM into appsrc does not release its budget.
                    self.source.push(&bytes)?;
                    self.native_accounted += bytes.len();
                    self.refresh_accounting();
                }
                if !self.output_reported && self.pipeline.prerolled() {
                    if let Some(factory) = self.pipeline.audio_output(self.allow_fake)? {
                        crate::diagnostics::record(
                            "audio-output",
                            Some(&factory),
                            if self.allow_fake {
                                "Explicit test audio output; playback is intentionally inaudible."
                            } else {
                                "Native Web Audio output opened; physical audibility depends on the system mixer and selected device."
                            },
                        );
                        self.output_reported = true;
                    }
                }
            }
            let delay = if playing {
                Duration::from_millis(2)
            } else {
                Duration::from_millis(100)
            };
            match wake.recv_timeout(delay) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
}

impl AudioSink for NativeSink {
    fn init(
        &self,
        sample_rate: f32,
        sender: mpsc::Sender<AudioRenderThreadMsg>,
    ) -> Result<(), AudioSinkError> {
        if !sample_rate.is_finite() || !(8000. ..=192000.).contains(&sample_rate) {
            return Err(AudioSinkError::Backend(
                "Unsupported audio sample rate".into(),
            ));
        }
        let permit = SinkPermit::acquire().ok_or_else(|| {
            AudioSinkError::Backend("Native Web Audio output limit reached (32)".into())
        })?;
        let (wake, receiver) = mpsc::sync_channel(1);
        let shared = Arc::new(Shared::new(sample_rate, sender, wake));
        let output_shared = shared.clone();
        std::thread::Builder::new()
            .name("genez-audio-output".into())
            .spawn(move || {
                let _permit = permit;
                if output_shared.stop.load(Ordering::Acquire) {
                    return;
                }
                match OutputWorker::new(sample_rate, output_shared.clone()) {
                    Ok(mut worker) => {
                        if let Err(error) = worker.run(receiver) {
                            if !output_shared.stop.load(Ordering::Acquire) {
                                output_shared.fail(error);
                            }
                        }
                        // Worker, pipeline, appsrc and all their C destructors stay here.
                    }
                    Err(error) => {
                        if !output_shared.stop.load(Ordering::Acquire) {
                            output_shared.fail(error);
                        }
                    }
                }
            })
            .map_err(|error| AudioSinkError::Backend(error.to_string()))?;
        if let Some(previous) = self.inner.lock().unwrap().replace(shared) {
            previous.cancel();
        }
        Ok(())
    }
    fn init_stream(&self, _: u8, _: f32, _: Box<dyn MediaSocket>) -> Result<(), AudioSinkError> {
        Err(AudioSinkError::Backend(
            "MediaStream destinations are not supported by this adapter".into(),
        ))
    }
    fn play(&self) -> Result<(), AudioSinkError> {
        let shared = self.shared()?;
        if let Some(error) = shared.error() {
            return Err(AudioSinkError::Backend(error));
        }
        if shared.stop.load(Ordering::Acquire) {
            return Err(AudioSinkError::StateChangeFailed);
        }
        shared.playing.store(true, Ordering::Release);
        shared.notify();
        Ok(())
    }
    fn stop(&self) -> Result<(), AudioSinkError> {
        let shared = self.shared()?;
        shared.playing.store(false, Ordering::Release);
        shared.notify();
        Ok(())
    }
    fn has_enough_data(&self) -> bool {
        let Ok(shared) = self.shared() else {
            return true;
        };
        let mut pcm = shared.pcm.lock().unwrap();
        if pcm.failed.is_some() || shared.stop.load(Ordering::Acquire) {
            return true;
        }
        let needed = pcm.waiting_bytes.max(QUANTUM_BYTES);
        if shared.budget.saturating_sub(pcm.total_bytes) < needed {
            pcm.waiting_bytes = needed;
            true
        } else {
            false
        }
    }
    fn push_data(&self, mut chunk: Chunk) -> Result<(), AudioSinkError> {
        let shared = self.shared()?;
        let size = chunk
            .blocks
            .len()
            .checked_mul(QUANTUM_BYTES)
            .ok_or(AudioSinkError::BufferPushFailed)?;
        if size == 0 {
            return Ok(());
        }
        if size > shared.budget {
            shared.fail("Audio render quantum exceeds the bounded PCM queue".into());
            return Err(AudioSinkError::BufferPushFailed);
        }
        let mut bytes = Vec::with_capacity(size);
        for block in &mut chunk.blocks {
            block.mix(
                2,
                servo_media_audio::audio_node::ChannelInterpretation::Speakers,
            );
            for sample in block.interleave() {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        {
            let mut pcm = shared.pcm.lock().unwrap();
            if let Some(error) = &pcm.failed {
                return Err(AudioSinkError::Backend(error.clone()));
            }
            if shared.stop.load(Ordering::Acquire) {
                return Err(AudioSinkError::BufferPushFailed);
            }
            if bytes.len() > shared.budget.saturating_sub(pcm.total_bytes) {
                pcm.waiting_bytes = bytes.len();
                return Err(AudioSinkError::BufferPushFailed);
            }
            pcm.total_bytes += bytes.len();
            pcm.buffers.push_back(bytes);
        }
        shared.notify();
        Ok(())
    }
    fn set_eos_callback(&self, _: SinkEosCallback) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    struct StalledOutput {
        sink: NativeSink,
        shared: Arc<Shared>,
        wake: mpsc::Receiver<()>,
        rendered: mpsc::Receiver<AudioRenderThreadMsg>,
    }
    fn stalled_output() -> StalledOutput {
        let (wake, receive) = mpsc::sync_channel(1);
        let (render, events) = mpsc::channel();
        let shared = Arc::new(Shared::new(48000., render, wake));
        StalledOutput {
            sink: NativeSink {
                inner: Mutex::new(Some(shared.clone())),
            },
            shared,
            wake: receive,
            rendered: events,
        }
    }
    #[test]
    fn blocked_output_keeps_admission_and_teardown_independent_from_native_calls() {
        let StalledOutput {
            sink, shared, wake, ..
        } = stalled_output();
        sink.play().unwrap();
        sink.stop().unwrap();
        sink.play().unwrap();
        for _ in 0..shared.budget / QUANTUM_BYTES {
            sink.push_data(Chunk::explicit_silence()).unwrap();
        }
        assert!(sink.has_enough_data());
        assert!(sink.push_data(Chunk::explicit_silence()).is_err());
        assert_eq!(shared.pcm.lock().unwrap().total_bytes, shared.budget);
        assert_eq!(wake.try_iter().count(), 1);
        drop(sink);
        assert!(shared.stop.load(Ordering::Acquire));
    }
    #[test]
    fn moving_pcm_to_native_queue_preserves_budget_and_consumption_wakes_rendering() {
        let StalledOutput {
            sink,
            shared,
            rendered,
            ..
        } = stalled_output();
        for _ in 0..shared.budget / QUANTUM_BYTES {
            sink.push_data(Chunk::explicit_silence()).unwrap();
        }
        assert!(sink.has_enough_data());
        let bytes = shared.pcm.lock().unwrap().buffers.pop_front().unwrap();
        assert!(sink.has_enough_data());
        shared.release(bytes.len());
        assert!(!sink.has_enough_data());
        assert!(matches!(
            rendered.try_recv(),
            Ok(AudioRenderThreadMsg::SinkNeedData)
        ));
        shared.fail("Test device failure".into());
        assert!(sink.play().is_err());
        assert!(sink.stop().is_ok());
    }
}
