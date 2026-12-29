use super::*;
use servo_media_audio::context::RealTimeAudioContextOptions;
use servo_media_audio::decoder::AudioDecoderCallbacksBuilder;
use std::time::{Duration, Instant};

fn wav() -> Vec<u8> {
    let rate = 48000_u32;
    let frames = rate;
    let data_size = frames * 2;
    let mut data = b"RIFF".to_vec();
    data.extend_from_slice(&(36 + data_size).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16_u32.to_le_bytes());
    data.extend_from_slice(&1_u16.to_le_bytes());
    data.extend_from_slice(&1_u16.to_le_bytes());
    data.extend_from_slice(&rate.to_le_bytes());
    data.extend_from_slice(&(rate * 2).to_le_bytes());
    data.extend_from_slice(&2_u16.to_le_bytes());
    data.extend_from_slice(&16_u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&data_size.to_le_bytes());
    for sample in 0..frames {
        let value =
            ((sample as f32 * 440. * std::f32::consts::TAU / rate as f32).sin() * 1000.) as i16;
        data.extend_from_slice(&value.to_le_bytes());
    }
    data
}
#[track_caller]
fn deadline(mut condition: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < end, "Native media deadline exceeded");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn native_audio_context_clock_advances_suspends_and_drops_with_ack() {
    assert!(
        available(),
        "Install the documented GStreamer runtime plugins"
    );
    let backend = GStreamerBackend::init();
    let context = backend
        .create_audio_context(
            &ClientContextId::build(1, 1),
            AudioContextOptions::RealTimeAudioContext(RealTimeAudioContextOptions::default()),
        )
        .unwrap();
    assert!(context.lock().unwrap().resume().is_some());
    deadline(|| context.lock().unwrap().current_time() > 0.08);
    let time = context.lock().unwrap().current_time();
    assert!(
        time < 0.5,
        "PCM ran ahead of the audio device clock: {time}"
    );
    assert!(context.lock().unwrap().suspend().is_some());
    let paused = context.lock().unwrap().current_time();
    std::thread::sleep(Duration::from_millis(80));
    assert!((context.lock().unwrap().current_time() - paused).abs() < 0.01);
    let (sent, received) = mpsc::channel();
    std::thread::spawn(move || {
        drop(context);
        sent.send(()).unwrap();
    });
    received
        .recv_timeout(Duration::from_secs(2))
        .expect("AudioContext teardown did not ACK");
}

#[test]
fn native_decoder_produces_nonzero_pcm_at_requested_rate() {
    let pcm = Arc::new(Mutex::new(Vec::new()));
    let samples = pcm.clone();
    let (sent, received) = mpsc::channel();
    let failed = sent.clone();
    let callbacks = AudioDecoderCallbacksBuilder::default()
        .ready(|channels| assert_eq!(channels, 1))
        .progress(move |buffer, channel| {
            assert_eq!(channel, 0);
            samples
                .lock()
                .unwrap()
                .extend_from_slice(buffer.as_ref().as_ref());
        })
        .error(move |error| {
            let _ = failed.send(Err(format!("{error:?}")));
        })
        .eos(move || {
            let _ = sent.send(Ok(()));
        })
        .build();
    GStreamerBackend::make_decoder().decode(
        wav(),
        callbacks,
        Some(servo_media_audio::decoder::AudioDecoderOptions {
            sample_rate: 24000.,
        }),
    );
    received
        .recv_timeout(Duration::from_secs(8))
        .unwrap()
        .unwrap();
    let pcm = pcm.lock().unwrap();
    assert!(
        (23900..=24100).contains(&pcm.len()),
        "{} decoded samples",
        pcm.len()
    );
    assert!(pcm.iter().any(|sample: &f32| sample.abs() > 0.01));
}

#[test]
fn native_player_decodes_wav_streams_seeks_pauses_and_finishes() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let received = events.clone();
    let callback =
        GenericCallback::new(move |event| received.lock().unwrap().push(event.unwrap())).unwrap();
    let player = player::NativePlayer::new(callback, None);
    // HTMLMediaElement's Fetch queue is locked until this event arrives. Feed
    // no bytes until the native appsrc requests them, matching that contract.
    deadline(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, PlayerEvent::NeedData))
    });
    let encoded = wav();
    // A data/blob URL or an ordinary HTTP 200 response does not advertise
    // upstream range support. Once fully spooled it remains locally seekable.
    player.set_seekable(false).unwrap();
    player.set_input_size(encoded.len() as u64).unwrap();
    // Multiple partial network chunks, including an initially starved appsrc.
    for bytes in encoded.chunks(4096) {
        player.push_data(bytes.to_vec()).unwrap();
    }
    player.end_of_stream().unwrap();
    deadline(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, PlayerEvent::MetadataUpdated(_)))
    });
    let expected_range = std::iter::once(0. ..1.).collect::<Vec<_>>();
    assert_eq!(player.seekable(), expected_range);
    assert_eq!(player.buffered(), expected_range);
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .all(|event| !matches!(event, PlayerEvent::Error(_))),
        "{:?}",
        events.lock().unwrap()
    );
    player.play().unwrap();
    deadline(|| {
        events.lock().unwrap().iter().any(
            |event| matches!(event, PlayerEvent::PositionChanged(position) if *position > 0.05),
        )
    });
    player.pause().unwrap();
    assert!(player.paused());
    player.seek(0.75).unwrap();
    player.set_volume(0.25).unwrap();
    player.set_mute(true).unwrap();
    assert!(player.muted());
    player.set_mute(false).unwrap();
    player.play().unwrap();
    deadline(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, PlayerEvent::EndOfStream))
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!((player.volume() - 0.25).abs() < f64::EPSILON);
    let recorded = events.lock().unwrap();
    let ended_index = recorded
        .iter()
        .position(|event| matches!(event, PlayerEvent::EndOfStream))
        .unwrap();
    assert!(recorded[ended_index + 1..]
        .iter()
        .all(|event| !matches!(event, PlayerEvent::PositionChanged(position) if *position < 1.)));
    assert!(recorded
        .iter()
        .any(|event| matches!(event, PlayerEvent::SeekDone(position) if *position == 0.75)));
    assert!(
        !recorded
            .iter()
            .any(|event| matches!(event, PlayerEvent::Error(_))),
        "{recorded:?}"
    );
    drop(recorded);
    // Playback from a genuine EOS starts a new native seek and must no longer
    // retain the final position guard from the previous playback.
    player.play().unwrap();
    deadline(|| {
        events.lock().unwrap()[ended_index + 1..].iter().any(
            |event| matches!(event, PlayerEvent::PositionChanged(position) if *position < 0.25),
        )
    });
    player.pause().unwrap();
}

#[test]
fn native_player_delivers_actual_bgra_frames_and_complete_av_metadata() {
    struct Capture(Arc<Mutex<Vec<Vec<u8>>>>);
    impl video::VideoFrameRenderer for Capture {
        fn render(&mut self, frame: video::VideoFrame) {
            assert_eq!((frame.get_width(), frame.get_height()), (160, 96));
            self.0
                .lock()
                .unwrap()
                .push(frame.get_data().as_ref().clone());
        }
    }
    let api = ffi::Api::get().unwrap();
    let encoder = api.pipeline("webmmux name=mux ! appsink name=encoded sync=false \
        videotestsrc num-buffers=12 pattern=ball ! video/x-raw,width=160,height=96,framerate=20/1 ! vp8enc deadline=1 ! queue ! mux. \
        audiotestsrc num-buffers=30 samplesperbuffer=960 ! audio/x-raw,rate=48000 ! vorbisenc ! queue ! mux.").unwrap();
    let sink = encoder.sink("encoded").unwrap();
    encoder.state(ffi::PLAYING).unwrap();
    let mut encoded = Vec::new();
    deadline(|| {
        while let Some(sample) = sink.sample(false) {
            encoded.extend(sample.bytes(8 * 1024 * 1024).unwrap());
        }
        sink.eos()
    });
    let frames = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let received = events.clone();
    let callback =
        GenericCallback::new(move |event| received.lock().unwrap().push(event.unwrap())).unwrap();
    let player = player::NativePlayer::new(
        callback,
        Some(Arc::new(Mutex::new(Capture(frames.clone())))),
    );
    player.set_input_size(encoded.len() as u64).unwrap();
    player.push_data(encoded).unwrap();
    player.end_of_stream().unwrap();
    player.play().unwrap();
    deadline(|| frames.lock().unwrap().len() >= 3);
    deadline(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, PlayerEvent::MetadataUpdated(_)))
    });
    deadline(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, PlayerEvent::EndOfStream))
    });
    std::thread::sleep(Duration::from_millis(100));
    let events = events.lock().unwrap();
    let metadata = events
        .iter()
        .find_map(|event| match event {
            PlayerEvent::MetadataUpdated(metadata) => Some(metadata),
            _ => None,
        })
        .unwrap();
    assert_eq!((metadata.width, metadata.height), (160, 96));
    assert_eq!(metadata.audio_tracks.len(), 1);
    assert_eq!(metadata.video_tracks.len(), 1);
    assert!(metadata
        .duration
        .is_some_and(|duration| !duration.is_zero()));
    let ended_index = events
        .iter()
        .position(|event| matches!(event, PlayerEvent::EndOfStream))
        .unwrap();
    // Streamed WebM can initially report the duration of a partial cluster.
    // Both encoded tracks are 600 ms long (12/20 and 30*960/48000 seconds).
    // The final duration must reach that value before the player announces EOS.
    let duration = events[..ended_index]
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::DurationChanged(value) => Some(*value),
            _ => None,
        })
        .expect("missing duration event")
        .expect("missing final duration")
        .as_secs_f64();
    assert!((duration - 0.6).abs() < 0.001, "Duration was {duration}");
    let final_position = events[..ended_index]
        .iter()
        .rev()
        .find_map(|event| match event {
            PlayerEvent::PositionChanged(position) => Some(*position),
            _ => None,
        })
        .unwrap();
    assert!(
        (final_position - duration).abs() < 0.001,
        "Playback stopped at {final_position} for a duration of {duration}: {events:?}"
    );
    assert!(events[ended_index + 1..].iter().all(
        |event| !matches!(event, PlayerEvent::PositionChanged(position) if *position < duration)
    ));
    let frames = frames.lock().unwrap();
    assert_eq!(frames[0].len(), 160 * 96 * 4);
    assert!(frames.iter().any(|frame| frame != &frames[0]));
}

#[test]
fn loading_media_in_new_contexts_prunes_dropped_instances() {
    struct Instance;
    impl MediaInstance for Instance {
        fn get_id(&self) -> usize {
            1
        }
        fn mute(&self, _: bool) -> Result<(), servo_media_traits::MediaInstanceError> {
            Ok(())
        }
        fn suspend(&self) -> Result<(), servo_media_traits::MediaInstanceError> {
            Ok(())
        }
        fn resume(&self) -> Result<(), servo_media_traits::MediaInstanceError> {
            Ok(())
        }
    }
    let (sender, _) = mpsc::channel();
    let backend = GStreamerBackend {
        instances: Default::default(),
        sender: Arc::new(Mutex::new(sender)),
    };
    for navigation in 1..=128 {
        let context = ClientContextId::build(1, navigation);
        let instance = Arc::new(Mutex::new(Instance));
        backend.register(&context, instance);
    }
    let live = Arc::new(Mutex::new(Instance));
    let context = ClientContextId::build(2, 1);
    backend.register(&context, live.clone());
    let instances = backend.instances.lock().unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[&context].len(), 1);
    assert_eq!(instances[&context][0].strong_count(), 1);
}

#[test]
fn dropping_player_with_starved_network_source_is_bounded() {
    let callback = GenericCallback::new(|_| {}).unwrap();
    let player = player::NativePlayer::new(callback, None);
    let start = Instant::now();
    drop(player);
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn silent_output_is_accepted_only_as_an_explicit_test_selection() {
    let api = ffi::Api::get().unwrap();
    let pipeline = api
        .pipeline("appsrc name=source ! fakesink name=output")
        .unwrap();
    assert!(pipeline
        .audio_output(false)
        .unwrap_err()
        .contains("silent test sink"));
    assert_eq!(
        pipeline.audio_output(true).unwrap().as_deref(),
        Some("fakesink")
    );
    let no_audio_output = api
        .pipeline("appsrc name=source ! fakesink name=video")
        .unwrap();
    assert_eq!(no_audio_output.audio_output(false).unwrap(), None);
}

#[test]
fn native_codec_queries_use_installed_decoders_and_reject_unknown_codecs() {
    let api = ffi::Api::get().unwrap();
    assert!(
        api.has_decoder("video/x-vp8"),
        "Install the VP8 decoder required by the video fixture"
    );
    assert!(!api.has_decoder("application/x-genez-unknown-codec"));
    assert_eq!(
        capabilities::can_play_type(&api, "audio/wav"),
        SupportsMediaType::Maybe
    );
    assert_eq!(
        capabilities::can_play_type(&api, "video/webm;codecs=\"vp8\""),
        SupportsMediaType::Maybe
    );
    assert_eq!(
        capabilities::can_play_type(&api, "video/webm;codecs=\"genez-unknown\""),
        SupportsMediaType::No
    );
}
