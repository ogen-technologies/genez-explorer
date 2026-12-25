//! Shared-image ownership and the window-driven clock. Native objects remain
//! on their owning GL threads; this module transports only owned descriptors.
use crate::pages::{InputMailbox, WakeBatch};
use genez_application::{PageSurfaceResource, SessionKey};
use genez_gpu::{FormatModifier, SurfaceDescriptor};
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::SyncSender,
    Arc, Mutex, OnceLock, Weak,
};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct GpuHostDevice {
    pub render_node: OwnedFd,
    pub formats: Vec<FormatModifier>,
}
impl GpuHostDevice {
    fn duplicate(&self) -> Result<Self, String> {
        Ok(Self {
            render_node: self
                .render_node
                .try_clone()
                .map_err(|_| "Descripteur du GPU indisponible.")?,
            formats: self.formats.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameTick {
    pub enabled: bool,
    pub sequence: u64,
    pub refresh_millihertz: u32,
}
struct State {
    host: Option<GpuHostDevice>,
    host_failure: Option<String>,
    tick: FrameTick,
    last_tick: Option<Instant>,
    interests: HashMap<SessionKey, Weak<InputMailbox>>,
    actors: HashMap<SessionKey, Weak<InputMailbox>>,
    faults: HashMap<SessionKey, (u64, String)>,
    waker: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            host: None,
            host_failure: None,
            last_tick: None,
            tick: FrameTick {
                enabled: false,
                sequence: 0,
                refresh_millihertz: 60_000,
            },
            interests: HashMap::new(),
            actors: HashMap::new(),
            faults: HashMap::new(),
            waker: None,
        }
    }
}
impl State {
    fn presenting(&self, now: Instant) -> bool {
        self.tick.enabled
            && self.last_tick.is_some_and(|last| {
                now.saturating_duration_since(last) < Duration::from_millis(250)
            })
    }

    fn register(&mut self, key: SessionKey, input: &Arc<InputMailbox>) {
        self.actors.retain(|_, input| input.strong_count() > 0);
        if self.actors.len() < crate::pages::MAX_PAGES || self.actors.contains_key(&key) {
            self.interests.remove(&key);
            self.faults.remove(&key);
            self.actors.insert(key, Arc::downgrade(input));
        }
    }
    fn unregister(&mut self, key: SessionKey, input: &Weak<InputMailbox>) {
        if self
            .actors
            .get(&key)
            .is_some_and(|registered| registered.ptr_eq(input))
        {
            self.actors.remove(&key);
            self.interests.remove(&key);
            self.faults.remove(&key);
        }
    }
    /// Only entering an active interval needs to wake the window. Successful
    /// submissions already keep it ticking while this interest remains set.
    fn set_interest(&mut self, key: SessionKey, pending: bool, input: &Arc<InputMailbox>) -> bool {
        if !self
            .actors
            .get(&key)
            .is_some_and(|registered| std::ptr::eq(registered.as_ptr(), Arc::as_ptr(input)))
        {
            return false;
        }
        if !pending {
            self.interests.remove(&key);
            return false;
        }
        if self.interests.contains_key(&key) || self.interests.len() >= crate::pages::MAX_PAGES {
            return false;
        }
        self.interests.insert(key, Arc::downgrade(input));
        true
    }
}
fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}

pub fn install_host(device: GpuHostDevice) {
    if let Ok(mut state) = state().lock() {
        state.host = Some(device);
        state.host_failure = None;
    }
}
pub fn clear_host() {
    if let Ok(mut state) = state().lock() {
        state.host = None;
        state.host_failure = None;
    }
}
pub fn disable_host(reason: String) {
    if let Ok(mut state) = state().lock() {
        state.host = None;
        state.host_failure = Some(
            reason
                .chars()
                .filter(|ch| !ch.is_control())
                .take(512)
                .collect(),
        );
    }
}
pub(crate) fn host_failure() -> Option<String> {
    state().lock().ok()?.host_failure.clone()
}
pub fn host_device() -> Result<Option<GpuHostDevice>, String> {
    state()
        .lock()
        .map_err(|_| "État de présentation indisponible.")?
        .host
        .as_ref()
        .map(GpuHostDevice::duplicate)
        .transpose()
}
pub fn set_waker(waker: Arc<dyn Fn() + Send + Sync>) {
    if let Ok(mut state) = state().lock() {
        state.waker = Some(waker);
    }
}
pub fn enable_external_clock(enabled: bool) {
    if let Ok(mut state) = state().lock() {
        state.tick.enabled = enabled;
    }
}
pub fn begin_presentation(refresh_millihertz: Option<u32>) {
    let inputs = if let Ok(mut state) = state().lock() {
        state.tick.enabled = true;
        state.last_tick = Some(Instant::now());
        state.tick.sequence = state.tick.sequence.saturating_add(1);
        state.tick.refresh_millihertz = refresh_millihertz
            .filter(|rate| (24_000..=240_000).contains(rate))
            .unwrap_or(60_000);
        state.interests.retain(|_, input| input.strong_count() > 0);
        WakeBatch::new(state.interests.values().filter_map(Weak::upgrade))
    } else {
        return;
    };
    inputs.notify();
}
/// Avoid process-wide page table walks during animation. This is a hint for
/// background samplers only. Never hold the presentation lock across a read.
pub fn recently_presenting() -> bool {
    state()
        .try_lock()
        .map_or(true, |s| s.presenting(Instant::now()))
}

pub fn wants_tab_frame(tab: u64) -> bool {
    state().lock().is_ok_and(|state| {
        state
            .interests
            .iter()
            .any(|(key, input)| key.tab == tab && input.strong_count() != 0)
    })
}

pub fn wants_frame() -> bool {
    state().lock().is_ok_and(|mut state| {
        state.interests.retain(|_, input| input.strong_count() > 0);
        !state.interests.is_empty()
    })
}
pub(crate) fn tick() -> FrameTick {
    state().lock().map(|state| state.tick).unwrap_or(FrameTick {
        enabled: false,
        sequence: 0,
        refresh_millihertz: 60_000,
    })
}
pub(crate) fn interest(key: SessionKey, pending: bool, input: &Arc<InputMailbox>) {
    let wake = if let Ok(mut state) = state().lock() {
        if state.set_interest(key, pending, input) {
            state.waker.clone()
        } else {
            None
        }
    } else {
        None
    };
    if let Some(wake) = wake {
        wake();
    }
}

pub fn fail_external(tab: u64, epoch: u64, message: String) {
    let input = if let Ok(mut state) = state().lock() {
        let key = state
            .actors
            .keys()
            .filter(|key| key.tab == tab)
            .max_by_key(|key| key.generation)
            .copied();
        key.and_then(|key| {
            state.faults.insert(
                key,
                (
                    epoch,
                    message
                        .chars()
                        .filter(|ch| !ch.is_control())
                        .take(512)
                        .collect(),
                ),
            );
            state.actors.get(&key).and_then(Weak::upgrade)
        })
    } else {
        None
    };
    if let Some(input) = input {
        input.wake();
    }
}
pub(crate) struct Registration {
    key: SessionKey,
    input: Weak<InputMailbox>,
}
pub(crate) fn register(key: SessionKey, input: &Arc<InputMailbox>) -> Registration {
    if let Ok(mut state) = state().lock() {
        state.register(key, input);
    }
    Registration {
        key,
        input: Arc::downgrade(input),
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut state) = state().lock() {
            state.unregister(self.key, &self.input);
        }
    }
}
pub(crate) fn take_failure(key: SessionKey, epoch: u64) -> Option<String> {
    state()
        .lock()
        .ok()?
        .faults
        .remove(&key)
        .and_then(|(actual, message)| (actual == epoch).then_some(message))
}

pub(crate) struct SurfaceId {
    pub epoch: u64,
    pub slot: u8,
    pub frame_id: u64,
}

pub(crate) struct SurfaceRelease {
    pub epoch: u64,
    pub slot: u8,
    pub frame_id: u64,
    pub fence: Option<OwnedFd>,
}

/// A front image owns its dma-buf descriptor until its final callback drops.
/// Release is an asynchronous notification; it never performs socket I/O on UI.
pub struct SharedGpuImage {
    descriptor: SurfaceDescriptor,
    plane: Arc<OwnedFd>,
    acquire: Mutex<Option<OwnedFd>>,
    released: AtomicBool,
    epoch: u64,
    slot: u8,
    frame_id: u64,
    release: SyncSender<SurfaceRelease>,
    wake: Weak<InputMailbox>,
    pool_lifetime: Weak<()>,
}
impl std::fmt::Debug for SharedGpuImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SharedGpuImage")
            .field("descriptor", &self.descriptor)
            .field("epoch", &self.epoch)
            .field("slot", &self.slot)
            .field("frame_id", &self.frame_id)
            .finish_non_exhaustive()
    }
}
impl PageSurfaceResource for SharedGpuImage {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl SharedGpuImage {
    pub(crate) fn new(
        descriptor: SurfaceDescriptor,
        plane: Arc<OwnedFd>,
        acquire: OwnedFd,
        id: SurfaceId,
        release: SyncSender<SurfaceRelease>,
        wake: &Arc<InputMailbox>,
        pool_lifetime: Weak<()>,
    ) -> Self {
        Self {
            descriptor,
            plane,
            acquire: Mutex::new(Some(acquire)),
            released: AtomicBool::new(false),
            epoch: id.epoch,
            slot: id.slot,
            frame_id: id.frame_id,
            release,
            wake: Arc::downgrade(wake),
            pool_lifetime,
        }
    }
    pub fn descriptor(&self) -> &SurfaceDescriptor {
        &self.descriptor
    }
    /// Observes the pool without extending its lifetime. Native imports may be
    /// cached between frames, then evicted after the producer retires the pool.
    pub fn pool_lifetime(&self) -> Weak<()> {
        self.pool_lifetime.clone()
    }
    pub fn duplicate_plane_fds(&self) -> Result<Vec<OwnedFd>, String> {
        Ok(vec![self
            .plane
            .try_clone()
            .map_err(|_| "Surface GPU indisponible.")?])
    }
    pub fn take_acquire_fence(&self) -> Option<OwnedFd> {
        self.acquire.lock().ok()?.take()
    }
    pub fn release_with_fence(&self, fence: OwnedFd) {
        self.release_once(Some(fence));
    }
    fn release_once(&self, fence: Option<OwnedFd>) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        // At most two generations of three surfaces can be outstanding. The
        // channel is larger than that bound, so an unresponsive actor cannot
        // block the GL thread or cause an unbounded release backlog.
        let _ = self.release.try_send(SurfaceRelease {
            epoch: self.epoch,
            slot: self.slot,
            frame_id: self.frame_id,
            fence,
        });
        if let Some(wake) = self.wake.upgrade() {
            wake.wake();
        }
    }
}
impl Drop for SharedGpuImage {
    fn drop(&mut self) {
        // A never-consumed image can use its producer fence as its release
        // fence. A consumed image without a release fence is abandoned, never
        // optimistically recycled while a GPU might still reference it.
        let fence = self.acquire.get_mut().ok().and_then(Option::take);
        self.release_once(fence);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn measurement_quiet_period_follows_the_last_actual_tick() {
        let now = std::time::Instant::now();
        let mut state = super::State::default();
        state.tick.enabled = true;
        assert!(!state.presenting(now));
        state.last_tick = Some(now);
        assert!(state.presenting(now + std::time::Duration::from_millis(249)));
        assert!(!state.presenting(now + std::time::Duration::from_millis(250)));
        state.tick.enabled = false;
        assert!(!state.presenting(now));
    }

    use super::*;
    use std::fs::File;
    fn descriptor() -> SurfaceDescriptor {
        SurfaceDescriptor {
            width: 1,
            height: 1,
            format: genez_gpu::DRM_FORMAT_ABGR8888,
            modifier: 0,
            stride: 4,
            offset: 0,
        }
    }
    #[test]
    fn repeated_animation_interest_wakes_once_and_rearms_after_idle_or_profile_replacement() {
        let mut state = State::default();
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let old = Arc::new(InputMailbox::default());
        let new = Arc::new(InputMailbox::default());
        state.register(key, &old);
        assert!(state.set_interest(key, true, &old));
        for _ in 0..1_000 {
            assert!(!state.set_interest(key, true, &old));
        }
        assert_eq!(state.interests.len(), 1);
        assert!(!state.set_interest(key, false, &old));
        assert!(state.set_interest(key, true, &old));
        state.register(key, &new);
        assert!(!state.set_interest(key, true, &old));
        assert!(state.set_interest(key, true, &new));
        assert!(!state.set_interest(key, false, &old));
        assert!(!state.set_interest(key, true, &new));
    }
    #[test]
    fn an_old_profile_actor_cannot_unregister_its_replacement() {
        let mut state = State::default();
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let old = Arc::new(InputMailbox::default());
        let new = Arc::new(InputMailbox::default());
        state.register(key, &old);
        state.interests.insert(key, Arc::downgrade(&old));
        state.faults.insert(key, (42, "old profile".into()));
        state.register(key, &new);
        state.unregister(key, &Arc::downgrade(&old));
        assert!(state.actors[&key].ptr_eq(&Arc::downgrade(&new)));
        assert!(state.interests.is_empty());
        assert!(state.faults.is_empty());
        state.unregister(key, &Arc::downgrade(&new));
        assert!(state.actors.is_empty());
    }
    #[test]
    fn unused_frames_return_the_producer_fence_but_consumed_frames_require_explicit_release() {
        let input = Arc::new(InputMailbox::default());
        for consumed in [false, true] {
            let (sender, receiver) = std::sync::mpsc::sync_channel(8);
            let frame = SharedGpuImage::new(
                descriptor(),
                Arc::new(File::open("/dev/null").unwrap().into()),
                File::open("/dev/null").unwrap().into(),
                SurfaceId {
                    epoch: 7,
                    slot: 2,
                    frame_id: 9,
                },
                sender,
                &input,
                Weak::new(),
            );
            if consumed {
                drop(frame.take_acquire_fence());
            }
            drop(frame);
            let release = receiver.try_recv().unwrap();
            assert_eq!((release.epoch, release.slot, release.frame_id), (7, 2, 9));
            assert_eq!(release.fence.is_none(), consumed);
        }
    }
    #[test]
    fn explicit_release_happens_once_and_never_needs_a_live_consumer() {
        let input = Arc::new(InputMailbox::default());
        let (sender, receiver) = std::sync::mpsc::sync_channel(8);
        let frame = SharedGpuImage::new(
            descriptor(),
            Arc::new(File::open("/dev/null").unwrap().into()),
            File::open("/dev/null").unwrap().into(),
            SurfaceId {
                epoch: 1,
                slot: 0,
                frame_id: 1,
            },
            sender,
            &input,
            Weak::new(),
        );
        drop(frame.take_acquire_fence());
        frame.release_with_fence(File::open("/dev/null").unwrap().into());
        frame.release_with_fence(File::open("/dev/null").unwrap().into());
        drop(frame);
        assert!(receiver.try_recv().unwrap().fence.is_some());
        assert!(receiver.try_recv().is_err());
    }
    #[test]
    fn cached_import_observation_does_not_keep_a_retired_pool_alive() {
        let input = Arc::new(InputMailbox::default());
        let pool = Arc::new(());
        let plane: Arc<OwnedFd> = Arc::new(File::open("/dev/null").unwrap().into());
        let (sender, receiver) = std::sync::mpsc::sync_channel(8);
        let frame = SharedGpuImage::new(
            descriptor(),
            plane.clone(),
            File::open("/dev/null").unwrap().into(),
            SurfaceId {
                epoch: 1,
                slot: 0,
                frame_id: 1,
            },
            sender,
            &input,
            Arc::downgrade(&pool),
        );
        let observation = frame.pool_lifetime();
        assert!(Arc::ptr_eq(&frame.plane, &plane));
        assert_eq!(
            Arc::strong_count(&plane),
            2,
            "Frames share the pool descriptor without re-export"
        );
        assert!(observation.upgrade().is_some());
        assert_eq!(Arc::strong_count(&pool), 1);
        drop(frame);
        assert_eq!(Arc::strong_count(&plane), 1);
        assert!(receiver.try_recv().unwrap().fence.is_some());
        assert!(
            observation.upgrade().is_some(),
            "The pool remains reusable between frames"
        );
        drop(pool);
        assert!(
            observation.upgrade().is_none(),
            "An idle import must not retain the pool"
        );
    }
}
