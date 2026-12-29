#![forbid(unsafe_code)]
//! Script-facing controls only admit bounded work. Every GStreamer object and
//! operation belongs to the media worker, including initialization and teardown.
use crate::ffi::{Api, AppSink, AppSource, Pipeline, SourceCallbacks, Volume, PAUSED, PLAYING};
use crate::source::Source;
use servo_base::generic_channel::GenericCallback;
use servo_media_player::metadata::Metadata;
use servo_media_player::video::{Buffer, VideoFrame, VideoFrameData, VideoFrameRenderer};
use servo_media_player::{PlaybackState, Player, PlayerError, PlayerEvent};
use servo_media_streams::MediaStreamId;
use servo_media_traits::{MediaInstance, MediaInstanceError};
use std::ops::Range;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Duration;

type Renderer = Arc<Mutex<dyn VideoFrameRenderer>>;
const MAX_PLAYERS: usize = 32;
const CONTROL_CAPACITY: usize = 16;
pub(super) static ACTIVE_PLAYERS: AtomicUsize = AtomicUsize::new(0);

struct PlayerPermit(&'static AtomicUsize);
impl PlayerPermit {
    fn acquire(counter: &'static AtomicUsize, limit: usize) -> Option<Self> {
        let mut count = counter.load(Ordering::Acquire);
        loop {
            if count >= limit {
                return None;
            }
            match counter.compare_exchange_weak(
                count,
                count + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self(counter)),
                Err(current) => count = current,
            }
        }
    }
}
impl Drop for PlayerPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct NativePlayer {
    id: usize,
    session: Result<Arc<Session>, String>,
}
struct Controls {
    paused: bool,
    ended: bool,
    muted: bool,
    volume: f64,
    rate: f64,
    seekable: bool,
    duration: Option<f64>,
    position: f64,
    input_size: Option<u64>,
    failed: Option<String>,
}
impl Default for Controls {
    fn default() -> Self {
        Self {
            paused: true,
            ended: false,
            muted: false,
            volume: 1.,
            rate: 1.,
            seekable: true,
            duration: None,
            position: 0.,
            input_size: None,
            failed: None,
        }
    }
}
#[derive(Clone, Copy)]
enum Control {
    State(bool),
    Seek(f64),
    Rate(f64),
    Settings,
    Shutdown,
}
struct Session {
    spool: Arc<Source>,
    callback: GenericCallback<PlayerEvent>,
    controls: Mutex<Controls>,
    stop: AtomicBool,
    commands: mpsc::SyncSender<Control>,
}
impl Session {
    fn admit(&self, command: Control) -> Result<(), PlayerError> {
        self.commands.try_send(command).map_err(|error| {
            PlayerError::Backend(match error {
                mpsc::TrySendError::Full(_) => "Media control queue is full".into(),
                mpsc::TrySendError::Disconnected(_) => "Media worker is closed".into(),
            })
        })
    }
    fn settings_changed(&self) {
        let _ = self.commands.try_send(Control::Settings);
    }
    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.spool.cancel();
        let _ = self.commands.try_send(Control::Shutdown);
    }
    fn fail(&self, error: String) {
        let error: String = error.chars().take(1024).collect();
        {
            let mut controls = self.controls.lock().unwrap();
            controls.failed = Some(error.clone());
            controls.paused = true;
        }
        if error.starts_with("No usable audio device:") {
            crate::diagnostics::record("audio-output-error", Some("autoaudiosink"), &error);
        } else {
            crate::diagnostics::record(
                "audio-error",
                None,
                "Native media operation failed. Check the selected audio output, session and installed codecs.",
            );
        }
        let _ = self.callback.send(PlayerEvent::Error(error));
        self.cancel();
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.spool.cancel();
    }
}

struct Worker {
    pipeline: Pipeline,
    source: AppSource,
    volume: Volume,
    video: AppSink,
    audio: AppSink,
    renderer: Option<Renderer>,
    shared: Arc<Session>,
    allow_fake: bool,
    _pipe: Option<std::os::fd::OwnedFd>,
    paused: bool,
    rate: f64,
    announced_paused: Option<bool>,
    applied_settings: Option<(f64, bool, Option<u64>)>,
    pending_seek: Option<PendingSeek>,
    audio_stream: bool,
    video_stream: bool,
}
struct PendingSeek {
    target: f64,
    audio_ready: bool,
    video_ready: bool,
}
struct FrameBytes(Arc<Vec<u8>>);
// decodebin links the input queues before their worker threads finish
// negotiating caps. Servo gets a single initial track list, so wait for both
// linked streams without delaying a file that has only one of them.
fn tracks_ready(pipeline: &Pipeline, audio: bool, video: bool) -> bool {
    (audio || video)
        && (audio || !pipeline.input_linked("audio_input"))
        && (video || !pipeline.input_linked("video_input"))
}

impl Buffer for FrameBytes {
    fn to_vec(&self) -> Option<VideoFrameData> {
        Some(VideoFrameData::Raw(self.0.clone()))
    }
}
impl Worker {
    fn new(shared: Arc<Session>, renderer: Option<Renderer>) -> Result<Self, String> {
        let callback = shared.callback.clone();
        let api = Api::get()?;
        let (output, pipe) = crate::playback_output()?;
        // GStreamer receives only bytes fetched by Servo. No URL, cookies,
        // filesystem path or page-provided pipeline string reaches decodebin.
        // Unlinked branches use async=false so audio-only/video-only content
        // can preroll without waiting for a stream that does not exist.
        let sink_async = if output == "autoaudiosink" {
            "async-handling=true"
        } else {
            "async=false"
        };
        let allow_fake = output.starts_with("fakesink");
        let pipeline = api.pipeline(&format!(
            "appsrc name=source stream-type=seekable format=bytes block=false max-bytes=262144 ! decodebin name=decoder \
             decoder. ! queue name=audio_input max-size-bytes=2097152 max-size-time=1000000000 ! audioconvert ! audioresample ! \
             audio/x-raw,format=F32LE,layout=interleaved ! volume name=volume ! tee name=decoded_audio \
             decoded_audio. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! {output} name=output {sink_async} \
             decoded_audio. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! appsink name=audio max-buffers=2 drop=true sync=true async=false \
             decoder. ! queue name=video_input max-size-bytes=16777216 max-size-time=1000000000 ! videoconvert ! video/x-raw,format=BGRA ! \
             appsink name=video max-buffers=2 drop=true sync=true async=false"))?;
        let source = pipeline.source()?;
        let video = pipeline.sink("video").ok_or("Missing video sink")?;
        let audio = pipeline
            .sink("audio")
            .ok_or("Missing audio observation sink")?;
        let volume = pipeline.volume().ok_or("Missing audio volume")?;
        let spool = shared.spool.clone();
        let read = spool.clone();
        let seek = spool.clone();
        let initial_data_requested = AtomicBool::new(false);
        let request_data = callback.clone();
        source.callbacks(SourceCallbacks {
            need: Box::new(move |requested| {
                // Servo initially locks the HTML media Fetch buffer. Its
                // NeedData handler unlocks and drains those bytes into us, so
                // request them before waiting for an initially empty spool.
                // Playback never asks Servo to stop or restart this Fetch:
                // later native seeks read the retained bounded spool directly.
                if !initial_data_requested.swap(true, Ordering::AcqRel) {
                    let _ = request_data.send(PlayerEvent::NeedData);
                }
                read.read(requested)
            }),
            seek: Box::new(move |offset| seek.seek(offset)),
        });
        Ok(Self {
            pipeline,
            source,
            volume,
            video,
            audio,
            renderer,
            shared,
            allow_fake,
            _pipe: pipe,
            paused: true,
            rate: 1.,
            announced_paused: None,
            applied_settings: None,
            pending_seek: None,
            audio_stream: false,
            video_stream: false,
        })
    }
    fn apply_settings(&mut self) {
        let settings = {
            let controls = self.shared.controls.lock().unwrap();
            (controls.volume, controls.muted, controls.input_size)
        };
        if self.applied_settings != Some(settings) {
            self.volume.set(settings.0, settings.1);
            if let Some(size) = settings.2 {
                self.source.size(size);
            }
            self.applied_settings = Some(settings);
        }
    }
    fn seek_pipeline(&mut self, time: f64, rate: f64) -> Result<(), String> {
        self.shared.spool.interrupt();
        let result = (|| {
            self.pipeline.state(PAUSED)?;
            if !self.pipeline.seek(time, rate) {
                return Err("Native media seek failed".into());
            }
            if !self.paused {
                self.pipeline.state(PLAYING)?;
            }
            Ok(())
        })();
        self.shared.spool.resume();
        if result.is_ok() {
            self.pending_seek = Some(PendingSeek {
                target: time,
                audio_ready: false,
                video_ready: false,
            });
            self.announced_paused = None;
        }
        result
    }
    fn command(&mut self, command: Control) -> Result<(), String> {
        if self.shared.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        match command {
            Control::State(paused) => {
                let ended = self.shared.controls.lock().unwrap().ended;
                if !paused && ended {
                    self.seek_pipeline(0., self.rate)?;
                    {
                        let mut controls = self.shared.controls.lock().unwrap();
                        controls.ended = false;
                        controls.position = 0.;
                    }
                }
                self.pipeline.state(if paused { PAUSED } else { PLAYING })?;
                self.paused = paused;
                self.announced_paused = None;
            }
            Control::Seek(time) => {
                self.seek_pipeline(time, self.rate)?;
                {
                    let mut controls = self.shared.controls.lock().unwrap();
                    controls.ended = false;
                    controls.position = time;
                }
            }
            Control::Rate(rate) => {
                let position = self
                    .pipeline
                    .position()
                    .unwrap_or_else(|| self.shared.controls.lock().unwrap().position);
                self.seek_pipeline(position, rate)?;
                self.rate = rate;
            }
            Control::Settings => self.apply_settings(),
            Control::Shutdown => {}
        }
        Ok(())
    }
    fn run(&mut self, commands: mpsc::Receiver<Control>) -> Result<(), String> {
        if self.shared.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        self.apply_settings();
        // Device opening can block inside a system plugin. It must never run
        // on Servo's Script thread or hold the shared controls mutex.
        if self.shared.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        self.pipeline.state(PAUSED)?;
        let mut metadata = false;
        let mut last_duration = None;
        let mut last_position = None;
        let mut last_dimensions = (0, 0);
        let mut output_reported = false;
        loop {
            let session = self.shared.clone();
            if session.stop.load(Ordering::Acquire) {
                break;
            }
            for _ in 0..CONTROL_CAPACITY {
                let Ok(command) = commands.try_recv() else {
                    break;
                };
                if matches!(command, Control::Shutdown) {
                    return Ok(());
                }
                self.command(command)?;
            }
            self.apply_settings();
            if let Some(error) = self.pipeline.error() {
                return Err(error);
            }
            let preroll = if !metadata || self.pending_seek.is_some() {
                self.video.sample(true)
            } else {
                None
            };
            if preroll.is_some() {
                if let Some(pending) = self.pending_seek.as_mut() {
                    pending.video_ready = true;
                }
            }
            let sample = preroll.or_else(|| self.video.sample(false));
            if let Some(sample) = sample {
                let width = sample.integer("width").unwrap_or(0);
                let height = sample.integer("height").unwrap_or(0);
                if width > 0 && height > 0 && width <= 8192 && height <= 8192 {
                    last_dimensions = (width, height);
                    self.video_stream = true;
                    if let Some(renderer) = &self.renderer {
                        if let Some(bytes) = sample.bytes(64 * 1024 * 1024) {
                            if bytes.len() == width as usize * height as usize * 4 {
                                if let Some(frame) = VideoFrame::new(
                                    width,
                                    height,
                                    Arc::new(FrameBytes(Arc::new(bytes))),
                                ) {
                                    renderer.lock().unwrap().render(frame);
                                    let _ = session.callback.send(PlayerEvent::VideoFrameUpdated);
                                }
                            }
                        }
                    }
                }
            }
            let channels = self.pipeline.audio_channels().unwrap_or(0);
            self.audio_stream |= channels > 0;
            if self.pending_seek.is_some() && self.audio.sample(true).is_some() {
                if let Some(pending) = self.pending_seek.as_mut() {
                    pending.audio_ready = true;
                }
            }
            if channels > 0 && !output_reported && self.pipeline.prerolled() {
                match self.pipeline.audio_output(self.allow_fake) {
                    Ok(Some(factory)) => {
                        crate::diagnostics::record(
                            "audio-output",
                            Some(&factory),
                            if self.allow_fake {
                                "Explicit test audio output; playback is intentionally inaudible."
                            } else {
                                "Native audio output opened; physical audibility depends on the system mixer and selected device."
                            },
                        );
                        output_reported = true;
                    }
                    Ok(None) => {}
                    Err(error) => return Err(error),
                }
            }
            while self.audio.sample(false).is_some() {}
            let duration = self.pipeline.duration();
            if !metadata
                && self.pipeline.prerolled()
                && tracks_ready(&self.pipeline, channels > 0, last_dimensions.0 > 0)
            {
                let seekable = session.controls.lock().unwrap().seekable || session.spool.ended();
                let _ = session
                    .callback
                    .send(PlayerEvent::MetadataUpdated(Metadata {
                        duration: duration.map(Duration::from_secs_f64),
                        width: last_dimensions.0 as u32,
                        height: last_dimensions.1 as u32,
                        format: "GStreamer".into(),
                        is_seekable: seekable,
                        video_tracks: if last_dimensions.0 > 0 {
                            vec!["Video".into()]
                        } else {
                            vec![]
                        },
                        audio_tracks: if channels > 0 {
                            vec!["Audio".into()]
                        } else {
                            vec![]
                        },
                        is_live: false,
                        title: None,
                    }));
                metadata = true;
            }
            let seek_ready = self.pending_seek.as_ref().is_some_and(|pending| {
                (self.audio_stream || self.video_stream)
                    && (!self.audio_stream || pending.audio_ready)
                    && (!self.video_stream || pending.video_ready)
            }) && self.pipeline.prerolled();
            if seek_ready {
                let pending = self.pending_seek.take().unwrap();
                // A FLUSH seek clears appsink preroll. Only a new sample from
                // every negotiated stream completes the seek. The following
                // state event is queued after SeekDone, so the DOM can finish
                // its stable-state seeking steps before learning data is ready.
                let _ = session.callback.send(PlayerEvent::SeekDone(pending.target));
                self.announced_paused = None;
            }
            let ended = session.controls.lock().unwrap().ended;
            if metadata
                && self.pending_seek.is_none()
                && !ended
                && self.pipeline.prerolled()
                && self.announced_paused != Some(self.paused)
            {
                let _ = session
                    .callback
                    .send(PlayerEvent::StateChanged(if self.paused {
                        PlaybackState::Paused
                    } else {
                        PlaybackState::Playing
                    }));
                self.announced_paused = Some(self.paused);
            }
            if metadata && duration != last_duration {
                session.controls.lock().unwrap().duration = duration;
                last_duration = duration;
                let _ = session.callback.send(PlayerEvent::DurationChanged(
                    duration.map(Duration::from_secs_f64),
                ));
            }
            if metadata && self.pending_seek.is_none() && !ended {
                if let Some(position) = self.pipeline.position() {
                    if last_position.is_none_or(|previous: f64| (position - previous).abs() >= 0.01)
                    {
                        last_position = Some(position);
                        session.controls.lock().unwrap().position = position;
                        let _ = session
                            .callback
                            .send(PlayerEvent::PositionChanged(position));
                    }
                }
            }
            // A pipeline with an unlinked branch never aggregates its
            // EOS. Observe negotiated streams after their synchronized
            // appsinks have drained all samples instead.
            let stream_eos = metadata
                && (channels == 0 || self.audio.eos())
                && (last_dimensions.0 == 0 || self.video.eos());
            let playing = !self.paused && self.pending_seek.is_none() && !ended;
            if playing && (self.pipeline.eos() || stream_eos) {
                {
                    let mut controls = session.controls.lock().unwrap();
                    controls.paused = true;
                    controls.ended = true;
                    controls.position = duration.unwrap_or(controls.position);
                }
                self.paused = true;
                self.announced_paused = Some(true);
                if let Some(duration) = duration {
                    last_position = Some(duration);
                    let _ = session
                        .callback
                        .send(PlayerEvent::PositionChanged(duration));
                }
                let _ = session.callback.send(PlayerEvent::EndOfStream);
            }
            match commands.recv_timeout(Duration::from_millis(10)) {
                Ok(Control::Shutdown) => break,
                Ok(command) => self.command(command)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.spool.cancel();
    }
}

impl NativePlayer {
    pub fn reject_audio_routing(&mut self) {
        let error =
            "MediaElementAudioSource routing is not supported by the native playback adapter";
        if let Ok(session) = &self.session {
            session.cancel();
            let _ = session.callback.send(PlayerEvent::Error(error.into()));
        }
        self.session = Err(error.into());
    }
    pub fn new(callback: GenericCallback<PlayerEvent>, renderer: Option<Renderer>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed) as usize;
        let session = Self::session(callback.clone(), renderer);
        if let Err(error) = &session {
            crate::diagnostics::record(
                "audio-error",
                None,
                "Native media player admission failed. Check the active player limit and available system resources.",
            );
            let _ = callback.send(PlayerEvent::Error(error.clone()));
        }
        Self { id, session }
    }
    fn session(
        callback: GenericCallback<PlayerEvent>,
        renderer: Option<Renderer>,
    ) -> Result<Arc<Session>, String> {
        let permit = PlayerPermit::acquire(&ACTIVE_PLAYERS, MAX_PLAYERS)
            .ok_or("Native media active-player limit reached (32)")?;
        let (sender, commands) = mpsc::sync_channel(CONTROL_CAPACITY);
        let shared = Arc::new(Session {
            spool: Arc::new(Source::new().map_err(|error| error.to_string())?),
            callback,
            controls: Mutex::new(Controls::default()),
            stop: AtomicBool::new(false),
            commands: sender,
        });
        let worker_shared = shared.clone();
        std::thread::Builder::new()
            .name("genez-media-player".into())
            .spawn(move || {
                let _permit = permit;
                if worker_shared.stop.load(Ordering::Acquire) {
                    return;
                }
                match Worker::new(worker_shared.clone(), renderer) {
                    Ok(mut worker) => {
                        if let Err(error) = worker.run(commands) {
                            // Publish the failure and cancel the source before
                            // native cleanup, which may itself wait on a plugin.
                            if !worker_shared.stop.load(Ordering::Acquire) {
                                worker_shared.fail(error);
                            }
                        }
                    }
                    Err(error) => {
                        if !worker_shared.stop.load(Ordering::Acquire) {
                            worker_shared.fail(error);
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(shared)
    }
    fn session_ref(&self) -> Result<&Session, PlayerError> {
        let session = self
            .session
            .as_ref()
            .map_err(|error| PlayerError::Backend(error.clone()))?;
        if let Some(error) = &session.controls.lock().unwrap().failed {
            return Err(PlayerError::Backend(error.clone()));
        }
        if session.stop.load(Ordering::Acquire) {
            return Err(PlayerError::Backend("Media worker is closed".into()));
        }
        Ok(session)
    }
    fn state(&self, paused: bool) -> Result<(), PlayerError> {
        let session = self.session_ref()?;
        let mut controls = session.controls.lock().unwrap();
        if controls.paused == paused && (paused || !controls.ended) {
            return Ok(());
        }
        session.admit(Control::State(paused))?;
        controls.paused = paused;
        Ok(())
    }
}
impl Player for NativePlayer {
    fn play(&self) -> Result<(), PlayerError> {
        self.state(false)
    }
    fn pause(&self) -> Result<(), PlayerError> {
        self.state(true)
    }
    fn paused(&self) -> bool {
        self.session
            .as_ref()
            .is_ok_and(|session| session.controls.lock().unwrap().paused)
    }
    fn can_resume(&self) -> bool {
        self.session_ref().is_ok()
    }
    fn stop(&self) -> Result<(), PlayerError> {
        self.pause()
    }
    fn seek(&self, time: f64) -> Result<(), PlayerError> {
        let session = self.session_ref()?;
        let controls = session.controls.lock().unwrap();
        if !controls.seekable && !session.spool.ended() {
            return Err(PlayerError::NonSeekableStream);
        }
        if !time.is_finite()
            || time < 0.
            || controls.duration.is_some_and(|duration| time > duration)
        {
            return Err(PlayerError::SeekOutOfRange);
        }
        drop(controls);
        session.admit(Control::Seek(time))
    }
    fn seekable(&self) -> Vec<Range<f64>> {
        self.session
            .as_ref()
            .ok()
            .and_then(|session| {
                let controls = session.controls.lock().unwrap();
                controls
                    .duration
                    .filter(|_| controls.seekable || session.spool.ended())
            })
            .map(|duration| std::iter::once(0. ..duration).collect())
            .unwrap_or_default()
    }
    fn set_mute(&self, muted: bool) -> Result<(), PlayerError> {
        let session = self.session_ref()?;
        session.controls.lock().unwrap().muted = muted;
        session.settings_changed();
        Ok(())
    }
    fn muted(&self) -> bool {
        self.session
            .as_ref()
            .is_ok_and(|session| session.controls.lock().unwrap().muted)
    }
    fn set_volume(&self, volume: f64) -> Result<(), PlayerError> {
        if !volume.is_finite() {
            return Err(PlayerError::Backend("Invalid media volume".into()));
        }
        let session = self.session_ref()?;
        session.controls.lock().unwrap().volume = volume.clamp(0., 1.);
        session.settings_changed();
        Ok(())
    }
    fn volume(&self) -> f64 {
        self.session
            .as_ref()
            .map_or(1., |session| session.controls.lock().unwrap().volume)
    }
    fn set_input_size(&self, size: u64) -> Result<(), PlayerError> {
        if size > crate::source::MEDIA_LIMIT {
            return Err(PlayerError::Backend("Encoded media exceeds 128 MiB".into()));
        }
        let session = self.session_ref()?;
        session.controls.lock().unwrap().input_size = Some(size);
        session.settings_changed();
        Ok(())
    }
    fn set_seekable(&self, seekable: bool) -> Result<(), PlayerError> {
        self.session_ref()?.controls.lock().unwrap().seekable = seekable;
        Ok(())
    }
    fn set_download_buffering_enabled(&self, _: bool) -> Result<(), PlayerError> {
        Ok(())
    }
    fn set_playback_rate(&self, rate: f64) -> Result<(), PlayerError> {
        if !rate.is_finite() || rate <= 0. || rate > 16. {
            return Err(PlayerError::Backend("Unsupported playback rate".into()));
        }
        let session = self.session_ref()?;
        let mut controls = session.controls.lock().unwrap();
        if controls.rate == rate {
            return Ok(());
        }
        session.admit(Control::Rate(rate))?;
        controls.rate = rate;
        Ok(())
    }
    fn playback_rate(&self) -> f64 {
        self.session
            .as_ref()
            .map_or(1., |session| session.controls.lock().unwrap().rate)
    }
    fn push_data(&self, data: Vec<u8>) -> Result<(), PlayerError> {
        self.session_ref()?
            .spool
            .append(&data)
            .map_err(PlayerError::Backend)
    }
    fn end_of_stream(&self) -> Result<(), PlayerError> {
        let session = self.session_ref()?;
        let size = session.spool.length();
        session.controls.lock().unwrap().input_size = Some(size);
        session.spool.finish();
        session.settings_changed();
        Ok(())
    }
    fn buffered(&self) -> Vec<Range<f64>> {
        if self
            .session
            .as_ref()
            .is_ok_and(|session| session.spool.ended())
        {
            self.seekable()
        } else {
            vec![]
        }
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
impl MediaInstance for NativePlayer {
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
impl Drop for NativePlayer {
    fn drop(&mut self) {
        if let Ok(session) = &self.session {
            session.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_metadata_waits_for_each_linked_stream() {
        let api = Api::get().unwrap();
        for (audio, video) in [(true, true), (true, false), (false, true)] {
            let source = |linked| if linked { "fakesrc !" } else { "" };
            let pipeline = api
                .pipeline(&format!(
                    "{} queue name=audio_input ! fakesink {} queue name=video_input ! fakesink",
                    source(audio),
                    source(video)
                ))
                .unwrap();
            assert!(!tracks_ready(&pipeline, false, false));
            assert_eq!(tracks_ready(&pipeline, true, false), !video);
            assert_eq!(tracks_ready(&pipeline, false, true), !audio);
            assert!(tracks_ready(&pipeline, audio, video));
        }
    }

    struct SuspendedWorker {
        player: NativePlayer,
        commands: mpsc::Receiver<Control>,
        shared: Arc<Session>,
        events: mpsc::Receiver<PlayerEvent>,
    }

    fn suspended_worker() -> SuspendedWorker {
        let (commands, receive) = mpsc::sync_channel(CONTROL_CAPACITY);
        let (events, observed) = mpsc::channel();
        let callback = GenericCallback::new(move |event| {
            let _ = events.send(event.unwrap());
        })
        .unwrap();
        let shared = Arc::new(Session {
            spool: Arc::new(Source::new().unwrap()),
            callback,
            controls: Mutex::new(Controls::default()),
            stop: AtomicBool::new(false),
            commands,
        });
        SuspendedWorker {
            player: NativePlayer {
                id: 1,
                session: Ok(shared.clone()),
            },
            commands: receive,
            shared,
            events: observed,
        }
    }

    #[test]
    fn stalled_native_worker_does_not_block_controls_and_congestion_is_explicit() {
        let worker = suspended_worker();
        for index in 0..CONTROL_CAPACITY {
            if index % 2 == 0 {
                worker.player.play().unwrap();
            } else {
                worker.player.pause().unwrap();
            }
        }
        assert!(
            matches!(worker.player.play(), Err(PlayerError::Backend(error)) if error.contains("queue is full"))
        );
        assert!(worker.player.paused());
        assert!(worker.player.set_playback_rate(2.).is_err());
        assert_eq!(worker.player.playback_rate(), 1.);
        // Cached settings remain admissible without entering GStreamer or
        // depending on free space in the state/seek control mailbox.
        worker.player.set_volume(0.25).unwrap();
        worker.player.set_mute(true).unwrap();
        worker.player.set_input_size(32768).unwrap();
        assert_eq!(worker.player.volume(), 0.25);
        assert!(worker.player.muted());
        assert_eq!(worker.commands.try_iter().count(), CONTROL_CAPACITY);
        assert!(worker.events.try_recv().is_err());
    }

    #[test]
    fn seek_admission_emits_no_success_and_drop_cancels_a_starved_source() {
        let worker = suspended_worker();
        worker.player.seek(0.5).unwrap();
        assert!(matches!(worker.commands.try_recv(), Ok(Control::Seek(value)) if value == 0.5));
        assert!(worker
            .events
            .recv_timeout(Duration::from_millis(20))
            .is_err());
        let source = worker.shared.spool.clone();
        let (finished, received) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = finished.send(source.read(4096));
        });
        drop(worker.player);
        assert!(worker.shared.stop.load(Ordering::Acquire));
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(1)).unwrap(),
            crate::ffi::SourceAction::End
        ));
    }

    #[test]
    fn worker_admission_limits_and_releases_native_threads() {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let mut permits = Vec::new();
        for _ in 0..MAX_PLAYERS {
            permits.push(PlayerPermit::acquire(&COUNT, MAX_PLAYERS).unwrap());
        }
        assert!(PlayerPermit::acquire(&COUNT, MAX_PLAYERS).is_none());
        permits.pop();
        permits.push(PlayerPermit::acquire(&COUNT, MAX_PLAYERS).unwrap());
        drop(permits);
        assert_eq!(COUNT.load(Ordering::Acquire), 0);
    }
}
