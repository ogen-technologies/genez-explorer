/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Vertical paint extents relative to the shaped run's baseline. Line box
//! metrics alone can exclude capitals, descenders or positioned marks.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Weak};

use app_units::Au;
use fonts::{FontMetrics, FontRef, ShapedTextSlice};

// Loading an outline locks the platform font. Reuse its metrics across lines
// and reflows without keeping a face, a text run or a document alive. Each
// sized font owns a distinct metrics Arc, even when two faces share a name.
const FONT_LIMIT: usize = 8;
const SLOTS: usize = 512;

#[derive(Clone, Copy)]
struct GlyphInk {
    id: u32,
    top: Au,
    bottom: Au,
}

struct Face {
    metrics: Weak<FontMetrics>,
    slots: Box<[GlyphInk]>,
}

thread_local! {
    static FACES: RefCell<VecDeque<Face>> = const { RefCell::new(VecDeque::new()) };
}

impl GlyphInk {
    const EMPTY: Self = Self {
        id: u32::MAX,
        top: Au(0),
        bottom: Au(0),
    };

    fn get(&mut self, font: &FontRef, id: u32) -> Self {
        if self.id != id {
            // The font's y axis points up, the display list's points down.
            let ink = font.typographic_bounds(id);
            *self = Self {
                id,
                top: Au::from_f32_px(-ink.max_y()),
                bottom: Au::from_f32_px(-ink.min_y()),
            };
        }
        *self
    }
}

pub(super) fn vertical_ink(font: &FontRef, slices: &[Arc<ShapedTextSlice>]) -> Range<Au> {
    if slices.is_empty() {
        return Au(0)..Au(0);
    }
    FACES.with_borrow_mut(|faces| {
        let metrics = font.metrics();
        let index = faces
            .iter()
            .position(|face| face.metrics.as_ptr() == Arc::as_ptr(metrics));
        let face = if let Some(index) = index {
            &mut faces[index]
        } else {
            if faces.len() == FONT_LIMIT {
                faces.retain(|face| face.metrics.strong_count() > 0);
                if faces.len() == FONT_LIMIT {
                    faces.pop_front();
                }
            }
            faces.push_back(Face {
                metrics: Arc::downgrade(metrics),
                slots: vec![GlyphInk::EMPTY; SLOTS].into_boxed_slice(),
            });
            faces.back_mut().unwrap()
        };
        let mut extent = Au(0)..Au(0);
        for slice in slices {
            if slice.is_whitespace() {
                continue;
            }
            for glyph in slice.glyphs() {
                let id = glyph.id();
                let ink = face.slots[id as usize % SLOTS].get(font, id);
                let dy = glyph.offset().map_or(Au(0), |offset| offset.y);
                extent.start.min_assign(ink.top + dy);
                extent.end.max_assign(ink.bottom + dy);
            }
        }
        extent
    })
}
