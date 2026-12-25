//! Commands preserve FIFO order under pressure. The hot presentation path
//! sends fixed-size values, leaving the writer thread to encode one JSONL line.
use super::{MESSAGE_LIMIT, RESPONSE_TIMEOUT};
use genez_application::{InputModifiers, MouseButton, PointerAction};
use genez_gpu::channel::WriteSignal;
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::{self, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const DEFERRED_WRITES: usize = 64;
const DEFERRED_BYTES: usize = 16 * 1024 * 1024;
const REALTIME_LINE: usize = 256;

#[derive(serde::Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub(super) enum RealtimeCommand {
    // serde_json::Value widened f32 coordinates to f64. Retain exactly that
    // wire representation, including fractional points and scrolling.
    Pointer {
        id: u64,
        tab: u64,
        x: f64,
        y: f64,
        action: PointerAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        button: Option<MouseButton>,
        #[serde(skip_serializing_if = "Option::is_none")]
        modifiers: Option<InputModifiers>,
    },
    Wheel {
        id: u64,
        tab: u64,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        smooth: bool,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    Scroll {
        id: u64,
        tab: u64,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    SeekRoot {
        id: u64,
        tab: u64,
        position: f64,
    },
    BeginFrame {
        id: u64,
        sequence: u64,
    },
    SnapshotGpu {
        id: u64,
        tab: u64,
        epoch: u64,
    },
    SnapshotRaw {
        id: u64,
        tab: u64,
        live: bool,
    },
    SnapshotDelta {
        id: u64,
        tab: u64,
        base_id: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        scroll_y: Option<i32>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        scroll_patches: bool,
    },
}

pub(super) enum CommandLine {
    Realtime(RealtimeCommand),
    // Wipe even if the writer disconnects with credentials still queued.
    Encoded(Zeroizing<Vec<u8>>),
}

impl CommandLine {
    pub(super) fn encode(value: &Value) -> Result<Self, String> {
        let mut bytes =
            Zeroizing::new(serde_json::to_vec(value).map_err(|_| "Commande Servo invalide.")?);
        if bytes.len() > MESSAGE_LIMIT {
            return Err("Commande Servo supérieure à 8 Mio.".into());
        }
        bytes.push(b'\n');
        Ok(Self::Encoded(bytes))
    }
    fn budget(&self) -> usize {
        match self {
            Self::Realtime(_) => REALTIME_LINE,
            Self::Encoded(b) => b.len(),
        }
    }
    pub(super) fn write(&self, output: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Encoded(bytes) => output.write_all(bytes),
            Self::Realtime(request) => {
                let mut line = [0u8; REALTIME_LINE];
                let mut buffer = line.as_mut_slice();
                serde_json::to_writer(&mut buffer, request)?;
                buffer.write_all(b"\n")?;
                let used = REALTIME_LINE - buffer.len();
                output.write_all(&line[..used])
            }
        }
    }
}

/// The pipe writer runs independently of the response reader.
pub(super) struct PendingWriter {
    sender: SyncSender<CommandLine>,
    pub(super) waiting: WriteSignal,
    pending: VecDeque<(CommandLine, Instant)>,
    bytes: usize,
}

impl PendingWriter {
    pub(super) fn new(sender: SyncSender<CommandLine>) -> Self {
        Self {
            sender,
            waiting: WriteSignal::default(),
            pending: VecDeque::new(),
            bytes: 0,
        }
    }
    pub(super) fn write(&mut self, value: &Value) -> Result<(), String> {
        self.enqueue(CommandLine::encode(value)?)
    }
    pub(super) fn realtime(&mut self, value: RealtimeCommand) -> Result<(), String> {
        self.enqueue(CommandLine::Realtime(value))
    }
    pub(super) fn enqueue(&mut self, line: CommandLine) -> Result<(), String> {
        let now = Instant::now();
        self.flush(now)?;
        let size = line.budget();
        if self.pending.len() >= DEFERRED_WRITES || self.bytes + size > DEFERRED_BYTES {
            return Err("Volume des commandes Servo en attente supérieur à la limite.".into());
        }
        if self.pending.is_empty() {
            match self.waiting.try_send(&self.sender, line) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(line)) => self.pending.push_back((line, now)),
                Err(TrySendError::Disconnected(_)) => {
                    return Err("Entrée du processus Servo fermée.".into())
                }
            }
        } else {
            self.pending.push_back((line, now));
        }
        self.bytes += size;
        Ok(())
    }

    pub(super) fn flush(&mut self, now: Instant) -> Result<(), String> {
        while let Some((line, since)) = self.pending.pop_front() {
            if now.duration_since(since) > RESPONSE_TIMEOUT {
                return Err("Servo n’accepte plus les commandes depuis cinq secondes.".into());
            }
            let size = line.budget();
            match self.waiting.try_send(&self.sender, line) {
                Ok(()) => self.bytes -= size,
                Err(TrySendError::Full(line)) => {
                    self.pending.push_front((line, since));
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Err("Entrée du processus Servo fermée.".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn accepts_input(&self) -> bool {
        self.pending.is_empty()
    }
}

pub(super) fn write_broker(
    sender: &SyncSender<CommandLine>,
    value: &Value,
    stop: &AtomicBool,
) -> Result<(), String> {
    let mut bytes = CommandLine::encode(value)?;
    let started = Instant::now();
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        match sender.try_send(bytes) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Full(pending)) => bytes = pending,
            Err(TrySendError::Disconnected(_)) => {
                return Err("Entrée du processus Servo fermée.".into());
            }
        }
        if started.elapsed() > RESPONSE_TIMEOUT {
            return Err("Servo n’accepte plus la réponse du courtier depuis cinq secondes.".into());
        }
        // This is the broker worker, never the GUI or the response pump.
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{mpsc, Arc};

    fn line(command: CommandLine) -> Vec<u8> {
        let mut bytes = Vec::new();
        command.write(&mut bytes).unwrap();
        assert_eq!(bytes.pop(), Some(b'\n'));
        assert!(!bytes.contains(&b'\n'));
        bytes
    }

    #[test]
    fn fixed_frame_lines_match_the_protocol_even_with_maximum_ids() {
        let id = u64::MAX;
        let tab = id - 1;
        let sequence = id - 2;
        let epoch = id - 3;
        for (request, expected) in [
            (
                RealtimeCommand::Wheel {
                    id,
                    tab,
                    x: 1.5,
                    y: 2.5,
                    dx: 0.0,
                    dy: 96.0,
                    smooth: false,
                },
                json!({"command":"wheel","id":id,"tab":tab,"x":1.5,"y":2.5,"dx":0.0,"dy":96.0}),
            ),
            (
                RealtimeCommand::BeginFrame { id, sequence },
                json!({"command":"begin_frame","id":id,"sequence":sequence}),
            ),
            (
                RealtimeCommand::SnapshotGpu { id, tab, epoch },
                json!({"command":"snapshot_gpu","id":id,"tab":tab,"epoch":epoch}),
            ),
            (
                RealtimeCommand::SnapshotRaw {
                    id,
                    tab,
                    live: true,
                },
                json!({"command":"snapshot_raw","id":id,"tab":tab,"live":true}),
            ),
            (
                RealtimeCommand::SnapshotDelta {
                    id,
                    tab,
                    base_id: None,
                    scroll_y: None,
                    scroll_patches: false,
                },
                json!({"command":"snapshot_delta","id":id,"tab":tab,"base_id":null}),
            ),
            (
                RealtimeCommand::SnapshotDelta {
                    id,
                    tab,
                    base_id: Some(sequence),
                    scroll_y: Some(-23),
                    scroll_patches: false,
                },
                json!({"command":"snapshot_delta","id":id,"tab":tab,"base_id":sequence,"scroll_y":-23}),
            ),
            (
                RealtimeCommand::SnapshotDelta {
                    id,
                    tab,
                    base_id: Some(sequence),
                    scroll_y: Some(i32::MIN),
                    scroll_patches: true,
                },
                json!({"command":"snapshot_delta","id":id,"tab":tab,"base_id":sequence,"scroll_y":i32::MIN,"scroll_patches":true}),
            ),
        ] {
            let bytes = line(CommandLine::Realtime(request));
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
        }
    }

    #[test]
    fn full_native_pipe_defers_commands_and_recovers_in_the_original_order() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut writer = PendingWriter::new(sender);
        writer
            .write(&json!({"id":1,"command":"pointer","action":"down"}))
            .unwrap();
        assert!(!writer.waiting.take());
        writer
            .realtime(RealtimeCommand::BeginFrame { id: 2, sequence: 4 })
            .unwrap();
        writer
            .write(&json!({"id":3,"command":"resize","width":1440,"height":900}))
            .unwrap();
        assert!(!writer.accepts_input());
        assert!(writer.waiting.take());
        assert!(!writer.waiting.take());
        for expected in 1..=3 {
            let command: Value =
                serde_json::from_slice(&line(receiver.try_recv().unwrap())).unwrap();
            assert_eq!(command["id"], expected);
            writer.flush(Instant::now()).unwrap();
        }
        assert!(writer.accepts_input());
        assert_eq!(writer.bytes, 0);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn native_pipe_congestion_has_a_fixed_deadline_and_a_distinct_closed_error() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let mut writer = PendingWriter::new(sender);
        writer.write(&json!({"id":1})).unwrap();
        writer.write(&json!({"id":2})).unwrap();
        let started = writer.pending.front().unwrap().1;
        for elapsed in [1, 2, 4] {
            writer
                .flush(started + Duration::from_secs(elapsed))
                .unwrap();
            assert_eq!(writer.pending.front().unwrap().1, started);
        }
        let error = writer.flush(started + Duration::from_secs(6)).unwrap_err();
        assert!(error.contains("cinq secondes"));

        let (sender, receiver) = mpsc::sync_channel(1);
        let mut writer = PendingWriter::new(sender);
        drop(receiver);
        assert!(writer
            .write(&json!({"id":1}))
            .unwrap_err()
            .contains("fermée"));
    }

    #[test]
    fn broker_waits_off_the_response_pump_for_temporary_pipe_congestion() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .send(CommandLine::encode(&json!(1)).unwrap())
            .unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stop = stopped.clone();
        let worker = thread::spawn(move || {
            write_broker(
                &sender,
                &json!({"id":2,"command":"resource_response"}),
                &worker_stop,
            )
        });
        assert_eq!(line(receiver.recv().unwrap()), b"1");
        let command: Value = serde_json::from_slice(&line(
            receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
        ))
        .unwrap();
        assert_eq!(command["id"], 2);
        worker.join().unwrap().unwrap();

        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .send(CommandLine::encode(&json!(1)).unwrap())
            .unwrap();
        stopped.store(true, Ordering::Release);
        write_broker(&sender, &json!({"id":3}), &stopped).unwrap();
        assert_eq!(line(receiver.try_recv().unwrap()), b"1");
        assert!(receiver.try_recv().is_err());
    }
}
