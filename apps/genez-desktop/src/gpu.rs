//! Native page callbacks own no GL name. Imports and all native operations stay
//! on the EGL owner thread; release fences follow the final page/blur draw.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use eframe::egui::{self, Rect};
use genez_application::{PageExternalFrame, PagePort, PageSurface, PresentationStage, SessionKey};
use genez_infrastructure::render_metrics::{self, Stage};
struct Submission {
    key: SessionKey,
    revision: u64,
    port: Weak<dyn PagePort>,
    external: Option<Weak<PageExternalFrame>>,
}
impl Submission {
    fn finish(self, swapped: bool) {
        if let Some(port) = self.port.upgrade() {
            let drawn = swapped
                && self.external.is_none_or(|image| {
                    image
                        .upgrade()
                        .is_some_and(|frame| was_drawn(self.key.tab, &frame))
                });
            port.presentation_feedback(
                self.key,
                self.revision,
                if drawn {
                    PresentationStage::Presented
                } else {
                    PresentationStage::Discarded
                },
            );
        }
    }
}
pub fn track_submission(key: SessionKey, port: Weak<dyn PagePort>, surface: &PageSurface) {
    let revision = surface.revision();
    let external = match surface {
        PageSurface::External(image) => Some(Arc::downgrade(image)),
        _ => None,
    };
    if let Some(port) = port.upgrade() {
        port.presentation_feedback(key, revision, PresentationStage::Prepared);
    }
    if let Some(old) = SUBMISSION.with(|s| {
        s.replace(Some(Submission {
            key,
            port,
            revision,
            external,
        }))
    }) {
        old.finish(false);
    }
}

#[derive(Default)]
struct DisplayStats {
    pending: Vec<(u64, SessionKey, u64)>,
    last: Option<(SessionKey, Duration)>,
    intervals: std::collections::VecDeque<Duration>,
    updated: Option<Instant>,
    discarded: u64,
}

impl DisplayStats {
    fn queued(&mut self, serial: u64, key: SessionKey, revision: u64) {
        if self.pending.len() == 8 {
            self.pending.remove(0);
        }
        self.pending.push((serial, key, revision));
    }

    fn feedback(&mut self, serial: u64, time: Option<Duration>) {
        let Some(index) = self.pending.iter().position(|p| p.0 == serial) else {
            return;
        };
        let (_, key, revision) = self.pending.swap_remove(index);
        let Some(time) = time else {
            self.discarded = self.discarded.saturating_add(1);
            render_metrics::record(key, revision, Stage::CompositorDiscarded, Duration::ZERO, 0);
            return;
        };
        render_metrics::record(key, revision, Stage::Presented, Duration::ZERO, 0);
        self.updated = Some(Instant::now());
        let Some((previous, stamp)) = self.last.replace((key, time)) else {
            return;
        };
        let elapsed = time.saturating_sub(stamp);
        if key != previous || elapsed.is_zero() || elapsed >= Duration::from_secs(2) {
            self.intervals.clear();
            self.discarded = 0;
            return;
        }
        render_metrics::record(key, revision, Stage::PresentationInterval, elapsed, 0);
        if self.intervals.len() == 144 {
            self.intervals.pop_front();
        }
        self.intervals.push_back(elapsed);
    }
}

pub fn presentation_summary(key: SessionKey) -> Option<String> {
    DISPLAY_STATS.with(|cell| {
        let state = cell.borrow();
        if state.last?.0 != key
            || state.updated?.elapsed() > Duration::from_secs(2)
            || state.intervals.len() < 2
        {
            return None;
        }
        let mut intervals: Vec<_> = state.intervals.iter().copied().collect();
        intervals.sort_unstable();
        let hz = intervals.len() as f64 / intervals.iter().sum::<Duration>().as_secs_f64();
        let p95 = intervals[(intervals.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1000.;
        Some(tr_format!(
            "Wayland · {hz:.1} i/s · p95 {p95:.1} ms · {} écartées",
            "Wayland · {hz:.1} fps · p95 {p95:.1} ms · {} discarded",
            state.discarded
        ))
    })
}

fn after_swap(rate: Option<u32>) {
    let Some(frame) = SUBMISSION.with(|slot| slot.take()) else {
        return;
    };
    if render_metrics::enabled() {
        let now = Instant::now();
        if let Some((key, last)) = PREVIOUS_SWAP.with(|s| s.replace(Some((frame.key, now)))) {
            if key == frame.key {
                let elapsed = now - last;
                render_metrics::record(key, frame.revision, Stage::SwapInterval, elapsed, 0);
                if let Some(rate) = rate.filter(|r| (24000..=240000).contains(r)) {
                    let period = Duration::from_secs_f64(1000. / f64::from(rate));
                    if elapsed > period.mul_f32(1.5) && elapsed < period * 8 {
                        render_metrics::record(key, frame.revision, Stage::Missed, elapsed, 0);
                    }
                }
            }
        }
    }
    frame.finish(true);
}
use genez_gpu::{Context, DrawParams, ImportedSurface, SurfaceDescriptor};
use genez_infrastructure::gpu_presentation::{self, GpuHostDevice, SharedGpuImage};

type Key = (u64, u64, u8);
/// The native import belongs to the pool slot; its lease belongs to one frame.
/// Retiring a frame must release its producer without destroying a reusable
/// EGL image. `frame == None` also prevents an idle import from being sampled.
struct CachedSlot<S> {
    surface: S,
    descriptor: SurfaceDescriptor,
    pool_lifetime: Weak<()>,
    frame: Option<Arc<PageExternalFrame>>,
    last_frame_id: u64,
}
impl<S> CachedSlot<S> {
    fn pool_alive(&self) -> bool {
        self.pool_lifetime.strong_count() > 0
    }

    fn holds(&self, frame: &Arc<PageExternalFrame>) -> bool {
        self.frame
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, frame))
    }

    fn deactivate(&mut self, frame: &Arc<PageExternalFrame>) {
        if self.holds(frame) {
            self.frame = None;
        }
    }

    fn activate(&mut self, frame: Arc<PageExternalFrame>) -> Option<Arc<PageExternalFrame>> {
        self.last_frame_id = frame.frame_id;
        self.frame.replace(frame)
    }
}
type Imported = CachedSlot<ImportedSurface>;

/// Native image storage remains bounded even while the producer acknowledges
/// old pools asynchronously. The current page and its immediate predecessor
/// are enough for the transition; no import from another tab is retained.
struct ReusablePools {
    tab: u64,
    current: u64,
    previous: Option<u64>,
}
impl ReusablePools {
    fn contains(&self, key: &Key) -> bool {
        key.0 == self.tab && (key.1 == self.current || self.previous == Some(key.1))
    }

    #[cfg(test)]
    fn keys(&self) -> impl Iterator<Item = Key> {
        let tab = self.tab;
        std::iter::once(self.current)
            .chain(self.previous)
            .flat_map(move |epoch| (0..3).map(move |slot| (tab, epoch, slot)))
    }
}

fn reusable_pools(existing: impl Iterator<Item = Key>, current: Key) -> ReusablePools {
    let previous_epoch = existing
        .filter(|(tab, _, _)| *tab == current.0)
        .map(|(_, epoch, _)| epoch)
        .filter(|epoch| *epoch != current.1)
        .max();
    ReusablePools {
        tab: current.0,
        current: current.1,
        previous: previous_epoch,
    }
}
struct PendingAcquire {
    frame: Arc<PageExternalFrame>,
    fence: OwnedFd,
    observed: Instant,
    watching: bool,
}
const ACQUIRE_DEADLINE: Duration = Duration::from_secs(2);
// eframe compares immutable paint callbacks by Arc identity. Keep only weak
// handles here so a comparison cannot extend the producer's frame lease.
struct PageCallback {
    tab: u64,
    image: Weak<PageExternalFrame>,
    page: Rect,
    clip: Rect,
    paint: Weak<eframe::egui_glow::CallbackFn>,
}

impl PageCallback {
    fn matching(
        &self,
        tab: u64,
        image: &Arc<PageExternalFrame>,
        page: Rect,
        clip: Rect,
    ) -> Option<Arc<eframe::egui_glow::CallbackFn>> {
        if tab != self.tab
            || page != self.page
            || clip != self.clip
            || self.image.as_ptr() != Arc::as_ptr(image)
        {
            return None;
        }
        self.paint.upgrade()
    }
}

#[derive(Default)]
struct NativeState {
    page_callback: Option<PageCallback>,
    attempted: bool,
    context: Option<Context>,
    imports: HashMap<Key, Imported>,
    pending: HashMap<Key, PendingAcquire>,
    monitor: Option<genez_gpu::FenceWatch>,
    retired: Vec<(u64, Arc<PageExternalFrame>)>,
    evict_tabs: HashSet<u64>,
}
thread_local! {
    static DISPLAY_STATS: RefCell<DisplayStats> = RefCell::new(DisplayStats::default());
    static SUBMISSION:RefCell<Option<Submission>>=const{RefCell::new(None)};
    static PREVIOUS_SWAP:RefCell<Option<(SessionKey,Instant)>>=const{RefCell::new(None)};
    static NATIVE: RefCell<NativeState> = RefCell::new(NativeState::default());
    static UI_CONTEXT: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
}

pub fn reuse_policy() -> Option<fn() -> bool> {
    (std::env::var("GENEZ_REUSE_FRAME").as_deref() != Ok("0")).then_some(can_reuse_frame)
}

impl NativeState {
    fn waiting_for_next_image(&self, now: Instant) -> bool {
        if self.pending.is_empty() || !self.retired.is_empty() || !self.evict_tabs.is_empty() {
            return false;
        }
        let Some(callback) = &self.page_callback else {
            return false;
        };
        let Some(displayed) = callback.image.upgrade() else {
            return false;
        };
        self.pending.iter().all(|(&(tab, epoch, _), incoming)| {
            tab == callback.tab
                && epoch == displayed.epoch
                && incoming.frame.frame_id > displayed.frame_id
                && incoming.watching
                && now.saturating_duration_since(incoming.observed) < ACQUIRE_DEADLINE
        })
    }
}

/// A monitored acquire will wake this window when the producer finishes.
/// Never skip submitting a revision or retiring an import.
fn can_reuse_frame() -> bool {
    if SUBMISSION.with(|s| s.borrow().is_some()) {
        return false;
    }
    NATIVE.with(|s| {
        let state = s.borrow();
        if !state.pending.is_empty() {
            return state.waiting_for_next_image(Instant::now());
        }
        let Some(page) = &state.page_callback else {
            return false;
        };
        state.retired.is_empty()
            && state.evict_tabs.is_empty()
            && page.image.strong_count() != 0
            && gpu_presentation::wants_tab_frame(page.tab)
    })
}

pub fn initialized() -> bool {
    NATIVE.with(|s| s.borrow().attempted)
}

pub fn renderer_name() -> Option<String> {
    NATIVE.with(|s| {
        s.borrow()
            .context
            .as_ref()
            .map(|c| c.capabilities().renderer.clone())
    })
}

pub fn initialize(ctx: &egui::Context) {
    UI_CONTEXT.with(|slot| *slot.borrow_mut() = Some(ctx.clone()));
    let ctx = ctx.clone();
    gpu_presentation::set_waker(Arc::new(move || ctx.request_repaint()));
}

pub fn on_frame(event: eframe::GlowFrameEvent) {
    use eframe::GlowFrameStage;
    // The root window is the single producer clock. Immediate child viewports
    // still share draw/release boundaries, but cannot issue duplicate ticks.
    match event.stage {
        GlowFrameStage::BeforePaint if event.viewport_id == egui::ViewportId::ROOT => {
            if crate::display::update(event.monitor) {
                PREVIOUS_SWAP.with(|s| s.take());
                DISPLAY_STATS.with(|stats| {
                    let mut stats = stats.borrow_mut();
                    stats.last = None;
                    stats.intervals.clear();
                    stats.discarded = 0;
                });
            }
            NATIVE.with(|state| {
                let mut state = state.borrow_mut();
                if state.attempted {
                    return;
                }
                state.attempted = true;
                match Context::current().and_then(|context| {
                    context.self_test_shared_surface()?;
                    let format = context
                        .validated_format()
                        .ok_or("Le partage d’images n’a validé aucun format natif.")?;
                    let device = GpuHostDevice {
                        render_node: context.render_node_fd()?,
                        formats: vec![format],
                    };
                    Ok((context, device))
                }) {
                    Ok((context, device)) => {
                        gpu_presentation::install_host(device);
                        state.context = Some(context);
                    }
                    Err(reason) => gpu_presentation::disable_host(reason),
                }
            });
        }
        GlowFrameStage::Retained => {
            // A Wayland buffer is already on screen. No commit means no new
            // frame callback. The page mailbox wakes us as soon as the next
            // surface arrives, with a bounded timer for animation-only ticks.
            if NATIVE.with(|s| s.borrow().pending.is_empty()) && gpu_presentation::wants_frame() {
                let delay = crate::display::tick(true);
                UI_CONTEXT.with(|ctx| {
                    if let Some(ctx) = ctx.borrow().as_ref() {
                        // egui subtracts one predicted frame from every delayed
                        // request. Without compensation, a 6.94 ms deadline turns
                        // into an immediate redraw loop on a 60 Hz prediction.
                        let predicted = ctx.input(|i| {
                            Duration::try_from_secs_f32(i.predicted_dt).unwrap_or_default()
                        });
                        ctx.request_repaint_after(delay.saturating_add(predicted));
                    }
                });
            }
        }
        GlowFrameStage::AfterPaintBeforeSwap => flush_retired(false),
        GlowFrameStage::Queued(serial) => SUBMISSION.with(|cell| {
            if let Some(frame) = cell.borrow().as_ref() {
                if frame.external.as_ref().is_none_or(|image| {
                    image
                        .upgrade()
                        .is_some_and(|f| was_drawn(frame.key.tab, &f))
                }) {
                    DISPLAY_STATS
                        .with(|stats| stats.borrow_mut().queued(serial, frame.key, frame.revision));
                }
            }
        }),
        GlowFrameStage::Feedback(serial, time, period_ns) => {
            crate::display::feedback(period_ns);
            DISPLAY_STATS.with(|stats| stats.borrow_mut().feedback(serial, time))
        }
        GlowFrameStage::AfterSwap if event.viewport_id == egui::ViewportId::ROOT => {
            after_swap(crate::display::refresh());
            crate::display::tick(false);
            // The fence watch wakes the UI when a pending image becomes
            // usable. Resubmitting the old full-screen texture at every vsync
            // would compete with WebRender for the very same GPU.
            if gpu_presentation::wants_frame()
                && NATIVE.with(|s| {
                    let state = s.borrow();
                    state.pending.is_empty() || state.monitor.is_none()
                })
            {
                UI_CONTEXT.with(|ctx| {
                    if let Some(ctx) = ctx.borrow().as_ref() {
                        ctx.request_repaint();
                    }
                });
            }
        }
        GlowFrameStage::Destroying if event.viewport_id == egui::ViewportId::ROOT => {
            if let Some(old) = SUBMISSION.with(|s| s.take()) {
                old.finish(false);
            }
            PREVIOUS_SWAP.with(|s| s.take());
            DISPLAY_STATS.with(|s| s.take());
            flush_retired(true);
            NATIVE.with(|state| *state.borrow_mut() = NativeState::default());
            crate::display::reset();
            gpu_presentation::clear_host();
            gpu_presentation::enable_external_clock(false);
            gpu_presentation::set_waker(Arc::new(|| {}));
            UI_CONTEXT.with(|ctx| *ctx.borrow_mut() = None);
        }
        _ => {}
    }
}

pub fn validate(frame: &PageExternalFrame) -> Result<&SharedGpuImage, String> {
    genez_gpu::validate_size(frame.width, frame.height)?;
    if frame.epoch == 0 || frame.frame_id == 0 || usize::from(frame.slot) >= genez_gpu::MAX_SLOTS {
        return Err("Identité de surface GPU invalide.".into());
    }
    let image = frame
        .resource
        .as_any()
        .downcast_ref::<SharedGpuImage>()
        .ok_or("Le moteur a fourni une ressource graphique inconnue.")?;
    image.descriptor().validate()?;
    if [frame.width, frame.height] != [image.descriptor().width, image.descriptor().height] {
        return Err("La taille de la surface GPU ne correspond pas à son image.".into());
    }
    Ok(image)
}

/// Queue retirement only. UI update may run before the context becomes current;
/// AfterPaintBeforeSwap is the sole boundary exporting consumer release fences.
pub fn retire(tab: u64, frame: Arc<PageExternalFrame>) {
    NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        queue_retirement(&mut state.retired, tab, frame);
    });
}

pub fn suspend_pending(tab: u64) {
    NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        // UI update need not own the native context. Evict at the final draw
        // boundary, after all page and glass callbacks have finished sampling.
        state.evict_tabs.insert(tab);
        for (_, pending) in state.pending.extract_if(|(owner, _, _), _| *owner == tab) {
            if let Ok(image) = validate(&pending.frame) {
                image.release_with_fence(pending.fence);
            }
        }
    });
}

pub fn was_drawn(tab: u64, frame: &PageExternalFrame) -> bool {
    NATIVE.with(|state| {
        state
            .borrow()
            .imports
            .get(&(tab, frame.epoch, frame.slot))
            .and_then(|imported| imported.frame.as_ref())
            .is_some_and(|active| active.frame_id == frame.frame_id)
    })
}

/// Polling a sync-file never waits on UI or inserts a dependency on unfinished
/// producer work into the GUI command stream. Keep the old image until ready.
pub fn frame_ready(tab: u64, frame: &Arc<PageExternalFrame>) -> Result<bool, String> {
    if was_drawn(tab, frame) {
        return Ok(true);
    }
    let image = validate(frame)?;
    NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        let key = (tab, frame.epoch, frame.slot);
        use std::collections::hash_map::Entry;
        match state.pending.entry(key) {
            Entry::Occupied(entry) if !Arc::ptr_eq(&entry.get().frame, frame) => {
                return Err(
                    "Un emplacement GPU occupé ne peut pas recevoir une autre image.".into(),
                );
            }
            Entry::Occupied(_) => {}
            Entry::Vacant(slot) => {
                let fence = image
                    .take_acquire_fence()
                    .ok_or("La dépendance de la surface GPU a déjà été consommée.")?;
                slot.insert(PendingAcquire {
                    frame: frame.clone(),
                    fence,
                    observed: Instant::now(),
                    watching: false,
                });
            }
        }
        let pending = &state.pending[&key];
        let ready = acquire_ready(pending.fence.as_fd(), pending.observed, Instant::now());
        let watching = pending.watching;
        // Never retire an older signalled image in favour of a fence which
        // has not fired. A pool has at most three slots.
        for (_, previous) in state.pending.extract_if(|(owner, epoch, _), other| {
            *owner == tab
                && (*epoch != frame.epoch
                    || (matches!(ready, Ok(true)) && other.frame.frame_id < frame.frame_id))
        }) {
            if let Ok(resource) = validate(&previous.frame) {
                resource.release_with_fence(previous.fence);
            }
        }
        if matches!(ready, Ok(false)) && !watching {
            let ctx = UI_CONTEXT
                .with(|s| s.borrow().clone())
                .ok_or("Fenêtre de présentation absente.")?;
            if state.monitor.is_none() {
                let wake = ctx.clone();
                state.monitor = genez_gpu::FenceWatch::new(move || wake.request_repaint()).ok();
            }
            // The deadline remains effective if the monitor cannot start or
            // the driver never signals. No recurring timer runs on the UI.
            let pending = &state.pending[&key];
            let remaining = ACQUIRE_DEADLINE.saturating_sub(pending.observed.elapsed());
            let watching = state
                .monitor
                .as_ref()
                .is_some_and(|watch| watch.watch(pending.fence.as_fd(), remaining).is_ok());
            let retry = if watching {
                remaining
            } else {
                remaining.min(Duration::from_millis(8))
            };
            ctx.request_repaint_after(retry);
            state.pending.get_mut(&key).unwrap().watching = watching;
        }
        if ready.is_err() {
            // No wait or draw has consumed this image. Preserve the original
            // producer dependency, including when it never signals; the actor
            // can orphan its old pool but must never reuse it optimistically.
            if let Some(pending) = state.pending.remove(&key) {
                image.release_with_fence(pending.fence);
            }
        }
        ready
    })
}

pub fn select_ready(
    tab: u64,
    newest: &Arc<PageExternalFrame>,
) -> Result<Option<Arc<PageExternalFrame>>, String> {
    if frame_ready(tab, newest)? {
        return Ok(Some(newest.clone()));
    }
    let previous = NATIVE.with(|state| {
        state
            .borrow()
            .pending
            .iter()
            .filter(|((owner, epoch, _), candidate)| {
                *owner == tab
                    && *epoch == newest.epoch
                    && candidate.frame.frame_id < newest.frame_id
            })
            .max_by_key(|(_, candidate)| candidate.frame.frame_id)
            .map(|(_, candidate)| candidate.frame.clone())
    });
    if let Some(frame) = previous {
        if frame_ready(tab, &frame)? {
            return Ok(Some(frame));
        }
    }
    Ok(None)
}

pub fn record_acquire(key: SessionKey, frame: &PageExternalFrame) {
    if render_metrics::enabled() {
        NATIVE.with(|state| {
            if let Some(pending) = state
                .borrow()
                .pending
                .get(&(key.tab, frame.epoch, frame.slot))
            {
                render_metrics::record(
                    key,
                    frame.revision,
                    Stage::Fence,
                    pending.observed.elapsed(),
                    0,
                );
            }
        });
    }
}

fn acquire_ready(fence: BorrowedFd<'_>, observed: Instant, now: Instant) -> Result<bool, String> {
    let ready = genez_gpu::fence_ready(fence).map_err(|error| error.to_string())?;
    if !ready && now.saturating_duration_since(observed) >= ACQUIRE_DEADLINE {
        return Err("La surface GPU n’est pas devenue disponible en deux secondes.".into());
    }
    Ok(ready)
}

fn latest_presented(tab: u64, epoch: u64) -> Option<Arc<PageExternalFrame>> {
    NATIVE.with(|state| {
        state
            .borrow()
            .imports
            .iter()
            .filter(|((owner, generation, _), _)| *owner == tab && *generation == epoch)
            .filter_map(|(_, imported)| imported.frame.as_ref())
            .max_by_key(|frame| frame.frame_id)
            .cloned()
    })
}

// egui adjusts mesh colors for painter opacity, but cannot adjust a native
// GL callback. Capture the effective opacity when the panel is painted. The
// underlying page stays opaque and keeps its cached, single-sample callback.
#[derive(Clone, Copy)]
struct SurfaceStyle {
    blur_radius: f32,
    corners: egui::CornerRadius,
    opacity: f32,
}

impl SurfaceStyle {
    fn new(painter: &egui::Painter, blur_radius: f32, corners: egui::CornerRadius) -> Self {
        let mut style = Self {
            blur_radius,
            corners,
            opacity: 1.0,
        };
        if !style.is_page() {
            style.opacity = painter.opacity();
        }
        style
    }

    fn is_page(self) -> bool {
        self.blur_radius == 0. && self.corners == egui::CornerRadius::ZERO
    }
}

/// A callback retains the frame lease through its draw. Blur samples only the
/// requested clip of this same imported image, without a CPU capture or copy.
pub fn paint(
    painter: &egui::Painter,
    tab: u64,
    frame: Arc<PageExternalFrame>,
    page: Rect,
    clip: Rect,
    blur_radius: f32,
    corners: egui::CornerRadius,
) -> Result<(), String> {
    validate(&frame)?;
    let frame = if frame_ready(tab, &frame)? {
        frame
    } else {
        let Some(previous) = latest_presented(tab, frame.epoch) else {
            return Ok(());
        };
        previous
    };
    let clip = clip.intersect(painter.clip_rect()).intersect(page);
    if !page.is_positive() || !clip.is_positive() {
        return Ok(());
    }
    let style = SurfaceStyle::new(painter, blur_radius, corners);
    let plain = style.is_page();
    let previous = if plain {
        NATIVE.with(|s| {
            s.borrow()
                .page_callback
                .as_ref()?
                .matching(tab, &frame, page, clip)
        })
    } else {
        None
    };
    let callback = previous.unwrap_or_else(|| {
        let image = Arc::downgrade(&frame);
        let paint = Arc::new(eframe::egui_glow::CallbackFn::new(move |info, _| {
            let params = draw_parameters(&info, page, clip, style);
            if let Err(message) = draw(tab, &frame, params) {
                gpu_presentation::fail_external(tab, frame.epoch, message);
                // Even a failed import can have queued a producer fence wait.
                // Retirement remains behind the final draw boundary.
                retire(tab, frame.clone());
            }
        }));
        if plain {
            NATIVE.with(|s| {
                s.borrow_mut().page_callback = Some(PageCallback {
                    tab,
                    image,
                    page,
                    clip,
                    paint: Arc::downgrade(&paint),
                })
            });
        }
        paint
    });
    painter.with_clip_rect(clip).add(egui::PaintCallback {
        rect: page,
        callback,
    });
    Ok(())
}

fn draw_parameters(
    info: &egui::PaintCallbackInfo,
    page: Rect,
    clip: Rect,
    style: SurfaceStyle,
) -> DrawParams {
    let clip = clip.intersect(info.clip_rect);
    let scale = info.pixels_per_point;
    let left = (clip.left() * scale).floor().max(0.0);
    let top = (clip.top() * scale).floor().max(0.0);
    let right = (clip.right() * scale)
        .ceil()
        .min(info.screen_size_px[0] as f32);
    let bottom = (clip.bottom() * scale)
        .ceil()
        .min(info.screen_size_px[1] as f32);
    DrawParams {
        viewport: info.screen_size_px,
        rect: [
            page.left() * scale,
            page.top() * scale,
            page.width() * scale,
            page.height() * scale,
        ],
        clip: [
            left as i32,
            top as i32,
            (right - left).max(0.0) as i32,
            (bottom - top).max(0.0) as i32,
        ],
        clip_corner_radius: [
            style.corners.nw,
            style.corners.ne,
            style.corners.sw,
            style.corners.se,
        ]
        .map(|radius| (f32::from(radius) * scale).clamp(0.0, 64.0)),
        flip_y: true,
        opacity: style.opacity,
        blur_radius: (style.blur_radius * scale).clamp(0.0, 32.0),
    }
}

fn draw(tab: u64, frame: &Arc<PageExternalFrame>, params: DrawParams) -> Result<(), String> {
    NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        let NativeState {
            context,
            imports,
            pending,
            retired,
            evict_tabs,
            ..
        } = &mut *state;
        let context = context
            .as_ref()
            .ok_or("Le contexte de partage GPU n’est pas disponible.")?;
        let image = validate(frame)?;
        let key = (tab, frame.epoch, frame.slot);
        let keep = reusable_pools(imports.keys().copied(), key);
        let clear_current_tab = evict_tabs.remove(&tab);
        evict_imports(imports, retired, |candidate| {
            !keep.contains(candidate) || (clear_current_tab && candidate.0 == tab)
        });
        if imports
            .get(&key)
            .is_some_and(|cached| cached.last_frame_id > frame.frame_id)
        {
            return Err(
                "Une ancienne image GPU ne peut pas remplacer une image déjà dessinée.".into(),
            );
        }
        if let Some(acquire) = pending.remove(&key) {
            let fence = acquire.fence;
            // Keep the producer fence if importing its dependency fails. A
            // host-only fence cannot safely replace an unqueued producer wait.
            let backup = match fence.try_clone() {
                Ok(backup) => backup,
                Err(error) => {
                    image.release_with_fence(fence);
                    return Err(error.to_string());
                }
            };
            if let Err(error) = context.wait_fence(fence) {
                image.release_with_fence(backup);
                return Err(error);
            }
        } else if !imports.get(&key).is_some_and(|cached| cached.holds(frame)) {
            return Err("La surface GPU a déjà quitté sa période de consommation.".into());
        }
        let reusable = imports
            .get(&key)
            .is_some_and(|cached| cached.descriptor == *image.descriptor());
        if !reusable {
            let planes = image.duplicate_plane_fds()?;
            if planes.len() != 1 {
                return Err("Une surface RGB doit contenir un seul plan.".into());
            }
            let surface = context.import_surface(image.descriptor(), planes[0].as_fd())?;
            if let Some(old) = imports.insert(
                key,
                Imported {
                    surface,
                    descriptor: image.descriptor().clone(),
                    pool_lifetime: image.pool_lifetime(),
                    frame: None,
                    last_frame_id: 0,
                },
            ) {
                if let Some(previous) = old.frame {
                    if !Arc::ptr_eq(&previous, frame) {
                        queue_retirement(retired, tab, previous);
                    }
                }
            }
        }
        let imported = imports.get_mut(&key).expect("imported above");
        if !imported.holds(frame) {
            if let Some(previous) = imported.activate(frame.clone()) {
                queue_retirement(retired, tab, previous);
            }
        }
        imported.surface.draw(params)
    })
}

fn queue_retirement(
    retired: &mut Vec<(u64, Arc<PageExternalFrame>)>,
    tab: u64,
    frame: Arc<PageExternalFrame>,
) {
    if !retired.iter().any(|(_, old)| Arc::ptr_eq(old, &frame)) {
        retired.push((tab, frame));
    }
}

fn evict_imports(
    imports: &mut HashMap<Key, Imported>,
    retired: &mut Vec<(u64, Arc<PageExternalFrame>)>,
    obsolete: impl Fn(&Key) -> bool,
) {
    for (key, imported) in
        imports.extract_if(|key, imported| obsolete(key) || !imported.pool_alive())
    {
        if let Some(previous) = imported.frame {
            queue_retirement(retired, key.0, previous);
        }
    }
}

fn flush_retired(all: bool) {
    NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        // A child viewport may be painted with a different native context.
        // Keep root imports/fences for the next owning-context boundary.
        if state
            .context
            .as_ref()
            .is_some_and(|context| !context.is_current())
        {
            return;
        }
        let NativeState {
            context,
            imports,
            pending,
            retired,
            evict_tabs,
            ..
        } = &mut *state;
        evict_imports(imports, retired, |key| all || evict_tabs.contains(&key.0));
        evict_tabs.clear();
        if all {
            for (_, pending) in pending.drain() {
                if let Ok(image) = validate(&pending.frame) {
                    image.release_with_fence(pending.fence);
                }
            }
        }
        // Preserve the small queue allocation across display refreshes.
        for (tab, frame) in retired.drain(..) {
            let Ok(image) = validate(&frame) else {
                continue;
            };
            let key = (tab, frame.epoch, frame.slot);
            let staged = if pending
                .get(&key)
                .is_some_and(|pending| Arc::ptr_eq(&pending.frame, &frame))
            {
                pending.remove(&key)
            } else {
                None
            };
            if let Some(pending) = staged {
                image.release_with_fence(pending.fence);
            } else if let Some(producer_fence) = image.take_acquire_fence() {
                // Never drawn: the producer's fence is the correct dependency.
                image.release_with_fence(producer_fence);
            } else if let Some(context) = context.as_ref() {
                match context.export_fence() {
                    Ok(fence) => image.release_with_fence(fence),
                    Err(message) => gpu_presentation::fail_external(tab, frame.epoch, message),
                }
            } else {
                gpu_presentation::fail_external(
                    tab,
                    frame.epoch,
                    "Le contexte a disparu avant la libération de la surface GPU.".into(),
                );
            }
            if let Some(slot) = imports.get_mut(&key) {
                // Keep the import alive for the next lease of this slot.
                slot.deactivate(&frame);
            }
        }
        if let Some(context) = context.as_ref() {
            let _ = context.flush_deletions();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn presentation_feedback_tracks_unique_revisions_and_ignores_stale_callbacks() {
        let mut stats = DisplayStats::default();
        let mut key = SessionKey {
            tab: 1,
            generation: 1,
        };
        for id in 1..=4 {
            stats.queued(id, key, id);
            stats.feedback(id, (id != 2).then_some(Duration::from_millis(id * 7)));
            stats.feedback(id, Some(Duration::from_secs(1)));
        }
        assert_eq!(
            stats.intervals,
            [Duration::from_millis(14), Duration::from_millis(7)]
        );
        assert_eq!(stats.discarded, 1);
        key.generation += 1;
        stats.queued(5, key, 1);
        stats.feedback(5, Some(Duration::from_millis(35)));
        assert!(stats.intervals.is_empty());
    }
    fn leased_frame(frame_id: u64) -> Arc<PageExternalFrame> {
        Arc::new(PageExternalFrame {
            width: 800,
            height: 600,
            revision: frame_id,
            epoch: 4,
            slot: 0,
            frame_id,
            resource: Arc::new(UnknownResource),
        })
    }

    fn callback(
        tab: u64,
        image: &Arc<PageExternalFrame>,
        paint: &Arc<eframe::egui_glow::CallbackFn>,
    ) -> PageCallback {
        PageCallback {
            tab,
            image: Arc::downgrade(image),
            page: Rect::EVERYTHING,
            clip: Rect::EVERYTHING,
            paint: Arc::downgrade(paint),
        }
    }

    #[test]
    fn retained_callback_requires_same_lease_geometry_tab_and_lifetime() {
        let image = leased_frame(4);
        let paint = Arc::new(eframe::egui_glow::CallbackFn::new(|_, _| {}));
        let page = callback(3, &image, &paint);
        let rect = Rect::EVERYTHING;
        assert!(Arc::ptr_eq(
            &page.matching(3, &image, rect, rect).unwrap(),
            &paint
        ));
        assert!(page.matching(4, &image, rect, rect).is_none());
        assert!(page.matching(3, &leased_frame(4), rect, rect).is_none());
        assert!(page.matching(3, &image, Rect::ZERO, rect).is_none());
        assert!(page.matching(3, &image, rect, Rect::ZERO).is_none());
        drop(paint);
        assert!(page.matching(3, &image, rect, rect).is_none());
        assert_eq!(Arc::strong_count(&image), 1);
    }

    #[test]
    fn reuse_requires_a_watched_newer_image_before_its_deadline() {
        let now = Instant::now();
        let image = leased_frame(4);
        let paint = Arc::new(eframe::egui_glow::CallbackFn::new(|_, _| {}));
        let mut state = NativeState {
            page_callback: Some(callback(3, &image, &paint)),
            ..Default::default()
        };
        let key = (3, image.epoch, 1);
        assert!(!state.waiting_for_next_image(now));
        state.pending.insert(
            key,
            PendingAcquire {
                frame: leased_frame(5),
                fence: std::fs::File::open("/dev/null").unwrap().into(),
                observed: now,
                watching: false,
            },
        );
        assert!(!state.waiting_for_next_image(now));
        state.pending.get_mut(&key).unwrap().watching = true;
        assert!(state.waiting_for_next_image(now));
        assert!(!state.waiting_for_next_image(now + ACQUIRE_DEADLINE));
        state.evict_tabs.insert(3);
        assert!(!state.waiting_for_next_image(now));
        state.evict_tabs.clear();
        state.retired.push((3, leased_frame(2)));
        assert!(!state.waiting_for_next_image(now));
        state.retired.clear();
        state.pending.get_mut(&key).unwrap().frame = leased_frame(3);
        assert!(!state.waiting_for_next_image(now));
        let mut pending = state.pending.remove(&key).unwrap();
        pending.frame = leased_frame(5);
        state.pending.insert((3, image.epoch + 1, 1), pending);
        assert!(!state.waiting_for_next_image(now));
    }

    #[test]
    fn retiring_frame_lease_preserves_slot_storage_without_retaining_its_frame() {
        // This exercises the generic ownership state used by the real native
        // cache. It does not substitute a fake EGL device or validate GPU time.
        struct Storage(Arc<AtomicUsize>);
        impl Drop for Storage {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let drops = Arc::new(AtomicUsize::new(0));
        let pool = Arc::new(());
        let first = leased_frame(1);
        let first_lifetime = Arc::downgrade(&first);
        let mut cached = CachedSlot {
            surface: Storage(drops.clone()),
            descriptor: SurfaceDescriptor {
                width: 800,
                height: 600,
                format: genez_gpu::DRM_FORMAT_ABGR8888,
                modifier: 0,
                stride: 3200,
                offset: 0,
            },
            pool_lifetime: Arc::downgrade(&pool),
            frame: Some(first.clone()),
            last_frame_id: 1,
        };
        assert!(cached.holds(&first));
        cached.deactivate(&first);
        assert!(!cached.holds(&first));
        drop(first);
        assert!(first_lifetime.upgrade().is_none());
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        let second = leased_frame(2);
        assert!(cached.activate(second.clone()).is_none());
        assert!(cached.holds(&second));
        assert_eq!(cached.last_frame_id, 2);
        // A late retirement from the previous lease cannot evict a newer one.
        cached.deactivate(&leased_frame(1));
        assert!(cached.holds(&second));
        assert!(cached.pool_alive());
        drop(pool);
        assert!(
            !cached.pool_alive(),
            "A retired producer pool invalidates the cache"
        );
        cached.deactivate(&second);
        drop(cached);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn imported_slot_policy_retains_only_two_pools_of_the_displayed_tab() {
        let existing = (1..=5).flat_map(|tab| {
            (1..=10).flat_map(move |epoch| (0..3).map(move |slot| (tab, epoch, slot)))
        });
        let keep = reusable_pools(existing, (3, 11, 1));
        assert_eq!(keep.keys().count(), 6);
        for slot in 0..3 {
            assert!(keep.contains(&(3, 10, slot)));
            assert!(keep.contains(&(3, 11, slot)));
        }
        assert!(keep.keys().all(|(tab, _, _)| tab == 3));
        // A callback for an older generation is still bounded and always keeps
        // its own slot. No seventh import can sneak in through that ordering.
        let keep = reusable_pools(keep.keys(), (3, 9, 0));
        assert_eq!(keep.keys().count(), 6);
        assert!(keep.contains(&(3, 9, 0)));
        assert!(keep.keys().all(|(_, epoch, _)| matches!(epoch, 9 | 11)));
        let keep = reusable_pools(keep.keys(), (6, 12, 0));
        assert_eq!(keep.keys().count(), 3);
        assert!(keep.keys().all(|(tab, _, _)| tab == 6));
    }

    #[test]
    fn acquire_deadline_is_checked_without_sleeping_or_waiting_for_an_unsignaled_descriptor() {
        // Exercise the same nonblocking descriptor readiness/deadline logic
        // with a real kernel FD; this does not pretend to validate an EGL fence.
        let (reader, writer) = nix::unistd::pipe().unwrap();
        let started = Instant::now();
        assert!(!acquire_ready(
            reader.as_fd(),
            started,
            started + Duration::from_millis(1999)
        )
        .unwrap());
        assert!(acquire_ready(reader.as_fd(), started, started + ACQUIRE_DEADLINE).is_err());
        nix::unistd::write(&writer, &[1]).unwrap();
        assert!(
            acquire_ready(reader.as_fd(), started, started + Duration::from_secs(3)).unwrap(),
            "A completed dependency remains ready even after a slow scheduler resumes the GUI"
        );
    }

    #[test]
    fn child_viewports_do_not_initialize_or_destroy_the_root_native_owner() {
        UI_CONTEXT.with(|ctx| *ctx.borrow_mut() = Some(egui::Context::default()));
        let before = NATIVE.with(|state| state.borrow().attempted);
        for stage in [
            eframe::GlowFrameStage::BeforePaint,
            eframe::GlowFrameStage::Destroying,
        ] {
            on_frame(eframe::GlowFrameEvent {
                stage,
                viewport_id: egui::ViewportId::from_hash_of("independent-child"),
                screen_size_px: [640, 480],
                pixels_per_point: 1.0,
                monitor: None,
            });
            assert!(UI_CONTEXT.with(|ctx| ctx.borrow().is_some()));
            assert_eq!(NATIVE.with(|state| state.borrow().attempted), before);
        }
        UI_CONTEXT.with(|ctx| *ctx.borrow_mut() = None);
    }
    #[test]
    fn physical_page_and_blur_clips_obey_actual_callback_clip_and_fractional_dpi() {
        let info = egui::PaintCallbackInfo {
            viewport: Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(400.0, 300.0)),
            clip_rect: Rect::from_min_max(egui::pos2(15.0, 30.0), egui::pos2(200.0, 180.0)),
            pixels_per_point: 1.25,
            screen_size_px: [800, 600],
        };
        let params = draw_parameters(
            &info,
            info.viewport,
            info.viewport,
            SurfaceStyle {
                blur_radius: 12.,
                opacity: 1.,
                corners: egui::CornerRadius {
                    nw: 0,
                    ne: 12,
                    sw: 0,
                    se: 12,
                },
            },
        );
        params.validate().unwrap();
        assert_eq!(params.rect, [12.5, 25.0, 500.0, 375.0]);
        assert_eq!(params.clip, [18, 37, 232, 188]);
        assert_eq!(params.clip_corner_radius, [0.0, 15.0, 0.0, 15.0]);
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // A close interrupted by a reopen must reverse in the same frame.
                for opacity in [1., 0.7, 0.2, 0.6, 0.1, 0.] {
                    ui.set_opacity(opacity);
                    let floating = draw_parameters(
                        &info,
                        info.viewport,
                        info.viewport,
                        SurfaceStyle::new(ui.painter(), 12., egui::CornerRadius::same(12)),
                    );
                    floating.validate().unwrap();
                    assert_eq!(floating.clip_corner_radius, [15.0; 4]);
                    assert_eq!(floating.opacity, opacity);
                    let page = SurfaceStyle::new(ui.painter(), 0., egui::CornerRadius::ZERO);
                    assert!(page.is_page() && page.opacity == 1.);
                }
            });
        });
        assert_eq!(params.blur_radius, 15.0);
        assert!(params.flip_y);
    }
    #[derive(Debug)]
    struct UnknownResource;
    impl genez_application::PageSurfaceResource for UnknownResource {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }
    #[test]
    fn external_images_require_bounded_dimensions_identity_and_the_native_resource_adapter() {
        let frame = PageExternalFrame {
            width: 800,
            height: 600,
            revision: 1,
            epoch: 1,
            slot: 0,
            frame_id: 1,
            resource: Arc::new(UnknownResource),
        };
        assert!(validate(&frame).unwrap_err().contains("inconnue"));
        for invalid in [
            PageExternalFrame { epoch: 0, ..frame },
            PageExternalFrame {
                width: 5000,
                ..PageExternalFrame {
                    width: 800,
                    height: 600,
                    revision: 1,
                    epoch: 1,
                    slot: 0,
                    frame_id: 1,
                    resource: Arc::new(UnknownResource),
                }
            },
        ] {
            assert!(validate(&invalid).is_err());
        }
    }
}
