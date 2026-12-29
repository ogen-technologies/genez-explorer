//! Live page boundary: owned commands and immutable pixels, independent of the
//! renderer, process implementation, GUI and transport.
use crate::SessionKey;
use genez_domain::{analysis::AnalysisEvent, security::SecuritySettings};
use std::sync::{atomic::AtomicBool, Arc, Weak};
use url::Url;

/// Renderer-independent ownership of an external image. Native descriptors,
/// import objects and release fences stay in the adapters implementing this port.
pub trait PageSurfaceResource: std::fmt::Debug + Send + Sync {
    fn as_any(&self) -> &dyn std::any::Any;
}

#[derive(Debug)]
pub struct PageExternalFrame {
    pub width: u32,
    pub height: u32,
    pub revision: u64,
    pub epoch: u64,
    pub slot: u8,
    pub frame_id: u64,
    pub resource: Arc<dyn PageSurfaceResource>,
}

#[derive(Clone, Debug)]
pub enum PageSurface {
    Cpu(Arc<PageFrame>),
    CpuTiled(Arc<crate::TiledFrame>),
    External(Arc<PageExternalFrame>),
}

impl PageSurface {
    pub fn is_valid(&self) -> bool {
        let pixels = u64::from(self.width()) * u64::from(self.height());
        if self.width() == 0
            || self.height() == 0
            || self.width() > 4096
            || self.height() > 4096
            || pixels > 8_388_608
        {
            return false;
        }
        match self {
            Self::Cpu(frame) => frame.rgba.len() as u64 == pixels * 4,
            Self::CpuTiled(_) => true,
            Self::External(frame) => frame.epoch > 0 && frame.frame_id > 0 && frame.slot < 3,
        }
    }
    pub fn width(&self) -> u32 {
        match self {
            Self::Cpu(frame) => frame.width,
            Self::CpuTiled(frame) => frame.width(),
            Self::External(frame) => frame.width,
        }
    }
    pub fn height(&self) -> u32 {
        match self {
            Self::Cpu(frame) => frame.height,
            Self::CpuTiled(frame) => frame.height(),
            Self::External(frame) => frame.height,
        }
    }
    pub fn revision(&self) -> u64 {
        match self {
            Self::Cpu(frame) => frame.revision,
            Self::CpuTiled(frame) => frame.revision(),
            Self::External(frame) => frame.revision,
        }
    }
    pub fn texture_origin(&self) -> u32 {
        match self {
            Self::CpuTiled(frame) => frame.texture_origin(),
            _ => 0,
        }
    }
    pub fn same_image(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Cpu(a), Self::Cpu(b)) => Arc::ptr_eq(a, b),
            (Self::CpuTiled(a), Self::CpuTiled(b)) => Arc::ptr_eq(a, b),
            (Self::External(a), Self::External(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
    pub fn cpu(&self) -> Option<&Arc<PageFrame>> {
        match self {
            Self::Cpu(frame) => Some(frame),
            Self::External(_) | Self::CpuTiled(_) => None,
        }
    }
}

pub struct PageOpen {
    pub key: SessionKey,
    pub url: Url,
    /// Use Servo's own HTTP stack and retain this WebView across navigation.
    /// The Standard profile starts without a parent-fetched HTML bootstrap.
    pub native_navigation: bool,
    /// Unicode copy used by the inventory and UTF-8-only adapters.
    pub html: String,
    /// Original decompressed HTML bytes, when available. Keep their transport
    /// charset so the native document and legacy form encoding remain correct.
    pub original_html: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
    pub settings: SecuritySettings,
    pub width: u32,
    pub height: u32,
    pub local: bool,
    pub cancelled: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerAction {
    Move,
    Down,
    Up,
}

/// Mouse buttons use DOM semantics, independent of renderer/GUI ordinals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Primary,
    Secondary,
    Middle,
    Back,
    Forward,
}
impl MouseButton {
    pub fn mask(self) -> u8 {
        match self {
            Self::Primary => 1,
            Self::Secondary => 2,
            Self::Middle => 4,
            Self::Back => 8,
            Self::Forward => 16,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct InputModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// Only standard cursor keywords cross the page boundary, never cursor URLs,
/// native handles or unbounded image data supplied by a document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageCursor {
    #[default]
    Default,
    None,
    Pointer,
    ContextMenu,
    Help,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Text,
    VerticalText,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    EResize,
    NResize,
    NeResize,
    NwResize,
    SResize,
    SeResize,
    SwResize,
    WResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ColResize,
    RowResize,
    AllScroll,
    ZoomIn,
    ZoomOut,
}
impl PageCursor {
    pub fn from_css(value: &str) -> Option<Self> {
        Some(match value {
            "default" => Self::Default,
            "none" => Self::None,
            "pointer" => Self::Pointer,
            "context-menu" => Self::ContextMenu,
            "help" => Self::Help,
            "progress" => Self::Progress,
            "wait" => Self::Wait,
            "cell" => Self::Cell,
            "crosshair" => Self::Crosshair,
            "text" => Self::Text,
            "vertical-text" => Self::VerticalText,
            "alias" => Self::Alias,
            "copy" => Self::Copy,
            "move" => Self::Move,
            "no-drop" => Self::NoDrop,
            "not-allowed" => Self::NotAllowed,
            "grab" => Self::Grab,
            "grabbing" => Self::Grabbing,
            "e-resize" => Self::EResize,
            "n-resize" => Self::NResize,
            "ne-resize" => Self::NeResize,
            "nw-resize" => Self::NwResize,
            "s-resize" => Self::SResize,
            "se-resize" => Self::SeResize,
            "sw-resize" => Self::SwResize,
            "w-resize" => Self::WResize,
            "ew-resize" => Self::EwResize,
            "ns-resize" => Self::NsResize,
            "nesw-resize" => Self::NeswResize,
            "nwse-resize" => Self::NwseResize,
            "col-resize" => Self::ColResize,
            "row-resize" => Self::RowResize,
            "all-scroll" => Self::AllScroll,
            "zoom-in" => Self::ZoomIn,
            "zoom-out" => Self::ZoomOut,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub enum PageInput {
    Tool(genez_domain::interaction::Action),
    Navigate {
        url: String,
    },
    EnableHistory,
    Reload,
    Back,
    Forward,
    Stop,
    Focus {
        focused: bool,
    },
    Resize {
        width: u32,
        height: u32,
    },
    Pointer {
        x: f32,
        y: f32,
        action: PointerAction,
    },
    /// Complete native mouse input. The legacy Pointer variant remains a
    /// primary-button adapter for older ports and fixtures.
    Mouse {
        x: f32,
        y: f32,
        action: PointerAction,
        button: MouseButton,
        modifiers: InputModifiers,
    },
    PointerLeave,
    Key {
        key: String,
        down: bool,
    },
    KeyWithModifiers {
        key: String,
        down: bool,
        repeat: bool,
        modifiers: InputModifiers,
    },
    /// A bounded Unicode insertion, kept in one message so pasted text cannot
    /// exhaust the per-page command queue with one command per character.
    Text {
        text: String,
    },
    /// Physical wheel in DOM pixel units. Servo owns the default action.
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        /// Interpolate only the approved default action of a discrete wheel.
        smooth: bool,
    },
    /// Absolute position on the root viewport, independent of pointer hit testing.
    SeekRoot {
        position: f32,
    },
    Scroll {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Evaluate {
        script: String,
    },
    /// Refresh the displayed frame only if its pixels changed.
    Snapshot,
    /// Request a complete frame for export, even for a static document.
    FullSnapshot,
    InspectStorage,
    ClearStorage,
}

/// Native site-data presence. Servo groups sites by registrable domain; this
/// deliberately carries neither application keys/values nor estimated sizes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageStorageSite {
    pub site: String,
    pub local: bool,
    pub session: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphicsBackend {
    Hardware,
    Software,
    #[default]
    Unknown,
}

/// Renderer identity and compiled capabilities. An audio backend name does not
/// assert that a physical output device was successfully opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageCapabilities {
    /// Set only after acknowledgement on the parent-owned bootstrap channel.
    pub sandboxed: bool,
    pub renderer: String,
    pub graphics_backend: GraphicsBackend,
    pub audio_backend: String,
    pub audio_output: Option<String>,
    pub media_error: Option<String>,
    pub media_warning: Option<String>,
    pub media_source: bool,
    pub webgl: bool,
    pub web_animations: bool,
    pub refresh_rate_hz: u16,
    pub presentation_backend: String,
    pub presentation_fallback: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageMediaStatus {
    AudioOutput { factory: String },
    Warning { message: String },
    Error { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PageRect {
    /// Logical rows exposed by a vertical translation of the previous image.
    /// Additional disjoint patches may correct fixed or animated content.
    pub fn scroll_band(width: u32, height: u32, dy: i32) -> Option<Self> {
        let rows = dy.unsigned_abs();
        (rows != 0 && rows <= height / 2).then(|| Self {
            x: 0,
            y: if dy > 0 { height - rows } else { 0 },
            width,
            height: rows,
        })
    }

    pub fn fits(&self, width: u32, height: u32) -> bool {
        self.width > 0
            && self.height > 0
            && self
                .x
                .checked_add(self.width)
                .is_some_and(|right| right <= width)
            && self
                .y
                .checked_add(self.height)
                .is_some_and(|bottom| bottom <= height)
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        u64::from(self.x) < u64::from(other.x) + u64::from(other.width)
            && u64::from(other.x) < u64::from(self.x) + u64::from(self.width)
            && u64::from(self.y) < u64::from(other.y) + u64::from(other.height)
            && u64::from(other.y) < u64::from(self.y) + u64::from(self.height)
    }
}

/// Exact changed regions relative to a particular immutable frame allocation.
/// Revision alone is not an identity across tabs or process generations.
#[derive(Clone, Debug)]
pub struct PageDamage {
    pub base_revision: u64,
    pub base: Weak<PageFrame>,
    pub rects: Vec<PageRect>,
}

impl PageDamage {
    /// Hints are usable only when the texture still contains this exact base.
    /// Invalid or skipped bases require the renderer's ordinary full comparison.
    pub fn matches(&self, previous: &PageFrame, next: &PageFrame) -> bool {
        let byte_len = u64::from(next.width)
            .checked_mul(u64::from(next.height))
            .and_then(|pixels| pixels.checked_mul(4));
        self.base_revision == previous.revision
            && next.revision > previous.revision
            && std::ptr::eq(previous, self.base.as_ptr())
            && previous.width == next.width
            && previous.height == next.height
            && byte_len == Some(previous.rgba.len() as u64)
            && byte_len == Some(next.rgba.len() as u64)
            && !self.rects.is_empty()
            && self.rects.len() <= 16
            && self.rects.iter().enumerate().all(|(index, rect)| {
                rect.fits(next.width, next.height)
                    && self.rects[..index]
                        .iter()
                        .all(|other| !rect.overlaps(other))
            })
    }
}

#[derive(Debug)]
pub struct PageFrame {
    pub width: u32,
    pub height: u32,
    /// Owned pixels travel without a second allocation into Arc<PageFrame>.
    /// The enclosing frame, rather than a second Arc around its bytes, is shared.
    pub rgba: Vec<u8>,
    pub revision: u64,
    pub damage: Option<PageDamage>,
}

impl PageFrame {
    /// Bound both axes while preserving the existing 32 MiB RGBA budget.
    /// Width is retained first; rounding must happen before this calculation.
    pub fn bounded_dimensions(width: u32, height: u32) -> (u32, u32) {
        let width = width.clamp(1, 4096);
        let height = height.clamp(1, 4096).min(8_388_608 / width);
        (width, height)
    }
}

#[derive(Debug)]
pub enum PageEvent {
    Tool {
        key: SessionKey,
        notice: genez_domain::interaction::Notice,
    },
    Opened {
        key: SessionKey,
    },
    /// The browser's native loop is progressing while a script probe is late.
    ScriptDelayed {
        key: SessionKey,
        delayed: bool,
    },
    Capabilities {
        key: SessionKey,
        capabilities: PageCapabilities,
    },
    /// A top-level load starts within a persistent native WebView.
    DocumentStarted {
        key: SessionKey,
    },
    Load {
        key: SessionKey,
        complete: bool,
    },
    Frame {
        key: SessionKey,
        frame: Arc<PageFrame>,
    },
    Surface {
        key: SessionKey,
        surface: PageSurface,
    },
    RootScroll {
        key: SessionKey,
        scroll: Option<genez_domain::interaction::RootScroll>,
    },
    Cursor {
        key: SessionKey,
        cursor: PageCursor,
    },
    MediaStatus {
        key: SessionKey,
        status: PageMediaStatus,
    },
    Favicon {
        key: SessionKey,
        origin: String,
        rgba: Arc<[u8]>,
    },
    Title {
        key: SessionKey,
        title: String,
    },
    Navigation {
        key: SessionKey,
        url: String,
    },
    /// A URL committed by the existing native WebView, not a request to reopen
    /// it in a fresh process.
    LocationCommitted {
        key: SessionKey,
        url: String,
    },
    History {
        key: SessionKey,
        entries: Vec<String>,
        current: usize,
    },
    Audit {
        key: SessionKey,
        event: AnalysisEvent,
    },
    /// A JSON representation of the engine's typed result, never journaled.
    Evaluation {
        key: SessionKey,
        value: String,
    },
    Storage {
        key: SessionKey,
        sites: Vec<PageStorageSite>,
        cleared: bool,
    },
    Failed {
        key: SessionKey,
        cause: PageFailure,
        message: String,
    },
    Error {
        key: SessionKey,
        message: String,
    },
}
impl PageEvent {
    pub fn key(&self) -> SessionKey {
        match self {
            Self::Opened { key }
            | Self::ScriptDelayed { key, .. }
            | Self::Capabilities { key, .. }
            | Self::DocumentStarted { key }
            | Self::Load { key, .. }
            | Self::Frame { key, .. }
            | Self::Surface { key, .. }
            | Self::RootScroll { key, .. }
            | Self::Cursor { key, .. }
            | Self::MediaStatus { key, .. }
            | Self::Favicon { key, .. }
            | Self::Title { key, .. }
            | Self::Navigation { key, .. }
            | Self::LocationCommitted { key, .. }
            | Self::History { key, .. }
            | Self::Audit { key, .. }
            | Self::Tool { key, .. }
            | Self::Evaluation { key, .. }
            | Self::Storage { key, .. }
            | Self::Failed { key, .. }
            | Self::Error { key, .. } => *key,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PresentationStage {
    Received,
    Prepared,
    Presented,
    Discarded,
}

/// All calls on the presentation thread must be nonblocking and bounded.
/// Implementations own process lifecycle and deliver only keyed results.
pub trait PagePort: Send + Sync + 'static {
    fn resource_usage(&self) -> Option<ResourceUsage> {
        None
    }
    fn cookie_store(&self) -> Option<Arc<std::sync::Mutex<crate::site_cookies::CookieStore>>> {
        None
    }
    fn open(&self, request: PageOpen) -> Result<(), String>;
    fn input(&self, key: SessionKey, input: PageInput) -> Result<(), String>;
    fn close(&self, key: SessionKey);
    fn poll(&self) -> Vec<PageEvent>;
    fn presentation_feedback(&self, _key: SessionKey, _revision: u64, _stage: PresentationStage) {}
    /// Notify the presentation loop after publishing results. The callback
    /// runs outside adapter locks and must be cheap and nonblocking.
    fn set_waker(&self, _waker: Arc<dyn Fn() + Send + Sync>) {}
    fn supports_wakeups(&self) -> bool {
        false
    }
    /// Suppress compositor readback for hidden tabs while keeping their WebView
    /// and navigation state alive. None hides all page surfaces.
    /// Desktop runtimes can repaint a live document without retaining a screenshot.
    fn release_hidden_images(&self) -> bool {
        false
    }
    fn set_presented(&self, _tab: Option<u64>) {}
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    #[test]
    fn native_dimensions_allow_real_4k_and_portrait_without_exceeding_the_pixel_budget() {
        assert_eq!(PageFrame::bounded_dimensions(3840, 2160), (3840, 2160));
        assert_eq!(PageFrame::bounded_dimensions(2160, 3840), (2160, 3840));
        assert_eq!(PageFrame::bounded_dimensions(4096, 4096), (4096, 2048));
        assert_eq!(
            PageFrame::bounded_dimensions(u32::MAX, u32::MAX),
            (4096, 2048)
        );
        assert_eq!(PageFrame::bounded_dimensions(0, 0), (1, 1));
    }

    #[test]
    fn damage_requires_the_exact_base_allocation_and_rejects_invalid_regions() {
        let base = Arc::new(PageFrame {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
            revision: 1,
            damage: None,
        });
        let mut next = PageFrame {
            width: 2,
            height: 2,
            rgba: vec![1; 16],
            revision: 2,
            damage: Some(PageDamage {
                base_revision: 1,
                base: Arc::downgrade(&base),
                rects: vec![PageRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                }],
            }),
        };
        assert!(next.damage.as_ref().unwrap().matches(&base, &next));
        let unrelated = PageFrame {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
            revision: 1,
            damage: None,
        };
        assert!(!next.damage.as_ref().unwrap().matches(&unrelated, &next));
        next.damage.as_mut().unwrap().rects.push(PageRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        assert!(!next.damage.as_ref().unwrap().matches(&base, &next));
        next.damage.as_mut().unwrap().rects = vec![PageRect {
            x: u32::MAX,
            y: 0,
            width: 2,
            height: 1,
        }];
        assert!(!next.damage.as_ref().unwrap().matches(&base, &next));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFailure {
    Crash,
    Timeout,
    Capacity,
    Memory,
    Network,
    Incompatible,
    InvalidSurface,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabLifecycle {
    Home,
    Deferred,
    Waiting,
    Loading,
    Active,
    Background,
    Stopped,
    Failed(PageFailure),
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ResourceUsage {
    pub active: usize,
    pub limit: usize,
    pub resident: Option<u64>,
    pub proportional: Option<u64>,
    pub cpu_pool: usize,
    pub gpu_pool: u64,
    pub pressure: bool,
    pub submitted_hz: Option<f32>,
    pub input_to_swap_ms: Option<f32>,
}
