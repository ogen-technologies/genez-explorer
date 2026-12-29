/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Allocation and transfer policy for WebRender's float and integer blocks.
//! Texel addresses keep the device's fixed row pitch. Small tables need only
//! their initialized prefix. Larger tables keep a single rectangular upload.
pub(crate) fn transfer_size(blocks: usize, pitch: usize) -> (usize, usize) {
    (blocks.min(pitch), blocks.div_ceil(pitch))
}

pub(crate) fn allocation_rows(rows: i32) -> i32 {
    ((rows + 7) & !7).max(8)
}

pub(crate) fn should_evict(allocated: i32, rows: i32, age: &mut i32) -> bool {
    // When the next request would allocate exactly the same texture, releasing
    // it after eleven frames creates a periodic allocation with no memory gain.
    // A genuinely unused texture can still expire, including the smallest one.
    if rows == 0 || (allocated > allocation_rows(rows) && allocated > rows * 2) {
        *age += 1;
    } else {
        *age = 0;
    }
    if *age > 10 {
        *age = 0;
        true
    } else {
        false
    }
}
