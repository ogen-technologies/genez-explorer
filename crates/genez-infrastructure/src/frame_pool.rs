//! Reuse fully owned RGBA allocations without changing the public frame type.
//! A cached Arc never grants write access: only a successful try_unwrap does.
use genez_application::PageFrame;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
const GPU_LIMIT: usize = 192 * 1024 * 1024;

/// All page actors of a runtime share the same retention limits.
#[derive(Default)]
pub(crate) struct RenderMemoryBudget {
    cpu: AtomicUsize,
    gpu: AtomicUsize,
}
fn reserve_bytes(counter: &AtomicUsize, size: usize, limit: usize) -> bool {
    let mut used = counter.load(Ordering::Relaxed);
    while let Some(next) = used.checked_add(size).filter(|n| *n <= limit) {
        match counter.compare_exchange_weak(used, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(actual) => used = actual,
        }
    }
    false
}

impl RenderMemoryBudget {
    fn reserve(&self, size: usize) -> bool {
        reserve_bytes(&self.cpu, size, POOL_BYTES)
    }
    fn release(&self, size: usize) {
        self.cpu.fetch_sub(size, Ordering::Relaxed);
    }
    pub(crate) fn retained(&self) -> usize {
        self.cpu.load(Ordering::Relaxed)
    }
    pub(crate) fn gpu_bytes(&self) -> u64 {
        self.gpu.load(Ordering::Relaxed) as u64
    }
    /// Reserve worst case before GBM allocation, then return unused padding.
    pub(crate) fn gpu_pool(self: &Arc<Self>) -> Option<GpuReservation> {
        let bytes = GPU_LIMIT / 2;
        reserve_bytes(&self.gpu, bytes, GPU_LIMIT).then(|| GpuReservation {
            budget: self.clone(),
            bytes,
        })
    }
}
pub(crate) struct GpuReservation {
    budget: Arc<RenderMemoryBudget>,
    bytes: usize,
}
impl GpuReservation {
    pub(crate) fn shrink(&mut self, bytes: usize) {
        assert!(bytes <= self.bytes);
        self.budget
            .gpu
            .fetch_sub(self.bytes - bytes, Ordering::Relaxed);
        self.bytes = bytes;
    }
}
impl Drop for GpuReservation {
    fn drop(&mut self) {
        self.shrink(0);
    }
}

const FRAME_CAPACITY: usize = 2;
const FRAME_BYTES: usize = 32 * 1024 * 1024;
const POOL_BYTES: usize = FRAME_CAPACITY * FRAME_BYTES;

#[derive(Default)]
pub(crate) struct FramePool {
    pressure: AtomicBool,
    budget: Arc<RenderMemoryBudget>,
    frames: Mutex<VecDeque<Arc<PageFrame>>>,
    #[cfg(test)]
    reused: std::sync::atomic::AtomicUsize,
}

impl Drop for FramePool {
    fn drop(&mut self) {
        self.clear();
    }
}
impl FramePool {
    pub fn with_budget(budget: Arc<RenderMemoryBudget>) -> Self {
        Self {
            budget,
            pressure: AtomicBool::new(false),
            frames: Mutex::default(),
            #[cfg(test)]
            reused: AtomicUsize::new(0),
        }
    }
    pub(crate) fn under_pressure(&self) -> bool {
        self.pressure.load(Ordering::Acquire)
    }

    pub(crate) fn set_pressure(&self, pressure: bool) {
        self.pressure.store(pressure, Ordering::Release);
        if pressure {
            self.clear();
        }
    }
    /// Keep two recent frames, including allocations still used by the GUI.
    /// The byte bound counts capacity, not merely the visible pixel length.
    pub(crate) fn remember(&self, frame: Arc<PageFrame>) {
        let size = frame.rgba.capacity();
        if size == 0 || size > FRAME_BYTES {
            return;
        }
        let Ok(mut frames) = self.frames.lock() else {
            return;
        };
        if self.under_pressure() {
            return;
        }
        if frames.iter().any(|old| Arc::ptr_eq(old, &frame)) {
            return;
        }
        while frames.len() >= FRAME_CAPACITY || !self.budget.reserve(size) {
            let Some(removed) = frames.pop_front() else {
                return;
            };
            self.budget.release(removed.rgba.capacity());
        }
        frames.push_back(frame);
    }

    /// Return pixels only after all presentation owners released the frame.
    /// An insufficient allocation is left alone; growing it geometrically
    /// could exceed the byte budget. The caller allocates an exact-sized Vec.
    pub(crate) fn take(&self, byte_len: usize) -> Option<Vec<u8>> {
        if byte_len == 0 || byte_len > FRAME_BYTES {
            return None;
        }
        let frame = {
            let mut frames = self.frames.lock().ok()?;
            let index = frames.iter().position(|frame| {
                frame.rgba.capacity() >= byte_len && Arc::strong_count(frame) == 1
            })?;
            frames.remove(index)?
        };
        self.budget.release(frame.rgba.capacity());
        match Arc::try_unwrap(frame) {
            Ok(mut frame) => {
                frame.rgba.resize(byte_len, 0);
                #[cfg(test)]
                self.reused
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(frame.rgba)
            }
            Err(frame) => {
                // A Weak upgraded after the count check. Keep it immutable.
                self.remember(frame);
                None
            }
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut frames) = self.frames.lock() {
            self.budget
                .release(frames.iter().map(|frame| frame.rgba.capacity()).sum());
            frames.clear();
        }
    }

    /// Release only this cache's immutable reference before an exclusive
    /// delta reconstruction. GUI owners remain untouched.
    pub(crate) fn forget(&self, frame: &Arc<PageFrame>) {
        if let Ok(mut frames) = self.frames.lock() {
            if let Some(idx) = frames.iter().position(|old| Arc::ptr_eq(old, frame)) {
                frames.remove(idx);
                self.budget.release(frame.rgba.capacity());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn reused(&self) -> usize {
        self.reused.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(size: usize, revision: u64) -> Arc<PageFrame> {
        Arc::new(PageFrame {
            width: 1,
            height: size as u32 / 4,
            rgba: vec![7; size],
            revision,
            damage: None,
        })
    }

    #[test]
    fn pressure_drains_cache_and_prevents_immediate_refill() {
        let pool = FramePool::default();
        let displayed = frame(16, 1);
        pool.remember(displayed.clone());
        pool.set_pressure(true);
        assert_eq!(pool.budget.retained(), 0);
        pool.remember(frame(16, 2));
        assert!(pool.take(16).is_none());
        assert_eq!(displayed.rgba[0], 7);
        pool.set_pressure(false);
        pool.remember(frame(16, 3));
        assert!(pool.take(16).is_some());
    }

    #[test]
    fn gpu_generation_reservations_bound_all_tabs_and_rollback_on_failure() {
        let budget = Arc::new(RenderMemoryBudget::default());
        let mut a = budget.gpu_pool().unwrap();
        let b = budget.gpu_pool().unwrap();
        assert!(budget.gpu_pool().is_none());
        a.shrink(16);
        drop(b);
        assert_eq!(budget.gpu_bytes(), 16);
        assert!(budget.gpu_pool().is_some());
        drop(a);
        assert_eq!(budget.gpu_bytes(), 0);
    }

    #[test]
    fn shared_budget_releases_reservations_on_all_paths() {
        let budget = Arc::new(RenderMemoryBudget::default());
        let pool = FramePool::with_budget(budget.clone());
        assert!(budget.reserve(POOL_BYTES - 16));
        pool.remember(frame(16, 1));
        let other = FramePool::with_budget(budget.clone());
        other.remember(frame(16, 2));
        assert!(other.take(16).is_none());
        assert!(pool.take(16).is_some());
        let current = frame(16, 3);
        other.remember(current.clone());
        other.forget(&current);
        pool.remember(current);
        drop(pool);
        assert_eq!(budget.retained(), POOL_BYTES - 16);
    }

    #[test]
    fn presentation_owned_pixels_cannot_be_reused_or_modified() {
        let pool = FramePool::default();
        let displayed = frame(16, 1);
        let address = displayed.rgba.as_ptr();
        pool.remember(displayed.clone());
        assert!(pool.take(16).is_none());
        assert_eq!(displayed.rgba, [7; 16]);
        drop(displayed);
        let mut reused = pool.take(16).unwrap();
        assert_eq!(reused.as_ptr(), address);
        reused.fill(42);
        assert_eq!(pool.reused(), 1);
    }

    #[test]
    fn two_buffers_follow_gui_ownership_without_a_pixel_copy() {
        let pool = FramePool::default();
        let displayed = frame(16, 1);
        let captured = frame(16, 2);
        let old_address = displayed.rgba.as_ptr();
        pool.remember(displayed.clone());
        pool.remember(captured.clone());
        assert!(pool.take(16).is_none());
        drop(displayed);
        let reused = pool.take(16).unwrap();
        assert_eq!(reused.as_ptr(), old_address);
        assert_eq!(captured.rgba, [7; 16]);
    }

    #[test]
    fn resize_reuses_only_sufficient_capacity_and_initializes_growth() {
        let pool = FramePool::default();
        pool.remember(frame(16, 1));
        assert!(pool.take(32).is_none());
        let mut reused = pool.take(8).unwrap();
        reused.fill(42);
        pool.remember(Arc::new(PageFrame {
            width: 1,
            height: 2,
            rgba: reused,
            revision: 2,
            damage: None,
        }));
        let grown = pool.take(16).unwrap();
        assert_eq!(&grown[..8], &[42; 8]);
        assert_eq!(&grown[8..], &[0; 8]);
        assert!(pool.take(FRAME_BYTES + 1).is_none());
    }

    #[test]
    fn retention_is_bounded_and_hiding_releases_cached_owners() {
        let pool = FramePool::default();
        let displayed = frame(16, 1);
        pool.remember(displayed.clone());
        pool.remember(displayed.clone());
        assert_eq!(Arc::strong_count(&displayed), 2);
        for revision in 2..5 {
            pool.remember(frame(16, revision));
        }
        let retained = pool.frames.lock().unwrap();
        assert_eq!(retained.len(), FRAME_CAPACITY);
        assert!(
            retained
                .iter()
                .map(|frame| frame.rgba.capacity())
                .sum::<usize>()
                <= POOL_BYTES
        );
        drop(retained);
        pool.clear();
        assert!(pool.take(16).is_none());
        assert_eq!(Arc::strong_count(&displayed), 1);
    }
}
