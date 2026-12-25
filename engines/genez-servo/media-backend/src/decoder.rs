#![forbid(unsafe_code)]
use crate::ffi::{Api, SourceCallbacks, PLAYING};
use crate::source::Source;
use servo_media_audio::decoder::{
    AudioDecoder, AudioDecoderCallbacks, AudioDecoderError, AudioDecoderOptions,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct NativeDecoder;
impl AudioDecoder for NativeDecoder {
    fn decode(
        &self,
        data: Vec<u8>,
        callbacks: AudioDecoderCallbacks,
        options: Option<AudioDecoderOptions>,
    ) {
        let callbacks = Arc::new(callbacks);
        let failed = callbacks.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("genez-audio-decode".into())
            .spawn(move || {
                let result = decode(data, &callbacks, options.unwrap_or_default());
                if let Err(error) = result {
                    callbacks.error(AudioDecoderError::Backend(error));
                }
            })
        {
            failed.error(AudioDecoderError::Backend(error.to_string()));
        }
    }
}
fn decode(
    data: Vec<u8>,
    callbacks: &AudioDecoderCallbacks,
    options: AudioDecoderOptions,
) -> Result<(), String> {
    if !options.sample_rate.is_finite() || !(8000. ..=192000.).contains(&options.sample_rate) {
        return Err("Unsupported decoder sample rate".into());
    }
    let api = Api::get()?;
    let pipeline = api.pipeline(&format!(
        "appsrc name=source stream-type=seekable format=bytes ! decodebin ! \
        audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,rate={} ! \
        appsink name=decoded sync=false max-buffers=16 drop=false",
        options.sample_rate as u32
    ))?;
    let source = pipeline.source()?;
    let sink = pipeline.sink("decoded").ok_or("Missing decoder output")?;
    let spool = Arc::new(Source::new().map_err(|error| error.to_string())?);
    spool.append(&data)?;
    spool.finish();
    source.size(data.len() as u64);
    let read = spool.clone();
    let seek = spool.clone();
    source.callbacks(SourceCallbacks {
        need: Box::new(move |length| read.read(length)),
        seek: Box::new(move |offset| seek.seek(offset)),
    });
    pipeline.state(PLAYING)?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    let mut total = 0_usize;
    while Instant::now() < deadline {
        if let Some(error) = pipeline.error() {
            return Err(error);
        }
        let mut received = false;
        while let Some(sample) = sink.sample(false) {
            received = true;
            let channels = sample
                .integer("channels")
                .filter(|channels| (1..=32).contains(channels))
                .ok_or("Invalid decoded channel count")? as usize;
            if !ready {
                callbacks.ready(channels as u32);
                ready = true;
            }
            let bytes = sample
                .bytes(8 * 1024 * 1024)
                .ok_or("Invalid decoded audio buffer")?;
            total = total
                .checked_add(bytes.len())
                .ok_or("Decoded audio too large")?;
            if total > 64 * 1024 * 1024 {
                return Err("Decoded audio exceeds 64 MiB".into());
            }
            if bytes.len() % (channels * 4) != 0 {
                return Err("Incomplete decoded PCM frame".into());
            }
            let mut planes = vec![Vec::with_capacity(bytes.len() / (channels * 4)); channels];
            for frame in bytes.chunks_exact(channels * 4) {
                for (index, channel) in planes.iter_mut().enumerate() {
                    let offset = index * 4;
                    channel.push(f32::from_le_bytes(
                        frame[offset..offset + 4].try_into().unwrap(),
                    ));
                }
            }
            for (channel, samples) in planes.into_iter().enumerate() {
                callbacks.progress(Box::new(samples), channel as u32);
            }
        }
        if sink.eos() {
            if !ready {
                return Err("Media has no decodable audio stream".into());
            }
            callbacks.eos();
            return Ok(());
        }
        if !received {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Err("Audio decoding exceeded its 20 second deadline".into())
}
