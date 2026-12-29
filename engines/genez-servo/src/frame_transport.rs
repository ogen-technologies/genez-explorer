//! Exact, optional RGBA damage packets. The last acknowledged image stays
//! immutable while the stdout writer owns it; only exclusively owned buffers
//! return to the bounded native readback pool.
use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex, Weak};

use serde::Serialize;

use crate::protocol::MAX_RAW_FRAME_BYTES;

pub const MAX_FRAME_RECTS: usize = 16;
const BAND_HEIGHT: usize = 64;
const MAX_CACHED_BUFFERS: usize = 2;

/// Monotone pool requests need only one watermark, including rejected imports.
/// The owner handles one packet at a time, so an absent known pool can be
/// acknowledged only after its import attempt has returned and dropped every
/// partially imported surface. Live pools must still finish their own fences.
#[derive(Default)]
pub struct PoolEpochs {
    latest_seen: u64,
}
impl PoolEpochs {
    pub fn begin_import(
        &mut self,
        epoch: u64,
        has_current: bool,
        retired_count: usize,
    ) -> Result<(), String> {
        if epoch == 0 || epoch <= self.latest_seen {
            return Err("Stale GPU pool epoch".into());
        }
        // Retain the rejected epoch as well. No import exists if admission
        // fails, and the host must be able to retire its rejected allocation.
        self.latest_seen = epoch;
        if retired_count >= 2 || (has_current && retired_count >= 1) {
            return Err("At most two GPU pool generations may coexist".into());
        }
        Ok(())
    }

    pub fn known_absent(&self, epoch: u64) -> bool {
        epoch > 0 && epoch <= self.latest_seen
    }
}

/// GPU slot ownership is independent of any GL/FD implementation. A received
/// release is only a promise: a slot becomes reusable after its fence signals.
#[derive(Default)]
pub struct SurfaceSlots {
    frames: [Option<u64>; 3],
    releasing: [bool; 3],
    last_frame: u64,
    retiring: bool,
}
impl SurfaceSlots {
    pub fn available(&self) -> Option<usize> {
        if self.retiring {
            None
        } else {
            self.frames.iter().position(Option::is_none)
        }
    }
    pub fn submitted(&mut self, slot: usize, frame_id: u64) -> Result<(), String> {
        if slot >= 3 || self.retiring || self.frames[slot].is_some() || frame_id <= self.last_frame
        {
            return Err("GPU surface is unavailable or its frame stamp is stale".into());
        }
        self.frames[slot] = Some(frame_id);
        self.last_frame = frame_id;
        Ok(())
    }
    pub fn release(&mut self, slot: usize, frame_id: u64) -> Result<(), String> {
        if slot >= 3 || self.frames[slot] != Some(frame_id) || self.releasing[slot] {
            return Err("GPU release does not own this surface/frame".into());
        }
        self.releasing[slot] = true;
        Ok(())
    }
    pub fn signalled(&mut self, slot: usize) -> Result<(), String> {
        if slot >= 3 || !self.releasing[slot] || self.frames[slot].is_none() {
            return Err("GPU surface has no pending release fence".into());
        }
        self.frames[slot] = None;
        self.releasing[slot] = false;
        Ok(())
    }
    pub fn retire(&mut self) {
        self.retiring = true;
    }
    pub fn retiring(&self) -> bool {
        self.retiring
    }
    pub fn free(&self) -> bool {
        self.frames.iter().all(Option::is_none)
    }
}

#[cfg(test)]
mod surface_slot_tests {
    use super::{PoolEpochs, SurfaceSlots};

    #[test]
    fn a_displayed_retired_pool_does_not_block_replacement_of_an_unused_current_pool() {
        let mut epochs = PoolEpochs::default();
        epochs.begin_import(1, false, 0).unwrap();
        let mut a = SurfaceSlots::default();
        a.submitted(0, 1).unwrap();
        epochs.begin_import(2, true, 0).unwrap();
        a.retire();
        let mut b = SurfaceSlots::default();
        b.retire();
        assert!(b.free(), "B can retire before the displayed frame A");
        assert!(!a.free());

        // B's retirement removes the current pool, while A remains alive.
        epochs.begin_import(3, false, 1).unwrap();
        assert!(
            epochs.begin_import(4, true, 1).is_err(),
            "A and C already occupy the two-generation budget"
        );
    }

    #[test]
    fn a_failed_import_can_be_retired_without_acknowledging_an_unknown_future_pool() {
        let mut epochs = PoolEpochs::default();
        epochs.begin_import(10, false, 0).unwrap();
        // Importing the surfaces can fail after admission. Once the attempt
        // unwinds and no live pool owns 10, its host allocation can be retired.
        assert!(epochs.known_absent(10));
        assert!(!epochs.known_absent(11));
        assert!(!epochs.known_absent(0));
        assert!(epochs.begin_import(10, false, 0).is_err());
        assert!(epochs.begin_import(9, false, 0).is_err());

        // Admission failures also leave no imports but retain the watermark.
        assert!(epochs.begin_import(20, true, 1).is_err());
        assert!(epochs.known_absent(20));
        assert!(!epochs.known_absent(21));
        assert!(epochs.begin_import(19, false, 0).is_err());
        epochs.begin_import(21, false, 1).unwrap();
    }

    #[test]
    fn three_inflight_slots_need_their_exact_release_and_a_signalled_fence() {
        let mut slots = SurfaceSlots::default();
        for frame_id in 1..=3 {
            let slot = slots.available().unwrap();
            slots.submitted(slot, frame_id).unwrap();
        }
        assert!(slots.available().is_none());
        assert!(slots.release(0, 2).is_err());
        assert!(slots.release(3, 1).is_err());
        assert!(slots.signalled(0).is_err());
        slots.release(0, 1).unwrap();
        assert!(
            slots.available().is_none(),
            "Receiving a fence is not a GPU completion"
        );
        assert!(
            slots.release(0, 1).is_err(),
            "A duplicate release must not gain ownership"
        );
        slots.signalled(0).unwrap();
        assert_eq!(slots.available(), Some(0));
        slots.submitted(0, 4).unwrap();
        assert!(
            slots.release(0, 1).is_err(),
            "An old front frame cannot release its replacement"
        );
        assert!(slots.available().is_none());
    }
    #[test]
    fn retiring_a_pool_disables_new_frames_and_waits_for_every_slot() {
        let mut slots = SurfaceSlots::default();
        for frame_id in 1..=3 {
            slots.submitted((frame_id - 1) as usize, frame_id).unwrap();
        }
        slots.retire();
        assert!(slots.retiring());
        assert!(slots.available().is_none());
        assert!(!slots.free());
        for slot in [2, 0, 1] {
            slots.release(slot, slot as u64 + 1).unwrap();
            assert!(!slots.free());
            slots.signalled(slot).unwrap();
        }
        assert!(slots.free());
        assert!(
            slots.available().is_none(),
            "A retired allocation is never revived"
        );
        assert!(slots.submitted(0, 4).is_err());
    }
    #[test]
    fn occupied_slots_and_old_frame_stamps_cannot_be_overwritten() {
        let mut slots = SurfaceSlots::default();
        assert!(slots.submitted(0, 0).is_err());
        slots.submitted(0, 20).unwrap();
        assert!(slots.submitted(0, 21).is_err());
        assert!(slots.submitted(1, 19).is_err());
        assert!(slots.submitted(3, 21).is_err());
        assert_eq!(slots.available(), Some(1));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FrameRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

pub const MAX_SLOT_REGIONS: usize = 4;

#[derive(Clone, Copy)]
struct SlotRegions {
    rects: [FrameRect; MAX_SLOT_REGIONS],
    len: usize,
}

impl SlotRegions {
    fn add(&mut self, mut change: FrameRect) {
        // Keep distant updates separate. Coalesce nearby rectangles when
        // the additional blit would save at most one 32-by-32 tile.
        let mut i = 0;
        while i < self.len {
            let old = self.rects[i];
            let joined = old.union(change);
            if joined.area() <= old.area() + change.area() + 1024 {
                change = joined;
                self.len -= 1;
                self.rects[i] = self.rects[self.len];
                i = 0;
            } else {
                i += 1;
            }
        }
        if self.len == MAX_SLOT_REGIONS {
            // A long wait for a release fence must not grow the work queue.
            change = self.rects.iter().copied().fold(change, FrameRect::union);
            self.len = 0;
        }
        self.rects[self.len] = change;
        self.len += 1;
    }
}

/// Damage is relative to each physical slot, not the most recent submission.
/// A newly allocated slot always receives a complete first copy.
pub struct SlotDamage {
    full: FrameRect,
    pending: [SlotRegions; 3],
}

impl SlotDamage {
    pub fn new(width: u32, height: u32) -> Self {
        let full = FrameRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        Self {
            full,
            pending: [SlotRegions {
                rects: [full; MAX_SLOT_REGIONS],
                len: 1,
            }; 3],
        }
    }

    pub fn next(&mut self, slot: usize, damage: Option<FrameRect>) -> &[FrameRect] {
        let full = self.full;
        let change = damage
            .filter(|r| {
                r.x.checked_add(r.width).is_some_and(|x| x <= full.width)
                    && r.y.checked_add(r.height).is_some_and(|y| y <= full.height)
                    && (r.width == 0) == (r.height == 0)
            })
            .unwrap_or(full);
        if change.width != 0 {
            for pending in &mut self.pending {
                pending.add(change);
            }
        }
        let pending = &mut self.pending[slot];
        let count = std::mem::take(&mut pending.len);
        &pending.rects[..count]
    }
}

impl FrameRect {
    fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    pub fn byte_len(self) -> Option<usize> {
        (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(4)
    }
}

#[derive(Default)]
pub struct ReadbackPool {
    state: Mutex<PoolState>,
}

#[derive(Default)]
struct PoolState {
    generation: u64,
    cached: Vec<Vec<u8>>,
}

impl ReadbackPool {
    pub fn take(&self, byte_len: usize) -> Vec<u8> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        let cached = &mut state.cached;
        let candidate = cached
            .iter()
            .enumerate()
            .filter(|(_, bytes)| bytes.capacity() >= byte_len)
            .min_by_key(|(_, bytes)| bytes.capacity())
            .map(|(index, _)| index)
            .or_else(|| (!cached.is_empty()).then_some(cached.len().saturating_sub(1)));
        candidate.map_or_else(Vec::new, |index| cached.swap_remove(index))
    }

    pub fn share(self: &Arc<Self>, bytes: Vec<u8>) -> Arc<FramePixels> {
        Arc::new(FramePixels {
            bytes,
            pool: Arc::downgrade(self),
            generation: self.state.lock().map_or(u64::MAX, |state| state.generation),
        })
    }

    pub fn clear(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.cached.clear();
            state.generation = state.generation.wrapping_add(1);
        }
    }

    fn recycle(&self, bytes: Vec<u8>, generation: u64) {
        let capacity = bytes.capacity();
        if capacity == 0 || capacity > MAX_RAW_FRAME_BYTES {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.generation != generation {
            return;
        }
        let cached = &mut state.cached;
        let held: usize = cached.iter().map(Vec::capacity).sum();
        if cached.len() < MAX_CACHED_BUFFERS && held.saturating_add(capacity) <= MAX_RAW_FRAME_BYTES
        {
            cached.push(bytes);
        }
    }
}

pub struct FramePixels {
    bytes: Vec<u8>,
    pool: Weak<ReadbackPool>,
    generation: u64,
}

impl FramePixels {
    pub fn owned(bytes: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            bytes,
            pool: Weak::new(),
            generation: 0,
        })
    }
}

impl Deref for FramePixels {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for FramePixels {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("FramePixels")
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl Drop for FramePixels {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade() {
            pool.recycle(std::mem::take(&mut self.bytes), self.generation);
        }
    }
}

struct BaseFrame {
    id: u64,
    width: u32,
    height: u32,
    pixels: Arc<FramePixels>,
}

#[derive(Default)]
pub struct FrameHistory {
    latest: Option<BaseFrame>,
    scroll_offset: Option<f32>,
}

pub struct DeltaPacket {
    pub base_id: Option<u64>,
    pub rects: Vec<FrameRect>,
    pub pixels: Arc<FramePixels>,
}

fn scroll_band(width: u32, height: u32, dy: i32) -> Option<FrameRect> {
    let rows = dy.unsigned_abs();
    if rows == 0 || rows > height / 2 {
        return None;
    }
    Some(FrameRect {
        x: 0,
        y: if dy > 0 { height - rows } else { 0 },
        width,
        height: rows,
    })
}
pub fn valid_scroll(width: u32, height: u32, dy: i32, rects: &[FrameRect]) -> bool {
    scroll_band(width, height, dy).is_some_and(|r| rects.first() == Some(&r))
}

impl FrameHistory {
    /// The input hint permits scroll bands, but a frame can consume several
    /// touchpad deltas or just part of a notch. Predict from the two painted
    /// root offsets, rounded separately to match pixel snapping. Keep the
    /// input hint when the root didn't move (e.g. a full-window subscroller).
    /// try_scroll still verifies the complete retained area byte for byte.
    pub fn predict_scroll(&mut self, offset: Option<f32>, hint: Option<i32>) -> Option<i32> {
        let previous = std::mem::replace(&mut self.scroll_offset, offset);
        let hint = hint?;
        let moved = previous
            .zip(offset)
            .map(|(before, after)| (after.round() - before.round()) as i32);
        Some(moved.filter(|dy| *dy != 0).unwrap_or(hint))
    }

    /// The offset only predicts the retained image. Compare every retained
    /// row and send the exposed band first, then any exact corrections.
    /// Older hosts accept a band only if there are no corrections.
    pub fn try_scroll(
        &mut self,
        frame_id: u64,
        (width, height): (u32, u32),
        pixels: &Arc<FramePixels>,
        stamp: Option<u64>,
        dy: i32,
        allow_patches: bool,
    ) -> Option<DeltaPacket> {
        let rect = scroll_band(width, height, dy)?;
        let base = self.latest.as_ref()?;
        if stamp != Some(base.id)
            || frame_id <= base.id
            || (width, height) != (base.width, base.height)
            || checked_frame_len(width, height)? != pixels.len()
        {
            return None;
        }
        let shift = rect.byte_len()?;
        let kept = pixels.len() - shift;
        let (old, new) = if dy > 0 {
            (&base.pixels[shift..], &pixels[..kept])
        } else {
            (&base.pixels[..kept], &pixels[shift..])
        };
        if base.pixels[..] == pixels[..] {
            return None;
        }
        let rects = if old == new {
            vec![rect]
        } else {
            // Cap speculative work on busy pages. A scroll hint can also
            // arrive at a boundary while only a cursor or widget updates.
            let budget = pixels.len() / 2;
            if !allow_patches || shift >= budget {
                return None;
            }
            let stride = width as usize * 4;
            let Plan::Rects(mut patches) = damage_strided(
                old,
                stride,
                new,
                width,
                height - rect.height,
                false,
                budget - shift,
            ) else {
                return None;
            };
            if patches.len() >= MAX_FRAME_RECTS {
                return None;
            }
            let cost = shift + payload_size(&patches);
            // Stop the unshifted comparison as soon as the band wins.
            if let Plan::Rects(_) =
                damage_strided(&base.pixels, stride, pixels, width, height, false, cost)
            {
                return None;
            }
            if dy < 0 {
                for patch in &mut patches {
                    patch.y += rect.height;
                }
            }
            patches.insert(0, rect);
            patches
        };
        let payload = pack_rects(&rects, pixels, width, height, false);
        self.latest = Some(BaseFrame {
            id: frame_id,
            width,
            height,
            pixels: pixels.clone(),
        });
        Some(DeltaPacket {
            base_id: stamp,
            rects,
            pixels: payload,
        })
    }
    pub fn clear(&mut self) {
        self.latest = None;
        self.scroll_offset = None;
    }

    pub fn can_patch(&self, stamp: Option<u64>, width: u32, height: u32) -> bool {
        self.latest.as_ref().is_some_and(|base| {
            stamp == Some(base.id)
                && base.width == width
                && base.height == height
                && Arc::strong_count(&base.pixels) == 1
        })
    }

    /// The compositor bounds the read, the exact row comparison bounds IPC.
    /// No history is changed until all bounds and exclusive ownership are checked.
    pub fn patch(
        &mut self,
        frame_id: u64,
        stamp: u64,
        region: FrameRect,
        mut pixels: Arc<FramePixels>,
        bottom_up: bool,
    ) -> Result<DeltaPacket, String> {
        let base = self
            .latest
            .as_mut()
            .filter(|base| base.id == stamp && frame_id > stamp)
            .ok_or("Stale regional base")?;
        if (bottom_up && (region.width, region.height) != (base.width, base.height))
            || region.byte_len() != Some(pixels.len())
            || region
                .x
                .checked_add(region.width)
                .is_none_or(|x| x > base.width)
            || region
                .y
                .checked_add(region.height)
                .is_none_or(|y| y > base.height)
            || (region.width == 0) != (region.height == 0)
        {
            return Err("Invalid readback bounds".into());
        }
        let stride = base.width as usize * 4;
        let old = Arc::get_mut(&mut base.pixels).ok_or("Readback base in use")?;
        if pixels.is_empty() {
            base.id = frame_id;
            return Ok(DeltaPacket {
                base_id: Some(stamp),
                rects: vec![],
                pixels,
            });
        }
        let offset = region.y as usize * stride + region.x as usize * 4;
        let previous = &mut old.bytes[offset..];
        let (mut rects, payload) = match damage_strided(
            previous,
            stride,
            &pixels,
            region.width,
            region.height,
            bottom_up,
            dense_limit(pixels.len()),
        ) {
            Plan::Full if bottom_up => {
                // Only a dense frame needs a complete inversion. No second
                // viewport allocation is needed to publish or retain it.
                let bytes = &mut Arc::get_mut(&mut pixels).ok_or("Shared GL readback")?.bytes;
                for y in 0..region.height as usize / 2 {
                    let (top, bottom) =
                        bytes.split_at_mut((region.height as usize - 1 - y) * stride);
                    top[y * stride..(y + 1) * stride].swap_with_slice(&mut bottom[..stride]);
                }
                base.id = frame_id;
                base.pixels = pixels.clone();
                return Ok(DeltaPacket {
                    base_id: None,
                    rects: vec![region],
                    pixels,
                });
            }
            Plan::Full => (
                vec![FrameRect {
                    x: 0,
                    y: 0,
                    ..region
                }],
                pixels.clone(),
            ),
            Plan::Rects(rects) => {
                let bytes = pack_rects(&rects, &pixels, region.width, region.height, bottom_up);
                (rects, bytes)
            }
        };
        let mut src = 0;
        for rect in &mut rects {
            let bytes = rect.width as usize * 4;
            for y in rect.y..rect.y + rect.height {
                let dst = y as usize * stride + rect.x as usize * 4;
                previous[dst..dst + bytes].copy_from_slice(&payload[src..src + bytes]);
                src += bytes;
            }
            rect.x += region.x;
            rect.y += region.y;
        }
        base.id = frame_id;
        Ok(DeltaPacket {
            base_id: Some(stamp),
            rects,
            pixels: payload,
        })
    }

    pub fn encode(
        &mut self,
        frame_id: u64,
        width: u32,
        height: u32,
        pixels: Arc<FramePixels>,
        requested_base: Option<u64>,
    ) -> Result<DeltaPacket, String> {
        checked_frame_len(width, height)
            .filter(|byte_len| *byte_len == pixels.len())
            .ok_or("Invalid native delta image dimensions")?;
        if frame_id == 0 || self.latest.as_ref().is_some_and(|base| base.id >= frame_id) {
            return Err("Native frame ids must increase".into());
        }
        let base = self.latest.as_ref().filter(|base| {
            requested_base == Some(base.id) && base.width == width && base.height == height
        });
        let plan = base.map_or(Plan::Full, |base| {
            damage(&base.pixels, &pixels, width, height)
        });
        let packet = match plan {
            Plan::Full => DeltaPacket {
                base_id: None,
                rects: vec![FrameRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }],
                pixels: pixels.clone(),
            },
            Plan::Rects(rects) => DeltaPacket {
                base_id: requested_base,
                pixels: pack_rects(&rects, &pixels, width, height, false),
                rects,
            },
        };
        self.latest = Some(BaseFrame {
            id: frame_id,
            width,
            height,
            pixels,
        });
        Ok(packet)
    }
}

pub fn checked_frame_len(width: u32, height: u32) -> Option<usize> {
    let bytes = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    (width > 0 && height > 0 && width <= 4096 && height <= 4096 && bytes <= MAX_RAW_FRAME_BYTES)
        .then_some(bytes)
}

enum Plan {
    Full,
    Rects(Vec<FrameRect>),
}

fn payload_size(rects: &[FrameRect]) -> usize {
    rects.iter().map(|rect| rect.byte_len().unwrap()).sum()
}

fn pack_rects(
    rects: &[FrameRect],
    pixels: &[u8],
    width: u32,
    height: u32,
    bottom_up: bool,
) -> Arc<FramePixels> {
    let mut bytes = Vec::with_capacity(payload_size(rects));
    for rect in rects {
        if !bottom_up && rect.width == width {
            let at = rect.y as usize * width as usize * 4;
            bytes.extend_from_slice(&pixels[at..at + rect.byte_len().unwrap()]);
        } else {
            for y in rect.y..rect.y + rect.height {
                let row = if bottom_up { height - 1 - y } else { y };
                let at = (row as usize * width as usize + rect.x as usize) * 4;
                bytes.extend_from_slice(&pixels[at..at + rect.width as usize * 4]);
            }
        }
    }
    FramePixels::owned(bytes)
}

fn dense_limit(bytes: usize) -> usize {
    bytes - bytes / 4
}

/// One exact bounding rectangle per 64-row band, merged when adjacent bands
/// have identical horizontal bounds. Sparse pixels remain exact RGBA; copying
/// unchanged pixels inside a rectangle never changes their value. Dense or
/// highly fragmented scenes stop scanning early and send the shared full image.
fn damage(previous: &[u8], current: &[u8], width: u32, height: u32) -> Plan {
    damage_strided(
        previous,
        width as usize * 4,
        current,
        width,
        height,
        false,
        dense_limit(current.len()),
    )
}

fn damage_strided(
    previous: &[u8],
    old_stride: usize,
    current: &[u8],
    width: u32,
    height: u32,
    bottom_up: bool,
    byte_limit: usize,
) -> Plan {
    let view = DamageView {
        previous,
        current,
        old_stride,
        width: width as usize,
        height: height as usize,
        bottom_up,
    };
    let mut rects = Vec::new();
    if view.separate_sides() {
        let middle = view.width / 2;
        let split = view
            .scan(0..middle, byte_limit, &mut rects)
            .and_then(|remaining| view.scan(middle..view.width, remaining, &mut rects));
        if split.is_some() && rects.len() < MAX_FRAME_RECTS {
            return Plan::Rects(rects);
        }
        // A bad guess must not turn a representable image into a keyframe.
        rects.clear();
    }
    if view.scan(0..view.width, byte_limit, &mut rects).is_some() {
        Plan::Rects(rects)
    } else {
        Plan::Full
    }
}

struct DamageView<'a> {
    previous: &'a [u8],
    current: &'a [u8],
    old_stride: usize,
    width: usize,
    height: usize,
    bottom_up: bool,
}

impl DamageView<'_> {
    fn row(&self, y: usize) -> (&[u8], &[u8]) {
        let stride = self.width * 4;
        let source = if self.bottom_up {
            self.height - 1 - y
        } else {
            y
        };
        let old = y * self.old_stride;
        let new = source * stride;
        (
            &self.previous[old..old + stride],
            &self.current[new..new + stride],
        )
    }

    /// The probes choose a partition only. Every pixel is still covered by
    /// the exact comparison or by an explicit upload in either partition.
    fn separate_sides(&self) -> bool {
        if self.width < 256 || self.height < BAND_HEIGHT {
            return false;
        }
        let edge = (self.width / 4) * 4;
        let right = self.width * 4 - edge;
        [self.height / 2, self.height / 4, self.height * 3 / 4]
            .into_iter()
            .any(|y| {
                let (old, new) = self.row(y);
                old[..edge] != new[..edge]
                    && old[right..] != new[right..]
                    && old[edge..right] == new[edge..right]
            })
    }

    fn scan(
        &self,
        columns: std::ops::Range<usize>,
        mut remaining: usize,
        rects: &mut Vec<FrameRect>,
    ) -> Option<usize> {
        let bytes = (columns.start * 4)..(columns.end * 4);
        for first_row in (0..self.height).step_by(BAND_HEIGHT) {
            let last_row = (first_row + BAND_HEIGHT).min(self.height);
            let mut left = columns.len();
            let mut right = 0;
            let mut top = last_row;
            let mut bottom = first_row;
            for y in first_row..last_row {
                let (old, new) = self.row(y);
                let old = &old[bytes.clone()];
                let new = &new[bytes.clone()];
                if old == new {
                    continue;
                }
                // Pixels inside this band's existing horizontal span already
                // travel with it. Expand only a differing prefix or suffix.
                let (old, _) = old.as_chunks::<4>();
                let (new, _) = new.as_chunks::<4>();
                if left > 0 && old[..left] != new[..left] {
                    left = old[..left]
                        .iter()
                        .zip(&new[..left])
                        .position(|(a, b)| a != b)
                        .unwrap();
                }
                if right < old.len() && old[right..] != new[right..] {
                    right += old[right..]
                        .iter()
                        .zip(&new[right..])
                        .rposition(|(a, b)| a != b)
                        .unwrap()
                        + 1;
                }
                top = top.min(y);
                bottom = y + 1;
            }
            if right <= left {
                continue;
            }
            let rect = FrameRect {
                x: (columns.start + left) as u32,
                y: top as u32,
                width: (right - left) as u32,
                height: (bottom - top) as u32,
            };
            remaining = remaining.checked_sub(rect.byte_len()?)?;
            if remaining == 0 {
                return None;
            }
            if let Some(previous) = rects.last_mut()
                && previous.x == rect.x
                && previous.width == rect.width
                && previous.y + previous.height == rect.y
            {
                previous.height += rect.height;
            } else {
                if rects.len() == MAX_FRAME_RECTS {
                    return None;
                }
                rects.push(rect);
            }
        }
        Some(remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(mut image: Vec<u8>, packet: &DeltaPacket, width: u32) -> Vec<u8> {
        let mut offset = 0;
        for rect in &packet.rects {
            for y in rect.y..rect.y + rect.height {
                let start = (y as usize * width as usize + rect.x as usize) * 4;
                let count = rect.width as usize * 4;
                image[start..start + count].copy_from_slice(&packet.pixels[offset..offset + count]);
                offset += count;
            }
        }
        assert_eq!(offset, packet.pixels.len());
        image
    }

    #[test]
    fn regional_patch_requires_exclusive_matching_pixels_and_advances_empty_stamp() {
        let mut history = FrameHistory::default();
        let base = FramePixels::owned(vec![0; 7 * 5 * 4]);
        let packet = history.encode(11, 7, 5, base, None).unwrap();
        assert!(!history.can_patch(Some(11), 7, 5));
        drop(packet);
        assert!(history.can_patch(Some(11), 7, 5));
        let region = FrameRect {
            x: 2,
            y: 1,
            width: 3,
            height: 3,
        };
        let pixels = FramePixels::owned(vec![7; 36]);
        assert!(
            history
                .patch(12, 10, region, pixels.clone(), false)
                .is_err()
        );
        assert!(
            history
                .patch(
                    12,
                    11,
                    FrameRect {
                        x: u32::MAX,
                        ..region
                    },
                    pixels.clone(),
                    false
                )
                .is_err()
        );
        let delta = history.patch(12, 11, region, pixels, false).unwrap();
        assert_eq!(delta.rects, [region]);
        let image = apply(vec![0; 7 * 5 * 4], &delta, 7);
        let empty = FrameRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        history
            .patch(13, 12, empty, FramePixels::owned(vec![]), false)
            .unwrap();
        let recovered = history
            .encode(14, 7, 5, FramePixels::owned(image), Some(13))
            .unwrap();
        assert!(recovered.rects.is_empty());
    }

    #[test]
    fn bottom_up_readback_inverts_only_the_published_damage_and_preserves_odd_rows() {
        let mut history = FrameHistory::default();
        let full = FrameRect {
            x: 0,
            y: 0,
            width: 11,
            height: 129,
        };
        let mut previous = vec![0; 11 * 129 * 4];
        history
            .encode(1, 11, 129, FramePixels::owned(previous.clone()), None)
            .unwrap();
        for revision in 2u64..=5 {
            let mut next = previous.clone();
            match revision {
                2 => {
                    next[3] = 42;
                    next[64 * 44 + 9] = 130;
                    next[128 * 44 + 8] = 200;
                }
                3 => {
                    for (i, v) in next.iter_mut().enumerate() {
                        *v = (i % 251) as u8;
                    }
                }
                4 => {}
                _ => next[127 * 44] = 244,
            }
            let gl = next
                .as_chunks::<44>()
                .0
                .iter()
                .rev()
                .flatten()
                .copied()
                .collect();
            let packet = history
                .patch(revision, revision - 1, full, FramePixels::owned(gl), true)
                .unwrap();
            assert_eq!(apply(previous, &packet, 11), next);
            if revision == 2 {
                assert_eq!(packet.pixels.len(), 12);
            }
            if revision == 3 {
                assert!(packet.base_id.is_none());
            }
            if revision == 4 {
                assert!(packet.pixels.is_empty());
            }
            previous = next;
        }
    }

    #[test]
    fn scroll_hint_tracks_coalesced_and_fractional_deltas_only_when_requested() {
        let mut history = FrameHistory::default();
        assert_eq!(history.predict_scroll(Some(0.75), None), None);
        assert_eq!(history.predict_scroll(Some(8.25), Some(4)), Some(7));
        assert_eq!(history.predict_scroll(Some(8.75), Some(4)), Some(1));
        assert_eq!(history.predict_scroll(Some(3.75), Some(-96)), Some(-5));
        assert_eq!(history.predict_scroll(Some(3.75), Some(-3)), Some(-3));
        assert_eq!(history.predict_scroll(Some(12.0), None), None);
        history.clear();
        assert_eq!(history.predict_scroll(Some(1.0), Some(2)), Some(2));
    }

    #[test]
    fn vertical_translation_is_a_lossless_proof_not_a_wheel_prediction() {
        let mut history = FrameHistory::default();
        let bytes: Vec<u8> = (0..4 * 8 * 4).collect();
        history
            .encode(1, 4, 8, FramePixels::owned(bytes.clone()), None)
            .unwrap();
        let mut next = bytes.clone();
        next.rotate_left(32);
        next[96..].fill(42);
        let mut sticky = next.clone();
        sticky[8] = 0;
        assert!(
            history
                .try_scroll(2, (4, 8), &FramePixels::owned(sticky), Some(1), 2, false)
                .is_none()
        );
        let image = FramePixels::owned(next);
        assert!(
            history
                .try_scroll(2, (4, 8), &image, Some(1), i32::MIN, true)
                .is_none()
        );
        let packet = history
            .try_scroll(2, (4, 8), &image, Some(1), 2, true)
            .unwrap();
        assert_eq!(packet.pixels.len(), 32);
        assert!(valid_scroll(4, 8, 2, &packet.rects));
        let reverse = history
            .try_scroll(3, (4, 8), &FramePixels::owned(bytes), Some(2), -2, true)
            .unwrap();
        assert!(valid_scroll(4, 8, -2, &reverse.rects));
    }

    #[test]
    fn mixed_scroll_corrects_odd_rows_and_alpha_in_both_directions() {
        let (w, h) = (129u32, 263u32);
        let mut history = FrameHistory::default();
        let mut pixels: Vec<_> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        history
            .encode(1, w, h, FramePixels::owned(pixels.clone()), None)
            .unwrap();
        for (i, dy) in [17i32, -3, 31, -48].into_iter().enumerate() {
            let id = i as u64 + 2;
            let rows = dy.unsigned_abs() as usize;
            let bytes = rows * w as usize * 4;
            if dy > 0 {
                pixels.rotate_left(bytes);
            } else {
                pixels.rotate_right(bytes);
            }
            let rotated = pixels.clone();
            let start = if dy > 0 { pixels.len() - bytes } else { 0 };
            pixels[start..start + bytes].fill(42);
            for (x, y) in [(0, 50), (128, 140), (7, 210)] {
                pixels[(y * w as usize + x) * 4 + 3] ^= 0x7f;
            }
            let image = FramePixels::owned(pixels.clone());
            assert!(
                history
                    .try_scroll(id, (w, h), &image, Some(id - 2), dy, true)
                    .is_none()
            );
            assert!(
                history
                    .try_scroll(id, (w, h), &image, Some(id - 1), dy, false)
                    .is_none()
            );
            let packet = history
                .try_scroll(id, (w, h), &image, Some(id - 1), dy, true)
                .unwrap();
            assert!(valid_scroll(w, h, dy, &packet.rects));
            assert_eq!(packet.pixels.len(), bytes + 12);
            assert_eq!(apply(rotated, &packet, w), pixels);
        }
    }

    #[test]
    fn scrolling_between_fixed_sides_keeps_unsampled_changes_in_both_directions() {
        let (w, h) = (513u32, 391u32);
        let stride = w as usize * 4;
        let mut pixels: Vec<_> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        let paint_sides = |buf: &mut [u8]| {
            for (y, row) in buf.chunks_exact_mut(stride).enumerate() {
                row[..17 * 4].fill(y as u8);
                row[stride - 21 * 4..].fill((y % 251) as u8);
            }
        };
        paint_sides(&mut pixels);
        let mut history = FrameHistory::default();
        history
            .encode(1, w, h, FramePixels::owned(pixels.clone()), None)
            .unwrap();
        for (frame, dy) in [(2, 17i32), (3, -17)] {
            let bytes = dy.unsigned_abs() as usize * stride;
            if dy > 0 {
                pixels.rotate_left(bytes);
            } else {
                pixels.rotate_right(bytes);
            }
            let rotated = pixels.clone();
            paint_sides(&mut pixels);
            pixels[123 * stride + 256 * 4 + 3] ^= 0x7f;
            let image = FramePixels::owned(pixels.clone());
            let packet = history
                .try_scroll(frame, (w, h), &image, Some(frame - 1), dy, true)
                .unwrap();
            assert!(valid_scroll(w, h, dy, &packet.rects));
            assert!(packet.rects.len() <= MAX_FRAME_RECTS);
            assert!(packet.pixels.len() < pixels.len() / 4);
            assert_eq!(apply(rotated, &packet, w), pixels);
        }
    }

    #[test]
    fn split_damage_handles_bottom_up_subimages_and_limits() {
        let width = 513;
        let height = 9 * BAND_HEIGHT;
        let stride = width * 4;
        let old_stride = stride + 28;
        let old = vec![0; old_stride * height];
        let mut new = vec![0; stride * height];
        let plan = |image: &[u8], limit| {
            damage_strided(
                &old,
                old_stride,
                image,
                width as u32,
                height as u32,
                true,
                limit,
            )
        };
        let mark = |image: &mut [u8], y: usize| {
            let offset = (height - 1 - y) * stride;
            image[offset + 3] = 1;
            image[offset + stride - 1] = 2;
        };
        mark(&mut new, height / 2);
        mark(&mut new, 7);
        let Plan::Rects(rects) = plan(&new, 17) else {
            panic!("four pixels fit")
        };
        assert_eq!(rects.len(), 4);
        assert_eq!(payload_size(&rects), 16);
        assert_eq!(rects[0].y, 7);
        assert_eq!(rects[3].x, width as u32 - 1);
        assert!(matches!(plan(&new, 16), Plan::Full));

        // Eighteen individual marks exceed the limit. Nine single-band
        // rectangles still fit, so keep the unsplit correction.
        new.fill(0);
        for y in (BAND_HEIGHT / 2..height).step_by(BAND_HEIGHT) {
            mark(&mut new, y);
        }
        let Plan::Rects(rects) = plan(&new, new.len() / 2) else {
            panic!("nine bands fit")
        };
        assert_eq!(rects.len(), 9);
        assert_eq!(payload_size(&rects), 9 * stride);
        new.fill(77);
        assert!(matches!(plan(&new, new.len() / 2), Plan::Full));
    }

    #[test]
    fn mixed_scroll_rejects_dense_stationary_and_fragmented_images_without_advancing() {
        let (w, h) = (19u32, 1152u32);
        let base: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        let mut fragmented = base.clone();
        fragmented.rotate_left(w as usize * 4);
        for y in (0..h - 1).step_by(64) {
            fragmented[(y * w * 4) as usize] ^= 1;
        }
        let mut history = FrameHistory::default();
        history
            .encode(1, w, h, FramePixels::owned(base.clone()), None)
            .unwrap();
        for rejected in [vec![0; base.len()], base, fragmented] {
            let image = FramePixels::owned(rejected);
            assert!(
                history
                    .try_scroll(2, (w, h), &image, Some(1), 1, true)
                    .is_none()
            );
            assert!(history.can_patch(Some(1), w, h));
        }
        let mut static_page = vec![0; (w * h * 4) as usize];
        static_page[42] = 77;
        history
            .encode(2, w, h, FramePixels::owned(static_page.clone()), None)
            .unwrap();
        static_page[42] = 90;
        let image = FramePixels::owned(static_page);
        assert!(
            history
                .try_scroll(3, (w, h), &image, Some(2), 1, true)
                .is_none()
        );
    }

    #[test]
    fn distant_gpu_updates_stay_sparse_and_never_lose_pending_damage() {
        let mut slots = SlotDamage::new(1920, 1080);
        let empty = FrameRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let a = FrameRect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        let b = FrameRect {
            x: 1912,
            y: 1072,
            ..a
        };
        for id in 0..3 {
            assert_eq!(slots.next(id, Some(empty))[0].area(), 1920 * 1080);
        }
        assert!(slots.next(0, Some(empty)).is_empty());
        slots.next(1, Some(a));
        slots.next(2, Some(b));
        let updates = slots.next(0, Some(empty));
        assert_eq!(updates, &[a, b]);
        assert_eq!(payload_size(updates), 512);
        let mut points = Vec::new();
        for i in 0..19 {
            let rect = FrameRect {
                x: i * 91,
                y: (i * 177) % 1000,
                ..a
            };
            points.push(rect);
            slots.next(1, Some(rect));
        }
        let updates = slots.next(0, Some(empty));
        assert!(updates.len() <= MAX_SLOT_REGIONS);
        for point in points {
            assert!(updates.iter().any(|r| r.union(point) == *r));
        }
    }

    #[test]
    fn each_rotating_target_accumulates_damage_until_its_own_blit() {
        let mut slots = SlotDamage::new(200, 100);
        let full = FrameRect {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        };
        let a = FrameRect {
            x: 30,
            y: 2,
            width: 2,
            height: 10,
        };
        let b = FrameRect {
            x: 0,
            y: 10,
            width: 20,
            height: 30,
        };
        assert_eq!(slots.next(0, Some(a)), &[full]);
        assert_eq!(slots.next(1, Some(b)), &[full]);
        assert_eq!(slots.next(2, Some(a)), &[full]);
        assert_eq!(
            slots.next(0, Some(b)),
            &[FrameRect {
                x: 0,
                y: 2,
                width: 32,
                height: 38
            }]
        );
        assert_eq!(slots.next(2, None), &[full]);
        assert_eq!(slots.next(0, Some(a)), &[full]);
        assert_eq!(slots.next(1, Some(FrameRect { x: 201, ..a })), &[full]);
    }

    #[test]
    fn exact_sparse_alpha_damage_reconstructs_and_unchanged_packets_advance_the_base() {
        let mut history = FrameHistory::default();
        let mut image: Vec<u8> = (0..128 * 140 * 4).map(|n| (n % 251) as u8).collect();
        let full = history
            .encode(1, 128, 140, FramePixels::owned(image.clone()), None)
            .unwrap();
        assert_eq!(full.base_id, None);
        assert_eq!(apply(vec![0; image.len()], &full, 128), image);
        let previous = image.clone();
        for (x, y) in [(2, 4), (120, 135)] {
            image[(y * 128 + x) * 4 + 3] ^= 0xff;
        }
        let delta = history
            .encode(2, 128, 140, FramePixels::owned(image.clone()), Some(1))
            .unwrap();
        assert_eq!(delta.base_id, Some(1));
        assert_eq!(delta.rects.len(), 2);
        assert_eq!(delta.pixels.len(), 8);
        assert_eq!(apply(previous, &delta, 128), image);
        let unchanged = history
            .encode(3, 128, 140, FramePixels::owned(image.clone()), Some(2))
            .unwrap();
        assert!(unchanged.rects.is_empty() && unchanged.pixels.is_empty());
        let stale = history
            .encode(4, 128, 140, FramePixels::owned(image), Some(2))
            .unwrap();
        assert_eq!(stale.base_id, None);
    }

    #[test]
    fn dense_resize_navigation_and_fragmentation_fall_back_without_cloning_the_pixels() {
        let mut history = FrameHistory::default();
        let pixels = FramePixels::owned(vec![0; 128 * 140 * 4]);
        let full = history.encode(1, 128, 140, pixels.clone(), None).unwrap();
        assert!(Arc::ptr_eq(&pixels, &full.pixels));
        let changed = FramePixels::owned(vec![255; 128 * 140 * 4]);
        let full = history
            .encode(2, 128, 140, changed.clone(), Some(1))
            .unwrap();
        assert!(full.base_id.is_none() && Arc::ptr_eq(&changed, &full.pixels));
        history.clear();
        assert!(
            history
                .encode(3, 128, 140, changed, Some(2))
                .unwrap()
                .base_id
                .is_none()
        );
        assert!(
            history
                .encode(4, 140, 128, pixels, Some(3))
                .unwrap()
                .base_id
                .is_none()
        );

        let base = vec![0; 32 * 1200 * 4];
        let mut fragmented = base.clone();
        for y in (0..1200).step_by(64) {
            fragmented[(y * 32 + y % 31) * 4] = 1;
        }
        let mut history = FrameHistory::default();
        history
            .encode(1, 32, 1200, FramePixels::owned(base), None)
            .unwrap();
        assert!(
            history
                .encode(2, 32, 1200, FramePixels::owned(fragmented), Some(1))
                .unwrap()
                .base_id
                .is_none()
        );
    }

    #[test]
    fn pool_returns_only_exclusively_owned_storage_and_never_keeps_unbounded_spares() {
        let pool = Arc::new(ReadbackPool::default());
        let bytes = vec![11; 1024];
        let address = bytes.as_ptr();
        let actor = pool.share(bytes);
        let writer = actor.clone();
        drop(actor);
        assert!(pool.take(1024).is_empty());
        drop(writer);
        let recycled = pool.take(1024);
        assert_eq!(recycled.as_ptr(), address);
        assert_eq!(recycled, vec![11; 1024]);
        for _ in 0..100 {
            drop(pool.share(vec![0; 1024]));
        }
        assert!(pool.state.lock().unwrap().cached.len() <= MAX_CACHED_BUFFERS);
        let late_writer = pool.share(vec![0; 1024]);
        pool.clear();
        drop(late_writer);
        assert!(pool.take(1024).is_empty());
    }

    #[test]
    fn malformed_sizes_and_nonmonotonic_stamps_are_rejected() {
        for (width, height) in [
            (0, 1),
            (4097, 1),
            (1, 4097),
            (4096, 4096),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(checked_frame_len(width, height), None);
        }
        let mut history = FrameHistory::default();
        assert!(
            history
                .encode(0, 1, 1, FramePixels::owned(vec![0; 4]), None)
                .is_err()
        );
        assert!(
            history
                .encode(1, 1, 1, FramePixels::owned(vec![0; 3]), None)
                .is_err()
        );
        history
            .encode(1, 1, 1, FramePixels::owned(vec![0; 4]), None)
            .unwrap();
        assert!(
            history
                .encode(1, 1, 1, FramePixels::owned(vec![0; 4]), Some(1))
                .is_err()
        );
    }

    #[test]
    fn damage_packets_reconstruct_varied_motion_and_alpha_across_band_boundaries() {
        let (width, height) = (257, 193);
        let mut image = vec![0; width * height * 4];
        let mut history = FrameHistory::default();
        history
            .encode(
                1,
                width as u32,
                height as u32,
                FramePixels::owned(image.clone()),
                None,
            )
            .unwrap();
        let mut random = 0x8cb9_2da3_u32;
        for frame in 2..66 {
            let previous = image.clone();
            for _ in 0..(frame % 31) {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let pixel = random as usize % (width * height);
                image[pixel * 4..pixel * 4 + 4].copy_from_slice(&random.to_le_bytes());
            }
            let packet = history
                .encode(
                    frame,
                    width as u32,
                    height as u32,
                    FramePixels::owned(image.clone()),
                    Some(frame - 1),
                )
                .unwrap();
            assert!(packet.rects.len() <= MAX_FRAME_RECTS);
            assert_eq!(apply(previous, &packet, width as u32), image);
        }
    }
}
