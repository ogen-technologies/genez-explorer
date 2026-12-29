//! A renderer receives only a write-only pipe for 48 kHz stereo S16LE.
//! The parent chooses the local output. No path, URL, codec or argument is
//! supplied by the renderer. Closing a page reaps all of its output children.
use genez_gpu::channel::{spawn_with_channels, Channel};
use std::{
    io,
    os::fd::AsFd,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const MAX_STREAMS: usize = 4;
const MAX_STARTS: usize = 12;
const WINDOW: Duration = Duration::from_secs(10);

pub(crate) struct AudioService {
    socket: Channel,
    closed: Arc<AtomicBool>,
}
impl Drop for AudioService {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let _ = self.socket.shutdown();
    }
}

struct Playback {
    child: Child,
    count: Arc<AtomicUsize>,
}
impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.count.fetch_sub(1, Ordering::AcqRel);
    }
}

fn output(pipewire: bool) -> Command {
    let mut cmd = if pipewire {
        let mut cmd = Command::new("/usr/bin/pw-cat");
        cmd.args([
            "--playback",
            "--raw",
            "--format=s16",
            "--rate=48000",
            "--channels=2",
            "--latency=30ms",
            "-",
        ]);
        cmd
    } else {
        let mut cmd = Command::new("/usr/bin/pacat");
        cmd.args([
            "--playback",
            "--raw",
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=30",
            "--client-name=Genez",
        ]);
        cmd
    };
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        cmd.env("XDG_RUNTIME_DIR", &dir);
        if !pipewire {
            cmd.env(
                "PULSE_SERVER",
                format!("unix:{}/pulse/native", Path::new(&dir).display()),
            );
        }
    }
    cmd
}

fn start_output(
    socket: &Channel,
    count: &Arc<AtomicUsize>,
    closed: &Arc<AtomicBool>,
) -> io::Result<()> {
    let mode = std::env::var("GENEZ_AUDIO_SINK").unwrap_or_default();
    let pipewire = match mode.as_str() {
        "pipewiresink" => true,
        "pulsesink" => false,
        _ => {
            Path::new("/usr/bin/pw-cat").is_file()
                && std::env::var_os("XDG_RUNTIME_DIR")
                    .is_some_and(|p| Path::new(&p).join("pipewire-0").exists())
        }
    };
    let child = spawn_with_channels(output(pipewire), [])?;
    count.fetch_add(1, Ordering::AcqRel);
    let mut playback = Playback {
        child,
        count: count.clone(),
    };
    let pipe = playback
        .child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("PCM output unavailable"))?;
    let stopping = closed.clone();
    std::thread::Builder::new()
        .name("genez-audio-wait".into())
        .spawn(move || {
            while !stopping.load(Ordering::Acquire) && matches!(playback.child.try_wait(), Ok(None))
            {
                std::thread::sleep(Duration::from_millis(200));
            }
            drop(playback);
        })?;
    socket.send_parts(&serde_json::json!({"pcm":true}), &[], &[pipe.as_fd()])
}

impl AudioService {
    pub fn start(socket: Channel) -> io::Result<Self> {
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        let channel = socket.try_clone()?;
        let closed = Arc::new(AtomicBool::new(false));
        let stopping = closed.clone();
        std::thread::Builder::new()
            .name("genez-audio".into())
            .spawn(move || {
                let count = Arc::new(AtomicUsize::new(0));
                let mut begin = Instant::now();
                let mut starts = 0;
                while let Ok(packet) = channel.recv_bounded(64, 0, 0) {
                    if packet.header != serde_json::json!({"open":"pcm"})
                        || stopping.load(Ordering::Acquire)
                        || crate::worker_launcher::require_navigation().is_err()
                    {
                        break;
                    }
                    if begin.elapsed() >= WINDOW {
                        begin = Instant::now();
                        starts = 0;
                    }
                    starts += 1;
                    if starts > MAX_STARTS {
                        break;
                    }
                    if (count.load(Ordering::Acquire) >= MAX_STREAMS
                        || start_output(&channel, &count, &stopping).is_err())
                        && channel
                            .send_parts(&serde_json::json!({"pcm":false}), &[], &[])
                            .is_err()
                    {
                        break;
                    }
                }
                stopping.store(true, Ordering::Release);
                let _ = channel.shutdown();
            })?;
        Ok(Self { socket, closed })
    }
}

#[test]
fn pcm_is_playback_only_with_fixed_program_and_format() {
    for pipewire in [false, true] {
        let cmd = output(pipewire);
        let args: Vec<_> = cmd.get_args().collect();
        assert!(Path::new(cmd.get_program()).is_absolute());
        assert!(args.contains(&std::ffi::OsStr::new("--playback")));
        assert!(args.contains(&std::ffi::OsStr::new("--raw")));
        assert!(args.contains(&std::ffi::OsStr::new("--rate=48000")));
        assert!(!args.contains(&std::ffi::OsStr::new("--record")));
    }
}
