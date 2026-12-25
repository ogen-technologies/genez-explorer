//! Real Linux audio/video using installed GStreamer 1.x libraries.
//!
//! The adapter implements the already-cached Servo media contracts and loads
//! the stable C ABI at runtime. No dummy audio sink/player is substituted when
//! a device, decoder, library, or plugin is missing: errors reach Servo.
mod capabilities;
mod decoder;
mod diagnostics;
mod ffi;
pub mod mse;
mod player;
mod sink;
mod source;
#[cfg(test)]
mod tests;
mod unsupported;

pub use diagnostics::{take_diagnostics, MediaDiagnostic};

use servo_base::generic_channel::GenericCallback;
use servo_media::{Backend, BackendInit, SupportsMediaType};
use servo_media_audio::context::{AudioContext, AudioContextOptions};
use servo_media_audio::decoder::AudioDecoder;
use servo_media_audio::sink::AudioSinkError;
use servo_media_audio::{AudioBackend, AudioStreamReader};
use servo_media_player::{audio, context::PlayerGLContext, video, Player, PlayerEvent, StreamType};
use servo_media_streams::capture::MediaTrackConstraintSet;
use servo_media_streams::device_monitor::{MediaDeviceInfo, MediaDeviceMonitor};
use servo_media_streams::{MediaOutput, MediaSocket, MediaStreamId, MediaStreamType};
use servo_media_traits::{BackendMsg, ClientContextId, MediaInstance};
use servo_media_webrtc::{WebRtcController, WebRtcSignaller};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc, Mutex, Weak,
};

/// Conservative by design. A paused or buffering player still holds its
/// playback permit, including while its media thread is shutting down.
pub fn media_in_use() -> bool {
    player::ACTIVE_PLAYERS.load(Ordering::Acquire) != 0
        || sink::ACTIVE_SINKS.load(Ordering::Acquire) != 0
}

type Instance = Weak<Mutex<dyn MediaInstance>>;
type Instances = Arc<Mutex<HashMap<ClientContextId, Vec<Instance>>>>;
pub struct GStreamerBackend {
    instances: Instances,
    sender: Arc<Mutex<mpsc::Sender<BackendMsg>>>,
}

/// Library/plugin availability only. A physical output device is opened lazily
/// when a page starts audio, and cannot be promised by a startup capability.
pub fn available() -> bool {
    ffi::Api::get().is_ok_and(|api| {
        [
            "appsrc",
            "appsink",
            "decodebin",
            "audioconvert",
            "audioresample",
            "rawaudioparse",
        ]
        .iter()
        .all(|name| api.has_factory(name))
            && if AUDIO_PIPE.get().is_some() {
                api.has_factory("fdsink")
            } else {
                output_sink().is_ok()
            }
    })
}
pub fn backend_name() -> &'static str {
    if available() {
        "gstreamer-native"
    } else {
        "unavailable"
    }
}

type AudioPipe = fn() -> Result<std::os::fd::OwnedFd, String>;
static AUDIO_PIPE: std::sync::OnceLock<AudioPipe> = std::sync::OnceLock::new();

pub fn install_pcm_output(open: AudioPipe) -> Result<(), String> {
    AUDIO_PIPE
        .set(open)
        .map_err(|_| "PCM channel already installed".into())
}

/// Retain the write end until after GStreamer has stopped its streaming threads.
fn playback_output() -> Result<(String, Option<std::os::fd::OwnedFd>), String> {
    use std::os::fd::AsRawFd;
    if let Some(open) = AUDIO_PIPE.get() {
        let pipe = open()?;
        let output = format!(
            "audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved ! fdsink sync=true fd={}",
            pipe.as_raw_fd()
        );
        return Ok((output, Some(pipe)));
    }
    Ok((output_sink()?, None))
}

/// Only fixed factory names are accepted, never an injected pipeline string.
/// `fakesink` requires an explicit opt-in and is for unattended tests alone.
pub fn output_sink() -> Result<String, String> {
    let name = std::env::var("GENEZ_AUDIO_SINK").unwrap_or_else(|_| "autoaudiosink".into());
    if !matches!(
        name.as_str(),
        "autoaudiosink" | "pulsesink" | "pipewiresink" | "alsasink" | "fakesink"
    ) {
        return Err("GENEZ_AUDIO_SINK must name autoaudiosink, pulsesink, pipewiresink, alsasink or explicit test fakesink".into());
    }
    if !ffi::Api::get()?.has_factory(&name) {
        return Err(format!("Missing GStreamer audio output plugin: {name}"));
    }
    Ok(if name == "fakesink" {
        "fakesink sync=true".into()
    } else {
        name
    })
}
impl BackendInit for GStreamerBackend {
    fn init() -> Box<dyn Backend> {
        let instances: Instances = Arc::new(Mutex::new(HashMap::new()));
        let (sender, receive) = mpsc::channel();
        let registry = instances.clone();
        // AudioContext Drop waits for its shutdown ACK. Drain this separate
        // control channel and never acquire a media-instance mutex here.
        std::thread::Builder::new()
            .name("genez-media-lifecycle".into())
            .spawn(move || {
                while let Ok(BackendMsg::Shutdown {
                    context,
                    id: _,
                    tx_ack,
                }) = receive.recv()
                {
                    let mut registry = registry.lock().unwrap();
                    if let Some(instances) = registry.get_mut(&context) {
                        instances.retain(|instance| instance.strong_count() > 0);
                        if instances.is_empty() {
                            registry.remove(&context);
                        }
                    }
                    let _ = tx_ack.send(());
                }
            })
            .expect("Unable to start media lifecycle thread");
        Box::new(Self {
            instances,
            sender: Arc::new(Mutex::new(sender)),
        })
    }
}
impl GStreamerBackend {
    fn register<T: MediaInstance + 'static>(&self, id: &ClientContextId, instance: Arc<Mutex<T>>) {
        let instance: Arc<Mutex<dyn MediaInstance>> = instance;
        let mut instances = self.instances.lock().unwrap();
        // Players have no backend shutdown message. Repeated media loads and
        // navigations must not retain their dead Weak handles or context keys.
        instances.retain(|_, instances| {
            instances.retain(|instance| instance.strong_count() > 0);
            !instances.is_empty()
        });
        instances
            .entry(*id)
            .or_default()
            .push(Arc::downgrade(&instance));
    }
    fn each(&self, id: &ClientContextId, callback: impl Fn(&dyn MediaInstance)) {
        // Snapshot before entering instance methods: callbacks/teardown may
        // unregister media instances without inverting the registry lock.
        let instances = self
            .instances
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_default();
        for instance in instances
            .into_iter()
            .filter_map(|instance| instance.upgrade())
        {
            callback(&*instance.lock().unwrap());
        }
    }
}
impl Backend for GStreamerBackend {
    fn create_player(
        &self,
        id: &ClientContextId,
        _: StreamType,
        callback: GenericCallback<PlayerEvent>,
        renderer: Option<Arc<Mutex<dyn video::VideoFrameRenderer>>>,
        audio_renderer: Option<Arc<Mutex<dyn audio::AudioRenderer>>>,
        _: Box<dyn PlayerGLContext>,
    ) -> Arc<Mutex<dyn Player>> {
        let player = Arc::new(Mutex::new(player::NativePlayer::new(callback, renderer)));
        if audio_renderer.is_some() {
            // Servo's current MediaElementAudioSourceNode stores all decoded
            // PCM without a bound. Refuse that unsupported route explicitly;
            // oscillator/buffer/decoder WebAudio and HTML playback stay native.
            player.lock().unwrap().reject_audio_routing();
        }
        self.register(id, player.clone());
        player
    }
    fn create_audio_context(
        &self,
        id: &ClientContextId,
        options: AudioContextOptions,
    ) -> Result<Arc<Mutex<AudioContext>>, AudioSinkError> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let context = Arc::new(Mutex::new(AudioContext::new::<Self>(
            NEXT.fetch_add(1, Ordering::Relaxed),
            id,
            self.sender.clone(),
            options,
        )?));
        self.register(id, context.clone());
        Ok(context)
    }
    fn can_play_type(&self, media_type: &str) -> SupportsMediaType {
        let Ok(api) = ffi::Api::get() else {
            return SupportsMediaType::No;
        };
        capabilities::can_play_type(&api, media_type)
    }
    fn mute(&self, id: &ClientContextId, value: bool) {
        self.each(id, |instance| {
            let _ = instance.mute(value);
        });
    }
    fn suspend(&self, id: &ClientContextId) {
        self.each(id, |instance| {
            let _ = instance.suspend();
        });
    }
    fn resume(&self, id: &ClientContextId) {
        self.each(id, |instance| {
            let _ = instance.resume();
        });
    }
    // Capture/WebRTC are deliberately outside this playback adapter. No device
    // is enumerated, opened, or advertised as successfully captured.
    fn create_audioinput_stream(&self, _: MediaTrackConstraintSet) -> Option<MediaStreamId> {
        None
    }
    fn create_videoinput_stream(&self, _: MediaTrackConstraintSet) -> Option<MediaStreamId> {
        None
    }
    fn get_device_monitor(&self) -> Box<dyn MediaDeviceMonitor> {
        Box::new(NoDevices)
    }
    fn create_audiostream(&self) -> MediaStreamId {
        MediaStreamId::new()
    }
    fn create_videostream(&self) -> MediaStreamId {
        MediaStreamId::new()
    }
    fn create_stream_output(&self) -> Box<dyn MediaOutput> {
        Box::new(unsupported::NoOutput)
    }
    fn create_stream_and_socket(
        &self,
        _: MediaStreamType,
    ) -> (Box<dyn MediaSocket>, MediaStreamId) {
        (Box::new(unsupported::NoSocket), MediaStreamId::new())
    }
    fn create_webrtc(&self, signaller: Box<dyn WebRtcSignaller>) -> WebRtcController {
        WebRtcController::new::<Self>(signaller)
    }
}
struct NoDevices;
impl MediaDeviceMonitor for NoDevices {
    fn enumerate_devices(&self) -> Option<Vec<MediaDeviceInfo>> {
        Some(vec![])
    }
}
impl AudioBackend for GStreamerBackend {
    type Sink = sink::NativeSink;
    fn make_sink() -> Result<Self::Sink, AudioSinkError> {
        Ok(sink::NativeSink::new())
    }
    fn make_decoder() -> Box<dyn AudioDecoder> {
        Box::new(decoder::NativeDecoder)
    }
    fn make_streamreader(
        _: MediaStreamId,
        _: f32,
    ) -> Result<Box<dyn AudioStreamReader + Send>, AudioSinkError> {
        Err(AudioSinkError::Backend(
            "MediaStream audio routing is not supported by this adapter".into(),
        ))
    }
}
