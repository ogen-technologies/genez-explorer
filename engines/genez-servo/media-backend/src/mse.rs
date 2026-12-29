#![forbid(unsafe_code)]
//! Real Media Source Extensions. Script only admits bounded work; the device,
//! playback pipeline, clock and video output are owned by a dedicated worker.
//! Encoded data is provided by Servo's Fetch/XHR/ArrayBuffer APIs, never a URL.
use crate::ffi::mse::{BufferEvent, MseApi, MsePipeline, NativeBuffer, NativeSource};
use crate::ffi::{PAUSED, PLAYING};
use servo_base::generic_channel::GenericCallback;
use servo_media_player::metadata::Metadata;
use servo_media_player::video::{self, VideoFrameRenderer};
use servo_media_player::{PlaybackState, Player, PlayerError, PlayerEvent};
use servo_media_streams::MediaStreamId;
use servo_media_traits::{MediaInstance, MediaInstanceError};
use std::fmt;
use std::ops::Range;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering},
    mpsc, Arc, Mutex, Weak,
};
use std::time::{Duration, Instant};

pub const MAX_APPEND_BYTES: usize = 8 * 1024 * 1024;
const MAX_SOURCES: usize = 8;
const MAX_BUFFERS: usize = 4;
const CONTROL_CAPACITY: usize = 16;
static SOURCES: AtomicUsize = AtomicUsize::new(0);
pub type Completion = Box<dyn FnOnce(Result<(), Error>) + Send + 'static>;
type Renderer = Arc<Mutex<dyn VideoFrameRenderer>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidState,
    NotSupported,
    QuotaExceeded,
    Type,
    Decode,
    Network,
    Unavailable,
    Aborted,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidState => "The MediaSource or SourceBuffer is not in a valid state",
            Self::NotSupported => "This media container, codec or operation is not supported",
            Self::QuotaExceeded => "The bounded MediaSource buffer quota is exhausted",
            Self::Type => "Invalid MediaSource argument",
            Self::Decode => "Native media parsing or decoding failed",
            Self::Network => "The media resource could not be fetched",
            Self::Unavailable => "The verified native MediaSource library is unavailable",
            Self::Aborted => "The media operation was cancelled",
        })
    }
}
impl std::error::Error for Error {}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyState {
    Closed,
    Open,
    Ended,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppendMode {
    Segments,
    Sequence,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EosError {
    Network,
    Decode,
}

pub fn available() -> bool {
    MseApi::get().is_ok_and(|api| {
        [
            "decodebin3",
            "queue",
            "audioconvert",
            "audioresample",
            "videoconvert",
            "appsink",
        ]
        .iter()
        .all(|factory| api.base.has_factory(factory))
    })
}
pub fn is_type_supported(mime: &str) -> bool {
    if mime.is_empty() || mime.len() > 2048 || !mime.is_ascii() {
        return false;
    }
    MseApi::get().is_ok_and(|api| {
        api.supported(mime)
            && crate::capabilities::can_play_type(&api.base, mime)
                != servo_media::SupportsMediaType::No
    })
}

pub struct Source {
    native: NativeSource,
    buffers: Mutex<Vec<Arc<Buffer>>>,
    open_callbacks: Mutex<Vec<Completion>>,
    player: Mutex<Option<Weak<Playback>>>,
    ready: AtomicU8,
    media_ready: AtomicU8,
    duration: AtomicU64,
    detached: AtomicBool,
    lifecycle: Mutex<()>,
    generation: AtomicU64,
    workers: AtomicUsize,
    live_range: Mutex<Option<Range<f64>>>,
}
impl Source {
    pub fn new() -> Result<Arc<Self>, Error> {
        if !available() {
            return Err(Error::Unavailable);
        }
        reserve(&SOURCES, MAX_SOURCES)?;
        let native = match MseApi::get()?.new_source() {
            Ok(source) => source,
            Err(error) => {
                SOURCES.fetch_sub(1, Ordering::AcqRel);
                return Err(error);
            }
        };
        Ok(Arc::new(Self {
            native,
            buffers: Mutex::new(vec![]),
            open_callbacks: Mutex::new(vec![]),
            player: Mutex::new(None),
            ready: AtomicU8::new(0),
            media_ready: AtomicU8::new(0),
            duration: AtomicU64::new(f64::NAN.to_bits()),
            detached: AtomicBool::new(false),
            lifecycle: Mutex::new(()),
            generation: AtomicU64::new(0),
            workers: AtomicUsize::new(0),
            live_range: Mutex::new(None),
        }))
    }
    pub fn when_open(&self, callback: Completion) -> Result<(), Error> {
        if self.ready_state() == ReadyState::Closed {
            self.detached.store(false, Ordering::Release);
        }
        let mut callbacks = self.open_callbacks.lock().unwrap();
        if self.ready_state() == ReadyState::Open {
            drop(callbacks);
            callback(Ok(()));
            return Ok(());
        }
        if callbacks.len() >= 4 {
            return Err(Error::QuotaExceeded);
        }
        callbacks.push(callback);
        Ok(())
    }
    fn opened(&self) {
        self.ready.store(1, Ordering::Release);
        let callbacks = std::mem::take(&mut *self.open_callbacks.lock().unwrap());
        for callback in callbacks {
            callback(Ok(()));
        }
    }
    fn cancelled(&self) {
        self.ready.store(0, Ordering::Release);
        self.media_ready.store(0, Ordering::Release);
        self.duration.store(f64::NAN.to_bits(), Ordering::Release);
        *self.live_range.lock().unwrap() = None;
        let callbacks = std::mem::take(&mut *self.open_callbacks.lock().unwrap());
        for callback in callbacks {
            callback(Err(Error::Aborted));
        }
        let buffers = std::mem::take(&mut *self.buffers.lock().unwrap());
        for buffer in buffers {
            buffer.removed.store(true, Ordering::Release);
            buffer.cancel();
        }
    }
    pub fn ready_state(&self) -> ReadyState {
        match self.ready.load(Ordering::Acquire) {
            1 => ReadyState::Open,
            2 => ReadyState::Ended,
            _ => ReadyState::Closed,
        }
    }
    pub fn media_ready_state(&self) -> u8 {
        self.media_ready.load(Ordering::Acquire)
    }
    pub fn add_buffer(self: &Arc<Self>, mime: &str) -> Result<Arc<Buffer>, Error> {
        self.require_open()?;
        if !is_type_supported(mime) {
            return Err(Error::NotSupported);
        }
        let mut buffers = self.buffers.lock().unwrap();
        if buffers.len() >= MAX_BUFFERS {
            return Err(Error::QuotaExceeded);
        }
        let buffer = Arc::new(Buffer {
            native: self.native.add_buffer(mime)?,
            source: Arc::downgrade(self),
            operation: Mutex::new(Operation::default()),
            removed: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&buffer);
        buffer.native.listen(Arc::new(move |event| {
            if let Some(buffer) = weak.upgrade() {
                buffer.event(event);
            }
        }));
        buffers.push(buffer.clone());
        Ok(buffer)
    }
    pub fn remove_buffer(&self, buffer: &Arc<Buffer>) -> Result<(), Error> {
        if self.ready_state() == ReadyState::Closed {
            return Err(Error::InvalidState);
        }
        let mut buffers = self.buffers.lock().unwrap();
        let index = buffers
            .iter()
            .position(|value| Arc::ptr_eq(value, buffer))
            .ok_or(Error::InvalidState)?;
        buffer.cancel();
        self.native.remove_buffer(&buffer.native)?;
        buffer.removed.store(true, Ordering::Release);
        buffers.remove(index);
        Ok(())
    }
    pub fn duration(&self) -> f64 {
        if self.ready_state() == ReadyState::Closed {
            return f64::NAN;
        }
        let native = self.native.duration();
        if native.is_finite() {
            native
        } else {
            f64::from_bits(self.duration.load(Ordering::Acquire))
        }
    }
    pub fn set_duration(&self, duration: f64) -> Result<(), Error> {
        self.require_open()?;
        if duration.is_nan() || duration < 0. {
            return Err(Error::Type);
        }
        if self
            .buffers
            .lock()
            .unwrap()
            .iter()
            .any(|buffer| buffer.updating())
        {
            return Err(Error::InvalidState);
        }
        let time = if duration == f64::INFINITY {
            u64::MAX
        } else {
            timestamp(duration)?
        };
        self.native.set_duration(time)?;
        self.duration.store(duration.to_bits(), Ordering::Release);
        Ok(())
    }
    pub fn end_of_stream(&self, error: Option<EosError>) -> Result<(), Error> {
        self.require_open()?;
        if self
            .buffers
            .lock()
            .unwrap()
            .iter()
            .any(|buffer| buffer.updating())
        {
            return Err(Error::InvalidState);
        }
        self.native.eos(match error {
            None => 0,
            Some(EosError::Network) => 1,
            Some(EosError::Decode) => 2,
        })?;
        self.ready.store(2, Ordering::Release);
        Ok(())
    }
    pub fn reopen(&self) -> Result<(), Error> {
        if self.ready_state() == ReadyState::Closed {
            return Err(Error::InvalidState);
        }
        self.native.reopen()?;
        self.ready.store(1, Ordering::Release);
        Ok(())
    }
    pub fn set_live_seekable_range(&self, start: f64, end: f64) -> Result<(), Error> {
        self.require_open()?;
        if end < start {
            return Err(Error::Type);
        }
        self.native
            .set_live_range(Some((timestamp(start)?, timestamp(end)?)))?;
        *self.live_range.lock().unwrap() = Some(start..end);
        Ok(())
    }
    pub fn clear_live_seekable_range(&self) -> Result<(), Error> {
        self.require_open()?;
        self.native.set_live_range(None)?;
        *self.live_range.lock().unwrap() = None;
        Ok(())
    }
    pub fn buffered(&self) -> Vec<Range<f64>> {
        let buffers = self.buffers.lock().unwrap();
        let mut ranges: Option<Vec<Range<f64>>> = None;
        for buffer in buffers.iter().filter(|buffer| buffer.active()) {
            let next = buffer.buffered();
            ranges = Some(match ranges {
                None => next,
                Some(previous) => intersect(&previous, &next),
            });
        }
        ranges.unwrap_or_default()
    }
    fn require_open(&self) -> Result<(), Error> {
        if self.ready_state() == ReadyState::Open && !self.detached.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::InvalidState)
        }
    }
    pub fn detach(&self) {
        self.detached.store(true, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.cancelled();
        if let Some(player) = self.player.lock().unwrap().as_ref().and_then(Weak::upgrade) {
            player.stop.store(true, Ordering::Release);
            let _ = player.commands.try_send(Control::Shutdown);
        }
    }
    pub fn create_player(
        self: &Arc<Self>,
        callback: GenericCallback<PlayerEvent>,
        renderer: Option<Renderer>,
    ) -> Result<Arc<Mutex<dyn Player>>, Error> {
        if self.detached.load(Ordering::Acquire) {
            return Err(Error::InvalidState);
        }
        let mut current = self.player.lock().unwrap();
        if current
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|player| !player.stop.load(Ordering::Acquire))
        {
            return Err(Error::InvalidState);
        }
        reserve(&self.workers, 2)?;
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let (commands, receive) = mpsc::sync_channel(CONTROL_CAPACITY);
        let shared = Arc::new(Playback {
            source: self.clone(),
            callback,
            commands,
            stop: AtomicBool::new(false),
            state: Mutex::new(PlayerState::default()),
            generation,
        });
        *current = Some(Arc::downgrade(&shared));
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("genez-mse-player".into())
            .spawn(move || {
                // Device/plugin teardown may block; only media workers wait
                // here. A rapid reattachment cannot detach its successor.
                let _lifecycle = worker.source.lifecycle.lock().unwrap();
                if worker.stop.load(Ordering::Acquire) {
                    worker.source.workers.fetch_sub(1, Ordering::AcqRel);
                    return;
                }
                let result = playback(&worker, renderer, receive);
                if let Err(error) = result {
                    if !worker.stop.load(Ordering::Acquire) {
                        let _ = worker.callback.send(PlayerEvent::Error(error));
                    }
                }
                if worker.source.generation.load(Ordering::Acquire) == worker.generation {
                    worker.source.cancelled();
                }
                worker.source.native.detach();
                worker.source.workers.fetch_sub(1, Ordering::AcqRel);
            })
            .map_err(|_| {
                self.workers.fetch_sub(1, Ordering::AcqRel);
                Error::Unavailable
            })?;
        static NEXT: AtomicUsize = AtomicUsize::new(1_000_000);
        Ok(Arc::new(Mutex::new(MsePlayer {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            shared,
        })))
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        self.cancelled();
        SOURCES.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct Operation {
    completion: Option<Completion>,
    error: Option<Error>,
    cancelled_end_events: usize,
}
pub struct Buffer {
    native: NativeBuffer,
    source: Weak<Source>,
    operation: Mutex<Operation>,
    removed: AtomicBool,
}
impl Buffer {
    fn check(&self) -> Result<Arc<Source>, Error> {
        if self.removed.load(Ordering::Acquire) {
            return Err(Error::InvalidState);
        }
        let source = self.source.upgrade().ok_or(Error::InvalidState)?;
        if source.ready_state() == ReadyState::Closed {
            return Err(Error::InvalidState);
        }
        Ok(source)
    }
    fn event(&self, event: BufferEvent) {
        let complete = {
            let mut operation = self.operation.lock().unwrap();
            match event {
                BufferEvent::Error => {
                    if operation.cancelled_end_events == 0 {
                        operation.error = Some(Error::Decode);
                    }
                    None
                }
                BufferEvent::Abort => {
                    if operation.cancelled_end_events == 0 {
                        operation.error = Some(Error::Aborted);
                    }
                    None
                }
                BufferEvent::Done => {
                    // Native events are FIFO per SourceBuffer, but a cancelled
                    // append's end may still be waiting in GLib while Script
                    // has already admitted its replacement. Never complete the
                    // new operation using that old end notification.
                    if operation.cancelled_end_events > 0 {
                        operation.cancelled_end_events -= 1;
                        return;
                    }
                    let error = operation.error.take();
                    operation
                        .completion
                        .take()
                        .map(|callback| (callback, error.map_or(Ok(()), Err)))
                }
            }
        };
        if let Some((callback, result)) = complete {
            callback(result);
        }
    }
    fn cancel(&self) {
        let callback = self.operation.lock().unwrap().completion.take();
        if let Some(callback) = callback {
            callback(Err(Error::Aborted));
        }
    }
    fn admit(
        &self,
        completion: Completion,
        operation: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.check()?;
        {
            let mut state = self.operation.lock().unwrap();
            if state.completion.is_some() || self.native.updating() {
                return Err(Error::InvalidState);
            }
            state.error = None;
            state.completion = Some(completion);
        }
        if let Err(error) = operation() {
            self.operation.lock().unwrap().completion.take();
            return Err(error);
        }
        Ok(())
    }
    pub fn append(&self, bytes: Vec<u8>, completion: Completion) -> Result<(), Error> {
        if bytes.len() > MAX_APPEND_BYTES {
            return Err(Error::QuotaExceeded);
        }
        self.admit(completion, || self.native.append(&bytes))
    }
    pub fn remove(&self, start: f64, end: f64, completion: Completion) -> Result<(), Error> {
        if start < 0. || start.is_nan() || end.is_nan() || end <= start {
            return Err(Error::Type);
        }
        let start = timestamp(start)?;
        let end = if end == f64::INFINITY {
            u64::MAX
        } else {
            timestamp(end)?
        };
        self.admit(completion, || self.native.remove(start, end))
    }
    pub fn abort(&self) -> Result<(), Error> {
        self.check()?.require_open()?;
        let pending = {
            let mut operation = self.operation.lock().unwrap();
            let pending = operation.completion.is_some();
            if pending {
                operation.cancelled_end_events += 1;
            }
            pending
        };
        if let Err(error) = self.native.abort() {
            if pending {
                let mut operation = self.operation.lock().unwrap();
                operation.cancelled_end_events = operation.cancelled_end_events.saturating_sub(1);
            }
            return Err(error);
        }
        self.cancel();
        Ok(())
    }
    pub fn updating(&self) -> bool {
        self.operation.lock().unwrap().completion.is_some() || self.native.updating()
    }
    pub fn buffered(&self) -> Vec<Range<f64>> {
        if self.removed.load(Ordering::Acquire) {
            vec![]
        } else {
            self.native.buffered()
        }
    }
    pub fn active(&self) -> bool {
        self.source.upgrade().is_some_and(|source| {
            !self.removed.load(Ordering::Acquire) && source.native.active(&self.native)
        })
    }
    pub fn mode(&self) -> AppendMode {
        if self.native.mode() == 1 {
            AppendMode::Sequence
        } else {
            AppendMode::Segments
        }
    }
    pub fn set_mode(&self, mode: AppendMode) -> Result<(), Error> {
        self.check()?;
        if self.updating() {
            return Err(Error::InvalidState);
        }
        if mode == AppendMode::Sequence && self.timestamp_offset() < 0.0 {
            return Err(Error::NotSupported);
        }
        self.native.set_mode(match mode {
            AppendMode::Segments => 0,
            AppendMode::Sequence => 1,
        })
    }
    pub fn timestamp_offset(&self) -> f64 {
        self.native.time(0)
    }
    pub fn set_timestamp_offset(&self, value: f64) -> Result<(), Error> {
        // Generated sequence timestamps still use an unsigned group start in
        // the native parser. Negative offsets are supported and tested for
        // timestamped segments only; refuse the unsupported combination.
        if value < 0.0 && self.mode() == AppendMode::Sequence {
            return Err(Error::NotSupported);
        }
        self.set_time(0, value)
    }
    pub fn append_window_start(&self) -> f64 {
        self.native.time(1)
    }
    pub fn set_append_window_start(&self, value: f64) -> Result<(), Error> {
        self.set_time(1, value)
    }
    pub fn append_window_end(&self) -> f64 {
        self.native.time(2)
    }
    pub fn set_append_window_end(&self, value: f64) -> Result<(), Error> {
        self.set_time(2, value)
    }
    fn set_time(&self, kind: u8, value: f64) -> Result<(), Error> {
        self.check()?;
        if self.updating() {
            return Err(Error::InvalidState);
        }
        let time = if kind == 0 {
            if !value.is_finite() || value.abs() >= i64::MAX as f64 / 1_000_000_000. {
                return Err(Error::Type);
            }
            ((value * 1_000_000_000.).round() as i64) as u64
        } else if kind == 2 && value == f64::INFINITY {
            u64::MAX
        } else {
            timestamp(value)?
        };
        self.native.set_time(kind, time)
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn timestamp(value: f64) -> Result<u64, Error> {
    if !value.is_finite() || value < 0. || value >= u64::MAX as f64 / 1_000_000_000. {
        Err(Error::Type)
    } else {
        Ok((value * 1_000_000_000.).round() as u64)
    }
}
fn reserve(counter: &AtomicUsize, limit: usize) -> Result<(), Error> {
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current >= limit {
            return Err(Error::QuotaExceeded);
        }
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(()),
            Err(actual) => current = actual,
        }
    }
}
fn intersect(left: &[Range<f64>], right: &[Range<f64>]) -> Vec<Range<f64>> {
    let mut result = vec![];
    for a in left {
        for b in right {
            let start = a.start.max(b.start);
            let end = a.end.min(b.end);
            if start < end {
                result.push(start..end);
            }
        }
    }
    result
}

#[derive(Clone, Copy)]
enum Control {
    State(bool),
    Seek(f64),
    Rate(f64),
    Settings,
    Shutdown,
}
struct PlayerState {
    paused: bool,
    muted: bool,
    volume: f64,
    rate: f64,
    position: f64,
    failed: bool,
}
impl Default for PlayerState {
    fn default() -> Self {
        Self {
            paused: true,
            muted: false,
            volume: 1.,
            rate: 1.,
            position: 0.,
            failed: false,
        }
    }
}
struct Playback {
    source: Arc<Source>,
    callback: GenericCallback<PlayerEvent>,
    commands: mpsc::SyncSender<Control>,
    stop: AtomicBool,
    state: Mutex<PlayerState>,
    generation: u64,
}
impl Playback {
    fn admit(&self, command: Control) -> Result<(), PlayerError> {
        if self.stop.load(Ordering::Acquire) || self.state.lock().unwrap().failed {
            return Err(PlayerError::Backend("MediaSource player is closed".into()));
        }
        self.commands
            .try_send(command)
            .map_err(|_| PlayerError::Backend("MediaSource control queue is full or closed".into()))
    }
}
struct MsePlayer {
    id: usize,
    shared: Arc<Playback>,
}
impl Player for MsePlayer {
    fn play(&self) -> Result<(), PlayerError> {
        self.shared.admit(Control::State(false))?;
        self.shared.state.lock().unwrap().paused = false;
        Ok(())
    }
    fn pause(&self) -> Result<(), PlayerError> {
        self.shared.admit(Control::State(true))?;
        self.shared.state.lock().unwrap().paused = true;
        Ok(())
    }
    fn paused(&self) -> bool {
        self.shared.state.lock().unwrap().paused
    }
    fn can_resume(&self) -> bool {
        !self.shared.stop.load(Ordering::Acquire)
    }
    fn stop(&self) -> Result<(), PlayerError> {
        self.pause()
    }
    fn seek(&self, time: f64) -> Result<(), PlayerError> {
        if !time.is_finite() || time < 0. {
            return Err(PlayerError::SeekOutOfRange);
        }
        self.shared.admit(Control::Seek(time))
    }
    fn seekable(&self) -> Vec<Range<f64>> {
        let duration = self.shared.source.duration();
        if duration.is_finite() {
            if duration > 0. {
                vec![0.0..duration]
            } else {
                vec![]
            }
        } else {
            self.shared
                .source
                .live_range
                .lock()
                .unwrap()
                .clone()
                .map(|range| vec![range])
                .unwrap_or_else(|| self.buffered())
        }
    }
    fn set_mute(&self, muted: bool) -> Result<(), PlayerError> {
        self.shared.state.lock().unwrap().muted = muted;
        let _ = self.shared.commands.try_send(Control::Settings);
        Ok(())
    }
    fn muted(&self) -> bool {
        self.shared.state.lock().unwrap().muted
    }
    fn set_volume(&self, volume: f64) -> Result<(), PlayerError> {
        if !volume.is_finite() {
            return Err(PlayerError::Backend("Invalid media volume".into()));
        }
        self.shared.state.lock().unwrap().volume = volume.clamp(0., 1.);
        let _ = self.shared.commands.try_send(Control::Settings);
        Ok(())
    }
    fn volume(&self) -> f64 {
        self.shared.state.lock().unwrap().volume
    }
    fn set_input_size(&self, _: u64) -> Result<(), PlayerError> {
        Err(PlayerError::Backend(
            "MediaSource accepts typed SourceBuffer segments".into(),
        ))
    }
    fn set_seekable(&self, _: bool) -> Result<(), PlayerError> {
        Ok(())
    }
    fn set_download_buffering_enabled(&self, _: bool) -> Result<(), PlayerError> {
        Ok(())
    }
    fn set_playback_rate(&self, rate: f64) -> Result<(), PlayerError> {
        if !rate.is_finite() || rate <= 0. || rate > 16. {
            return Err(PlayerError::Backend("Unsupported media rate".into()));
        }
        self.shared.admit(Control::Rate(rate))?;
        self.shared.state.lock().unwrap().rate = rate;
        Ok(())
    }
    fn playback_rate(&self) -> f64 {
        self.shared.state.lock().unwrap().rate
    }
    fn push_data(&self, _: Vec<u8>) -> Result<(), PlayerError> {
        Err(PlayerError::BufferPushFailed)
    }
    fn end_of_stream(&self) -> Result<(), PlayerError> {
        self.shared
            .source
            .end_of_stream(None)
            .map_err(|_| PlayerError::EOSFailed)
    }
    fn buffered(&self) -> Vec<Range<f64>> {
        self.shared.source.buffered()
    }
    fn set_stream(&self, _: &MediaStreamId, _: bool) -> Result<(), PlayerError> {
        Err(PlayerError::SetStreamFailed)
    }
    fn render_use_gl(&self) -> bool {
        false
    }
    fn set_audio_track(&self, index: i32, enabled: bool) -> Result<(), PlayerError> {
        if index != 0 {
            return Err(PlayerError::SetTrackFailed);
        }
        self.set_mute(!enabled)
    }
    fn set_video_track(&self, index: i32, _: bool) -> Result<(), PlayerError> {
        if index == 0 {
            Ok(())
        } else {
            Err(PlayerError::SetTrackFailed)
        }
    }
}
impl MediaInstance for MsePlayer {
    fn get_id(&self) -> usize {
        self.id
    }
    fn mute(&self, value: bool) -> Result<(), MediaInstanceError> {
        self.set_mute(value).map_err(|_| MediaInstanceError)
    }
    fn suspend(&self) -> Result<(), MediaInstanceError> {
        self.pause().map_err(|_| MediaInstanceError)
    }
    fn resume(&self) -> Result<(), MediaInstanceError> {
        self.play().map_err(|_| MediaInstanceError)
    }
}
impl Drop for MsePlayer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        let _ = self.shared.commands.try_send(Control::Shutdown);
        if self.shared.source.generation.load(Ordering::Acquire) == self.shared.generation {
            self.shared.source.cancelled();
        }
    }
}

struct FrameBytes(Arc<Vec<u8>>);
impl video::Buffer for FrameBytes {
    fn to_vec(&self) -> Option<video::VideoFrameData> {
        Some(video::VideoFrameData::Raw(self.0.clone()))
    }
}

fn playback(
    shared: &Arc<Playback>,
    renderer: Option<Renderer>,
    commands: mpsc::Receiver<Control>,
) -> Result<(), String> {
    let (output, _pipe) = crate::playback_output()?;
    let allow_fake = output.starts_with("fakesink");
    let native = MsePipeline::new(&shared.source.native, &output)?;
    let pipeline = &native.pipeline;
    let volume = pipeline.volume().ok_or("Missing native MSE volume")?;
    let audio = pipeline
        .sink("audio")
        .ok_or("Missing native MSE audio sink")?;
    let video = pipeline
        .sink("video")
        .ok_or("Missing native MSE video sink")?;
    let mut paused = true;
    let mut rate = 1.;
    let mut metadata = false;
    let mut dimensions = (0, 0);
    let mut announced = None;
    let mut last_position = None;
    let mut last_duration = f64::NAN;
    let mut pending_seek: Option<(f64, Instant, bool, bool)> = None;
    let mut output_reported = false;
    let mut ended = false;
    pipeline.state(PAUSED)?;
    if shared.source.native.ready() != 1 {
        return Err("Native MediaSource did not attach".into());
    }
    shared.source.opened();
    while !shared.stop.load(Ordering::Acquire) {
        shared.source.native.dispatch_events();
        for _ in 0..CONTROL_CAPACITY {
            let Ok(command) = commands.try_recv() else {
                break;
            };
            match command {
                Control::Shutdown => return Ok(()),
                Control::State(value) => {
                    paused = value;
                    pipeline.state(if value { PAUSED } else { PLAYING })?;
                    announced = None;
                    if !value {
                        ended = false;
                    }
                }
                Control::Seek(time) => {
                    pipeline.state(PAUSED)?;
                    if !pipeline.seek(time, rate) {
                        return Err("Native MediaSource seek failed".into());
                    }
                    pending_seek = Some((time, Instant::now(), false, false));
                    ended = false;
                    if !paused {
                        pipeline.state(PLAYING)?;
                    }
                    announced = None;
                }
                Control::Rate(value) => {
                    rate = value;
                    let position = pipeline.position().unwrap_or(0.);
                    if !pipeline.seek(position, rate) {
                        return Err("Native MediaSource rate change failed".into());
                    }
                }
                Control::Settings => {}
            }
        }
        let (level, muted) = {
            let state = shared.state.lock().unwrap();
            (state.volume, state.muted)
        };
        volume.set(level, muted);
        if let Some(error) = pipeline.error() {
            shared.state.lock().unwrap().failed = true;
            return Err(error);
        }
        let (audio_tracks, video_tracks) = native.tracks();
        let sample = if !metadata || pending_seek.is_some() {
            video.sample(true).or_else(|| video.sample(false))
        } else {
            video.sample(false)
        };
        if let Some(sample) = sample {
            let width = sample.integer("width").unwrap_or(0);
            let height = sample.integer("height").unwrap_or(0);
            if width > 0 && height > 0 && width <= 8192 && height <= 8192 {
                dimensions = (width, height);
                if let Some(pending) = pending_seek.as_mut() {
                    pending.3 = true;
                }
                if let Some(renderer) = &renderer {
                    if let Some(bytes) = sample.bytes(64 * 1024 * 1024) {
                        if bytes.len() == width as usize * height as usize * 4 {
                            if let Some(frame) = video::VideoFrame::new(
                                width,
                                height,
                                Arc::new(FrameBytes(Arc::new(bytes))),
                            ) {
                                renderer.lock().unwrap().render(frame);
                                let _ = shared.callback.send(PlayerEvent::VideoFrameUpdated);
                            }
                        }
                    }
                }
            }
        }
        if pending_seek.is_some() && audio.sample(true).is_some() {
            if let Some(pending) = pending_seek.as_mut() {
                pending.2 = true;
            }
        }
        while audio.sample(false).is_some() {}
        if audio_tracks > 0 && !output_reported && pipeline.prerolled() {
            if let Some(factory) = pipeline.audio_output(allow_fake)? {
                crate::diagnostics::record(
                    "audio-output",
                    Some(&factory),
                    if allow_fake {
                        "Explicit test audio output; playback is intentionally inaudible."
                    } else {
                        "Native adaptive audio output opened; audibility depends on the system mixer."
                    },
                );
                output_reported = true;
            }
        }
        let ready = native.ready();
        let previous = shared.source.media_ready.swap(ready, Ordering::AcqRel);
        let duration = shared.source.duration();
        if !metadata
            && ready >= 1
            && (audio_tracks > 0 || video_tracks > 0)
            && pipeline.prerolled()
            && (video_tracks == 0 || dimensions.0 > 0)
        {
            let _ = shared.callback.send(PlayerEvent::MetadataUpdated(Metadata {
                duration: duration
                    .is_finite()
                    .then(|| Duration::from_secs_f64(duration)),
                width: dimensions.0 as u32,
                height: dimensions.1 as u32,
                format: "GStreamer MSE".into(),
                is_seekable: true,
                video_tracks: if video_tracks > 0 {
                    vec!["Video".into()]
                } else {
                    vec![]
                },
                audio_tracks: if audio_tracks > 0 {
                    vec!["Audio".into()]
                } else {
                    vec![]
                },
                is_live: duration == f64::INFINITY,
                title: None,
            }));
            metadata = true;
        }
        if previous != ready {
            let _ = shared.callback.send(if ready >= 3 {
                PlayerEvent::EnoughData
            } else {
                PlayerEvent::NeedData
            });
            announced = None;
        }
        if metadata && duration.to_bits() != last_duration.to_bits() {
            last_duration = duration;
            let _ = shared.callback.send(PlayerEvent::DurationChanged(
                duration
                    .is_finite()
                    .then(|| Duration::from_secs_f64(duration)),
            ));
        }
        if let Some((target, started, have_audio, have_video)) = pending_seek {
            if (audio_tracks == 0 || have_audio)
                && (video_tracks == 0 || have_video)
                && ready >= 2
                && pipeline.prerolled()
            {
                pending_seek = None;
                let _ = shared.callback.send(PlayerEvent::SeekDone(target));
                announced = None;
            } else if started.elapsed() > Duration::from_secs(30) {
                return Err("MediaSource seek timed out while awaiting actual samples".into());
            }
        }
        let playing = if paused {
            0
        } else if ready < 3 {
            1
        } else {
            2
        };
        if metadata && pending_seek.is_none() && announced != Some(playing) {
            let _ = shared
                .callback
                .send(PlayerEvent::StateChanged(match playing {
                    0 => PlaybackState::Paused,
                    1 => PlaybackState::Buffering,
                    _ => PlaybackState::Playing,
                }));
            announced = Some(playing);
        }
        if metadata && pending_seek.is_none() && !ended {
            if let Some(position) = pipeline.position() {
                if last_position.is_none_or(|previous: f64| (position - previous).abs() >= 0.01) {
                    last_position = Some(position);
                    shared.state.lock().unwrap().position = position;
                    let _ = shared.callback.send(PlayerEvent::PositionChanged(position));
                }
            }
        }
        let eos =
            metadata && (audio_tracks == 0 || audio.eos()) && (video_tracks == 0 || video.eos());
        if !paused
            && !ended
            && (pipeline.eos() || eos)
            && shared.source.ready_state() == ReadyState::Ended
        {
            ended = true;
            paused = true;
            {
                let mut state = shared.state.lock().unwrap();
                state.paused = true;
                if duration.is_finite() {
                    state.position = duration;
                }
            }
            if duration.is_finite() {
                last_position = Some(duration);
                let _ = shared.callback.send(PlayerEvent::PositionChanged(duration));
            }
            let _ = shared.callback.send(PlayerEvent::EndOfStream);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
