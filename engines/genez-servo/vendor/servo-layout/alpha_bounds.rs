/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Bound transparent margins in static four-channel textures. Work in small
//! blocks so LLVM can reduce the alpha lanes using native vector instructions.
//! Never retain the image, its URL, or any of its pixels in this cache.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

type Bounds = [f32; 4];
struct Entry {
    bytes: Weak<Vec<u8>>,
    width: usize,
    bounds: Option<Bounds>,
}

thread_local! {
    static CACHE: RefCell<VecDeque<Entry>> = const { RefCell::new(VecDeque::new()) };
}

pub(crate) fn cached(bytes: &Arc<Vec<u8>>, width: usize, height: usize) -> Option<Bounds> {
    if width < 512
        || height < 512
        || width > 4096
        || height > 4096
        || bytes.len() != width * height * 4
    {
        return None;
    }
    CACHE.with_borrow_mut(|entries| {
        if let Some(entry) = entries
            .iter()
            .find(|e| e.width == width && e.bytes.as_ptr() == Arc::as_ptr(bytes))
        {
            return entry.bounds;
        }
        let bounds = measure(bytes, width, height);
        if entries.len() == 64 {
            entries.retain(|entry| entry.bytes.strong_count() > 0);
            if entries.len() == 64 {
                entries.pop_front();
            }
        }
        entries.push_back(Entry {
            bytes: Arc::downgrade(bytes),
            width,
            bounds,
        });
        bounds
    })
}

fn measure(bytes: &[u8], width: usize, height: usize) -> Option<Bounds> {
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    const BLOCK: usize = 32;
    for (y, row) in bytes.chunks_exact(width * 4).enumerate() {
        for (x, block) in row.chunks(BLOCK * 4).enumerate() {
            let start = x * BLOCK;
            if block.chunks_exact(4).fold(0u8, |a, pixel| a | pixel[3]) == 0 {
                continue;
            }
            left = left.min(start);
            right = right.max(start + BLOCK);
            top = top.min(y);
            bottom = y + 1;
        }
        if left == 0 && right >= width && top == 0 && bottom * 4 >= height * 3 {
            return None;
        }
    }
    if bottom == 0 {
        return None;
    }
    // Leave room for filtering and antialiasing. Tiny savings do not warrant
    // introducing a clip. The original image rect and UVs are never changed.
    left = left.saturating_sub(BLOCK);
    top = top.saturating_sub(BLOCK);
    right = (right + BLOCK).min(width);
    bottom = (bottom + BLOCK).min(height);
    if (right - left) * (bottom - top) * 4 >= width * height * 3 {
        return None;
    }
    Some([
        left as f32 / width as f32,
        top as f32 / height as f32,
        right as f32 / width as f32,
        bottom as f32 / height as f32,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_blocks_and_translucent_texels_are_never_cut_off() {
        let w = 517;
        let mut bytes = vec![0; w * 512 * 4];
        for (x, y) in [(401, 200), (516, 289), (466, 290)] {
            bytes[(y * w + x) * 4 + 3] = 1;
        }
        let bytes = Arc::new(bytes);
        let [l, t, r, b] = cached(&bytes, w, 512).unwrap();
        assert!(l < 401. / 517. && t < 200. / 512. && r == 1. && b > 290. / 512.);
        assert_eq!(Arc::strong_count(&bytes), 1);
        assert!(cached(&bytes, w, 513).is_none());
    }
    #[test]
    fn opaque_and_tiny_images_keep_the_regular_path() {
        assert!(cached(&Arc::new(vec![255; 512 * 512 * 4]), 512, 512).is_none());
        assert!(cached(&Arc::new(vec![0; 128 * 128 * 4]), 128, 128).is_none());
    }
}
