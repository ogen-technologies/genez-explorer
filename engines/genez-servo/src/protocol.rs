use genez_domain::security::SecuritySettings;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::sync::Arc;

use crate::frame_transport::{FramePixels, FrameRect, MAX_FRAME_RECTS, checked_frame_len};

pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_RESOURCE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_RESOURCES: usize = 128;
pub const MAX_TABS: usize = 16;
pub const MAX_RAW_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Every command has a caller-owned id; asynchronous results retain that id.
#[derive(Debug, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// Bytes are supplied by the trusted browser broker, never by file://.
    Open {
        tab: u64,
        url: String,
        #[serde(default)]
        html: String,
        /// Original HTML bytes preserve native decoding and form encoding.
        #[serde(default)]
        body_base64: Option<String>,
        /// Standard first load uses Servo's complete native HTTP stack.
        #[serde(default)]
        native_navigation: bool,
        #[serde(default)]
        resources: Vec<MemoryResource>,
        #[serde(default)]
        brokered: bool,
        #[serde(default)]
        local: bool,
        #[serde(default)]
        settings: Option<SecuritySettings>,
        #[serde(default)]
        headers: Vec<(String, String)>,
        #[serde(default = "default_width")]
        width: u32,
        #[serde(default = "default_height")]
        height: u32,
        /// Legacy callers open a visible page. Hidden pages retain media and
        /// timers while native rendering and animation callbacks are throttled.
        #[serde(default = "default_true")]
        visible: bool,
    },
    Resize {
        tab: u64,
        width: u32,
        height: u32,
    },
    Navigate {
        tab: u64,
        url: String,
    },
    Reload {
        tab: u64,
    },
    EnableHistory {
        tab: u64,
    },
    Back {
        tab: u64,
    },
    Forward {
        tab: u64,
    },
    Tool {
        tab: u64,
        action: genez_domain::interaction::Action,
    },
    Stop {
        tab: u64,
    },
    Focus {
        tab: u64,
        focused: bool,
    },
    TrimHidden {
        tab: u64,
    },
    Visibility {
        tab: u64,
        visible: bool,
    },
    ResourceResponse {
        tab: u64,
        request: u64,
        status: u16,
        url: String,
        #[serde(default)]
        headers: Vec<(String, String)>,
        #[serde(default)]
        body_base64: String,
        #[serde(default)]
        error: Option<String>,
    },
    Ping {
        /// One-way hint from the memory supervisor for this worker's lifetime.
        #[serde(default)]
        compact_history: bool,
    },
    ConfigurePresentation {
        external_clock: bool,
        refresh_millihertz: u32,
        /// Only successful continuous input receipts are optional.
        #[serde(default)]
        omit_motion_acks: bool,
    },
    BeginFrame {
        sequence: u64,
    },
    SnapshotGpu {
        tab: u64,
        epoch: u64,
    },
    InspectStorage {
        tab: u64,
    },
    ClearStorage {
        tab: u64,
    },
    /// Physical wheel in DOM pixel units. Servo owns the default action.
    Wheel {
        tab: u64,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        #[serde(default)]
        smooth: bool,
    },
    SeekRoot {
        tab: u64,
        position: f32,
    },
    Scroll {
        tab: u64,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Evaluate {
        tab: u64,
        script: String,
    },
    Pointer {
        tab: u64,
        x: f32,
        y: f32,
        action: PointerAction,
        #[serde(default)]
        button: MouseButton,
        #[serde(default)]
        modifiers: InputModifiers,
    },
    PointerLeave {
        tab: u64,
    },
    Key {
        tab: u64,
        key: String,
        #[serde(default)]
        down: bool,
        #[serde(default)]
        repeat: bool,
        #[serde(default)]
        modifiers: InputModifiers,
    },
    /// Text stays inside native input handling and is never JavaScript source.
    Text {
        tab: u64,
        text: String,
    },
    /// Returns PNG bytes as base64, with no arbitrary filesystem writes.
    Screenshot {
        tab: u64,
        /// Read the current painted frame without waiting for page quiescence.
        #[serde(default)]
        live: bool,
    },
    /// A JSONL metadata header followed by exactly width * height * 4 RGBA8 bytes.
    /// The payload has no trailing newline and never passes through PNG/base64.
    SnapshotRaw {
        tab: u64,
    },
    /// Exact RGBA rectangles relative to the last received frame id. A missing
    /// or stale base always returns one complete rectangle instead.
    SnapshotDelta {
        tab: u64,
        #[serde(default)]
        base_id: Option<u64>,
        #[serde(default)]
        scroll_y: Option<i32>,
        #[serde(default)]
        scroll_patches: bool,
    },
    Close {
        tab: u64,
    },
    Shutdown,
}

impl Command {
    pub fn is_continuous_motion(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                action: PointerAction::Move,
                ..
            } | Self::Wheel { .. }
                | Self::Scroll { .. }
                | Self::SeekRoot { .. }
        )
    }
}

fn default_width() -> u32 {
    1024
}
fn default_height() -> u32 {
    768
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryResource {
    pub url: String,
    pub content_type: String,
    pub body: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerAction {
    Move,
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Primary,
    Secondary,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

#[derive(Debug, Serialize)]
pub struct StorageSite {
    pub site: String,
    pub local: bool,
    pub session: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Ready {
        protocol: u32,
        engine: &'static str,
        version: &'static str,
        network: &'static str,
        document_bytes: bool,
        native_network: bool,
        site_service: bool,
        routed: bool,
        native_navigation: bool,
        raw_frames: bool,
        delta_frames: bool,
        renderer: String,
        renderer_backend: &'static str,
        audio_backend: &'static str,
        media_source: bool,
        webgl: bool,
        web_animations: bool,
        refresh_rate_hz: u16,
        focus_events: bool,
        visibility_events: bool,
        trim_hidden: bool,
        advanced_input: bool,
        dom_wheel: bool,
        smooth_wheel: bool,
        scroll_bands: bool,
        scroll_patches: bool,
        cursor_events: bool,
        image_channel: bool,
        gpu_frames: bool,
        gpu_formats: Vec<serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gpu_failure: Option<String>,
        external_begin_frame: bool,
    },
    FrameInterest {
        pending: bool,
    },
    GpuFallback {
        id: Option<u64>,
        tab: Option<u64>,
        reason: String,
    },
    GpuPoolReady {
        tab: u64,
        epoch: u64,
    },
    GpuPoolRetired {
        tab: u64,
        epoch: u64,
    },
    Accepted {
        id: u64,
        tab: u64,
    },
    TrimResult {
        id: u64,
        tab: u64,
        scheduled: bool,
    },
    Pong {
        id: u64,
    },
    ResourceRequest {
        tab: u64,
        request: u64,
        timeout_ms: u64,
        url: String,
        kind: String,
        method: String,
        headers: Vec<(String, String)>,
    },
    Storage {
        tab: u64,
        sites: Vec<StorageSite>,
        cleared: bool,
    },
    NavigationRequested {
        tab: u64,
        url: String,
    },
    Navigation {
        tab: u64,
        url: String,
    },
    History {
        tab: u64,
        entries: Vec<String>,
        current: usize,
    },
    RootScroll {
        tab: u64,
        scroll: Option<genez_domain::interaction::RootScroll>,
    },
    Cursor {
        tab: u64,
        cursor: &'static str,
    },
    MediaStatus {
        kind: &'static str,
        factory: Option<String>,
        detail: String,
    },
    Favicon {
        tab: u64,
        origin: String,
        rgba: String,
    },
    Title {
        tab: u64,
        title: Option<String>,
    },
    Load {
        tab: u64,
        status: String,
    },
    Frame {
        tab: u64,
    },
    Resource {
        tab: Option<u64>,
        url: String,
        kind: String,
        allowed: bool,
        reason: String,
        bytes: usize,
    },
    Tool {
        tab: u64,
        notice: genez_domain::interaction::Notice,
    },
    Evaluation {
        id: u64,
        tab: u64,
        value: serde_json::Value,
    },
    Screenshot {
        id: u64,
        tab: u64,
        width: u32,
        height: u32,
        png_base64: String,
    },
    FrameRaw {
        id: u64,
        tab: u64,
        width: u32,
        height: u32,
        byte_len: usize,
        format: &'static str,
        /// Top-left origin, tightly packed, non-premultiplied RGBA8.
        #[serde(skip)]
        rgba: Vec<u8>,
    },
    FrameDelta {
        id: u64,
        tab: u64,
        width: u32,
        height: u32,
        frame_id: u64,
        base_id: Option<u64>,
        byte_len: usize,
        format: &'static str,
        rects: Vec<FrameRect>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timings: Option<[u64; 5]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        scroll_y: Option<i32>,
        /// Top-left, tightly packed RGBA rows, concatenated in rect order.
        #[serde(skip)]
        rgba: Arc<FramePixels>,
    },
    Console {
        tab: Option<u64>,
        level: String,
        message: String,
    },
    Closed {
        tab: u64,
    },
    Error {
        id: Option<u64>,
        tab: Option<u64>,
        message: String,
    },
}

impl Event {
    /// Write one indivisible protocol packet from the stdout writer thread.
    /// Only the header is JSONL; raw image bytes may themselves contain LF/NUL.
    pub fn write_packet(&self, output: &mut impl Write) -> io::Result<()> {
        if let Self::FrameDelta {
            width,
            height,
            frame_id,
            base_id,
            byte_len,
            format,
            rects,
            rgba,
            scroll_y,
            ..
        } = self
        {
            let valid_rects = rects.iter().enumerate().all(|(index, rect)| {
                rect.width > 0
                    && rect.height > 0
                    && rect
                        .x
                        .checked_add(rect.width)
                        .is_some_and(|end| end <= *width)
                    && rect
                        .y
                        .checked_add(rect.height)
                        .is_some_and(|end| end <= *height)
                    && rects[..index].iter().all(|previous| {
                        rect.x >= previous.x + previous.width
                            || previous.x >= rect.x + rect.width
                            || rect.y >= previous.y + previous.height
                            || previous.y >= rect.y + rect.height
                    })
            });
            let expected = rects
                .iter()
                .try_fold(0usize, |sum, rect| sum.checked_add(rect.byte_len()?));
            let full = rects.as_slice()
                == [FrameRect {
                    x: 0,
                    y: 0,
                    width: *width,
                    height: *height,
                }];
            if checked_frame_len(*width, *height).is_none()
                || *frame_id == 0
                || base_id.is_some_and(|base| base == 0 || base >= *frame_id)
                || rects.len() > MAX_FRAME_RECTS
                || !valid_rects
                || (base_id.is_none() && !full)
                || scroll_y.is_some_and(|dy| {
                    base_id.is_none()
                        || !crate::frame_transport::valid_scroll(*width, *height, dy, rects)
                })
                || expected != Some(*byte_len)
                || *byte_len != rgba.len()
                || *byte_len > MAX_RAW_FRAME_BYTES
                || *format != "rgba8"
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid delta frame",
                ));
            }
        }
        if let Self::FrameRaw {
            width,
            height,
            byte_len,
            format,
            rgba,
            ..
        } = self
        {
            let expected = (*width as usize)
                .checked_mul(*height as usize)
                .and_then(|pixels| pixels.checked_mul(4));
            if *width == 0
                || *height == 0
                || *width > 4096
                || *height > 4096
                || *byte_len > MAX_RAW_FRAME_BYTES
                || expected != Some(*byte_len)
                || *byte_len != rgba.len()
                || *format != "rgba8"
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid raw frame",
                ));
            }
        }
        serde_json::to_writer(&mut *output, self).map_err(io::Error::other)?;
        output.write_all(b"\n")?;
        match self {
            Self::FrameRaw { rgba, .. } => output.write_all(rgba)?,
            Self::FrameDelta { rgba, .. } => output.write_all(rgba)?,
            _ => {}
        }
        Ok(())
    }

    /// These notifications must not stop command intake: a frame notification
    /// can itself require a capture command before the engine becomes idle.
    pub fn is_telemetry(&self) -> bool {
        matches!(
            self,
            Self::Frame { .. }
                | Self::FrameInterest { .. }
                | Self::RootScroll { .. }
                | Self::Cursor { .. }
                | Self::Favicon { .. }
                | Self::MediaStatus { .. }
                | Self::Resource { .. }
                | Self::Console { .. }
        )
    }

    /// A coalesced frame is an outstanding redraw obligation: discarding its
    /// sole notification would leave the dirty tab waiting forever. Only
    /// diagnostic observations may be evicted to make room for request data.
    pub fn is_discardable(&self) -> bool {
        matches!(self, Self::Resource { .. } | Self::Console { .. })
    }

    pub fn queued_bytes(&self) -> usize {
        match self {
            Self::FrameRaw { rgba, .. } => rgba.len().saturating_add(256),
            Self::FrameDelta { rgba, rects, .. } => {
                rgba.len().saturating_add(512 + rects.len() * 128)
            }
            Self::Screenshot { png_base64, .. } => png_base64.len().saturating_add(256),
            event => serde_json::to_vec(event).map_or(MAX_MESSAGE_BYTES, |json| json.len() + 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Read};

    #[test]
    fn history_pressure_is_an_optional_boolean_on_the_existing_heartbeat() {
        for (request, expected) in [
            (r#"{"id":7,"command":"ping"}"#, false),
            (r#"{"id":8,"command":"ping","compact_history":true}"#, true),
        ] {
            let request: Request = serde_json::from_str(request).unwrap();
            assert!(
                matches!(request.command, Command::Ping { compact_history } if compact_history == expected)
            );
        }
        assert!(
            serde_json::from_str::<Request>(r#"{"id":9,"command":"ping","compact_history":1}"#)
                .is_err()
        );
    }

    #[test]
    fn mouse_and_keyboard_extensions_keep_legacy_defaults_and_reject_unknown_buttons() {
        let request: Request = serde_json::from_str(
            r#"{"id":1,"command":"pointer","tab":2,"x":3,"y":4,"action":"down"}"#,
        )
        .unwrap();
        assert!(matches!(
            request.command,
            Command::Pointer {
                button: MouseButton::Primary,
                modifiers: InputModifiers {
                    ctrl: false,
                    alt: false,
                    shift: false,
                    meta: false
                },
                ..
            }
        ));
        let request: Request = serde_json::from_str(
            r#"{"id":1,"command":"pointer","tab":2,"x":3,"y":4,"action":"down","button":"middle","modifiers":{"ctrl":true}}"#,
        ).unwrap();
        assert!(matches!(
            request.command,
            Command::Pointer {
                button: MouseButton::Middle,
                modifiers: InputModifiers {
                    ctrl: true,
                    shift: false,
                    ..
                },
                ..
            }
        ));
        assert!(serde_json::from_str::<Request>(
            r#"{"id":1,"command":"pointer","tab":2,"x":3,"y":4,"action":"down","button":"execute"}"#,
        ).is_err());
        let request: Request =
            serde_json::from_str(r#"{"id":1,"command":"key","tab":2,"key":"Enter","down":true}"#)
                .unwrap();
        assert!(matches!(
            request.command,
            Command::Key { repeat: false, .. }
        ));
        assert_eq!(
            serde_json::to_value(Event::Cursor {
                tab: 2,
                cursor: "none"
            })
            .unwrap(),
            serde_json::json!({"event":"cursor","tab":2,"cursor":"none"})
        );
    }

    fn raw_frame(bytes: Vec<u8>) -> Event {
        Event::FrameRaw {
            id: 17,
            tab: 4,
            width: 2,
            height: 1,
            byte_len: 8,
            format: "rgba8",
            rgba: bytes,
        }
    }

    #[test]
    fn raw_packets_preserve_binary_bytes_and_the_following_json_boundary() {
        let rgba = vec![b'\n', 0, b'{', 255, b'}', b'\r', 34, 0];
        let mut wire = Vec::new();
        raw_frame(rgba.clone()).write_packet(&mut wire).unwrap();
        Event::Pong { id: 18 }.write_packet(&mut wire).unwrap();
        let mut input = std::io::Cursor::new(wire);
        let mut header = String::new();
        input.read_line(&mut header).unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&header).unwrap();
        assert_eq!(metadata["event"], "frame_raw");
        assert_eq!(metadata["byte_len"], 8);
        assert_eq!(metadata["format"], "rgba8");
        assert!(metadata.get("rgba").is_none());
        let mut payload = [0_u8; 8];
        input.read_exact(&mut payload).unwrap();
        assert_eq!(payload.as_slice(), rgba);
        header.clear();
        input.read_line(&mut header).unwrap();
        assert_eq!(header, "{\"event\":\"pong\",\"id\":18}\n");
        assert_eq!(input.position() as usize, input.get_ref().len());
    }

    fn delta_frame(rects: Vec<FrameRect>, bytes: Vec<u8>, base_id: Option<u64>) -> Event {
        Event::FrameDelta {
            id: 20,
            tab: 2,
            width: 2,
            height: 2,
            frame_id: 7,
            base_id,
            byte_len: bytes.len(),
            format: "rgba8",
            rects,
            timings: None,
            scroll_y: None,
            rgba: FramePixels::owned(bytes),
        }
    }

    #[test]
    fn optional_delta_packets_preserve_exact_binary_boundaries_and_empty_updates() {
        let request: Request =
            serde_json::from_str(r#"{"id":1,"command":"snapshot_delta","tab":2}"#).unwrap();
        assert!(matches!(
            request.command,
            Command::SnapshotDelta {
                tab: 2,
                base_id: None,
                scroll_y: None,
                scroll_patches: false,
            }
        ));
        let payload = vec![b'\n', 0, 255, 1];
        let packet = delta_frame(
            vec![FrameRect {
                x: 1,
                y: 1,
                width: 1,
                height: 1,
            }],
            payload.clone(),
            Some(6),
        );
        let mut wire = Vec::new();
        packet.write_packet(&mut wire).unwrap();
        delta_frame(Vec::new(), Vec::new(), Some(6))
            .write_packet(&mut wire)
            .unwrap();
        Event::Pong { id: 21 }.write_packet(&mut wire).unwrap();
        let mut input = std::io::Cursor::new(wire);
        let mut header = String::new();
        input.read_line(&mut header).unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&header).unwrap();
        assert_eq!(metadata["event"], "frame_delta");
        assert_eq!(metadata["frame_id"], 7);
        assert_eq!(metadata["base_id"], 6);
        assert!(metadata.get("rgba").is_none());
        let mut received = [0; 4];
        input.read_exact(&mut received).unwrap();
        assert_eq!(received.as_slice(), payload);
        header.clear();
        input.read_line(&mut header).unwrap();
        let empty: serde_json::Value = serde_json::from_str(&header).unwrap();
        assert_eq!(empty["byte_len"], 0);
        assert_eq!(empty["rects"], serde_json::json!([]));
        header.clear();
        input.read_line(&mut header).unwrap();
        assert_eq!(header, "{\"event\":\"pong\",\"id\":21}\n");
        assert_eq!(input.position() as usize, input.get_ref().len());
    }

    #[test]
    fn invalid_damage_never_writes_a_partial_header() {
        let single = FrameRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        for invalid in [
            delta_frame(vec![single], vec![0; 4], None),
            delta_frame(vec![single, single], vec![0; 8], Some(6)),
            delta_frame(
                vec![FrameRect {
                    x: u32::MAX,
                    ..single
                }],
                vec![0; 4],
                Some(6),
            ),
            delta_frame(vec![single], vec![0; 3], Some(6)),
            delta_frame(vec![single], vec![0; 4], Some(7)),
            delta_frame(vec![single], vec![0; 4], Some(0)),
        ] {
            let mut output = Vec::new();
            assert!(invalid.write_packet(&mut output).is_err());
            assert!(output.is_empty());
        }
        let full = FrameRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        assert!(
            delta_frame(vec![full], vec![0; 16], None)
                .write_packet(&mut Vec::new())
                .is_ok()
        );
    }

    #[test]
    fn invalid_raw_packets_are_rejected_before_any_header_is_written() {
        let mut output = Vec::new();
        assert!(raw_frame(vec![0; 7]).write_packet(&mut output).is_err());
        assert!(output.is_empty());
        let mut oversized = raw_frame(vec![0; 8]);
        if let Event::FrameRaw { height, .. } = &mut oversized {
            *height = 4097;
        }
        assert!(oversized.write_packet(&mut output).is_err());
        assert!(output.is_empty());
    }

    #[test]
    fn raw_frames_preserve_tall_page_surfaces_and_enforce_the_pixel_budget() {
        let mut tall = raw_frame(vec![12; 2049 * 4]);
        if let Event::FrameRaw {
            width,
            height,
            byte_len,
            ..
        } = &mut tall
        {
            *width = 1;
            *height = 2049;
            *byte_len = 2049 * 4;
        }
        assert!(tall.write_packet(&mut Vec::new()).is_ok());

        // Each side is valid, but their combined area exceeds 8 MP/32 MiB.
        // Validation must reject the metadata before allocating/writing pixels.
        let oversized = Event::FrameRaw {
            id: 1,
            tab: 1,
            width: 4096,
            height: 4096,
            byte_len: 4096 * 4096 * 4,
            format: "rgba8",
            rgba: Vec::new(),
        };
        let mut wire = Vec::new();
        assert!(oversized.write_packet(&mut wire).is_err());
        assert!(wire.is_empty());
    }

    #[test]
    fn snapshot_raw_is_explicit_and_png_screenshot_stays_jsonl_compatible() {
        let request: Request =
            serde_json::from_str(r#"{"id":7,"command":"snapshot_raw","tab":3}"#).unwrap();
        assert!(matches!(request.command, Command::SnapshotRaw { tab: 3 }));
        let mut output = Vec::new();
        Event::Screenshot {
            id: 8,
            tab: 3,
            width: 2,
            height: 1,
            png_base64: "iVBORw==".into(),
        }
        .write_packet(&mut output)
        .unwrap();
        assert_eq!(output.last(), Some(&b'\n'));
        let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(value["event"], "screenshot");
        assert_eq!(value["png_base64"], "iVBORw==");
    }

    #[test]
    fn wheel_interpolation_defaults_off_and_needs_an_explicit_boolean() {
        let mut line = serde_json::json!({
            "id":1, "command":"wheel", "tab":1, "x":10, "y":20, "dx":0, "dy":96
        });
        for smooth in [false, true] {
            if smooth {
                line["smooth"] = serde_json::json!(true);
            }
            let request: Request = serde_json::from_value(line.clone()).unwrap();
            assert!(request.command.is_continuous_motion());
            assert!(
                matches!(request.command, Command::Wheel { smooth: actual, .. } if actual == smooth)
            );
        }
        line["smooth"] = serde_json::json!("true");
        assert!(serde_json::from_value::<Request>(line).is_err());
    }

    #[test]
    fn motion_receipts_require_opt_in_and_never_apply_to_clicks_or_resize() {
        let request: Request = serde_json::from_value(serde_json::json!({
            "id":1, "command":"configure_presentation", "external_clock":true,
            "refresh_millihertz":144000, "omit_motion_acks":true
        }))
        .unwrap();
        assert!(matches!(
            request.command,
            Command::ConfigurePresentation {
                omit_motion_acks: true,
                ..
            }
        ));
        for action in ["move", "down", "up"] {
            let request: Request = serde_json::from_value(serde_json::json!({
                "id":2, "command":"pointer", "tab":1, "x":0, "y":0, "action":action
            }))
            .unwrap();
            assert_eq!(request.command.is_continuous_motion(), action == "move");
        }
        assert!(
            !Command::Resize {
                tab: 2,
                width: 800,
                height: 600
            }
            .is_continuous_motion()
        );
        assert!(!Command::PointerLeave { tab: 2 }.is_continuous_motion());
        assert!(
            Command::Scroll {
                tab: 2,
                x: 1.,
                y: 1.,
                dx: 0.,
                dy: 5.
            }
            .is_continuous_motion()
        );
    }

    #[test]
    fn presentation_clock_and_gpu_requests_preserve_explicit_values() {
        let configure: Request = serde_json::from_value(serde_json::json!({
            "id": 40, "command": "configure_presentation", "external_clock": true,
            "refresh_millihertz": 59940
        }))
        .unwrap();
        assert_eq!(configure.id, 40);
        assert!(matches!(
            configure.command,
            Command::ConfigurePresentation {
                external_clock: true,
                refresh_millihertz: 59940,
                omit_motion_acks: false
            }
        ));
        let tick: Request = serde_json::from_value(serde_json::json!({
            "id": 41, "command": "begin_frame", "sequence": 1234
        }))
        .unwrap();
        assert!(matches!(
            tick.command,
            Command::BeginFrame { sequence: 1234 }
        ));
        let capture: Request = serde_json::from_value(serde_json::json!({
            "id": 42, "command": "snapshot_gpu", "tab": 7, "epoch": 12
        }))
        .unwrap();
        assert!(matches!(
            capture.command,
            Command::SnapshotGpu { tab: 7, epoch: 12 }
        ));
        for malformed in [
            serde_json::json!({"id":1,"command":"configure_presentation","external_clock":true}),
            serde_json::json!({"id":1,"command":"configure_presentation","external_clock":"true","refresh_millihertz":60000}),
            serde_json::json!({"id":1,"command":"begin_frame"}),
            serde_json::json!({"id":1,"command":"begin_frame","sequence":-1}),
            serde_json::json!({"id":1,"command":"snapshot_gpu","tab":7}),
            serde_json::json!({"id":1,"command":"snapshot_gpu","tab":7,"epoch":"12"}),
        ] {
            assert!(serde_json::from_value::<Request>(malformed).is_err());
        }
        assert_eq!(
            serde_json::to_value(Event::FrameInterest { pending: true }).unwrap(),
            serde_json::json!({"event":"frame_interest","pending":true})
        );
        assert_eq!(
            serde_json::to_value(Event::GpuPoolRetired { tab: 7, epoch: 12 }).unwrap(),
            serde_json::json!({"event":"gpu_pool_retired","tab":7,"epoch":12})
        );
    }

    #[test]
    fn visibility_defaults_to_visible_and_requires_a_boolean_when_explicit() {
        let open: Request = serde_json::from_str(
            r#"{"id":1,"command":"open","tab":9,"url":"https://fixture.test/"}"#,
        )
        .unwrap();
        assert!(matches!(open.command, Command::Open { visible: true, .. }));
        let hidden: Request = serde_json::from_str(
            r#"{"id":2,"command":"open","tab":9,"url":"https://fixture.test/","visible":false}"#,
        )
        .unwrap();
        assert!(matches!(
            hidden.command,
            Command::Open { visible: false, .. }
        ));
        for invalid in [
            r#"{"id":3,"command":"visibility","tab":9}"#,
            r#"{"id":3,"command":"visibility","tab":9,"visible":"false"}"#,
            r#"{"id":3,"command":"open","tab":9,"url":"https://fixture.test/","visible":null}"#,
        ] {
            assert!(serde_json::from_str::<Request>(invalid).is_err());
        }
    }

    #[test]
    fn visibility_command_keeps_request_correlation_for_both_transitions() {
        for visible in [false, true] {
            let request: Request = serde_json::from_value(serde_json::json!({
                "id": 7, "command": "visibility", "tab": 3, "visible": visible
            }))
            .unwrap();
            assert_eq!(request.id, 7);
            assert!(
                matches!(request.command, Command::Visibility { tab: 3, visible: value }
                if value == visible)
            );
        }
    }

    #[test]
    fn open_accepts_original_bytes_without_a_unicode_duplicate() {
        let open: Request = serde_json::from_str(
            r#"{"id":1,"command":"open","tab":9,"url":"https://fixture.test/","body_base64":"PGI+6TwvYj4=","headers":[["Content-Type","text/html; charset=ISO-8859-1"]]}"#,
        )
        .unwrap();
        match open.command {
            Command::Open {
                html,
                body_base64,
                headers,
                ..
            } => {
                assert!(html.is_empty());
                assert_eq!(body_base64.as_deref(), Some("PGI+6TwvYj4="));
                assert_eq!(headers[0].1, "text/html; charset=ISO-8859-1");
            }
            _ => panic!("expected open"),
        }
    }

    #[test]
    fn decodes_open_and_correlated_evaluation() {
        let open: Request = serde_json::from_str(
            r#"{"id":1,"command":"open","tab":9,"url":"https://fixture.test/","html":"<p>OK</p>"}"#,
        )
        .unwrap();
        assert!(matches!(
            open.command,
            Command::Open {
                width: 1024,
                height: 768,
                ..
            }
        ));
        let evaluate: Request = serde_json::from_str(
            r#"{"id":12,"command":"evaluate","tab":9,"script":"document.title"}"#,
        )
        .unwrap();
        assert_eq!(evaluate.id, 12);
        assert!(matches!(evaluate.command, Command::Evaluate { .. }));
    }

    #[test]
    fn tool_messages_keep_request_ids_and_bound_arguments() {
        use genez_domain::interaction::Action;
        let json = r#"{"id":7,"tab":1,"command":"tool","action":{"kind":"find","request":81,"index":1,"query":"été"}}"#;
        let request: Request = serde_json::from_str(json).unwrap();
        assert_eq!(request.id, 7);
        assert!(matches!(
            request.command,
            Command::Tool {
                tab: 1,
                action: Action::Find {
                    request: 81,
                    index: 1,
                    ..
                }
            }
        ));
        assert!(
            serde_json::from_str::<Request>(&json.replace("\"été\"", "\"été\",\"extra\":1"))
                .is_err()
        );
    }

    #[test]
    fn rejects_invalid_pointer_and_malformed_command() {
        assert!(
            serde_json::from_str::<Request>(
                r#"{"id":1,"command":"pointer","tab":9,"x":0,"y":0,"action":"execute"}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<Request>(r#"{"id":1,"command":"launch_process"}"#).is_err());
    }

    #[test]
    fn broker_protocol_keeps_defaults_and_request_correlation() {
        let request: Request = serde_json::from_str(r#"{"id":7,"command":"resource_response","tab":3,"request":81,"status":200,"url":"https://fixture.test/final.css"}"#).unwrap();
        match request.command {
            Command::ResourceResponse {
                request,
                headers,
                body_base64,
                error,
                ..
            } => {
                assert_eq!(request, 81);
                assert!(headers.is_empty());
                assert!(body_base64.is_empty());
                assert!(error.is_none());
            }
            _ => panic!("expected resource response"),
        }
        assert_eq!(
            serde_json::to_value(Event::Pong { id: 37 }).unwrap(),
            serde_json::json!({"event":"pong","id":37})
        );
        let request: Request = serde_json::from_str(
            r#"{"id":8,"command":"scroll","tab":3,"x":4,"y":5,"dx":0,"dy":120}"#,
        )
        .unwrap();
        assert!(matches!(request.command, Command::Scroll { dy: 120., .. }));
    }
}
