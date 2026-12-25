use crate::render_metrics::{self, Stage};
use crate::{
    frame_delta::{DeltaFrames, DeltaHeader},
    frame_pacing::{BeginFrameGate, FramePacer},
    frame_pool::FramePool,
    gpu_presentation,
    gpu_session::GpuSession,
    page_broker::{self, Broker, ResourceRequest},
    pages::{emit, emit_presented_surface, InputMailbox, Output},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use genez_application::{
    GraphicsBackend, MouseButton, NetworkPort, PageCapabilities, PageCursor, PageEvent, PageFrame,
    PageInput, PageOpen, PageStorageSite, PointerAction, SessionKey,
};
use genez_domain::analysis::{EventKind, EventOutcome};
use genez_gpu::channel::{Channel, GpuCommand, Packet, WriteSignal};
use serde_json::{json, Value};
use std::os::fd::OwnedFd;
use std::{
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

mod idle;
mod image;
mod writer;
use image::{CpuCredit, PixelLayout};
use writer::{write_broker, CommandLine, PendingWriter, RealtimeCommand};

const MESSAGE_LIMIT: usize = 8 * 1024 * 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const RAW_FRAME_LIMIT: usize = 32 * 1024 * 1024;

#[cfg(test)]
#[path = "gpu_integration_tests.rs"]
mod gpu_integration_tests;
#[cfg(test)]
use genez_application::InputModifiers;

fn capabilities(value: &Value) -> PageCapabilities {
    let bounded_text = |key, limit| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(|ch| !ch.is_control())
            .take(limit)
            .collect()
    };
    PageCapabilities {
        sandboxed: crate::worker_launcher::required(),
        renderer: bounded_text("renderer", 256),
        graphics_backend: match value.get("renderer_backend").and_then(Value::as_str) {
            Some("hardware") => GraphicsBackend::Hardware,
            Some("software") => GraphicsBackend::Software,
            _ => GraphicsBackend::Unknown,
        },
        audio_backend: bounded_text("audio_backend", 64),
        audio_output: None,
        media_error: None,
        media_warning: None,
        media_source: value.get("media_source").and_then(Value::as_bool) == Some(true),
        webgl: value.get("webgl").and_then(Value::as_bool) == Some(true),
        web_animations: value.get("web_animations").and_then(Value::as_bool) == Some(true),
        refresh_rate_hz: value
            .get("refresh_rate_hz")
            .and_then(Value::as_u64)
            .filter(|hz| (1..=240).contains(hz))
            .unwrap_or(0) as u16,
        presentation_backend: "CPU".into(),
        presentation_fallback: None,
    }
}

struct WorkerMessage {
    value: Value,
    rgba: Option<Vec<u8>>,
    layout: Option<PixelLayout>,
    fds: Vec<OwnedFd>,
}

fn media_status(value: &Value) -> Option<genez_application::PageMediaStatus> {
    use genez_application::PageMediaStatus;
    let text = |field, maximum| {
        value
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(|character| !character.is_control())
            .take(maximum)
            .collect::<String>()
    };
    let message = text("detail", 512);
    Some(match value.get("kind").and_then(Value::as_str)? {
        "audio-output" => {
            let factory = text("factory", 64);
            if factory.is_empty() {
                return None;
            }
            PageMediaStatus::AudioOutput { factory }
        }
        "audio-warning" => PageMediaStatus::Warning { message },
        "audio-output-error" | "audio-error" | "decode-error" => PageMediaStatus::Error { message },
        _ => return None,
    })
}

#[cfg(test)]
fn read_message(
    input: &mut impl BufRead,
    frame_pool: Option<&FramePool>,
) -> Result<WorkerMessage, String> {
    read_control(input, frame_pool, |_| Ok(()))
}

/// Binary frame bytes are not JSON and can contain arbitrary newlines. Validate
/// the small header before allocation, then consume precisely its payload.
fn read_control(
    input: &mut impl BufRead,
    frame_pool: Option<&FramePool>,
    claim: impl FnOnce(&Value) -> Result<(), String>,
) -> Result<WorkerMessage, String> {
    let mut bytes = Vec::new();
    let count = input
        .by_ref()
        .take(MESSAGE_LIMIT as u64 + 2)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| "Lecture Servo interrompue.")?;
    if count == 0 {
        return Err("Processus Servo terminé.".into());
    }
    if bytes.len() > MESSAGE_LIMIT + 1 || bytes.last() != Some(&b'\n') {
        return Err("Trame Servo invalide ou supérieure à 8 Mio.".into());
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Réponse JSONL Servo invalide.")?;
    if matches!(value["event"].as_str(), Some("gpu_frame" | "gpu_busy")) {
        return Err("Réponse GPU inattendue sur le flux de contrôle.".into());
    }
    if value["event"] == "screenshot" {
        return Err("Capture PNG inattendue.".into());
    }
    let layout = PixelLayout::parse(&value)?;
    let rgba = if let Some(layout) = &layout {
        claim(&value)?;
        let mut rgba = frame_pool
            .and_then(|pool| layout.reuse(pool))
            .unwrap_or_else(|| vec![0; layout.size()]);
        input
            .read_exact(&mut rgba)
            .map_err(|_| "Image Servo tronquée.")?;
        Some(rgba)
    } else {
        None
    };
    Ok(WorkerMessage {
        value,
        rgba,
        layout,
        fds: Vec::new(),
    })
}

struct ImageConnection(Channel);
impl Drop for ImageConnection {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

fn fallback_gpu(
    gpu: &mut Option<GpuSession>,
    retired: &mut Vec<GpuSession>,
    capabilities: &mut PageCapabilities,
    output: &Mutex<Output>,
    key: SessionKey,
    reason: String,
) {
    if let Some(session) = gpu.take() {
        retired.push(session);
    }
    capabilities.presentation_backend = "CPU".into();
    capabilities.presentation_fallback = Some(
        reason
            .chars()
            .filter(|ch| !ch.is_control())
            .take(512)
            .collect(),
    );
    emit(
        output,
        PageEvent::Capabilities {
            key,
            capabilities: capabilities.clone(),
        },
    );
}

fn raw_frame_dimensions(value: &Value) -> Result<(u32, u32, usize), String> {
    let width = value
        .get("width")
        .and_then(Value::as_u64)
        .ok_or("Largeur RGBA absente.")?;
    let height = value
        .get("height")
        .and_then(Value::as_u64)
        .ok_or("Hauteur RGBA absente.")?;
    let size = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or("Dimensions RGBA invalides.")?;
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || size > RAW_FRAME_LIMIT as u64
        || value.get("byte_len").and_then(Value::as_u64) != Some(size)
        || value.get("format").and_then(Value::as_str) != Some("rgba8")
    {
        return Err("Format ou dimensions RGBA Servo invalides.".into());
    }
    Ok((width as u32, height as u32, size as usize))
}

fn validate_capture_response(
    value: &Value,
    key: SessionKey,
    expected_id: Option<u64>,
) -> Result<(), String> {
    if expected_id.is_none() || value.get("id").and_then(Value::as_u64) != expected_id {
        return Err("Capture Servo non sollicitée.".into());
    }
    if value.get("tab").and_then(Value::as_u64) != Some(key.tab) {
        return Err("Capture Servo sans onglet valide ou destinée à un autre onglet.".into());
    }
    Ok(())
}
const NATIVE_CONTEXT_TIMEOUT: Duration = Duration::from_secs(30);
#[derive(Clone)]
pub(crate) struct ProcessConfig {
    pub memory: Arc<crate::memory_coordinator::MemoryCoordinator>,
    pub desktop: bool,
    pub tiled: bool,
    pub budget: Arc<crate::frame_pool::RenderMemoryBudget>,
    pub cookies: Arc<Mutex<genez_application::site_cookies::CookieStore>>,
    pub executable: PathBuf,
    pub library_path: Option<PathBuf>,
    pub fonts: Arc<crate::native_fonts::NativeFonts>,
    pub network_slots: Arc<AtomicUsize>,
    pub presented_tab: Arc<AtomicU64>,
    pub presentation_epoch: Arc<AtomicU64>,
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) fn run_page(
    config: ProcessConfig,
    mut open: PageOpen,
    inputs: Arc<InputMailbox>,
    stop: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    output: Arc<Mutex<Output>>,
    network: Arc<dyn NetworkPort>,
) {
    let key = open.key;
    let mut cause = genez_application::PageFailure::Crash;
    let result = run_inner(
        config,
        ProcessControl {
            stop: stop.clone(),
            shutdown: &shutdown,
            cause: &mut cause,
        },
        &mut open,
        inputs,
        output.clone(),
        network,
    );
    if let Err(message) = result {
        if !stop.load(Ordering::Acquire)
            && !shutdown.load(Ordering::Acquire)
            && !open.cancelled.load(Ordering::Acquire)
        {
            if cause == genez_application::PageFailure::Crash {
                emit(&output, PageEvent::Error { key, message });
            } else {
                emit(
                    &output,
                    PageEvent::Failed {
                        key,
                        cause,
                        message,
                    },
                );
            }
        }
    }
    stop.store(true, Ordering::Release);
}

struct ProcessControl<'a> {
    stop: Arc<AtomicBool>,
    shutdown: &'a AtomicBool,
    cause: &'a mut genez_application::PageFailure,
}

fn run_inner(
    config: ProcessConfig,
    control: ProcessControl<'_>,
    open: &mut PageOpen,
    inputs: Arc<InputMailbox>,
    output: Arc<Mutex<Output>>,
    network: Arc<dyn NetworkPort>,
) -> Result<(), String> {
    let ProcessControl {
        stop,
        shutdown,
        cause,
    } = control;
    let _registration = gpu_presentation::register(open.key, &inputs);
    let mut command = Command::new(config.executable);
    let renderer = std::env::var("GENEZ_SERVO_RENDERER").unwrap_or_else(|_| "auto".into());
    command
        .arg("--broker-worker")
        .env_clear()
        .env(
            "GENEZ_SERVO_SETTINGS",
            serde_json::to_string(&open.settings).map_err(|_| "Configuration Servo invalide.")?,
        )
        .env("GENEZ_SERVO_RENDERER", &renderer)
        .env(
            "GENEZ_PARTIAL_PAINT",
            if config.desktop && std::env::var("GENEZ_PARTIAL_PAINT").as_deref() != Ok("0") {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "GENEZ_RENDER_TRACE",
            if std::env::var("GENEZ_RENDER_TRACE").as_deref() == Ok("1") {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "GENEZ_GPU_DAMAGE",
            if std::env::var("GENEZ_GPU_DAMAGE").as_deref() == Ok("1") {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "GENEZ_DYNAMIC_SCENE",
            if std::env::var("GENEZ_DYNAMIC_SCENE").as_deref() == Ok("0") {
                "0"
            } else {
                "1"
            },
        )
        .env(
            "GENEZ_DIRECT_GPU",
            if std::env::var("GENEZ_DIRECT_GPU").as_deref() != Ok("0") {
                "1"
            } else {
                "0"
            },
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::native_environment::inherit(&mut command);
    if renderer == "software" {
        command.env("LIBGL_ALWAYS_SOFTWARE", "1");
    }
    if let Some(path) = config.library_path {
        command.env("LD_LIBRARY_PATH", path);
    }
    config.fonts.apply(&mut command);
    // Sandboxed environments may deny even AF_UNIX socketpair. Keep the
    // negotiated stdout transport operational when that capability is absent.
    let image_pair = Channel::pair()
        .and_then(|pair| {
            // Capability probing includes the deadline: some restricted
            // kernels permit socketpair but reject socket options. Negotiate
            // legacy transport before the child inherits an unusable socket.
            pair.0.set_write_timeout(Some(RESPONSE_TIMEOUT))?;
            Ok(pair)
        })
        .ok();
    let mut gpu_device = if image_pair.is_some()
        && renderer != "software"
        && std::env::var("GENEZ_SHARED_GPU").ok().as_deref() != Some("0")
    {
        gpu_presentation::host_device()?
    } else {
        None
    };
    if let Some(device) = &gpu_device {
        let id = genez_gpu::device_id(std::os::fd::AsFd::as_fd(&device.render_node))?;
        command
            .env("GENEZ_GPU_BOOTSTRAP", "1")
            .env("GENEZ_GPU_MINOR", id.minor.to_string());
    }
    let site_pair = if open.native_navigation {
        let pair = Channel::pair().map_err(|_| "Le canal privé de navigation est indisponible.")?;
        command.env("GENEZ_ROUTE_REQUIRED", "1");
        Some(pair)
    } else {
        None
    };
    let audio_pair = if crate::worker_launcher::required()
        && (crate::worker_launcher::PRODUCTION
            || std::env::var("GENEZ_AUDIO_SINK").as_deref() != Ok("fakesink"))
    {
        Some(Channel::pair().map_err(|_| "Canal audio indisponible.")?)
    } else {
        None
    };
    let channels = crate::worker_launcher::ServoChannels {
        image: image_pair.as_ref().map(|(_, child)| child),
        site: site_pair.as_ref().map(|(_, child)| child),
        audio: audio_pair.as_ref().map(|(_, child)| child),
    };
    let mut child = ChildGuard(
        crate::worker_launcher::launch_servo(command, channels)
            .map_err(|e| format!("Impossible de démarrer Servo. {e}"))?,
    );
    let _audio = audio_pair
        .map(|(parent, child)| {
            drop(child);
            crate::audio_service::AudioService::start(parent)
        })
        .transpose()
        .map_err(|_| "Service audio indisponible.")?;
    let _site_service = if let Some((parent, child_site)) = site_pair {
        drop(child_site);
        Some(
            crate::site_service::SiteService::start(
                parent,
                open,
                config.cookies.clone(),
                stop.clone(),
            )
            .map_err(|_| "Démarrage du service de navigation impossible.")?,
        )
    } else {
        None
    };
    let frame_pool = Arc::new(FramePool::with_budget(config.budget.clone()));
    let image_credit = Arc::new(CpuCredit::new(open.key.tab));
    let legacy_credit = Arc::new(CpuCredit::new(open.key.tab));
    let (image_responses, image_reads) = mpsc::sync_channel::<Result<WorkerMessage, String>>(2);
    let (image_writes, image_writer_input) = mpsc::sync_channel::<GpuCommand>(8);
    let image_waiting = WriteSignal::default();
    let image_writer_failed = Arc::new(AtomicBool::new(false));
    let image_failed = image_writer_failed.clone();
    let image_writer_wake = inputs.clone();
    let _image_connection = if let Some((image_socket, child_image_socket)) = image_pair {
        drop(child_image_socket);
        let guard = ImageConnection(
            image_socket
                .try_clone()
                .map_err(|_| "Canal d’images indisponible.")?,
        );
        if let Some(device) = &gpu_device {
            image_socket
                .send(&Packet {
                    header: json!({"event":"gpu_device"}),
                    payload: Vec::new(),
                    fds: vec![device
                        .render_node
                        .try_clone()
                        .map_err(|_| "Descripteur GPU indisponible.")?],
                })
                .map_err(|_| "Initialisation GPU du moteur interrompue.")?;
        }
        let waiting = image_waiting.clone();
        let image_writer = image_socket
            .try_clone()
            .map_err(|_| "Canal GPU indisponible.")?;
        thread::Builder::new()
            .name("genez-image-write".into())
            .spawn(move || {
                while let Ok(packet) = image_writer_input.recv() {
                    if waiting.take() {
                        image_writer_wake.wake();
                    }
                    if packet.write(&image_writer).is_err() {
                        image_failed.store(true, Ordering::Release);
                        image_writer_wake.wake();
                        break;
                    }
                }
            })
            .map_err(|_| "Écriture du canal GPU indisponible.")?;
        let image_reader_pool = frame_pool.clone();
        let image_ticket = image_credit.clone();
        let image_reader_wake = inputs.clone();
        thread::Builder::new()
            .name("genez-image-read".into())
            .spawn(move || loop {
                let message = image::receive(&image_socket, &image_reader_pool, &image_ticket);
                let end = message.is_err();
                let sent = image_responses.send(message);
                image_reader_wake.wake();
                if end || sent.is_err() {
                    break;
                }
            })
            .map_err(|_| "Lecture du canal d’images indisponible.")?;
        Some(guard)
    } else {
        drop(image_writer_input);
        drop(image_responses);
        None
    };
    let mut stdin = child.0.stdin.take().ok_or("Entrée Servo absente.")?;
    let stdout = child.0.stdout.take().ok_or("Sortie Servo absente.")?;
    let (writes, writer_input) = mpsc::sync_channel(16);
    let broker_writes = writes.clone();
    let mut writer = PendingWriter::new(writes);
    let waiting = writer.waiting.clone();
    let writer_failed = Arc::new(AtomicBool::new(false));
    let failed = writer_failed.clone();
    let writer_wake = inputs.clone();
    thread::Builder::new()
        .name("genez-servo-write".into())
        .spawn(move || {
            while let Ok(line) = writer_input.recv() {
                if waiting.take() {
                    writer_wake.wake();
                }
                // ChildStdin is unbuffered. Include the delimiter in this write.
                if line.write(&mut stdin).is_err() {
                    failed.store(true, Ordering::Release);
                    writer_wake.wake();
                    break;
                }
            }
        })
        .map_err(|_| "Écriture Servo indisponible.")?;
    let (responses, reads) = mpsc::sync_channel::<Result<WorkerMessage, String>>(2);
    let reader_wake = inputs.clone();
    let reader_pool = frame_pool.clone();
    let legacy_ticket = legacy_credit.clone();
    thread::Builder::new()
        .name("genez-servo-read".into())
        .spawn(move || {
            let mut stdout = BufReader::new(stdout);
            loop {
                let result = read_control(&mut stdout, Some(&reader_pool), |value| {
                    legacy_ticket.claim(value)
                });
                let end = result.is_err();
                let sent = responses.send(result);
                reader_wake.wake();
                if sent.is_err() || end {
                    break;
                }
            }
        })
        .map_err(|_| "Lecture Servo indisponible.")?;
    let (resources, broker_input) = mpsc::sync_channel::<ResourceRequest>(8);
    let mut broker = Broker::new(open, network, stop.clone(), config.network_slots)?;
    let broker_output = output.clone();
    let broker_stop = stop.clone();
    let key = open.key;
    thread::Builder::new()
        .name("genez-servo-network".into())
        .spawn(move || {
            while let Ok(request) = broker_input.recv() {
                if broker_stop.load(Ordering::Acquire) {
                    break;
                }
                let reply = broker.fetch(request);
                if broker_stop.load(Ordering::Acquire) {
                    break;
                }
                for event in reply.audits {
                    emit(&broker_output, PageEvent::Audit { key, event });
                }
                if write_broker(&broker_writes, &reply.response, &broker_stop).is_err() {
                    emit(
                        &broker_output,
                        PageEvent::Error {
                            key,
                            message: "Le courtier ne peut plus répondre au processus Servo.".into(),
                        },
                    );
                    broker_stop.store(true, Ordering::Release);
                    break;
                }
            }
        })
        .map_err(|_| "Courtier réseau Servo indisponible.")?;
    let started = Instant::now();
    let mut ready = false;
    let mut image_channel = false;
    let mut gpu: Option<GpuSession> = None;
    let mut retired_gpu: Vec<GpuSession> = Vec::new();
    let mut engine_capabilities = PageCapabilities::default();
    let mut external_clock = false;
    let mut animation_interest = false;
    let mut begin_frames = BeginFrameGate::default();
    let mut configured_rate = 0_u32;
    let mut last_capture_tick = 0_u64;
    let mut viewport = (open.width, open.height);
    let mut viewport_ack: Option<u64> = None;
    let mut held_input: Option<PageInput> = None;
    let mut prefer_image = false;
    let mut delta_frames = false;
    let mut delta_state = DeltaFrames::new(open.key);
    let mut force_full = true;
    let mut scroll_hint: Option<(i32, Instant)> = None;
    let mut focus_events = false;
    let mut visibility_events = false;
    let mut trim_hidden = false;
    let mut idle = idle::IdleTab::default();
    let mut was_presented = true;
    let mut reported_visible = true;
    let mut advanced_input = false;
    let mut dom_wheel = false;
    let mut smooth_wheel = false;
    let mut scroll_bands = false;
    let mut scroll_patches = false;
    let mut opened = false;
    let mut next_id = 2u64;
    let mut ping: Option<(u64, Instant)> = None;
    let mut last_ping = Instant::now();
    let mut javascript_ping: Option<(u64, Instant)> = None;
    let mut javascript_unavailable_since: Option<Instant> = None;
    let mut last_javascript_ping = Instant::now();
    let mut native_loading = open.native_navigation;
    let mut capture: Option<(u64, Instant)> = None;
    // At most one ticket is outstanding. A capability alone must never
    // authorize a translation on an unrelated snapshot.
    let mut requested_scroll = false;
    let mut needs_frame = false;
    let mut shown_epoch = config.presentation_epoch.load(Ordering::Acquire);
    let mut superseded = false;
    let fixed_refresh = std::env::var("GENEZ_REFRESH_RATE_HZ")
        .ok()
        .and_then(|rate| rate.parse::<u32>().ok())
        .filter(|rate| (24..=240).contains(rate))
        .map(|rate| rate * 1000);
    let mut frame_pacer = FramePacer::new(Instant::now(), 60);
    let mut last_memory = Instant::now();
    let mut last_rollup = last_memory;
    let mut last_detail = None;
    let memory_slot = config.memory.register(child.0.id());
    let mut revision = 0u64;
    let mut current_url = open.url.to_string();
    loop {
        let wake_generation = inputs.wake_generation();
        let epoch = config.presentation_epoch.load(Ordering::Acquire);
        let presented = matches!(config.presented_tab.load(Ordering::Acquire), id if id == u64::MAX || id == key.tab);
        let changed = config.desktop && epoch != shown_epoch;
        if changed {
            shown_epoch = epoch;
            force_full = true;
            superseded = capture.is_some();
            if presented && opened {
                needs_frame = true;
            }
        }
        if (changed && inputs.take_selection()) || presented != was_presented {
            was_presented = presented;
            if presented {
                idle.show();
            } else {
                idle.hide(Instant::now());
                // An in-flight capture still needs its verified base until
                // its reply is drained. Release the pool once per transition.
                if capture.is_none() {
                    delta_state = DeltaFrames::new(open.key);
                }
                frame_pool.clear();
                force_full = true;
            }
        }
        if stop.load(Ordering::Acquire)
            || shutdown.load(Ordering::Acquire)
            || open.cancelled.load(Ordering::Acquire)
        {
            return Ok(());
        }
        crate::worker_launcher::require_navigation()?;
        if writer_failed.load(Ordering::Acquire) {
            return Err("Écriture vers Servo interrompue.".into());
        }
        if child
            .0
            .try_wait()
            .map_err(|_| "État du processus Servo indisponible.")?
            .is_some()
        {
            return Err("Le processus Servo s’est arrêté.".into());
        }
        let now = Instant::now();
        writer.flush(now)?;
        let tick = gpu_presentation::tick();
        if ready && external_clock {
            let rate = fixed_refresh.unwrap_or(tick.refresh_millihertz);
            if configured_rate != rate {
                let id = next_id;
                next_id += 1;
                writer.write(&json!({"id":id,"command":"configure_presentation","external_clock":true,"refresh_millihertz":rate,"omit_motion_acks":true}))?;
                begin_frames = BeginFrameGate::default();
                configured_rate = rate;
                let hz = ((rate + 500) / 1000).min(240) as u16;
                if engine_capabilities.refresh_rate_hz != hz {
                    engine_capabilities.refresh_rate_hz = hz;
                    emit(
                        &output,
                        PageEvent::Capabilities {
                            key,
                            capabilities: engine_capabilities.clone(),
                        },
                    );
                }
            }
        }
        let gpu_error = if let Some(session) = &mut gpu {
            gpu_presentation::take_failure(key, session.epoch())
                .or_else(|| session.update(presented, false).err())
        } else {
            None
        };
        if let Some(reason) = gpu_error {
            fallback_gpu(
                &mut gpu,
                &mut retired_gpu,
                &mut engine_capabilities,
                &output,
                key,
                reason,
            );
            force_full = true;
            capture = None;
            needs_frame = true;
            viewport_ack = None;
        }
        for session in &mut retired_gpu {
            let _ = session.update(false, false);
        }
        retired_gpu.retain(|session| !session.is_drained());
        if image_channel && image_writer_failed.load(Ordering::Acquire) {
            return Err("Écriture du canal d’images interrompue.".into());
        }
        if !opened && now.duration_since(started) > STARTUP_TIMEOUT {
            *cause = genez_application::PageFailure::Timeout;
            return Err("Démarrage Servo interrompu après dix secondes.".into());
        }
        if ping.is_some_and(|(_, sent)| now.duration_since(sent) > RESPONSE_TIMEOUT) {
            *cause = genez_application::PageFailure::Timeout;
            return Err("Servo ne répond plus depuis cinq secondes.".into());
        }
        if capture.is_some_and(|(_, sent)| now.duration_since(sent) > RESPONSE_TIMEOUT) {
            *cause = genez_application::PageFailure::Timeout;
            return Err("Capture Servo interrompue après cinq secondes.".into());
        }
        if let Some(message) =
            javascript_timeout(javascript_ping, javascript_unavailable_since, now)
        {
            *cause = genez_application::PageFailure::Timeout;
            return Err(message.into());
        }
        if now.duration_since(last_memory) >= Duration::from_millis(500) {
            let rss = resident_bytes(child.0.id());
            if rss.is_some_and(|bytes| bytes > 1536 * 1024 * 1024) {
                *cause = genez_application::PageFailure::Memory;
                return Err(
                    "Processus Servo arrêté : mémoire résidente supérieure à 1536 Mio.".into(),
                );
            }
            if now.saturating_duration_since(last_rollup) >= Duration::from_secs(2) {
                if config.desktop || render_metrics::enabled() {
                    let pool = Arc::downgrade(&frame_pool);
                    let budget = Arc::downgrade(&config.budget);
                    let started = render_metrics::enabled().then(Instant::now);
                    let pressure = frame_pool.under_pressure();
                    if trim_hidden
                        && opened
                        && !presented
                        && !reported_visible
                        && !native_loading
                        && capture.is_none()
                        && viewport_ack.is_none()
                        && held_input.is_none()
                        && !inputs.has_pending()
                        && writer.accepts_input()
                        && config.presented_tab.load(Ordering::Acquire) != key.tab
                        && idle.request(now, pressure, next_id, || idle::cpu_ticks(child.0.id()))
                    {
                        writer
                            .write(&json!({"id":next_id,"command":"trim_hidden","tab":key.tab}))?;
                        next_id += 1;
                    }
                    // smaps_rollup walks every mapping. For hidden pages
                    // reuse the watchdog RSS between detailed samples.
                    let detailed = presented
                        || pressure
                        || last_detail.is_none_or(|last| {
                            now.saturating_duration_since(last)
                                >= crate::memory_coordinator::BACKGROUND_DETAIL
                        });
                    if detailed {
                        last_detail = Some(now);
                    }
                    memory_slot.sample(rss, detailed, move |memory, pid, pressure| {
                        if let Some(pool) = pool.upgrade() {
                            pool.set_pressure(pressure);
                        }
                        if let (Some(started), Some(budget)) = (started, budget.upgrade()) {
                            render_metrics::record(
                                key,
                                revision,
                                Stage::MemorySample,
                                started.elapsed(),
                                0,
                            );
                            render_metrics::memory(
                                key,
                                revision,
                                memory.sample_bytes(pid),
                                budget.retained(),
                                budget.gpu_bytes(),
                            );
                        }
                    });
                }
                last_rollup = Instant::now();
            }
            last_memory = now;
        }
        if ready && ping.is_none() && now.duration_since(last_ping) >= Duration::from_secs(2) {
            let id = next_id;
            next_id += 1;
            writer.write(&json!({"id":id,"command":"ping"}))?;
            ping = Some((id, now));
            last_ping = now;
        }
        // Servo's compositor and embedding loop can remain responsive while
        // a page's JavaScript thread spins forever. Probe that actual thread
        // independently; never expose this private result to the UI or logs.
        if opened
            && open.settings.javascript
            && javascript_ping.is_none()
            && now.duration_since(last_javascript_ping) >= Duration::from_secs(2)
        {
            let id = next_id;
            next_id += 1;
            writer.write(
                &json!({"id":id,"command":"evaluate","tab":key.tab,"script":"'genez-heartbeat'"}),
            )?;
            javascript_ping = Some((id, now));
            last_javascript_ping = now;
        }
        if opened && visibility_events && reported_visible != presented {
            force_full = true;
            let id = next_id;
            next_id += 1;
            writer.write(
                &json!({"id":id,"command":"visibility","tab":key.tab,"visible":presented}),
            )?;
            reported_visible = presented;
            if presented {
                // A hidden surface may have no pending compositor notice.
                // Request its current state immediately after showing it.
                needs_frame = true;
            }
        }
        if ready {
            // Leave time for incoming frames and pongs even under input flood.
            for _ in 0..8 {
                if !writer.accepts_input() {
                    break;
                }
                let input = held_input.take().or_else(|| inputs.pop());
                if matches!(&input, Some(PageInput::Resize { .. }))
                    && gpu.as_ref().is_some_and(GpuSession::waiting_for_pool)
                {
                    // An image socket and stdin have no cross-channel order.
                    // Finish the outstanding pool import before changing the
                    // producer viewport; subsequent discrete input stays held.
                    held_input = input;
                    break;
                }
                match input {
                    Some(PageInput::Snapshot) => needs_frame = true,
                    Some(PageInput::FullSnapshot) => {
                        // The exporter waits for a new frame. An empty delta
                        // intentionally leaves the display revision unchanged.
                        force_full = true;
                        needs_frame = true;
                    }
                    Some(PageInput::Focus { .. }) if !focus_events => {}
                    Some(input) => {
                        if matches!(
                            input,
                            PageInput::Mouse { .. }
                                | PageInput::Pointer { .. }
                                | PageInput::Key { .. }
                                | PageInput::KeyWithModifiers { .. }
                                | PageInput::SeekRoot { .. }
                                | PageInput::Wheel { .. }
                                | PageInput::Text { .. }
                        ) {
                            if config.desktop {
                                config.memory.note_input(key, revision, Instant::now());
                            }
                            render_metrics::record(key, revision, Stage::Input, Duration::ZERO, 0);
                        }
                        let input = match input {
                            PageInput::Wheel { x, y, dx, dy, .. } if !dom_wheel => {
                                PageInput::Scroll { x, y, dx, dy }
                            }
                            PageInput::Wheel { x, y, dx, dy, .. } if !smooth_wheel => {
                                PageInput::Wheel {
                                    x,
                                    y,
                                    dx,
                                    dy,
                                    smooth: false,
                                }
                            }
                            other => other,
                        };
                        let Some(input) = compatible_input(input, advanced_input) else {
                            continue;
                        };
                        if matches!(
                            &input,
                            PageInput::Navigate { .. }
                                | PageInput::Reload
                                | PageInput::Back
                                | PageInput::Forward
                                | PageInput::Resize { .. }
                        ) {
                            force_full = true;
                            superseded |= config.desktop && capture.is_some();
                        }
                        if let PageInput::Resize { width, height } = &input {
                            viewport = (*width, *height);
                            if let Some(gpu) = &mut gpu {
                                gpu.resize(*width, *height);
                            }
                        } else if matches!(
                            &input,
                            PageInput::Navigate { .. }
                                | PageInput::Reload
                                | PageInput::Back
                                | PageInput::Forward
                        ) {
                            if let Some(gpu) = &mut gpu {
                                gpu.invalidate();
                            }
                        }
                        if open.native_navigation {
                            match &input {
                                PageInput::Navigate { .. }
                                | PageInput::Reload
                                | PageInput::Back
                                | PageInput::Forward => native_loading = true,
                                PageInput::Stop => native_loading = false,
                                _ => {}
                            }
                        }
                        let id = next_id;
                        next_id += 1;
                        if gpu.is_some() && matches!(&input, PageInput::Resize { .. }) {
                            viewport_ack = Some(id);
                        }
                        if let PageInput::Wheel { dy, dx, .. } | PageInput::Scroll { dy, dx, .. } =
                            &input
                        {
                            // Keep the band hint across the entire trajectory at
                            // high refresh rates, but never into a later idle paint.
                            let lifetime =
                                if matches!(&input, PageInput::Wheel { smooth: true, .. }) {
                                    Duration::from_millis(200)
                                } else {
                                    Duration::from_millis(70)
                                };
                            scroll_hint = (*dx == 0.0 && *dy != 0.0)
                                .then_some((dy.round() as i32, now + lifetime));
                        }
                        writer.enqueue(input_line(key, id, input)?)?;
                    }
                    None => break,
                }
            }
        }
        let allocation_error = gpu.as_mut().and_then(|session| {
            session
                .update(
                    presented,
                    opened
                        && capture.is_none()
                        && viewport_ack.is_none()
                        && held_input.is_none()
                        && !inputs.has_pending(),
                )
                .err()
        });
        if let Some(reason) = allocation_error {
            fallback_gpu(
                &mut gpu,
                &mut retired_gpu,
                &mut engine_capabilities,
                &output,
                key,
                reason,
            );
            force_full = true;
            capture = None;
            needs_frame = true;
            viewport_ack = None;
        }
        // One pending presentation frame consumes one capture credit.
        // Inputs, watchdogs and responses remain live while the GUI stalls.
        // Desktop swaps return preparation credits. Other clients only poll.
        let capture_credit = {
            let mut queue = output.lock().map_err(|_| "Sortie Servo indisponible.")?;
            queue.request_credit(
                key,
                now,
                (gpu.is_some() && external_clock).then_some(configured_rate),
            )
        };
        // Coalesce display ticks while rendering/transferring a slow image.
        // Discrete inputs were admitted above, so obsolete animation ticks
        // cannot accumulate ahead of them during an in-flight capture.
        // A tick must not require needs_frame: rAF itself can create that work.
        if ready && external_clock && presented {
            if let Some(sequence) =
                begin_frames.take(tick.sequence, capture_credit, capture.map(|(id, _)| id))
            {
                let id = next_id;
                next_id += 1;
                writer.realtime(RealtimeCommand::BeginFrame { id, sequence })?;
                render_metrics::record(key, revision, Stage::BeginFrame, Duration::ZERO, 0);
            }
        }
        if external_clock {
            gpu_presentation::interest(
                key,
                presented && (animation_interest || needs_frame || capture.is_some()),
                &inputs,
            );
        }
        if ready
            && needs_frame
            && presented
            && capture_credit
            && capture.is_none()
            && (if external_clock {
                begin_frames.capture_due(tick.sequence, last_capture_tick)
            } else {
                frame_pacer.remaining(now).is_zero()
            })
            && gpu.as_ref().is_none_or(GpuSession::can_capture)
            && viewport_ack.is_none()
        {
            let id = next_id;
            next_id += 1;
            requested_scroll = false;
            // Publish the ticket before the writer can dispatch the request.
            if gpu.is_none() {
                if image_channel {
                    &image_credit
                } else {
                    &legacy_credit
                }
                .request(id);
            }
            if let Some(gpu) = &gpu {
                writer.realtime(RealtimeCommand::SnapshotGpu {
                    id,
                    tab: key.tab,
                    epoch: gpu.epoch(),
                })?;
            } else if delta_frames {
                let base_id = if force_full {
                    None
                } else {
                    delta_state.frame_id()
                };
                if base_id.is_none() {
                    scroll_hint = None;
                }
                let scroll_y = scroll_hint
                    .filter(|(_, deadline)| config.tiled && scroll_bands && now < *deadline)
                    .map(|(dy, _)| dy);
                requested_scroll = scroll_y.is_some();
                writer.realtime(RealtimeCommand::SnapshotDelta {
                    id,
                    tab: key.tab,
                    base_id,
                    scroll_y,
                    scroll_patches: scroll_patches && requested_scroll,
                })?;
                force_full = false;
            } else {
                writer.realtime(RealtimeCommand::SnapshotRaw {
                    id,
                    tab: key.tab,
                    live: true,
                })?;
            }
            superseded = false;
            capture = Some((id, now));
            needs_frame = false;
            frame_pacer.capture_started(now);
            last_capture_tick = tick.sequence;
        }
        let incoming = if image_channel && prefer_image {
            match image_reads.try_recv() {
                Err(mpsc::TryRecvError::Empty) => reads.try_recv(),
                result => result,
            }
        } else {
            match reads.try_recv() {
                Err(mpsc::TryRecvError::Empty) if image_channel => image_reads.try_recv(),
                result => result,
            }
        };
        prefer_image = !prefer_image;
        let message = match incoming {
            Ok(value) => value?,
            Err(mpsc::TryRecvError::Empty) => {
                if ready && writer.accepts_input() && held_input.is_none() && inputs.has_pending() {
                    continue;
                }
                let now = Instant::now();
                let mut wait = Duration::from_millis(500)
                    .saturating_sub(now.saturating_duration_since(last_memory));
                if ready
                    && needs_frame
                    && capture.is_none()
                    && presented
                    && capture_credit
                    && !external_clock
                {
                    wait = wait.min(frame_pacer.remaining(now));
                }
                if !writer.accepts_input() {
                    // The writer normally wakes us as soon as pipe space is
                    // available. Keep a short retry only while it is congested.
                    wait = wait.min(Duration::from_millis(2));
                }
                inputs.wait_for_work(wake_generation, wait);
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => return Err("Sortie Servo fermée.".into()),
        };
        let WorkerMessage {
            mut value,
            rgba,
            layout,
            fds,
        } = message;
        let event = value
            .get("event")
            .and_then(Value::as_str)
            .ok_or("Événement Servo invalide.")?;
        if let Some(tab) = value.get("tab").and_then(Value::as_u64) {
            if tab != key.tab && !(external_clock && event == "accepted" && tab == 0) {
                return Err("Réponse Servo destinée à un autre onglet.".into());
            }
        }
        match event {
            "ready" => {
                if ready {
                    return Err("Initialisation Servo répétée.".into());
                }
                if open.original_html.is_some()
                    && value.get("document_bytes").and_then(Value::as_bool) != Some(true)
                {
                    *cause = genez_application::PageFailure::Incompatible;
                    return Err("Moteur Servo obsolète : recompilez engines/genez-servo pour prendre en charge les documents encodés.".into());
                }
                if (config.desktop || crate::worker_launcher::required())
                    && value["protocol"] != genez_worker::PROTOCOL
                {
                    *cause = genez_application::PageFailure::Incompatible;
                    return Err(
                        "Le protocole du moteur et celui du navigateur sont incompatibles.".into(),
                    );
                }
                if open.native_navigation
                    && (value["protocol"] != genez_worker::PROTOCOL
                        || value.get("site_service").and_then(Value::as_bool) != Some(true)
                        || value.get("routed").and_then(Value::as_bool) != Some(true))
                {
                    *cause = genez_application::PageFailure::Incompatible;
                    return Err("Moteur Servo incompatible avec les routes et cookies du profil. Recompilez genez-servo.".into());
                }
                if open.native_navigation
                    && value.get("native_network").and_then(Value::as_bool) != Some(true)
                {
                    *cause = genez_application::PageFailure::Incompatible;
                    return Err("Moteur Servo obsolète : recompilez engines/genez-servo pour activer la navigation native Standard.".into());
                }
                if value.get("raw_frames").and_then(Value::as_bool) != Some(true) {
                    *cause = genez_application::PageFailure::Incompatible;
                    return Err("Le moteur doit fournir des pixels bruts.".into());
                }
                image_channel = value.get("image_channel").and_then(Value::as_bool) == Some(true);
                if image_channel && _image_connection.is_none() {
                    return Err("Le moteur annonce un canal d’images absent.".into());
                }
                external_clock = value.get("external_begin_frame").and_then(Value::as_bool)
                    == Some(true)
                    && tick.enabled;
                delta_frames = value.get("delta_frames").and_then(Value::as_bool) == Some(true);
                visibility_events =
                    value.get("visibility_events").and_then(Value::as_bool) == Some(true);
                trim_hidden = config.desktop && visibility_events && value["trim_hidden"] == true;
                // New workers request hidden state as part of initial opening.
                // A legacy worker retains the existing visible default.
                reported_visible = !visibility_events || presented;
                let early_fallback = engine_capabilities.presentation_fallback.take();
                engine_capabilities = capabilities(&value);
                engine_capabilities.presentation_fallback =
                    early_fallback.or_else(gpu_presentation::host_failure);
                if image_channel {
                    engine_capabilities.presentation_backend = "CPU · canal d’images".into();
                }
                if value.get("gpu_frames").and_then(Value::as_bool) == Some(true) {
                    if let Some(device) = gpu_device.take() {
                        let formats = serde_json::from_value(
                            value
                                .get("gpu_formats")
                                .cloned()
                                .unwrap_or_else(|| json!([])),
                        )
                        .map_err(|_| "Formats GPU du moteur invalides.")?;
                        match GpuSession::new(
                            key,
                            device,
                            config.budget.clone(),
                            formats,
                            image_writes.clone(),
                            image_waiting.clone(),
                            viewport,
                        ) {
                            Ok(session) => {
                                gpu = Some(session);
                                engine_capabilities.presentation_backend = "DMA-BUF / EGL".into();
                            }
                            Err(reason) => engine_capabilities.presentation_fallback = Some(reason),
                        }
                    }
                } else if gpu_device.take().is_some()
                    && engine_capabilities.presentation_fallback.is_none()
                {
                    engine_capabilities.presentation_fallback = Some(
                        value["gpu_failure"]
                            .as_str()
                            .unwrap_or(
                                "Le moteur n’a validé aucun format de surface EGL / DMA-BUF.",
                            )
                            .chars()
                            .filter(|ch| !ch.is_control())
                            .take(256)
                            .collect(),
                    );
                }
                frame_pacer = FramePacer::new(Instant::now(), engine_capabilities.refresh_rate_hz);
                focus_events = value.get("focus_events").and_then(Value::as_bool) == Some(true);
                dom_wheel = value["dom_wheel"] == true;
                smooth_wheel = value["smooth_wheel"] == true;
                scroll_bands = value["scroll_bands"] == true;
                scroll_patches = scroll_bands && value["scroll_patches"] == true;
                advanced_input = value.get("advanced_input").and_then(Value::as_bool) == Some(true);
                emit(
                    &output,
                    PageEvent::Capabilities {
                        key,
                        capabilities: engine_capabilities.clone(),
                    },
                );
                ready = true;
                writer.write(
                    &json!({"id":1,"command":"open","tab":key.tab,
                    "url":open.url.as_str(),"html":if open.original_html.is_some() { "" } else { &open.html },
                    "body_base64":open.original_html.as_ref().map(|body|STANDARD.encode(body)),
                    "width":open.width,"height":open.height,
                    "brokered":true,"native_navigation":open.native_navigation,
                    "local":open.local,"visible":reported_visible,"settings":open.settings,"headers":open.headers}),
                )?;
                // The writer owns the serialized open packet. These potentially
                // large bootstrap copies have no use for the rest of the session.
                open.html = String::new();
                open.original_html = None;
                open.headers = Vec::new();
            }
            "accepted" if value.get("id").and_then(Value::as_u64) == Some(1) && !opened => {
                opened = true;
                emit(&output, PageEvent::Opened { key });
            }
            "accepted"
                if viewport_ack.is_some()
                    && value.get("id").and_then(Value::as_u64) == viewport_ack =>
            {
                viewport_ack = None;
            }
            "trim_result" if trim_hidden => {
                let id = value["id"]
                    .as_u64()
                    .ok_or("Identifiant de purge invalide.")?;
                let scheduled = value["scheduled"]
                    .as_bool()
                    .ok_or("État de purge invalide.")?;
                idle.result(now, id, scheduled);
                if scheduled {
                    last_detail = None;
                }
            }
            "pong" => {
                if ping.is_some_and(|(id, _)| value.get("id").and_then(Value::as_u64) == Some(id)) {
                    ping = None;
                }
            }
            "frame" => needs_frame = true,
            "frame_interest" if external_clock => {
                animation_interest = value
                    .get("pending")
                    .and_then(Value::as_bool)
                    .ok_or("Intérêt d’animation invalide.")?;
            }
            "gpu_pool_ready" => {
                let epoch = value
                    .get("epoch")
                    .and_then(Value::as_u64)
                    .ok_or("Pool GPU invalide.")?;
                if let Some(gpu) = &mut gpu {
                    gpu.pool_ready(epoch)?;
                    needs_frame = true;
                }
                for session in retired_gpu
                    .iter_mut()
                    .filter(|session| session.owns_epoch(epoch))
                {
                    session.pool_ready(epoch)?;
                }
            }
            "gpu_pool_retired" => {
                let epoch = value
                    .get("epoch")
                    .and_then(Value::as_u64)
                    .ok_or("Pool GPU invalide.")?;
                if let Some(gpu) = &mut gpu {
                    gpu.pool_retired(epoch)?;
                }
                for gpu in &mut retired_gpu {
                    gpu.pool_retired(epoch)?;
                }
            }
            "gpu_fallback" => {
                // A retiring pool can report its failure after CPU capture has
                // resumed. It must not cancel that unrelated in-flight image.
                if gpu.is_none() && ready {
                    continue;
                }
                let reason = value
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("Partage de surface indisponible.")
                    .to_owned();
                fallback_gpu(
                    &mut gpu,
                    &mut retired_gpu,
                    &mut engine_capabilities,
                    &output,
                    key,
                    reason,
                );
                capture = None;
                force_full = true;
                needs_frame = true;
                viewport_ack = None;
            }
            "gpu_busy" => {
                if gpu
                    .as_ref()
                    .is_none_or(|session| value["epoch"].as_u64() != Some(session.epoch()))
                {
                    continue;
                }
                validate_capture_response(&value, key, capture.map(|(id, _)| id))?;
                capture = None;
                needs_frame = true;
            }
            "gpu_frame" => {
                let epoch = value
                    .get("epoch")
                    .and_then(Value::as_u64)
                    .ok_or("Époque de surface GPU absente.")?;
                if gpu.as_ref().is_none_or(|session| session.epoch() != epoch) {
                    if let Some(session) = retired_gpu
                        .iter_mut()
                        .find(|session| session.owns_epoch(epoch))
                    {
                        revision = revision.saturating_add(1);
                        drop(session.frame(&value, fds, revision, &inputs)?);
                    } else if let Some(session) =
                        gpu.as_mut().filter(|session| session.owns_epoch(epoch))
                    {
                        revision = revision.saturating_add(1);
                        drop(session.frame(&value, fds, revision, &inputs)?);
                    }
                    if capture
                        .is_some_and(|(id, _)| value.get("id").and_then(Value::as_u64) == Some(id))
                    {
                        capture = None;
                        needs_frame = true;
                    }
                    // The request may have been superseded by CPU fallback;
                    // its producer fence is still returned to its owning pool.
                    continue;
                }
                validate_capture_response(&value, key, capture.map(|(id, _)| id))?;
                let path = if value["direct"] == true {
                    "DMA-BUF / EGL · direct"
                } else {
                    "DMA-BUF / EGL · blit"
                };
                if engine_capabilities.presentation_backend != path {
                    engine_capabilities.presentation_backend = path.into();
                    emit(
                        &output,
                        PageEvent::Capabilities {
                            key,
                            capabilities: engine_capabilities.clone(),
                        },
                    );
                }
                if let Some((_, started)) = capture.filter(|_| external_clock) {
                    begin_frames.observe(started.elapsed(), configured_rate);
                }
                render_metrics::worker(
                    key,
                    revision.saturating_add(1),
                    &value,
                    capture.map(|(_, start)| start),
                );
                capture = None;
                revision = revision.saturating_add(1);
                let frame = gpu
                    .as_mut()
                    .expect("checked GPU session")
                    .frame(&value, fds, revision, &inputs);
                match frame {
                    Ok(surface) => {
                        if presented
                            && !superseded
                            && (!config.desktop
                                || config.presentation_epoch.load(Ordering::Acquire) == shown_epoch)
                        {
                            emit_presented_surface(&output, &config.presented_tab, key, surface);
                        } else {
                            needs_frame = true;
                            render_metrics::record(
                                key,
                                revision,
                                Stage::Discarded,
                                Duration::ZERO,
                                0,
                            );
                        }
                    }
                    Err(reason) => {
                        fallback_gpu(
                            &mut gpu,
                            &mut retired_gpu,
                            &mut engine_capabilities,
                            &output,
                            key,
                            reason,
                        );
                        force_full = true;
                        needs_frame = true;
                    }
                }
            }
            "media_status" => {
                if let Some(status) = media_status(&value) {
                    emit(&output, PageEvent::MediaStatus { key, status });
                }
            }
            "frame_raw" | "frame_delta" => {
                validate_capture_response(&value, key, capture.map(|(id, _)| id))?;
                let next_revision = revision.saturating_add(1);
                if superseded
                    || (config.desktop
                        && (!presented
                            || config.presentation_epoch.load(Ordering::Acquire) != shown_epoch))
                {
                    // The image reader has already validated and consumed this
                    // packet. Do not copy its pixels or retain an obsolete base.
                    capture = None;
                    force_full = true;
                    needs_frame = true;
                    delta_state = DeltaFrames::new(key);
                    render_metrics::record(key, next_revision, Stage::Discarded, Duration::ZERO, 0);
                    continue;
                }
                if let Some((_, started)) = capture.filter(|_| external_clock) {
                    begin_frames.observe(started.elapsed(), configured_rate);
                }
                render_metrics::worker(key, next_revision, &value, capture.map(|(_, start)| start));
                let reconstruction = render_metrics::enabled().then(Instant::now);
                let frame = if event == "frame_delta" {
                    if !delta_frames {
                        return Err("Capture delta Servo non négociée.".into());
                    }
                    let Some(PixelLayout::Delta(header)) = layout else {
                        return Err("En-tête delta Servo absent.".into());
                    };
                    if config.tiled {
                        if header.scroll_y != 0
                            && (!requested_scroll || (header.rects.len() > 1 && !scroll_patches))
                        {
                            return Err("Défilement non négocié.".into());
                        }
                        let surface = delta_state.apply_surface(
                            key,
                            header,
                            rgba.ok_or("Delta absent.")?,
                            next_revision,
                            &frame_pool,
                        )?;
                        capture = None;
                        if let Some(surface) = surface {
                            revision = next_revision;
                            if let Some(start) = reconstruction {
                                let copied = match &surface {
                                    genez_application::PageSurface::CpuTiled(frame) => {
                                        frame.copied_bytes()
                                    }
                                    _ => 0,
                                };
                                render_metrics::record(
                                    key,
                                    revision,
                                    Stage::Reconstruct,
                                    start.elapsed(),
                                    copied as u64,
                                );
                            }
                            emit_presented_surface(&output, &config.presented_tab, key, surface);
                        }
                        continue;
                    }
                    delta_state.apply(
                        key,
                        header,
                        rgba.ok_or("Image delta Servo absente.")?,
                        next_revision,
                        &frame_pool,
                    )?
                } else if delta_frames {
                    return Err("Format de capture Servo différent du format négocié.".into());
                } else {
                    let Some(PixelLayout::Raw {
                        width,
                        height,
                        size,
                    }) = layout
                    else {
                        return Err("En-tête RGBA Servo absent.".into());
                    };
                    let rgba = rgba.ok_or("Image RGBA Servo absente.")?;
                    if rgba.len() != size {
                        return Err("Image RGBA Servo incomplète.".into());
                    }
                    Some(Arc::new(PageFrame {
                        width,
                        height,
                        rgba,
                        revision: next_revision,
                        damage: None,
                    }))
                };
                capture = None;
                let Some(frame) = frame else { continue };
                revision = next_revision;
                if let Some(start) = reconstruction {
                    render_metrics::record(key, revision, Stage::Reconstruct, start.elapsed(), 0);
                }
                if matches!(config.presented_tab.load(Ordering::Acquire), id if id == u64::MAX || id == key.tab)
                {
                    frame_pool.remember(frame.clone());
                }
                if config.desktop {
                    emit_presented_surface(
                        &output,
                        &config.presented_tab,
                        key,
                        genez_application::PageSurface::Cpu(frame),
                    );
                } else {
                    emit(&output, PageEvent::Frame { key, frame });
                }
            }
            "resource_request" => {
                let request: ResourceRequest = serde_json::from_value(value)
                    .map_err(|_| "Requête de ressource Servo invalide.")?;
                match resources.try_send(request) {
                    Ok(()) => {}
                    Err(error) => {
                        let request = match error {
                            mpsc::TrySendError::Full(r) | mpsc::TrySendError::Disconnected(r) => r,
                        };
                        writer.write(&page_broker::refused(
                            &request,
                            "File du courtier réseau saturée.",
                        ))?;
                        emit(
                            &output,
                            PageEvent::Audit {
                                key,
                                event: page_broker::audit(
                                    key,
                                    &request.url,
                                    EventKind::Security,
                                    EventOutcome::Blocked,
                                    "File du courtier réseau saturée.",
                                    0,
                                ),
                            },
                        );
                    }
                }
            }
            "root_scroll" => {
                let scroll = parse_root_scroll(&value)?;
                emit(&output, PageEvent::RootScroll { key, scroll });
            }
            "cursor" => {
                let cursor = parse_cursor(&value)?;
                emit(&output, PageEvent::Cursor { key, cursor });
            }
            "favicon" => {
                if let Some((origin, rgba)) = parse_favicon(&value) {
                    emit(&output, PageEvent::Favicon { key, origin, rgba });
                }
            }
            "title" => {
                let title = value.get("title").and_then(Value::as_str).unwrap_or("");
                if title.len() > 4_096 {
                    return Err("Titre Servo trop volumineux.".into());
                }
                emit(
                    &output,
                    PageEvent::Title {
                        key,
                        title: title.into(),
                    },
                );
            }
            "load" => {
                let status = value.get("status").and_then(Value::as_str).unwrap_or("");
                if open.native_navigation {
                    if status.eq_ignore_ascii_case("started") {
                        // Links and script navigations do not go through the host's
                        // Navigate command. Fence outstanding captures here too.
                        force_full = true;
                        scroll_hint = None;
                        superseded = capture.is_some();
                        delta_state = DeltaFrames::new(key);
                        // Initial loads and host-initiated transitions already
                        // have a fresh GPU pool or a pending replacement.
                        if !native_loading {
                            if let Some(gpu) = &mut gpu {
                                gpu.invalidate();
                            }
                        }
                        emit(&output, PageEvent::DocumentStarted { key });
                    }
                    native_loading = !status.eq_ignore_ascii_case("complete");
                }
                emit(
                    &output,
                    PageEvent::Load {
                        key,
                        complete: status.eq_ignore_ascii_case("complete"),
                    },
                );
                needs_frame = true;
            }
            "navigation_requested" => {
                let url = value
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or("Destination Servo invalide.")?;
                if url.len() > 8_192 {
                    return Err("Destination Servo trop volumineuse.".into());
                }
                emit(
                    &output,
                    PageEvent::Navigation {
                        key,
                        url: url.into(),
                    },
                );
            }
            "navigation" if open.native_navigation => {
                let url = bounded_navigation_url(&value)?;
                current_url.clone_from(&url);
                emit(&output, PageEvent::LocationCommitted { key, url });
            }
            "history" if open.native_navigation => {
                let entries = value
                    .get("entries")
                    .and_then(Value::as_array)
                    .ok_or("Historique Servo invalide.")?;
                let current = value
                    .get("current")
                    .and_then(Value::as_u64)
                    .and_then(|current| usize::try_from(current).ok())
                    .ok_or("Position de l’historique Servo invalide.")?;
                if entries.is_empty() || entries.len() > 128 || current >= entries.len() {
                    return Err("Historique Servo hors limites.".into());
                }
                let entries = entries
                    .iter()
                    .map(|entry| {
                        let url = entry
                            .as_str()
                            .ok_or("Adresse de l’historique Servo invalide.")?;
                        bounded_native_address(url)
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                emit(
                    &output,
                    PageEvent::History {
                        key,
                        entries,
                        current,
                    },
                );
            }
            "tool" => {
                let notice: genez_domain::interaction::Notice =
                    serde_json::from_value(value["notice"].take())
                        .map_err(|_| "Contrôle Servo invalide.")?;
                if !notice.valid() {
                    return Err("Contrôle Servo hors limites.".into());
                }
                emit(&output, PageEvent::Tool { key, notice });
            }
            "evaluation" => {
                if javascript_ping
                    .is_some_and(|(id, _)| value.get("id").and_then(Value::as_u64) == Some(id))
                {
                    javascript_ping = None;
                    javascript_unavailable_since = None;
                    continue;
                }
                let result = value.get("value").unwrap_or(&Value::Null).to_string();
                if result.len() > 1024 * 1024 {
                    return Err("Résultat JavaScript Servo supérieur à 1 Mio.".into());
                }
                emit(&output, PageEvent::Evaluation { key, value: result });
            }
            "resource" => {
                let url = value.get("url").and_then(Value::as_str).unwrap_or("");
                let allowed = value
                    .get("allowed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                emit(
                    &output,
                    PageEvent::Audit {
                        key,
                        event: page_broker::audit(
                            key,
                            url,
                            if open.native_navigation {
                                if value.get("kind").and_then(Value::as_str) == Some("Script") {
                                    EventKind::Script
                                } else {
                                    EventKind::Request
                                }
                            } else {
                                EventKind::Security
                            },
                            if allowed {
                                EventOutcome::Observed
                            } else {
                                EventOutcome::Blocked
                            },
                            if allowed && open.native_navigation {
                                "Confié au transport natif ; réponse et volume non mesurés."
                            } else if allowed {
                                "Ressource observée par le moteur Servo."
                            } else {
                                "Ressource refusée par le moteur Servo."
                            },
                            0,
                        ),
                    },
                );
            }
            "console" => {
                // A hostile page can print credentials and response bodies.
                emit(
                    &output,
                    PageEvent::Audit {
                        key,
                        event: page_broker::audit(
                            key,
                            &current_url,
                            EventKind::Script,
                            EventOutcome::Observed,
                            "Message console Servo ; contenu exclu du journal.",
                            0,
                        ),
                    },
                );
            }
            "storage" => {
                let sites = storage_sites(&value)?;
                emit(
                    &output,
                    PageEvent::Storage {
                        key,
                        sites,
                        cleared: value
                            .get("cleared")
                            .and_then(Value::as_bool)
                            .ok_or("État de purge du stockage invalide.")?,
                    },
                );
            }
            "error"
                if register_transient_heartbeat_failure(
                    value.get("id").and_then(Value::as_u64),
                    open.native_navigation && native_loading,
                    &mut javascript_ping,
                    &mut javascript_unavailable_since,
                    Instant::now(),
                ) => {}
            "error" => return Err("Le moteur Servo a signalé une erreur d’exécution.".into()),
            "closed" => return Err("La page Servo s’est fermée.".into()),
            "accepted" | "navigation" | "history" => {}
            _ => return Err("Événement Servo inconnu.".into()),
        }
    }
}

fn bounded_navigation_url(value: &Value) -> Result<String, String> {
    let url = value
        .get("url")
        .and_then(Value::as_str)
        .ok_or("Adresse native Servo invalide.")?;
    bounded_native_address(url)
}

fn bounded_native_address(url: &str) -> Result<String, String> {
    // Avoid parsing/copying a potentially large data document merely to show
    // its location. Native history remains authoritative for back/reload.
    if url.len() > 8_192 {
        return match url.split_once(':').map(|(scheme, _)| scheme) {
            Some("http" | "https" | "blob" | "data" | "about") => {
                Ok("about:genez-uri-omitted".into())
            }
            _ => Err("Schéma de navigation native Servo non autorisé.".into()),
        };
    }
    let parsed = url::Url::parse(url).map_err(|_| "Adresse native Servo invalide.")?;
    if !matches!(
        parsed.scheme(),
        "http" | "https" | "blob" | "data" | "about"
    ) || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Schéma de navigation native Servo non autorisé.".into());
    }
    Ok(url.to_string())
}

fn register_transient_heartbeat_failure(
    id: Option<u64>,
    native_loading: bool,
    pending: &mut Option<(u64, Instant)>,
    unavailable_since: &mut Option<Instant>,
    now: Instant,
) -> bool {
    if !native_loading || !pending.is_some_and(|(pending, _)| Some(pending) == id) {
        return false;
    }
    *pending = None;
    // A missing pipeline during navigation is different from a JS thread
    // that does not answer. Repeated failures cannot extend this deadline.
    unavailable_since.get_or_insert(now);
    true
}

fn javascript_timeout(
    pending: Option<(u64, Instant)>,
    unavailable_since: Option<Instant>,
    now: Instant,
) -> Option<&'static str> {
    if pending.is_some_and(|(_, sent)| now.duration_since(sent) > RESPONSE_TIMEOUT) {
        Some("JavaScript ne répond plus depuis cinq secondes ; processus Servo arrêté.")
    } else if unavailable_since
        .is_some_and(|since| now.duration_since(since) > NATIVE_CONTEXT_TIMEOUT)
    {
        Some("Contexte JavaScript indisponible depuis trente secondes pendant la navigation ; processus Servo arrêté.")
    } else {
        None
    }
}

pub(crate) fn validate_input(input: &PageInput) -> Result<(), String> {
    match input {
        PageInput::Navigate { url } => {
            if url.len() > 8_192 {
                return Err("Adresse Servo trop longue.".into());
            }
            let parsed = url::Url::parse(url).map_err(|_| "Adresse Servo invalide.")?;
            if !matches!(parsed.scheme(), "http" | "https")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err(
                    "La navigation exige une URL HTTP ou HTTPS sans identifiants intégrés.".into(),
                );
            }
            Ok(())
        }
        PageInput::Resize { width, height }
            if *width == 0
                || *height == 0
                || *width > 4096
                || *height > 4096
                || u64::from(*width) * u64::from(*height) > 8_388_608 =>
        {
            Err("Dimensions Servo invalides.".into())
        }
        PageInput::Pointer { x, y, .. } | PageInput::Mouse { x, y, .. }
            if [*x, *y]
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1_000_000.0) =>
        {
            Err("Position du pointeur invalide.".into())
        }
        PageInput::Key { key, .. } | PageInput::KeyWithModifiers { key, .. } if key.len() > 128 => {
            Err("Touche Servo trop longue.".into())
        }
        PageInput::Text { text } if text.len() > 8192 || text.chars().count() > 4096 => {
            Err("La saisie est limitée à 4 096 caractères et 8 Kio par envoi.".into())
        }
        PageInput::Wheel { x, y, dx, dy, .. } | PageInput::Scroll { x, y, dx, dy }
            if [*x, *y, *dx, *dy]
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1_000_000.0) =>
        {
            Err("Défilement Servo invalide.".into())
        }
        PageInput::SeekRoot { position } if !(0.0..=1.0).contains(position) => {
            Err("Position de défilement hors limites.".into())
        }
        PageInput::Tool(action) if !action.valid() => Err("Commande de page hors limites.".into()),
        PageInput::Evaluate { script } if script.len() > 256 * 1024 => {
            Err("Évaluation Servo supérieure à 256 Kio.".into())
        }
        _ => Ok(()),
    }
}

fn parse_root_scroll(
    value: &Value,
) -> Result<Option<genez_domain::interaction::RootScroll>, String> {
    let scroll: Option<genez_domain::interaction::RootScroll> = serde::Deserialize::deserialize(
        value
            .get("scroll")
            .ok_or("Position de défilement absente.")?,
    )
    .map_err(|_| "Position de défilement invalide.")?;
    if scroll.is_some_and(|s| !s.valid()) {
        return Err("Position de défilement hors limites.".into());
    }
    Ok(scroll)
}

fn parse_favicon(value: &Value) -> Option<(String, Arc<[u8]>)> {
    use genez_domain::interaction::{FAVICON_BASE64_LEN, FAVICON_BYTES};
    let origin = value.get("origin")?.as_str()?;
    let encoded = value.get("rgba")?.as_str()?;
    if origin.len() > 512 || encoded.len() != FAVICON_BASE64_LEN {
        return None;
    }
    let url = url::Url::parse(origin).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.origin().ascii_serialization() != origin {
        return None;
    }
    let rgba = STANDARD.decode(encoded).ok()?;
    (rgba.len() == FAVICON_BYTES).then(|| (origin.to_owned(), rgba.into()))
}

fn parse_cursor(value: &Value) -> Result<PageCursor, String> {
    let name = value
        .get("cursor")
        .and_then(Value::as_str)
        .ok_or("Curseur Servo absent.")?;
    if name.len() > 32 {
        return Err("Curseur Servo hors des limites autorisées.".into());
    }
    Ok(PageCursor::from_css(name).unwrap_or_default())
}

/// An older worker treats every pointer command as primary. Never turn a
/// secondary/middle press into a primary action while maintaining old ports.
fn compatible_input(input: PageInput, advanced: bool) -> Option<PageInput> {
    if advanced {
        return Some(input);
    }
    Some(match input {
        PageInput::Mouse {
            x,
            y,
            action,
            button: MouseButton::Primary,
            ..
        } => PageInput::Pointer { x, y, action },
        PageInput::Mouse {
            action: PointerAction::Move,
            x,
            y,
            ..
        } => PageInput::Pointer {
            x,
            y,
            action: PointerAction::Move,
        },
        PageInput::Mouse { .. } => return None,
        PageInput::PointerLeave => PageInput::Pointer {
            x: -1.0,
            y: -1.0,
            action: PointerAction::Move,
        },
        PageInput::KeyWithModifiers { key, down, .. } => PageInput::Key { key, down },
        input => input,
    })
}

#[cfg(test)]
fn input_command(key: SessionKey, id: u64, input: PageInput) -> Result<Value, String> {
    let mut line = Vec::new();
    input_line(key, id, input)?
        .write(&mut line)
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&line).map_err(|error| error.to_string())
}

fn input_line(key: SessionKey, id: u64, input: PageInput) -> Result<CommandLine, String> {
    validate_input(&input)?;
    let tab = key.tab;
    let mut command = match input {
        PageInput::Navigate { url } => {
            json!({"id":id,"command":"navigate","tab":key.tab,"url":url})
        }
        PageInput::EnableHistory => json!({"id":id,"command":"enable_history","tab":key.tab}),
        PageInput::Reload => json!({"id":id,"command":"reload","tab":key.tab}),
        PageInput::Back => json!({"id":id,"command":"back","tab":key.tab}),
        PageInput::Forward => json!({"id":id,"command":"forward","tab":key.tab}),
        PageInput::Tool(action) => json!({"id":id,"command":"tool","tab":key.tab,"action":action}),
        PageInput::Stop => json!({"id":id,"command":"stop","tab":key.tab}),
        PageInput::Focus { focused } => {
            json!({"id":id,"command":"focus","tab":key.tab,"focused":focused})
        }
        PageInput::Resize { width, height } => {
            if width == 0
                || height == 0
                || width > 4096
                || height > 4096
                || u64::from(width) * u64::from(height) > 8_388_608
            {
                return Err("Dimensions Servo invalides.".into());
            }
            json!({"id":id,"command":"resize","tab":key.tab,"width":width,"height":height})
        }
        PageInput::Pointer { x, y, action } => {
            return Ok(CommandLine::Realtime(RealtimeCommand::Pointer {
                id,
                tab,
                x: f64::from(x),
                y: f64::from(y),
                action,
                button: None,
                modifiers: None,
            }))
        }
        PageInput::Mouse {
            x,
            y,
            action,
            button,
            modifiers,
        } => {
            return Ok(CommandLine::Realtime(RealtimeCommand::Pointer {
                id,
                tab,
                x: f64::from(x),
                y: f64::from(y),
                action,
                button: Some(button),
                modifiers: Some(modifiers),
            }))
        }
        PageInput::SeekRoot { position } => {
            return Ok(CommandLine::Realtime(RealtimeCommand::SeekRoot {
                id,
                tab,
                position: f64::from(position),
            }))
        }
        PageInput::PointerLeave => json!({"id":id,"command":"pointer_leave","tab":key.tab}),
        PageInput::Key { key: name, down } => {
            if name.len() > 128 {
                return Err("Touche Servo trop longue.".into());
            }
            json!({"id":id,"command":"key","tab":key.tab,"key":name,"down":down})
        }
        PageInput::KeyWithModifiers {
            key: name,
            down,
            repeat,
            modifiers,
        } => {
            json!({"id":id,"command":"key","tab":key.tab,"key":name,"down":down,
                "repeat":repeat,"modifiers":modifiers})
        }
        PageInput::Text { text } => {
            json!({"id":id,"command":"text","tab":key.tab,"text":text})
        }
        PageInput::Wheel {
            x,
            y,
            dx,
            dy,
            smooth,
        } => {
            return Ok(CommandLine::Realtime(RealtimeCommand::Wheel {
                id,
                tab,
                smooth,
                x: f64::from(x),
                y: f64::from(y),
                dx: f64::from(dx),
                dy: f64::from(dy),
            }))
        }
        PageInput::Scroll { x, y, dx, dy } => {
            return Ok(CommandLine::Realtime(RealtimeCommand::Scroll {
                id,
                tab,
                x: f64::from(x),
                y: f64::from(y),
                dx: f64::from(dx),
                dy: f64::from(dy),
            }))
        }
        PageInput::Evaluate { script } => {
            if script.len() > 256 * 1024 {
                return Err("Évaluation Servo supérieure à 256 Kio.".into());
            }
            json!({"id":id,"command":"evaluate","tab":key.tab,"script":script})
        }
        PageInput::Snapshot | PageInput::FullSnapshot => {
            return Err("Capture interne invalide.".into());
        }
        PageInput::InspectStorage => json!({"id":id,"command":"inspect_storage","tab":key.tab}),
        PageInput::ClearStorage => json!({"id":id,"command":"clear_storage","tab":key.tab}),
    };
    let line = CommandLine::encode(&command);
    if let Some(fields) = command
        .get_mut("action")
        .and_then(|action| action.get_mut("credentials"))
        .and_then(Value::as_array_mut)
    {
        for field in fields {
            if let Value::String(value) = field {
                zeroize::Zeroize::zeroize(value);
            }
        }
    }
    line
}

fn storage_sites(value: &Value) -> Result<Vec<PageStorageSite>, String> {
    let sites = value
        .get("sites")
        .and_then(Value::as_array)
        .ok_or("Inventaire du stockage invalide.")?;
    if sites.len() > 64 {
        return Err("Inventaire du stockage supérieur à 64 sites.".into());
    }
    sites
        .iter()
        .map(|value| {
            let site = value
                .get("site")
                .and_then(Value::as_str)
                .ok_or("Site de stockage invalide.")?;
            if site.is_empty() || site.len() > 253 || site.chars().any(char::is_control) {
                return Err("Site de stockage hors limites.".into());
            }
            Ok(PageStorageSite {
                site: site.into(),
                local: value
                    .get("local")
                    .and_then(Value::as_bool)
                    .ok_or("État localStorage invalide.")?,
                session: value
                    .get("session")
                    .and_then(Value::as_bool)
                    .ok_or("État sessionStorage invalide.")?,
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn resident_bytes(pid: u32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
        .and_then(|kib| kib.checked_mul(1024))
}

#[cfg(not(target_os = "linux"))]
fn resident_bytes(_: u32) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn native_media_diagnostics_are_typed_bounded_and_do_not_become_fatal_page_errors() {
        use genez_application::PageMediaStatus;
        assert!(
            matches!(media_status(&json!({"kind":"audio-output","factory":"pulsesink","detail":"opened"})), Some(PageMediaStatus::AudioOutput { factory }) if factory == "pulsesink")
        );
        let error = media_status(
            &json!({"kind":"audio-output-error","detail":format!("\n{}", "é".repeat(600))}),
        );
        assert!(
            matches!(error, Some(PageMediaStatus::Error { message }) if message.chars().count() == 512 && !message.contains('\n'))
        );
        assert!(media_status(&json!({"kind":"audio-output","factory":""})).is_none());
        assert!(media_status(&json!({"kind":"unrecognized","detail":"ignored"})).is_none());
    }

    #[test]
    fn root_scroll_messages_are_normalized_and_reject_malformed_input() {
        let key = SessionKey {
            tab: 8,
            generation: 1,
        };
        for position in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
            assert!(input_command(key, 1, PageInput::SeekRoot { position }).is_err());
        }
        for position in [0., 0.4, 1.] {
            assert_eq!(
                input_command(key, 1, PageInput::SeekRoot { position }).unwrap(),
                json!({"command":"seek_root","id":1,"tab":8,"position":position})
            );
            let scroll = json!({"scroll":{"position":position,"visible":0.2}});
            assert_eq!(
                parse_root_scroll(&scroll).unwrap().unwrap().position,
                position
            );
        }
        assert_eq!(parse_root_scroll(&json!({"scroll":null})).unwrap(), None);
        for value in [
            json!({}),
            json!({"scroll":{"position":0.1,"visible":0}}),
            json!({"scroll":{"position":0.9,"visible":1}}),
            json!({"scroll":{"position":2,"visible":0.5}}),
        ] {
            assert!(parse_root_scroll(&value).is_err());
        }
    }

    #[test]
    fn favicons_accept_only_fixed_pixels_and_canonical_web_origins() {
        let event = |origin: &str, len: usize| json!({"origin":origin, "rgba":STANDARD.encode(vec![120;len])});
        let (origin, pixels) = parse_favicon(&event("https://site.test", 4096)).unwrap();
        assert_eq!(origin, "https://site.test");
        assert_eq!(pixels.len(), 4096);
        for bad in [
            "https://site.test/other",
            "data:text/html,",
            "file:///test",
            "https://a@site.test",
            "null",
        ] {
            assert!(parse_favicon(&event(bad, 4096)).is_none());
        }
        for len in [0, 4095, 4097, 16384] {
            assert!(parse_favicon(&event("https://site.test", len)).is_none());
        }
    }

    #[test]
    fn cursor_messages_are_bounded_keywords_and_never_native_payloads() {
        assert_eq!(
            parse_cursor(&json!({"cursor":"pointer"})).unwrap(),
            PageCursor::Pointer
        );
        assert_eq!(
            parse_cursor(&json!({"cursor":"none"})).unwrap(),
            PageCursor::None
        );
        assert_eq!(
            parse_cursor(&json!({"cursor":"col-resize"})).unwrap(),
            PageCursor::ColResize
        );
        assert_eq!(
            parse_cursor(&json!({"cursor":"future-cursor"})).unwrap(),
            PageCursor::Default
        );
        assert!(parse_cursor(&json!({"cursor":"x".repeat(33)})).is_err());
        assert!(parse_cursor(&json!({"cursor":true})).is_err());
    }

    #[test]
    fn detailed_mouse_is_finite_typed_and_cannot_become_a_primary_legacy_click() {
        let key = SessionKey {
            tab: 4,
            generation: 7,
        };
        let mouse = |x, button| PageInput::Mouse {
            x,
            y: 12.0,
            action: PointerAction::Down,
            button,
            modifiers: InputModifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            },
        };
        for x in [f32::NAN, f32::INFINITY, 1_000_001.0] {
            assert!(input_command(key, 2, mouse(x, MouseButton::Secondary)).is_err());
        }
        let value = input_command(key, 2, mouse(11.0, MouseButton::Secondary)).unwrap();
        assert_eq!(value["button"], "secondary");
        assert_eq!(value["modifiers"]["ctrl"], true);
        assert_eq!(value["modifiers"]["shift"], true);
        assert!(compatible_input(mouse(11.0, MouseButton::Secondary), false).is_none());
        assert!(compatible_input(mouse(11.0, MouseButton::Middle), false).is_none());
        assert!(matches!(
            compatible_input(mouse(11.0, MouseButton::Primary), false),
            Some(PageInput::Pointer {
                action: PointerAction::Down,
                ..
            })
        ));
        assert_eq!(
            input_command(key, 3, PageInput::PointerLeave).unwrap()["command"],
            "pointer_leave"
        );
    }

    #[test]
    fn key_modifiers_and_repeat_survive_the_process_boundary() {
        let key = SessionKey {
            tab: 4,
            generation: 7,
        };
        let value = input_command(
            key,
            9,
            PageInput::KeyWithModifiers {
                key: "ArrowLeft".into(),
                down: true,
                repeat: true,
                modifiers: InputModifiers {
                    alt: true,
                    meta: true,
                    ..Default::default()
                },
            },
        )
        .unwrap();
        assert_eq!(value["repeat"], true);
        assert_eq!(value["modifiers"]["alt"], true);
        assert_eq!(value["modifiers"]["meta"], true);
    }

    #[test]
    fn capabilities_report_effective_features_and_bound_worker_text() {
        let ready = capabilities(&json!({
            "renderer": "Mesa\nIntel", "renderer_backend": "hardware",
            "audio_backend": "gstreamer-native", "webgl": false,
            "web_animations": true, "refresh_rate_hz": 60
        }));
        assert_eq!(ready.renderer, "MesaIntel");
        assert_eq!(ready.graphics_backend, GraphicsBackend::Hardware);
        assert_eq!(ready.audio_backend, "gstreamer-native");
        assert!(!ready.webgl);
        assert!(ready.web_animations);
        assert_eq!(ready.refresh_rate_hz, 60);
        let unknown = capabilities(&json!({
            "renderer": "é".repeat(300), "renderer_backend": "pretend-fast",
            "audio_backend": "a".repeat(100), "webgl": "true", "refresh_rate_hz": 999
        }));
        assert_eq!(unknown.renderer.chars().count(), 256);
        assert_eq!(unknown.audio_backend.len(), 64);
        assert_eq!(unknown.graphics_backend, GraphicsBackend::Unknown);
        assert!(!unknown.webgl);
        assert!(!unknown.web_animations);
        assert_eq!(unknown.refresh_rate_hz, 0);
    }

    #[test]
    fn focus_commands_remain_ordered_and_correlated_with_the_page() {
        let key = SessionKey {
            tab: 8,
            generation: 2,
        };
        for focused in [true, false] {
            assert_eq!(
                input_command(key, 7, PageInput::Focus { focused }).unwrap(),
                json!({"id": 7, "command": "focus", "tab": 8, "focused": focused})
            );
        }
    }

    #[test]
    fn gpu_replies_must_arrive_on_the_private_image_channel() {
        for event in ["gpu_busy", "gpu_frame"] {
            let mut line =
                serde_json::to_vec(&json!({"event":event,"id":7,"tab":1,"epoch":2})).unwrap();
            line.push(b'\n');
            assert!(read_message(&mut line.as_slice(), None).is_err());
        }
    }

    #[test]
    fn fixed_input_packets_preserve_modifiers_and_scroll_precision() {
        let key = SessionKey {
            tab: u64::MAX,
            generation: 1,
        };
        let x = -f32::MIN_POSITIVE;
        let y = 999_999.75;
        let input = PageInput::Mouse {
            x,
            y,
            button: MouseButton::Secondary,
            action: PointerAction::Move,
            modifiers: InputModifiers::default(),
        };
        let value = input_command(key, u64::MAX, input).unwrap();
        assert_eq!(value["action"], "move");
        assert_eq!(value["button"], "secondary");
        assert_eq!(value["modifiers"]["meta"], false);
        assert_eq!(value["x"].as_f64().unwrap() as f32, x);
        for (command, input) in [
            (
                "wheel",
                PageInput::Wheel {
                    x,
                    y,
                    dx: 0.125,
                    dy: -0.5,
                    smooth: true,
                },
            ),
            (
                "scroll",
                PageInput::Scroll {
                    x,
                    y,
                    dx: 0.125,
                    dy: -0.5,
                },
            ),
        ] {
            let value = input_command(key, u64::MAX, input).unwrap();
            assert_eq!(value["command"], command);
            assert_eq!(
                value.get("smooth").and_then(Value::as_bool),
                (command == "wheel").then_some(true)
            );
            assert_eq!(value["dx"], 0.125);
            assert_eq!(value["dy"], -0.5);
        }
        let legacy = input_command(
            key,
            6,
            PageInput::Pointer {
                x,
                y,
                action: PointerAction::Up,
            },
        )
        .unwrap();
        assert!(legacy.get("modifiers").is_none() && legacy.get("button").is_none());
    }

    #[test]
    fn binary_frame_payload_preserves_newlines_and_next_json_packet() {
        let header = json!({"event":"frame_raw","id":4,"tab":1,"width":2,"height":1,"byte_len":8,"format":"rgba8"});
        let pixels = vec![b'\n', b'{', 0, 255, b'\n', b'}', 42, 255];
        let mut bytes = serde_json::to_vec(&header).unwrap();
        bytes.push(b'\n');
        bytes.extend_from_slice(&pixels);
        bytes.extend_from_slice(b"{\"event\":\"pong\",\"id\":5}\n");
        let mut reader = BufReader::with_capacity(3, Cursor::new(bytes));
        let raw = read_message(&mut reader, None).unwrap();
        assert_eq!(raw.value["id"], 4);
        assert_eq!(raw.rgba.unwrap(), pixels);
        let pong = read_message(&mut reader, None).unwrap();
        assert_eq!(pong.value["event"], "pong");
        assert_eq!(pong.value["id"], 5);
        assert!(pong.rgba.is_none());
    }

    #[test]
    fn capture_responses_require_both_the_expected_command_and_a_typed_matching_tab() {
        let key = SessionKey {
            tab: 8,
            generation: 2,
        };
        let good = json!({"event":"frame_delta","id":7,"tab":8});
        assert!(validate_capture_response(&good, key, Some(7)).is_ok());
        assert!(validate_capture_response(&good, key, None).is_err());
        assert!(validate_capture_response(&good, key, Some(9)).is_err());
        for tab in [Value::Null, json!("8"), json!(9)] {
            let mut bad = good.clone();
            bad["tab"] = tab;
            assert!(validate_capture_response(&bad, key, Some(7)).is_err());
        }
        let mut missing = good;
        missing.as_object_mut().unwrap().remove("tab");
        assert!(validate_capture_response(&missing, key, Some(7)).is_err());
    }

    #[test]
    fn delta_payloads_preserve_binary_boundaries_and_empty_frames_read_no_next_packet_bytes() {
        let header = json!({"event":"frame_delta","id":4,"tab":1,"width":2,"height":1,
            "frame_id":2,"base_id":1,"byte_len":4,"format":"rgba8",
            "rects":[{"x":1,"y":0,"width":1,"height":1}]});
        let empty = json!({"event":"frame_delta","id":5,"tab":1,"width":2,"height":1,
            "frame_id":3,"base_id":2,"byte_len":0,"format":"rgba8","rects":[]});
        let pixels = [b'\n', b'{', 0, 128];
        let mut bytes = serde_json::to_vec(&header).unwrap();
        bytes.push(b'\n');
        bytes.extend_from_slice(&pixels);
        bytes.extend_from_slice(&serde_json::to_vec(&empty).unwrap());
        bytes.extend_from_slice(b"\n{\"event\":\"pong\",\"id\":6}\n");
        let mut reader = BufReader::with_capacity(3, Cursor::new(bytes));
        assert_eq!(
            read_message(&mut reader, None).unwrap().rgba.unwrap(),
            pixels
        );
        assert!(read_message(&mut reader, None)
            .unwrap()
            .rgba
            .unwrap()
            .is_empty());
        assert_eq!(read_message(&mut reader, None).unwrap().value["id"], 6);
        let mut truncated = serde_json::to_vec(&header).unwrap();
        truncated.extend_from_slice(b"\n\0");
        assert!(read_message(&mut Cursor::new(truncated), None).is_err());
    }

    #[test]
    fn pooled_binary_read_overwrites_every_pixel_and_keeps_packet_boundaries() {
        let pool = FramePool::default();
        let previous = Arc::new(PageFrame {
            width: 2,
            height: 1,
            rgba: vec![77; 8],
            revision: 1,
            damage: None,
        });
        let address = previous.rgba.as_ptr();
        pool.remember(previous);
        let header = json!({"event":"frame_raw","id":4,"tab":1,"width":2,"height":1,"byte_len":8,"format":"rgba8"});
        let pixels = [b'\n', b'{', 0, 255, b'\n', b'}', 42, 128];
        let mut bytes = serde_json::to_vec(&header).unwrap();
        bytes.push(b'\n');
        bytes.extend_from_slice(&pixels);
        bytes.extend_from_slice(b"{\"event\":\"pong\",\"id\":5}\n");
        let mut reader = BufReader::with_capacity(3, Cursor::new(bytes));
        let raw = read_message(&mut reader, Some(&pool)).unwrap();
        let rgba = raw.rgba.unwrap();
        assert_eq!(rgba.as_ptr(), address);
        assert_eq!(rgba, pixels);
        assert_eq!(pool.reused(), 1);
        assert_eq!(
            read_message(&mut reader, Some(&pool)).unwrap().value["event"],
            "pong"
        );

        pool.remember(Arc::new(PageFrame {
            width: 2,
            height: 1,
            rgba,
            revision: 2,
            damage: None,
        }));
        let mut truncated = serde_json::to_vec(&header).unwrap();
        truncated.extend_from_slice(b"\n\0\0\0");
        assert!(read_message(&mut Cursor::new(truncated), Some(&pool)).is_err());
        assert_eq!(pool.reused(), 2);
        assert!(
            pool.take(8).is_none(),
            "partially overwritten pixels cannot be published"
        );
    }

    /// Isolates the complete host reader: JSON header validation, allocation or
    /// reuse and exact payload copy. It excludes a pipe, Servo and the GUI.
    #[test]
    #[ignore = "manual optimized reader benchmark; requires an otherwise idle host"]
    fn benchmark_raw_reader_frame_pool() {
        const WARMUP: usize = 8;
        const SAMPLES: usize = 48;
        let mut cases = Vec::new();
        for (width, height) in [(1920u32, 1080u32), (3840, 2160)] {
            let size = width as usize * height as usize * 4;
            let header = json!({"event":"frame_raw","id":4,"tab":1,"width":width,"height":height,"byte_len":size,"format":"rgba8"});
            let mut packet = serde_json::to_vec(&header).unwrap();
            packet.push(b'\n');
            packet.resize(packet.len() + size, 0xA5);
            let pool = FramePool::default();
            let mut baseline = Vec::with_capacity(SAMPLES);
            let mut pooled = Vec::with_capacity(SAMPLES);
            let mut measured_reuses = 0;
            for sample in 0..WARMUP + SAMPLES {
                // Alternate order to avoid always giving one policy a warmer
                // source buffer/cache or a later place in the CPU frequency ramp.
                for reuse in if sample % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let mut reader = Cursor::new(packet.as_slice());
                    let before = pool.reused();
                    let started = Instant::now();
                    let message = read_message(&mut reader, reuse.then_some(&pool)).unwrap();
                    let elapsed = started.elapsed().as_secs_f64() * 1000.;
                    let rgba = message.rgba.unwrap();
                    std::hint::black_box(rgba.as_slice());
                    if sample >= WARMUP {
                        if reuse {
                            pooled.push(elapsed);
                            measured_reuses += pool.reused() - before;
                        } else {
                            baseline.push(elapsed);
                        }
                    }
                    if reuse {
                        pool.remember(Arc::new(PageFrame {
                            width,
                            height,
                            rgba,
                            revision: sample as u64,
                            damage: None,
                        }));
                    }
                }
            }
            let distribution = |mut samples: Vec<f64>| {
                samples.sort_by(f64::total_cmp);
                json!({
                    "samples": samples.len(),
                    "median_ms": (samples[samples.len() / 2 - 1] + samples[samples.len() / 2]) / 2.,
                    "p95_ms": samples[(samples.len() * 95).div_ceil(100) - 1],
                    "min_ms": samples[0],
                    "max_ms": samples[samples.len() - 1],
                })
            };
            assert_eq!(measured_reuses, SAMPLES);
            cases.push(json!({
                "width":width, "height":height, "rgba_bytes":size,
                "warmup_per_policy":WARMUP,
                "allocating_reader":distribution(baseline),
                "pooled_reader":distribution(pooled),
                "reused_payload_allocations":measured_reuses,
                "pool_frame_limit":2,
                "pool_byte_limit":64 * 1024 * 1024,
            }));
        }
        let report = json!({
            "scope":"read_message over an in-memory Cursor: validated JSON header + full exact RGBA read; excludes Servo, IPC, egui, GPU and screen",
            "profile_hint":"run with --profile browser; debug timings are not performance evidence",
            "cases":cases,
        });
        if let Some(path) = std::env::var_os("GENEZ_FRAME_POOL_BENCH_OUTPUT") {
            std::fs::write(
                path,
                format!("{}\n", serde_json::to_string_pretty(&report).unwrap()),
            )
            .unwrap();
        }
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    }

    #[test]
    fn binary_frames_reject_invalid_headers_and_truncated_payloads() {
        let good = json!({"event":"frame_raw","width":1,"height":1,"byte_len":4,"format":"rgba8"});
        for (key, bad) in [
            ("width", json!(0)),
            ("width", json!(4097)),
            ("height", json!(4097)),
            ("width", json!(u64::MAX)),
            ("byte_len", json!(3)),
            ("format", json!("rgba32f")),
        ] {
            let mut header = good.clone();
            header[key] = bad;
            assert!(raw_frame_dimensions(&header).is_err(), "{header}");
        }
        // Preserve the PagePort contract for portrait surfaces: each side
        // may reach 4096, while their product stays below the 32 MiB budget.
        assert_eq!(
            raw_frame_dimensions(
                &json!({"width":1,"height":4096,"byte_len":16384,"format":"rgba8"})
            )
            .unwrap(),
            (1, 4096, 16384)
        );
        assert!(raw_frame_dimensions(
            &json!({"width":4096,"height":4096,"byte_len":67108864,"format":"rgba8"})
        )
        .is_err());
        let mut truncated = serde_json::to_vec(&good).unwrap();
        truncated.extend_from_slice(b"\n\0\0\0");
        assert!(read_message(&mut Cursor::new(truncated), None).is_err());
        assert!(read_message(&mut Cursor::new(b"{\"event\":\"pong\"}"), None).is_err());
    }

    #[test]
    fn native_navigation_controls_are_correlated_and_urls_validated_before_dispatch() {
        let key = SessionKey {
            tab: 8,
            generation: 12,
        };
        for (input, name) in [
            (PageInput::Reload, "reload"),
            (PageInput::Back, "back"),
            (PageInput::Forward, "forward"),
            (PageInput::Stop, "stop"),
        ] {
            assert_eq!(
                input_command(key, 99, input).unwrap(),
                json!({"id":99,"command":name,"tab":8})
            );
        }
        assert_eq!(
            input_command(
                key,
                100,
                PageInput::Navigate {
                    url: "https://example.test/?q=Rust".into()
                }
            )
            .unwrap(),
            json!({"id":100,"command":"navigate","tab":8,"url":"https://example.test/?q=Rust"})
        );
        for url in [
            "file:///etc/passwd".into(),
            "javascript:alert(1)".into(),
            "https://user:password@example.test".into(),
            format!("https://example.test/{}", "a".repeat(8192)),
        ] {
            assert!(validate_input(&PageInput::Navigate { url }).is_err());
        }
        assert_eq!(
            bounded_navigation_url(&json!({"url":"https://example.test/final"})).unwrap(),
            "https://example.test/final"
        );
        assert!(bounded_navigation_url(&json!({"url":"file:///etc/passwd"})).is_err());
        assert_eq!(
            bounded_navigation_url(
                &json!({"url":"https://example.test/".to_owned()+&"x".repeat(8192)})
            )
            .unwrap(),
            "about:genez-uri-omitted"
        );
    }

    #[test]
    fn native_document_locations_accept_local_schemes_and_bound_history_without_losing_positions() {
        let entries = [
            "https://example.test/#/wallet".to_string(),
            "blob:https://example.test/467f44ea-5733-4ad9-af29-c4fc00325770".to_string(),
            "data:text/html,%3Cp%3Elocal%3C/p%3E".to_string(),
            "about:blank".to_string(),
            format!("data:text/html,{}", "x".repeat(64 * 1024)),
        ];
        let normalized = entries
            .iter()
            .map(|url| bounded_native_address(url))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(&normalized[..4], &entries[..4]);
        assert_eq!(
            normalized.len(),
            entries.len(),
            "Omitting a long URI must not shift the history cursor"
        );
        assert_eq!(normalized[4], "about:genez-uri-omitted");
        assert!(normalized.iter().all(|entry| entry.len() <= 8192));
        assert!(bounded_native_address("file:///etc/passwd").is_err());
        assert!(bounded_native_address("https://user:secret@example.test/").is_err());
    }

    #[test]
    fn missing_pipeline_retries_do_not_extend_the_context_deadline_or_disable_hung_js_detection() {
        let start = Instant::now();
        let mut pending = Some((100, start));
        let mut unavailable = None;
        assert!(register_transient_heartbeat_failure(
            Some(100),
            true,
            &mut pending,
            &mut unavailable,
            start + Duration::from_secs(1)
        ));
        assert!(pending.is_none());
        let first_failure = unavailable;
        assert!(
            javascript_timeout(pending, unavailable, start + Duration::from_secs(10)).is_none(),
            "Slow initial native navigation gets time to create its pipeline"
        );
        pending = Some((101, start + Duration::from_secs(10)));
        assert!(
            !register_transient_heartbeat_failure(
                Some(999),
                true,
                &mut pending,
                &mut unavailable,
                start + Duration::from_secs(11)
            ),
            "An unrelated error is still fatal"
        );
        assert!(register_transient_heartbeat_failure(
            Some(101),
            true,
            &mut pending,
            &mut unavailable,
            start + Duration::from_secs(11)
        ));
        assert_eq!(
            unavailable, first_failure,
            "Repeated errors must not renew the deadline"
        );
        assert!(
            javascript_timeout(pending, unavailable, start + Duration::from_secs(32)).is_some()
        );

        pending = Some((102, start + Duration::from_secs(12)));
        let error =
            javascript_timeout(pending, unavailable, start + Duration::from_secs(18)).unwrap();
        assert!(
            error.contains("cinq secondes"),
            "A real JS loop receives only the five-second pending-probe budget"
        );
        assert!(
            !register_transient_heartbeat_failure(
                Some(102),
                false,
                &mut pending,
                &mut unavailable,
                start + Duration::from_secs(13)
            ),
            "Protected modes and a non-loading document retain fatal error handling"
        );
    }

    #[test]
    fn rejects_png_before_interpreting_any_encoded_content() {
        let mut reader = Cursor::new(b"{\"event\":\"screenshot\",\"png_base64\":\"ignored\"}\n");
        assert!(read_message(&mut reader, None).is_err());
    }

    #[test]
    fn rejects_nonfinite_input_before_queuing() {
        assert!(validate_input(&PageInput::Pointer {
            x: f32::NAN,
            y: 0.0,
            action: PointerAction::Move
        })
        .is_err());
        assert!(validate_input(&PageInput::Resize {
            width: 4096,
            height: 4096
        })
        .is_err());
        assert!(validate_input(&PageInput::Evaluate {
            script: "a".repeat(256 * 1024 + 1)
        })
        .is_err());
    }

    #[test]
    fn storage_protocol_exposes_only_bounded_native_presence() {
        let value =
            json!({"sites":[{"site":"example.test","local":true,"session":false}],"cleared":false});
        let sites = storage_sites(&value).unwrap();
        assert_eq!(
            sites,
            vec![PageStorageSite {
                site: "example.test".into(),
                local: true,
                session: false
            }]
        );
        assert!(storage_sites(
            &json!({"sites":[{"site":"x".repeat(254),"local":true,"session":false}]})
        )
        .is_err());
        assert!(storage_sites(&json!({"sites":(0..65).map(|_| json!({"site":"example.test","local":true,"session":false})).collect::<Vec<_>>()})).is_err());
        let key = SessionKey {
            tab: 1,
            generation: 2,
        };
        assert_eq!(
            input_command(key, 4, PageInput::InspectStorage).unwrap()["command"],
            "inspect_storage"
        );
        assert_eq!(
            input_command(key, 5, PageInput::ClearStorage).unwrap()["command"],
            "clear_storage"
        );
    }

    #[test]
    fn text_input_is_batched_and_bounded_before_entering_the_process_queue() {
        let key = SessionKey {
            tab: 3,
            generation: 7,
        };
        let text = "café et chocolat ".repeat(50);
        let command = input_command(key, 9, PageInput::Text { text: text.clone() }).unwrap();
        assert_eq!(
            command,
            json!({"id":9,"command":"text","tab":3,"text":text})
        );
        for text in ["x".repeat(4097), "界".repeat(2731)] {
            assert!(validate_input(&PageInput::Text { text: text.clone() }).is_err());
            assert!(input_command(key, 10, PageInput::Text { text }).is_err());
        }
        assert!(validate_input(&PageInput::Text {
            text: "é".repeat(4096)
        })
        .is_ok());
    }
}
