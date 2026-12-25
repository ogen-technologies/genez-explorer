#[cfg(feature = "native-media")]
mod audio;
mod site_service;
use std::collections::VecDeque;
use std::io::{self, BufRead, Read, Write};
use std::sync::mpsc;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use genez_domain::security::SecuritySettings;
use genez_gpu::{
    DisplayLease,
    channel::{Channel, GpuResponse, WriteSignal},
};
use genez_servo::protocol::{Event, MAX_MESSAGE_BYTES, Request};
use genez_servo::runtime::{LoopMessage, ServoActor, Waker};

const MAX_PENDING_EVENTS: usize = 128;
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024 + 4096;
const OUTPUT_DEADLINE: Duration = Duration::from_secs(5);

enum ImageResult {
    Pixels(Event),
    Surface(GpuResponse),
}
impl ImageResult {
    fn bytes(&self) -> usize {
        match self {
            Self::Pixels(event) => event.queued_bytes(),
            Self::Surface(_) => 4096,
        }
    }
    fn write(&self, channel: &Channel) -> io::Result<()> {
        match self {
            Self::Surface(packet) => packet.write(channel),
            Self::Pixels(event) => {
                let pixels = match event {
                    Event::FrameRaw { rgba, .. } => rgba.as_slice(),
                    Event::FrameDelta { rgba, .. } => &**rgba,
                    _ => return Err(io::Error::other("Not an image result")),
                };
                channel.send_parts(event, pixels, &[])
            }
        }
    }
}
#[derive(Default)]
struct ImageBacklog {
    pending: VecDeque<ImageResult>,
    waiting: WriteSignal,
    bytes: usize,
}
impl ImageBacklog {
    fn push(&mut self, result: ImageResult) -> io::Result<()> {
        let bytes = result.bytes();
        if self.pending.len() >= 4 || self.bytes.saturating_add(bytes) > MAX_PENDING_BYTES {
            return Err(io::Error::other(
                "Image backlog exceeded its bounded capacity",
            ));
        }
        self.bytes += bytes;
        self.pending.push_back(result);
        Ok(())
    }
    fn flush(&mut self, sender: &mpsc::SyncSender<ImageResult>) -> io::Result<()> {
        while let Some(result) = self.pending.pop_front() {
            let bytes = result.bytes();
            match self.waiting.try_send(sender, result) {
                Ok(()) => self.bytes -= bytes,
                Err(mpsc::TrySendError::Full(result)) => {
                    self.pending.push_front(result);
                    break;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "Image writer closed",
                    ));
                }
            }
        }
        Ok(())
    }
}

type ImageBootstrap = (Option<Channel>, Option<Result<DisplayLease, String>>);

fn bootstrap_image_channel() -> io::Result<ImageBootstrap> {
    let Some(channel) = Channel::from_inherited_env("GENEZ_IMAGE_FD")? else {
        return Ok((None, None));
    };
    channel.set_write_timeout(Some(OUTPUT_DEADLINE))?;
    let mut display = None;
    if std::env::var("GENEZ_GPU_BOOTSTRAP").as_deref() == Ok("1") {
        channel.set_read_timeout(Some(OUTPUT_DEADLINE))?;
        let bootstrap = channel.recv_bounded(128, 0, 1);
        channel.set_read_timeout(None)?;
        match bootstrap {
            Ok(mut packet)
                if packet
                    .header
                    .get("event")
                    .and_then(serde_json::Value::as_str)
                    == Some("gpu_device")
                    && packet.payload.is_empty()
                    && packet.fds.len() == 1 =>
            {
                let fd = packet.fds.pop().expect("validated render descriptor");
                let device = genez_gpu::device_id(std::os::fd::AsFd::as_fd(&fd))
                    .map_err(io::Error::other)?;
                if std::env::var("GENEZ_GPU_MINOR").as_deref() != Ok(&device.minor.to_string()) {
                    return Err(io::Error::other("Unexpected GPU bootstrap device"));
                }
                display = Some(DisplayLease::from_render_node(fd));
            }
            Ok(_) => display = Some(Err("Invalid host GPU bootstrap".into())),
            Err(error) => return Err(error),
        }
    }
    Ok((Some(channel), display))
}

/// No pipe I/O takes place on the Servo owner thread. Modern clients route
/// pixels through ImageBacklog independently; legacy clients retain bounded
/// stdout frame transport. Only blocked control results pause command intake.
#[derive(Default)]
struct OutputBacklog {
    events: VecDeque<Event>,
    bytes: usize,
    waiting: WriteSignal,
}

/// The writer releases a slot at receive time. A pending redraw can
/// be the only event capable of scheduling the next command from the host.
fn slot_available(waiting: &WriteSignal, owner: &mpsc::SyncSender<LoopMessage>) -> bool {
    if waiting.take() {
        // A full inbox already guarantees that the owner will run.
        let _ = owner.try_send(LoopMessage::Wake);
        return true;
    }
    false
}

impl OutputBacklog {
    fn extend(&mut self, events: impl IntoIterator<Item = Event>) -> io::Result<()> {
        for event in events {
            let superseded = self
                .events
                .iter()
                .position(|queued| match (&event, queued) {
                    (Event::FrameInterest { .. }, Event::FrameInterest { .. }) => true,
                    (Event::Cursor { tab, .. }, Event::Cursor { tab: previous, .. }) => {
                        tab == previous
                    }
                    (
                        Event::MediaStatus { kind, .. },
                        Event::MediaStatus { kind: previous, .. },
                    ) => kind == previous,
                    _ => false,
                });
            if let Some(index) = superseded
                && let Some(previous) = self.events.remove(index)
            {
                self.bytes = self.bytes.saturating_sub(previous.queued_bytes());
            }
            if let Event::Frame { tab } = &event
                && self
                    .events
                    .iter()
                    .any(|queued| matches!(queued, Event::Frame { tab: old } if old == tab))
            {
                continue;
            }
            let bytes = event.queued_bytes();
            while self.events.len() >= MAX_PENDING_EVENTS
                || self.bytes.saturating_add(bytes) > MAX_PENDING_BYTES
            {
                if event.is_discardable() {
                    break;
                }
                let Some(index) = self.events.iter().position(Event::is_discardable) else {
                    return Err(io::Error::other(
                        "Servo output backlog exceeded its bounded capacity",
                    ));
                };
                if let Some(discarded) = self.events.remove(index) {
                    self.bytes = self.bytes.saturating_sub(discarded.queued_bytes());
                }
            }
            if self.events.len() < MAX_PENDING_EVENTS
                && self.bytes.saturating_add(bytes) <= MAX_PENDING_BYTES
            {
                self.bytes += bytes;
                self.events.push_back(event);
            }
        }
        Ok(())
    }

    fn flush(&mut self, sender: &mpsc::SyncSender<Event>) -> io::Result<()> {
        while let Some(event) = self.events.pop_front() {
            let bytes = event.queued_bytes();
            let sent = self.waiting.try_send(sender, event);
            match sent {
                Ok(()) => self.bytes = self.bytes.saturating_sub(bytes),
                Err(mpsc::TrySendError::Full(event)) => {
                    self.events.push_front(event);
                    break;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "Servo output writer closed",
                    ));
                }
            }
        }
        Ok(())
    }

    fn has_request_results(&self) -> bool {
        self.events.iter().any(|event| !event.is_telemetry())
    }
}

fn worker_settings() -> Result<SecuritySettings, Box<dyn std::error::Error>> {
    let settings = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] if !genez_sandbox::PRODUCTION => SecuritySettings::default(),
        [flag] if flag == "--broker-worker" => match std::env::var("GENEZ_SERVO_SETTINGS") {
            Ok(json) if json.len() <= 16 * 1024 => serde_json::from_str(&json)?,
            Ok(_) => return Err("GENEZ_SERVO_SETTINGS exceeds 16 KiB".into()),
            Err(std::env::VarError::NotPresent) => SecuritySettings::default(),
            Err(error) => return Err(error.into()),
        },
        [flag, path] if flag == "--settings" && !genez_sandbox::PRODUCTION => {
            serde_json::from_slice(&std::fs::read(path)?)?
        }
        _ => {
            return Err(
                "Usage: genez-servo [--broker-worker | --settings security-settings.json]".into(),
            );
        }
    };
    Ok(settings)
}

const COMMAND_SCRATCH: usize = 512;

/// Reuse small allocations only. Keep malformed data and credentials out of
/// both diagnostics and subsequent commands, including on truncated input.
fn read_command(input: &mut impl BufRead, bytes: &mut Vec<u8>) -> (LoopMessage, bool) {
    use zeroize::Zeroize;
    let read = input
        .take((MAX_MESSAGE_BYTES + 2) as u64)
        .read_until(b'\n', bytes);
    let result = match read {
        Ok(0) => (LoopMessage::EndOfInput, true),
        Ok(_) if bytes.len() > MAX_MESSAGE_BYTES + 1 || bytes.last() != Some(&b'\n') => (
            LoopMessage::InputError("Oversized or truncated JSONL command".into()),
            true,
        ),
        Ok(_) => match serde_json::from_slice::<Request>(bytes) {
            Ok(request) => (LoopMessage::Request(request), false),
            Err(error) => (
                LoopMessage::InputError(format!(
                    "Invalid JSONL command at column {}",
                    error.column()
                )),
                false,
            ),
        },
        Err(error) => (LoopMessage::InputError(error.to_string()), true),
    };
    bytes.zeroize();
    if bytes.capacity() > 16 * 1024 {
        *bytes = Vec::with_capacity(COMMAND_SCRATCH);
    }
    result
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{} {}", env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--worker-contract") {
        println!("{}", genez_sandbox::build_contract());
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--worker-protocol") {
        println!("{}", genez_worker::PROTOCOL);
        return Ok(());
    }
    let bootstrap = Channel::from_inherited_env("GENEZ_BOOTSTRAP_FD")?;
    let probe = std::env::args().nth(1).as_deref() == Some("--sandbox-probe");
    // The trusted launcher supplies settings and exactly one device. Never
    // read page commands or activate the site channel until the final seal.
    let Some((image_channel, display)) = genez_sandbox::enter_servo(
        bootstrap.is_some(),
        || {
            if let Some(channel) = bootstrap {
                let ready = serde_json::json!({
                    "ready": genez_worker::Role::Servo.token(true),
                    "production": genez_sandbox::PRODUCTION,
                });
                channel.send_parts(&ready, &[], &[])?;
            }
            if probe {
                return Ok(None);
            }
            let (image_channel, gpu_display) = bootstrap_image_channel()?;
            let display = ServoActor::prepare_display(image_channel.is_some(), gpu_display)
                .map_err(io::Error::other)?;
            Ok(Some((image_channel, display)))
        },
        genez_gpu::channel::seal_gpu_bootstrap,
    )?
    else {
        return Ok(());
    };
    #[cfg(feature = "native-media")]
    audio::install()?;
    site_service::install()?;
    let (sender, receiver) = mpsc::sync_channel(64);
    let mut actor = ServoActor::with_display(worker_settings()?, Waker(sender.clone()), display)
        .map_err(io::Error::other)?;
    let input_sender = sender.clone();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut input = stdin.lock();
        let mut scratch = Vec::with_capacity(COMMAND_SCRATCH);
        loop {
            let (message, end) = read_command(&mut input, &mut scratch);
            let eof = matches!(message, LoopMessage::EndOfInput);
            if input_sender.send(message).is_err() || eof {
                break;
            }
            if end {
                let _ = input_sender.send(LoopMessage::EndOfInput);
                break;
            }
        }
    });
    let mut image_output = ImageBacklog::default();
    let (image_sender, image_results) = if let Some(channel) = image_channel {
        let reader = channel.try_clone()?;
        let image_input = sender.clone();
        std::thread::spawn(move || {
            loop {
                // Reject pixel payloads before reading a single byte of the body.
                match reader.recv_bounded(4096, 0, genez_gpu::MAX_SLOTS) {
                    Ok(packet) => {
                        if image_input.send(LoopMessage::Image(packet)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = image_input.send(LoopMessage::InputError(format!(
                            "Private image channel: {error}"
                        )));
                        break;
                    }
                }
            }
        });
        let (tx, rx) = mpsc::sync_channel::<ImageResult>(1);
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let wake = sender.clone();
        let waiting = image_output.waiting.clone();
        std::thread::spawn(move || {
            let result = (|| -> io::Result<()> {
                while let Ok(image) = rx.recv() {
                    slot_available(&waiting, &wake);
                    image.write(&channel)?;
                }
                Ok(())
            })();
            let _ = result_tx.send(result);
            let _ = wake.try_send(LoopMessage::Wake);
        });
        (Some(tx), Some(result_rx))
    } else {
        (None, None)
    };
    let (output_sender, output_receiver) = mpsc::sync_channel::<Event>(1);
    let (writer_result_sender, writer_result_receiver) = mpsc::sync_channel(1);
    let written_packets = Arc::new(AtomicU64::new(0));
    let writer_progress = written_packets.clone();
    let mut output = OutputBacklog::default();
    let waiting = output.waiting.clone();
    let (resume, available) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = (|| -> io::Result<()> {
            let stdout = io::stdout();
            while let Ok(event) = output_receiver.recv() {
                if slot_available(&waiting, &sender) {
                    // The owner may be deliberately paused before reading its
                    // command inbox. A full inbox must not delay this wake.
                    let _ = resume.try_send(());
                }
                // Do not hold stdout's process-global lock while waiting for
                // work: a native diagnostic on another Servo thread must not
                // deadlock the engine before it can produce that work.
                let mut output = stdout.lock();
                event.write_packet(&mut output)?;
                output.flush()?;
                writer_progress.fetch_add(1, Ordering::Release);
            }
            Ok(())
        })();
        let _ = writer_result_sender.send(result);
        let _ = sender.try_send(LoopMessage::Wake);
    });
    let mut congested_since: Option<Instant> = None;
    let mut last_written_packets = 0;
    let mut running = true;
    while running {
        match writer_result_receiver.try_recv() {
            Ok(result) => {
                result?;
                return Err("Servo stdout writer stopped unexpectedly".into());
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err("Servo stdout writer terminated without a result".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        actor.spin();
        if let Some(results) = &image_results {
            match results.try_recv() {
                Ok(result) => {
                    result?;
                    return Err("Servo image writer stopped unexpectedly".into());
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err("Servo image writer terminated".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        while let Some(event) = actor.pop_event() {
            if image_sender.is_some()
                && matches!(event, Event::FrameRaw { .. } | Event::FrameDelta { .. })
            {
                image_output.push(ImageResult::Pixels(event))?;
            } else {
                output.extend([event])?;
            }
        }
        while let Some(packet) = actor.pop_image() {
            image_output.push(ImageResult::Surface(packet))?;
        }
        if let Some(sender) = &image_sender {
            image_output.flush(sender)?;
        }
        output.flush(&output_sender)?;
        let progress = written_packets.load(Ordering::Acquire);
        if progress != last_written_packets {
            congested_since = None;
            last_written_packets = progress;
        }
        if output.has_request_results() {
            let since = congested_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= OUTPUT_DEADLINE {
                return Err("Servo stdout writer stalled for five seconds".into());
            }
            // Request results exert backpressure; disposable diagnostics alone
            // must never prevent the capture that acknowledges a dirty frame.
            // A free slot normally arrives in microseconds. Keep the previous
            // one-millisecond ceiling for housekeeping and writer failures.
            let _ = available.recv_timeout(Duration::from_millis(1));
            continue;
        }
        congested_since = None;
        match receiver.recv_timeout(actor.poll_interval()) {
            Ok(LoopMessage::Request(request)) => running = actor.handle(request),
            Ok(LoopMessage::Image(packet)) => actor.image_message(packet),
            Ok(LoopMessage::InputError(message)) => actor.error(None, None, message),
            Ok(LoopMessage::EndOfInput) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                running = false
            }
            Ok(LoopMessage::Wake) | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    while let Some(event) = actor.pop_event() {
        if image_sender.is_some()
            && matches!(event, Event::FrameRaw { .. } | Event::FrameDelta { .. })
        {
            image_output.push(ImageResult::Pixels(event))?;
        } else {
            output.extend([event])?;
        }
    }
    while let Some(packet) = actor.pop_image() {
        image_output.push(ImageResult::Surface(packet))?;
    }
    let deadline = Instant::now() + OUTPUT_DEADLINE;
    while !output.events.is_empty() || !image_output.pending.is_empty() {
        output.flush(&output_sender)?;
        if let Some(sender) = &image_sender {
            image_output.flush(sender)?;
        }
        if Instant::now() >= deadline {
            return Err("Servo stdout writer did not drain before shutdown".into());
        }
        if !output.events.is_empty() || !image_output.pending.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    drop(output_sender);
    drop(image_sender);
    writer_result_receiver.recv_timeout(OUTPUT_DEADLINE)??;
    if let Some(results) = image_results {
        results.recv_timeout(OUTPUT_DEADLINE)??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_reader_reuses_small_storage_and_rejects_truncated_lines_without_echo() {
        let mut input = &b"{\"id\":1,\"command\":\"ping\"}\n{\"id\":2,\"command\":\"private-value\"}\n{\"id\":3,\"command\":\"ping\"}"[..];
        let mut scratch = Vec::with_capacity(COMMAND_SCRATCH);
        let address = scratch.as_ptr();
        assert!(matches!(
            read_command(&mut input, &mut scratch),
            (LoopMessage::Request(Request { id: 1, .. }), false)
        ));
        assert!(scratch.is_empty());
        assert_eq!(scratch.as_ptr(), address);
        let (LoopMessage::InputError(message), false) = read_command(&mut input, &mut scratch)
        else {
            panic!("malformed command expected")
        };
        assert!(!message.contains("private-value"));
        assert!(matches!(
            read_command(&mut input, &mut scratch),
            (LoopMessage::InputError(_), true)
        ));
        assert!(matches!(
            read_command(&mut input, &mut scratch),
            (LoopMessage::EndOfInput, true)
        ));
        let mut large = vec![b' '; 32 * 1024];
        large.extend_from_slice(b"{\"id\":4,\"command\":\"ping\"}\n");
        assert!(matches!(
            read_command(&mut large.as_slice(), &mut scratch),
            (LoopMessage::Request(Request { id: 4, .. }), false)
        ));
        assert_eq!(scratch.capacity(), COMMAND_SCRATCH);
    }

    #[test]
    fn high_frequency_cursor_and_media_updates_keep_only_the_latest_state_without_blocking_capture()
    {
        let mut backlog = OutputBacklog::default();
        for index in 0..10_000 {
            backlog
                .extend([
                    Event::Cursor {
                        tab: 1,
                        cursor: if index % 2 == 0 { "pointer" } else { "text" },
                    },
                    Event::MediaStatus {
                        kind: "audio-output",
                        factory: Some("pulsesink".into()),
                        detail: format!("output {index}"),
                    },
                ])
                .unwrap();
            assert_eq!(backlog.events.len(), 2);
            assert!(!backlog.has_request_results());
            assert_eq!(
                backlog.bytes,
                backlog
                    .events
                    .iter()
                    .map(Event::queued_bytes)
                    .sum::<usize>()
            );
        }
        assert!(matches!(
            backlog.events.front(),
            Some(Event::Cursor { cursor: "text", .. })
        ));
        assert!(
            matches!(backlog.events.back(), Some(Event::MediaStatus { detail, .. }) if detail == "output 9999")
        );
    }

    #[test]
    fn image_writer_requests_a_wake_only_when_a_frame_was_deferred() {
        let (tx, rx) = mpsc::sync_channel(1);
        let (wake, inbox) = mpsc::sync_channel(1);
        let mut pending = ImageBacklog::default();
        let busy = |id| {
            ImageResult::Surface(GpuResponse::Busy {
                id,
                tab: 2,
                epoch: 3,
            })
        };
        pending.push(busy(1)).unwrap();
        pending.flush(&tx).unwrap();
        slot_available(&pending.waiting, &wake);
        assert!(inbox.try_recv().is_err());
        pending.push(busy(2)).unwrap();
        pending.flush(&tx).unwrap();
        assert_eq!(pending.pending.len(), 1);
        assert!(matches!(
            rx.recv().unwrap(),
            ImageResult::Surface(GpuResponse::Busy { id: 1, .. })
        ));
        slot_available(&pending.waiting, &wake);
        assert!(matches!(inbox.try_recv(), Ok(LoopMessage::Wake)));
        pending.flush(&tx).unwrap();
        assert!(matches!(
            rx.recv().unwrap(),
            ImageResult::Surface(GpuResponse::Busy { id: 2, .. })
        ));
        slot_available(&pending.waiting, &wake);
        assert!(inbox.try_recv().is_err());
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn a_blocked_redraw_resumes_when_the_stdout_slot_is_released() {
        let (tx, rx) = mpsc::sync_channel(1);
        let (wake, inbox) = mpsc::sync_channel(1);
        tx.send(Event::Pong { id: 1 }).unwrap();
        let mut pending = OutputBacklog::default();
        pending.extend([Event::Frame { tab: 1 }]).unwrap();
        pending.flush(&tx).unwrap();
        assert!(!pending.has_request_results());
        assert!(matches!(rx.try_recv(), Ok(Event::Pong { .. })));
        slot_available(&pending.waiting, &wake);
        assert!(matches!(inbox.try_recv(), Ok(LoopMessage::Wake)));
        pending.flush(&tx).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Frame { tab: 1 })));
        slot_available(&pending.waiting, &wake);
        assert!(inbox.try_recv().is_err());
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn repeated_frame_notifications_cannot_starve_the_command_that_paints_them() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(Event::Pong { id: 1 }).unwrap();
        let mut pending = OutputBacklog::default();
        for _ in 0..10_000 {
            pending.extend([Event::Frame { tab: 1 }]).unwrap();
            pending.flush(&sender).unwrap();
            assert_eq!(pending.events.len(), 1);
            assert!(
                !pending.has_request_results(),
                "A capture command must still be admitted"
            );
        }
        pending.extend([Event::Accepted { id: 2, tab: 1 }]).unwrap();
        assert!(pending.has_request_results());
        drop(receiver);
    }

    #[test]
    fn full_output_channel_retains_raw_frame_and_request_acknowledgement() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(Event::Pong { id: 1 }).unwrap();
        let mut pending = OutputBacklog::default();
        pending
            .extend([
                Event::FrameRaw {
                    id: 2,
                    tab: 3,
                    width: 1,
                    height: 1,
                    byte_len: 4,
                    format: "rgba8",
                    rgba: vec![0, 1, 2, 255],
                },
                Event::Accepted { id: 3, tab: 3 },
            ])
            .unwrap();
        pending.flush(&sender).unwrap();
        assert_eq!(pending.events.len(), 2);
        assert!(matches!(receiver.recv().unwrap(), Event::Pong { id: 1 }));
        pending.flush(&sender).unwrap();
        assert!(matches!(
            receiver.recv().unwrap(),
            Event::FrameRaw { id: 2, .. }
        ));
        pending.flush(&sender).unwrap();
        assert!(matches!(
            receiver.recv().unwrap(),
            Event::Accepted { id: 3, .. }
        ));
        assert!(pending.events.is_empty());
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn diagnostic_flood_is_bounded_and_cannot_discard_request_results() {
        let mut pending = OutputBacklog::default();
        pending
            .extend((0..MAX_PENDING_EVENTS * 3).map(|_| Event::Console {
                tab: None,
                level: "info".into(),
                message: "diagnostic".into(),
            }))
            .unwrap();
        assert_eq!(pending.events.len(), MAX_PENDING_EVENTS);
        pending
            .extend([Event::Accepted { id: 77, tab: 1 }])
            .unwrap();
        assert_eq!(pending.events.len(), MAX_PENDING_EVENTS);
        assert!(matches!(
            pending.events.back(),
            Some(Event::Accepted { id: 77, .. })
        ));
        assert!(pending.bytes <= MAX_PENDING_BYTES);
    }

    #[test]
    fn a_resource_burst_cannot_discard_the_only_redraw_notification() {
        let mut pending = OutputBacklog::default();
        pending.extend([Event::Frame { tab: 1 }]).unwrap();
        pending
            .extend((0..MAX_PENDING_EVENTS * 2).map(|_| Event::Console {
                tab: None,
                level: "info".into(),
                message: "network diagnostic".into(),
            }))
            .unwrap();
        pending.extend([Event::Accepted { id: 7, tab: 1 }]).unwrap();
        assert!(
            pending
                .events
                .iter()
                .any(|event| matches!(event, Event::Frame { tab: 1 }))
        );

        let mut full = OutputBacklog::default();
        full.extend((0..MAX_PENDING_EVENTS).map(|_| Event::Console {
            tab: None,
            level: "info".into(),
            message: "diagnostic".into(),
        }))
        .unwrap();
        full.extend([Event::Frame { tab: 1 }]).unwrap();
        assert!(matches!(full.events.back(), Some(Event::Frame { tab: 1 })));
        assert_eq!(full.events.len(), MAX_PENDING_EVENTS);
    }
}
