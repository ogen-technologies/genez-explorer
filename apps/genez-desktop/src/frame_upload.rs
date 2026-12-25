//! Bounded, exact CPU preparation of Servo texture updates.
//!
//! The predecessor is the frame currently stored in the texture. It may skip
//! arbitrary compositor revisions; patches never depend on an unpresented frame.
mod conversion;

#[cfg(test)]
use conversion::straight_pixel;
use eframe::egui::{Color32, ColorImage};
use genez_application::{PageDamage, PageFrame, PageRect, PageSurface};
use std::sync::Arc;

const MAX_PIXELS: usize = 8_388_608;
const TILE: usize = 64;
const MAX_PATCHES: usize = 16;
const MIN_TILED_AREA: usize = 256 * 256;

pub(crate) struct FramePatch {
    pub position: [usize; 2],
    pub image: Arc<ColorImage>,
}

pub(crate) struct FrameUpload {
    pub patches: Vec<FramePatch>,
    pub verified_damage: bool,
}

#[derive(Default)]
pub(crate) struct FramePreparer {
    // Keep at most one batch, with a combined capacity of 32 MiB. A pending
    // egui delta must never be mutated, even if its dimensions match.
    cached: Vec<Arc<ColorImage>>,
}

impl FramePreparer {
    pub fn clear(&mut self) {
        self.cached.clear();
    }

    pub fn prepare_surface(
        &mut self,
        previous: Option<&PageSurface>,
        next: &PageSurface,
    ) -> Result<FrameUpload, String> {
        let tiled = match next {
            PageSurface::Cpu(frame) => {
                return self.prepare(previous.and_then(PageSurface::cpu).map(Arc::as_ref), frame)
            }
            PageSurface::CpuTiled(frame) => frame,
            PageSurface::External(_) => {
                return Err("Surface GPU reçue par le convertisseur CPU.".into())
            }
        };
        let direct = previous.and_then(|base| tiled.changed_from(base));
        let recovered = match (direct, previous) {
            (None, Some(base)) => tiled.changed_tiles_from(base),
            _ => None,
        };
        let damage = direct.or(recovered.as_deref());
        let full = [PageRect {
            x: 0,
            y: 0,
            width: tiled.width(),
            height: tiled.height(),
        }];
        let patches = damage
            .unwrap_or(&full)
            .iter()
            .map(|r| {
                let (x, y, w, h) = (
                    r.x as usize,
                    r.y as usize,
                    r.width as usize,
                    r.height as usize,
                );
                let image = self.image([w, h], |first, stripe| {
                    for (dy, row) in stripe.chunks_exact_mut(w).enumerate() {
                        let mut col = 0;
                        while col < w {
                            let bytes = tiled.texture_run(x + col, y + first + dy);
                            let count = (bytes.len() / 4).min(w - col);
                            conversion::convert_tile(
                                &mut row[col..col + count],
                                &bytes[..count * 4],
                            );
                            col += count;
                        }
                    }
                });
                FramePatch {
                    position: [x, y],
                    image,
                }
            })
            .collect();
        Ok(self.finish(patches, damage.is_some()))
    }

    pub fn prepare(
        &mut self,
        previous: Option<&PageFrame>,
        next: &PageFrame,
    ) -> Result<FrameUpload, String> {
        self.prepare_with_damage(previous, next, next.damage.as_ref())
    }

    fn prepare_with_damage(
        &mut self,
        previous: Option<&PageFrame>,
        next: &PageFrame,
        damage: Option<&PageDamage>,
    ) -> Result<FrameUpload, String> {
        validate(next)?;
        let previous = previous.filter(|previous| {
            previous.width == next.width
                && previous.height == next.height
                && previous.rgba.len() == next.rgba.len()
        });
        let mut verified_damage = false;
        let rectangles = match previous {
            Some(previous) => match damage.filter(|damage| damage.matches(previous, next)) {
                Some(damage) => {
                    verified_damage = true;
                    damage
                        .rects
                        .iter()
                        .map(|rectangle| PixelRect {
                            x: rectangle.x as usize,
                            y: rectangle.y as usize,
                            width: rectangle.width as usize,
                            height: rectangle.height as usize,
                        })
                        .collect()
                }
                None => damage::rectangles(previous, next),
            },
            None => vec![PixelRect::full(next)],
        };
        let patches = rectangles
            .into_iter()
            .map(|r| FramePatch {
                position: [r.x, r.y],
                image: self.image([r.width, r.height], |first, stripe| {
                    r.convert(next, first, stripe)
                }),
            })
            .collect();
        Ok(self.finish(patches, verified_damage))
    }

    fn image(
        &mut self,
        size: [usize; 2],
        rows: impl Fn(usize, &mut [Color32]) + Sync,
    ) -> Arc<ColorImage> {
        let area = size[0] * size[1];
        // The circular texture may split a rectangle at a different row or
        // change its position in the batch. Prefer the smallest usable buffer.
        let candidate = self
            .cached
            .iter()
            .enumerate()
            .filter(|(_, image)| {
                (area..=area * 2).contains(&image.pixels.capacity())
                    && Arc::strong_count(image) == 1
            })
            .min_by_key(|(_, image)| image.pixels.capacity())
            .map(|(index, _)| index);
        if let Some(index) = candidate {
            let mut image = self.cached.swap_remove(index);
            if let Some(unique) = Arc::get_mut(&mut image) {
                unique.size = size;
                conversion::fill(size, &mut unique.pixels, rows);
                return image;
            }
        }
        let mut pixels = Vec::with_capacity(area);
        conversion::fill(size, &mut pixels, rows);
        Arc::new(ColorImage { size, pixels })
    }

    fn finish(&mut self, patches: Vec<FramePatch>, verified_damage: bool) -> FrameUpload {
        self.cached.clear();
        let mut budget = MAX_PIXELS;
        for patch in patches.iter().take(MAX_PATCHES) {
            let capacity = patch.image.pixels.capacity();
            if capacity <= budget {
                self.cached.push(patch.image.clone());
                budget -= capacity;
            }
        }
        FrameUpload {
            patches,
            verified_damage,
        }
    }
}

#[cfg(test)]
impl FrameUpload {
    fn prepare(previous: Option<&PageFrame>, next: &PageFrame) -> Result<Self, String> {
        FramePreparer::default().prepare(previous, next)
    }
}

fn validate(frame: &PageFrame) -> Result<(), String> {
    let pixels = (frame.width as usize).checked_mul(frame.height as usize);
    if frame.width == 0
        || frame.height == 0
        || frame.width > 4096
        || frame.height > 4096
        || pixels.is_none_or(|pixels| pixels > MAX_PIXELS)
        || pixels.and_then(|pixels| pixels.checked_mul(4)) != Some(frame.rgba.len())
    {
        return Err("Le moteur a fourni une image RGBA invalide ou hors limites.".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PixelRect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl PixelRect {
    fn full(frame: &PageFrame) -> Self {
        Self {
            x: 0,
            y: 0,
            width: frame.width as usize,
            height: frame.height as usize,
        }
    }

    fn area(self) -> usize {
        self.width * self.height
    }

    fn convert(self, frame: &PageFrame, first: usize, stripe: &mut [Color32]) {
        let stride = frame.width as usize * 4;
        let start = (self.y + first) * stride + self.x * 4;
        if self.width == frame.width as usize {
            conversion::convert(stripe, &frame.rgba[start..start + stripe.len() * 4]);
        } else {
            for (dy, row) in stripe.chunks_exact_mut(self.width).enumerate() {
                let offset = start + dy * stride;
                conversion::convert(row, &frame.rgba[offset..offset + self.width * 4]);
            }
        }
    }
}

#[cfg(test)]
fn append_pixels(output: &mut Vec<Color32>, rgba: &[u8]) {
    let len = output.len();
    output.resize(len + rgba.len() / 4, Color32::TRANSPARENT);
    conversion::convert(&mut output[len..], rgba);
}

mod damage;

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, revision: u64) -> PageFrame {
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        let mut random = 0x9876_5432_u32;
        for _ in 0..width as usize * height as usize {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            let [r, g, b, _] = random.to_le_bytes();
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        PageFrame {
            damage: None,
            width,
            height,
            revision,
            rgba,
        }
    }

    fn copy(frame: &PageFrame, revision: u64) -> PageFrame {
        PageFrame {
            damage: None,
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba.clone(),
            revision,
        }
    }

    fn change(frame: &mut PageFrame, x: usize, y: usize, pixel: [u8; 4]) {
        let start = (y * frame.width as usize + x) * 4;
        frame.rgba[start..start + 4].copy_from_slice(&pixel);
    }

    fn assert_reconstructs(previous: Option<&PageFrame>, next: &PageFrame) -> FrameUpload {
        let upload = FrameUpload::prepare(previous, next).unwrap();
        assert!(upload.patches.len() <= MAX_PATCHES);
        let mut actual = previous
            .filter(|previous| previous.width == next.width && previous.height == next.height)
            .map(|previous| {
                ColorImage::from_rgba_unmultiplied(
                    [previous.width as usize, previous.height as usize],
                    &previous.rgba,
                )
                .pixels
            })
            .unwrap_or_else(|| vec![Color32::TRANSPARENT; (next.width * next.height) as usize]);
        for patch in &upload.patches {
            let [x, y] = patch.position;
            let [width, height] = patch.image.size;
            assert!(width > 0 && height > 0);
            assert!(x + width <= next.width as usize && y + height <= next.height as usize);
            assert_eq!(patch.image.pixels.len(), width * height);
            for row in 0..height {
                let start = (y + row) * next.width as usize + x;
                actual[start..start + width]
                    .copy_from_slice(&patch.image.pixels[row * width..(row + 1) * width]);
            }
        }
        assert_eq!(
            actual,
            ColorImage::from_rgba_unmultiplied(
                [next.width as usize, next.height as usize],
                &next.rgba,
            )
            .pixels
        );
        upload
    }

    #[test]
    fn opaque_and_mixed_alpha_blocks_match_ecolor_for_all_alpha_values_and_tails() {
        for width in [1, 2, 15, 16, 17, 31, 32, 67, 129, 273] {
            let mut next = frame(width, 3, 1);
            for (index, pixel) in next.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                pixel[3] = if index < 16 { 255 } else { index as u8 };
            }
            let upload = assert_reconstructs(None, &next);
            assert_eq!(upload.patches.len(), 1);
        }
    }

    #[test]
    fn every_channel_and_alpha_pair_matches_egui_across_chunk_boundaries() {
        let mut rgba = Vec::with_capacity(256 * 256 * 4);
        for alpha in 0..=255 {
            for value in 0u8..=255 {
                rgba.extend_from_slice(&[value, 255 - value, value.rotate_left(3), alpha]);
            }
        }
        let mut output = Vec::new();
        append_pixels(&mut output, &rgba);
        assert_eq!(
            output,
            ColorImage::from_rgba_unmultiplied([256, 256], &rgba).pixels
        );
    }

    #[test]
    fn each_alpha_lane_and_unaligned_tail_matches_egui() {
        for offset in 0..16 {
            for location in 0..47 {
                let mut storage = [255; 47 * 4 + 16];
                let rgba = &mut storage[offset..offset + 47 * 4];
                rgba[location * 4 + 3] = 127;
                let mut output = Vec::new();
                append_pixels(&mut output, rgba);
                assert_eq!(
                    output,
                    ColorImage::from_rgba_unmultiplied([47, 1], rgba).pixels
                );
            }
        }
    }

    #[test]
    fn identical_captures_and_single_pixel_updates_do_not_upload_a_full_image() {
        let previous = frame(401, 301, 1);
        assert!(assert_reconstructs(Some(&previous), &previous)
            .patches
            .is_empty());
        let mut next = copy(&previous, 2);
        change(&mut next, 400, 300, [12, 34, 56, 128]);
        let upload = assert_reconstructs(Some(&previous), &next);
        assert_eq!(upload.patches.len(), 1);
        assert_eq!(upload.patches[0].position, [400, 300]);
        assert_eq!(upload.patches[0].image.size, [1, 1]);
        let previous = frame(1, 1, 1);
        let mut next = copy(&previous, 2);
        change(&mut next, 0, 0, [255, 32, 128, 0]);
        assert_reconstructs(Some(&previous), &next);
    }

    #[test]
    fn circular_tiles_preserve_every_row_across_wraps_direction_changes_and_skips() {
        let (w, h) = (273u32, 257u32);
        let seed = PageSurface::Cpu(Arc::new(frame(w, h, 1)));
        let mut previous = seed.clone();
        let mut logical = seed.cpu().unwrap().rgba.clone();
        let mut texture = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &logical);
        let mut converter = FramePreparer::default();
        for (i, dy) in [95i32, 95, 95, -10, -110, 98, -122].into_iter().enumerate() {
            let rows = dy.unsigned_abs();
            let rect = PageRect {
                x: 0,
                y: if dy > 0 { h - rows } else { 0 },
                width: w,
                height: rows,
            };
            let band = [i as u8, 17, 100, 150].repeat((w * rows) as usize);
            let len = logical.len();
            if dy > 0 {
                logical.rotate_left(band.len());
                logical[len - band.len()..].copy_from_slice(&band);
            } else {
                logical.rotate_right(band.len());
                logical[..band.len()].copy_from_slice(&band);
            }
            let correction = PageRect {
                x: 122,
                y: if dy > 0 { 0 } else { rows },
                width: 23,
                height: 97,
            };
            let mut payload = band;
            let row = [127, i as u8, 39, 197].repeat(correction.width as usize);
            for y in correction.y..correction.y + correction.height {
                let start = ((y * w + correction.x) * 4) as usize;
                logical[start..start + row.len()].copy_from_slice(&row);
                payload.extend_from_slice(&row);
            }
            let image = genez_application::TiledFrame::apply_scrolled(
                &previous,
                i as u64 + 2,
                &[rect, correction],
                &payload,
                dy,
            )
            .unwrap();
            let next = PageSurface::CpuTiled(Arc::new(image));
            let base = if i == 3 { &seed } else { &previous };
            let upload = converter.prepare_surface(Some(base), &next).unwrap();
            assert_eq!(upload.verified_damage, i != 3);
            let mut written = 0;
            for patch in upload.patches {
                for (line, pixels) in patch
                    .image
                    .pixels
                    .chunks_exact(patch.image.size[0])
                    .enumerate()
                {
                    let at = (patch.position[1] + line) * w as usize + patch.position[0];
                    texture.pixels[at..at + pixels.len()].copy_from_slice(pixels);
                    written += pixels.len() * 4;
                }
            }
            assert_eq!(written, if i == 3 { len } else { payload.len() });
            let mut shown = texture.pixels.clone();
            shown.rotate_left((next.texture_origin() * w) as usize);
            assert_eq!(
                shown,
                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &logical).pixels
            );
            previous = next;
        }
    }

    #[test]
    fn skipped_frames_upload_only_changed_tiles_from_the_presented_allocation() {
        let (w, h) = (1920, 1080);
        let seed = PageSurface::Cpu(Arc::new(frame(w, h, 1)));
        let apply = |base: &PageSurface, revision, x, y| {
            let rect = PageRect {
                x,
                y,
                width: 1,
                height: 1,
            };
            let next = genez_application::TiledFrame::apply(
                base,
                revision,
                &[rect],
                &[50, 100, 150, revision as u8],
            )
            .unwrap();
            PageSurface::CpuTiled(Arc::new(next))
        };
        let mut preparer = FramePreparer::default();
        let first = apply(&seed, 2, 1, 1);
        let second = apply(&first, 3, w - 1, h - 1);
        let third = apply(&second, 4, w - 2, h - 1);
        for (base, area) in [
            (&seed, 128 * 128 + 128 * 56),
            (&first, 128 * 56),
            (&second, 1),
        ] {
            let upload = preparer.prepare_surface(Some(base), &third).unwrap();
            assert!(upload.verified_damage);
            assert_eq!(uploaded_pixels(&upload), area);
            let mut image = ColorImage::from_rgba_unmultiplied(
                [w as usize, h as usize],
                &seed.cpu().unwrap().rgba,
            );
            let slot = |x, y| (y * w + x) as usize;
            let color = |a| Color32::from_rgba_unmultiplied(50, 100, 150, a);
            if base.revision() >= 2 {
                image.pixels[slot(1, 1)] = color(2);
            }
            if base.revision() >= 3 {
                image.pixels[slot(w - 1, h - 1)] = color(3);
            }
            for patch in upload.patches {
                for (line, row) in patch
                    .image
                    .pixels
                    .chunks_exact(patch.image.size[0])
                    .enumerate()
                {
                    let at = (patch.position[1] + line) * w as usize + patch.position[0];
                    image.pixels[at..at + row.len()].copy_from_slice(row);
                }
            }
            let mut expected = ColorImage::from_rgba_unmultiplied(
                [w as usize, h as usize],
                &seed.cpu().unwrap().rgba,
            );
            expected.pixels[slot(1, 1)] = color(2);
            expected.pixels[slot(w - 1, h - 1)] = color(3);
            expected.pixels[slot(w - 2, h - 1)] = color(4);
            assert_eq!(image.pixels, expected.pixels);
        }
        let unrelated = PageSurface::Cpu(Arc::new(frame(w, h, 1)));
        let upload = preparer.prepare_surface(Some(&unrelated), &third).unwrap();
        assert!(!upload.verified_damage);
        assert_eq!(uploaded_pixels(&upload), (w * h) as usize);
    }

    #[test]
    fn band_masks_handle_all_columns_and_non_aligned_ends() {
        for (width, height) in [(4096, 257), (4095, 135), (129, 4096), (1961, 299)] {
            let previous = frame(width, height, 1);
            let mut next = copy(&previous, 2);
            let (w, h) = (width as usize, height as usize);
            for (x, y) in [
                (0, 0),
                (w - 1, 0),
                (w / 2, 1),
                (w - 2, 63),
                (2, 64),
                (73, 65),
                (w - 1, h - 1),
            ] {
                next.rgba[(y * w + x) * 4 + 3] ^= 0x7f;
            }
            let upload = assert_reconstructs(Some(&previous), &next);
            assert!(upload.patches.len() <= MAX_PATCHES);
            assert!(uploaded_pixels(&upload) < w * h / 2);
            for x in (0..w).step_by(TILE) {
                next.rgba[(67 * w + x) * 4] ^= 0x22;
            }
            next.rgba[(67 * w + w - 1) * 4] ^= 0x33;
            let dense_band = assert_reconstructs(Some(&previous), &next);
            assert!(dense_band.patches.len() <= MAX_PATCHES);
        }
    }

    #[test]
    fn parallel_conversion_preserves_partial_strides_and_tiled_full_frames() {
        use genez_application::TiledFrame;
        let base = Arc::new(frame(1091, 579, 1));
        let mut next = copy(&base, 2);
        let rect = PageRect {
            x: 13,
            y: 7,
            width: 1061,
            height: 531,
        };
        let mut data = Vec::new();
        for y in rect.y..rect.y + rect.height {
            let start = ((y * base.width + rect.x) * 4) as usize;
            let row = &mut next.rgba[start..start + rect.width as usize * 4];
            for px in row.as_chunks_mut::<4>().0 {
                px[3] = y as u8;
            }
            data.extend_from_slice(row);
        }
        next.damage = Some(PageDamage {
            base_revision: base.revision,
            base: Arc::downgrade(&base),
            rects: vec![rect],
        });
        assert!(assert_reconstructs(Some(&base), &next).verified_damage);
        let seed = PageSurface::Cpu(base);
        let tiled = PageSurface::CpuTiled(Arc::new(
            TiledFrame::apply(&seed, 2, &[rect], &data).unwrap(),
        ));
        let mut preparer = FramePreparer::default();
        for source in [None, Some(&seed)] {
            let upload = preparer.prepare_surface(source, &tiled).unwrap();
            let linear = preparer
                .prepare(
                    seed.cpu().map(Arc::as_ref).filter(|_| source.is_some()),
                    &next,
                )
                .unwrap();
            assert_eq!(upload.patches.len(), 1);
            assert_eq!(upload.patches[0].position, linear.patches[0].position);
            assert_eq!(upload.patches[0].image, linear.patches[0].image);
        }
    }

    #[test]
    fn separated_changes_keep_small_patches_and_clip_non_multiple_tile_edges() {
        let previous = frame(257, 259, 1);
        let mut next = copy(&previous, 7);
        change(&mut next, 0, 0, [200, 100, 60, 127]);
        change(&mut next, 256, 258, [100, 10, 20, 255]);
        let upload = assert_reconstructs(Some(&previous), &next);
        assert_eq!(upload.patches.len(), 2);
        assert!(uploaded_pixels(&upload) <= TILE * TILE * 2);
    }

    #[test]
    fn vertically_adjacent_runs_merge_without_covering_a_distant_change() {
        let previous = frame(640, 384, 1);
        let mut next = copy(&previous, 2);
        for y in 10..130 {
            change(&mut next, 20, y, [10, 200, 70, 255]);
        }
        change(&mut next, 639, 383, [60, 20, 200, 255]);
        let upload = assert_reconstructs(Some(&previous), &next);
        assert_eq!(upload.patches.len(), 2);
        assert!(uploaded_pixels(&upload) < 3 * TILE * TILE);
    }

    #[test]
    fn dense_or_fragmented_damage_has_a_bounded_number_of_driver_updates() {
        let previous = frame(1024, 1024, 1);
        let mut next = copy(&previous, 2);
        for y in (0..1024).step_by(TILE) {
            for x in (0..1024).step_by(TILE) {
                if (x / TILE + y / TILE).is_multiple_of(2) {
                    change(&mut next, x, y, [0, 0, 0, 255]);
                }
            }
        }
        assert_eq!(assert_reconstructs(Some(&previous), &next).patches.len(), 1);
        for pixel in next.rgba.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&[20, 40, 80, 255]);
        }
        assert_eq!(assert_reconstructs(Some(&previous), &next).patches.len(), 1);
    }

    #[test]
    fn resizing_and_skipped_revisions_compare_against_the_actual_presented_frame() {
        let previous = frame(320, 260, 1);
        let resized = frame(321, 261, 12);
        let upload = assert_reconstructs(Some(&previous), &resized);
        assert_eq!(upload.patches.len(), 1);
        assert_eq!(upload.patches[0].image.size, [321, 261]);
        let mut unpresented = copy(&previous, 2);
        change(&mut unpresented, 0, 0, [255, 0, 0, 255]);
        let mut latest = copy(&unpresented, 1_000);
        change(&mut latest, 319, 259, [0, 255, 0, 254]);
        let upload = assert_reconstructs(Some(&previous), &latest);
        assert_eq!(upload.patches.len(), 2);
    }

    #[test]
    fn malformed_frames_are_rejected_before_allocation_and_invalid_predecessors_are_ignored() {
        let mut next = frame(1, 1, 1);
        next.rgba.pop();
        assert!(FrameUpload::prepare(None, &next).is_err());
        next.width = 0;
        assert!(FrameUpload::prepare(None, &next).is_err());
        next.width = 4097;
        assert!(FrameUpload::prepare(None, &next).is_err());
        next.width = 4096;
        next.height = 4096;
        assert!(FrameUpload::prepare(None, &next).is_err());
        let invalid = frame(0, 1, 1);
        let next = frame(1, 1, 2);
        assert_eq!(
            FrameUpload::prepare(Some(&invalid), &next)
                .unwrap()
                .patches
                .len(),
            1
        );
    }

    #[test]
    fn retained_texture_deltas_remain_immutable_while_the_next_frame_is_prepared() {
        let previous = frame(257, 259, 1);
        let mut next = copy(&previous, 2);
        for pixel in next.rgba.as_chunks_mut::<4>().0 {
            pixel[0] ^= 0x80;
            pixel[3] = 127;
        }
        let mut preparer = FramePreparer::default();
        let first = preparer.prepare(None, &previous).unwrap();
        let retained = first.patches[0].image.clone();
        let expected = retained.pixels.clone();
        let first_pointer = retained.pixels.as_ptr();
        let second = preparer.prepare(Some(&previous), &next).unwrap();
        assert_eq!(second.patches.len(), 1);
        assert_ne!(first_pointer, second.patches[0].image.pixels.as_ptr());
        assert_eq!(retained.pixels, expected);
        assert_eq!(
            second.patches[0].image.pixels,
            ColorImage::from_rgba_unmultiplied([257, 259], &next.rgba).pixels
        );
        preparer.clear();
        assert!(preparer.cached.is_empty());
        assert_eq!(retained.pixels, expected);
        assert_eq!(first.patches[0].image.pixels, expected);
    }

    #[test]
    fn consumed_deltas_reuse_the_pixel_allocation_with_a_unique_arc() {
        let previous = frame(320, 240, 1);
        let mut next = copy(&previous, 2);
        for pixel in next.rgba.as_chunks_mut::<4>().0 {
            pixel[0] ^= 0x80;
        }
        let mut preparer = FramePreparer::default();
        let first = preparer.prepare(None, &previous).unwrap();
        let pointer = first.patches[0].image.pixels.as_ptr();
        drop(first);
        assert_eq!(Arc::strong_count(preparer.cached.first().unwrap()), 1);
        let second = preparer.prepare(Some(&previous), &next).unwrap();
        assert_eq!(second.patches.len(), 1);
        assert_eq!(pointer, second.patches[0].image.pixels.as_ptr());
        assert_eq!(
            second.patches[0].image.pixels,
            ColorImage::from_rgba_unmultiplied([320, 240], &next.rgba).pixels
        );
        drop(second);
        let weak = Arc::downgrade(preparer.cached.first().unwrap());
        preparer.clear();
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn patch_buffers_follow_size_across_reordering_and_never_mutate_pending_images() {
        let mut preparer = FramePreparer::default();
        let base = Arc::new(frame(128, 128, 1));
        let mut next = copy(&base, 2);
        let mut rects = vec![
            PageRect {
                x: 0,
                y: 0,
                width: 64,
                height: 32,
            },
            PageRect {
                x: 64,
                y: 0,
                width: 64,
                height: 64,
            },
            PageRect {
                x: 0,
                y: 96,
                width: 16,
                height: 16,
            },
        ];
        for r in &rects {
            change(&mut next, r.x as usize, r.y as usize, [0, 37, 55, 200]);
        }
        next.damage = Some(PageDamage {
            base_revision: base.revision,
            base: Arc::downgrade(&base),
            rects: rects.clone(),
        });
        let first = preparer.prepare(Some(&base), &next).unwrap();
        assert_eq!(first.patches.len(), 3);
        let addresses: Vec<_> = first
            .patches
            .iter()
            .map(|p| Arc::as_ptr(&p.image))
            .collect();
        let pending = first.patches[1].image.clone();
        let saved = pending.pixels.clone();
        drop(first);

        rects.reverse();
        next.damage.as_mut().unwrap().rects = rects;
        change(&mut next, 64, 0, [233, 128, 30, 255]);
        let second = preparer.prepare(Some(&base), &next).unwrap();
        assert_eq!(Arc::as_ptr(&second.patches[0].image), addresses[2]);
        assert_eq!(Arc::as_ptr(&second.patches[2].image), addresses[0]);
        assert!(!Arc::ptr_eq(&second.patches[1].image, &pending));
        assert_eq!(pending.pixels, saved);
        assert_ne!(second.patches[1].image.pixels, saved);
        assert_eq!(preparer.cached.len(), 3);
    }

    #[test]
    fn patch_cache_bounds_combined_capacity_even_with_spare_space() {
        let mut preparer = FramePreparer::default();
        let patch = |capacity| FramePatch {
            position: [0, 0],
            image: Arc::new(ColorImage {
                size: [1, 1],
                pixels: {
                    let mut pixels = Vec::with_capacity(capacity);
                    pixels.push(Color32::WHITE);
                    pixels
                },
            }),
        };
        let batch = vec![patch(MAX_PIXELS / 2), patch(MAX_PIXELS / 2), patch(1)];
        let upload = preparer.finish(batch, true);
        assert_eq!(upload.patches.len(), 3);
        assert_eq!(preparer.cached.len(), 2);
        assert_eq!(
            preparer
                .cached
                .iter()
                .map(|image| image.pixels.capacity())
                .sum::<usize>(),
            MAX_PIXELS
        );
        preparer.clear();
        assert!(preparer.cached.is_empty());
    }

    #[test]
    fn resize_discards_oversized_pixel_capacity_and_invalidation_releases_the_cache() {
        let previous = frame(512, 512, 1);
        let resized = frame(1, 1, 2);
        let mut preparer = FramePreparer::default();
        let first = preparer.prepare(None, &previous).unwrap();
        drop(first);
        let previous_cache = Arc::downgrade(preparer.cached.first().unwrap());
        let resized_upload = preparer.prepare(Some(&previous), &resized).unwrap();
        assert!(previous_cache.upgrade().is_none());
        assert_eq!(resized_upload.patches.len(), 1);
        assert_eq!(resized_upload.patches[0].image.size, [1, 1]);
        assert!(resized_upload.patches[0].image.pixels.capacity() <= 2);
        let small_cache = Arc::downgrade(preparer.cached.first().unwrap());
        drop(resized_upload);
        preparer.clear();
        assert!(small_cache.upgrade().is_none());
        let rebuilt = preparer.prepare(None, &previous).unwrap();
        assert_eq!(rebuilt.patches.len(), 1);
        assert_eq!(rebuilt.patches[0].image.size, [512, 512]);
        assert!(preparer.cached.first().unwrap().pixels.capacity() <= MAX_PIXELS);
    }

    #[test]
    fn contiguous_opaque_runs_and_mixed_boundaries_match_exact_ecolor_conversion() {
        for count in [1, 15, 16, 17, 65, 257, 1025] {
            let mut rgba = Vec::with_capacity(count * 4);
            for index in 0..count {
                let alpha = if (index / 16) % 5 == 2 {
                    [0, 1, 127, 254, 255][index % 5]
                } else {
                    255
                };
                rgba.extend_from_slice(&[
                    (index * 73) as u8,
                    (index * 127) as u8,
                    (index * 29) as u8,
                    alpha,
                ]);
            }
            let expected = ColorImage::from_rgba_unmultiplied([count, 1], &rgba);
            let mut actual = Vec::with_capacity(count);
            append_pixels(&mut actual, &rgba);
            assert_eq!(actual, expected.pixels);
        }
    }

    #[test]
    fn verified_damage_reconstructs_exact_small_patches_without_tiling_the_empty_area() {
        let previous = Arc::new(frame(257, 259, 1));
        let mut next = copy(&previous, 2);
        change(&mut next, 0, 0, [20, 60, 100, 127]);
        change(&mut next, 256, 258, [100, 60, 20, 255]);
        next.damage = Some(PageDamage {
            base_revision: previous.revision,
            base: Arc::downgrade(&previous),
            rects: vec![
                genez_application::PageRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                genez_application::PageRect {
                    x: 256,
                    y: 258,
                    width: 1,
                    height: 1,
                },
            ],
        });
        let upload = assert_reconstructs(Some(&previous), &next);
        assert_eq!(upload.patches.len(), 2);
        assert_eq!(
            uploaded_pixels(&upload),
            2,
            "Verified damage must not rescan and tile the whole bounding rectangle"
        );
        assert_eq!(upload.patches[0].position, [0, 0]);
        assert_eq!(upload.patches[1].position, [256, 258]);
    }

    #[test]
    fn skipped_frames_or_equal_revisions_from_another_allocation_never_admit_stale_damage() {
        let base = Arc::new(frame(257, 259, 1));
        let mut next = copy(&base, 3);
        change(&mut next, 0, 0, [20, 60, 100, 127]);
        change(&mut next, 256, 258, [100, 60, 20, 255]);
        // Deliberately incomplete metadata must never hide the second change
        // when it is attached to an unrelated or unpresented base allocation.
        next.damage = Some(PageDamage {
            base_revision: 1,
            base: Arc::downgrade(&base),
            rects: vec![genez_application::PageRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }],
        });
        let same_revision_other_allocation = Arc::new(copy(&base, 1));
        let upload = assert_reconstructs(Some(&same_revision_other_allocation), &next);
        assert!(!upload.verified_damage);
        assert_eq!(uploaded_pixels(&upload), 2);
        assert_eq!(upload.patches[0].position, [0, 0]);
        assert_eq!(upload.patches[1].position, [256, 258]);
        let skipped = Arc::new(copy(&base, 2));
        assert_reconstructs(Some(&skipped), &next);
        let retired = Arc::downgrade(&base);
        drop(base);
        assert!(
            retired.upgrade().is_none(),
            "Damage identity must not retain previous RGBA allocations"
        );
        assert_reconstructs(Some(&same_revision_other_allocation), &next);
    }

    #[test]
    fn malformed_damage_falls_back_to_exact_comparison_instead_of_losing_pixels() {
        use genez_application::PageRect;
        let previous = Arc::new(frame(257, 259, 1));
        let mut next = copy(&previous, 2);
        change(&mut next, 0, 0, [20, 60, 100, 127]);
        change(&mut next, 256, 258, [100, 60, 20, 255]);
        for rects in [
            vec![],
            vec![PageRect {
                x: 0,
                y: 0,
                width: 0,
                height: 1,
            }],
            vec![PageRect {
                x: 257,
                y: 0,
                width: 1,
                height: 1,
            }],
            vec![PageRect {
                x: u32::MAX,
                y: 0,
                width: 2,
                height: 1,
            }],
            vec![
                PageRect {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                },
                PageRect {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                },
            ],
            (0..17)
                .map(|x| PageRect {
                    x,
                    y: 0,
                    width: 1,
                    height: 1,
                })
                .collect(),
        ] {
            next.damage = Some(PageDamage {
                base_revision: 1,
                base: Arc::downgrade(&previous),
                rects,
            });
            assert_reconstructs(Some(&previous), &next);
        }
    }

    fn uploaded_pixels(upload: &FrameUpload) -> usize {
        upload
            .patches
            .iter()
            .map(|patch| patch.image.pixels.len())
            .sum()
    }

    fn reference_prepare(previous: &PageFrame, next: &PageFrame) -> FrameUpload {
        let patches = damage::bounds(previous, next, 0, next.height as usize)
            .map(|bounds| {
                let stride = next.width as usize * 4;
                let image = if bounds.width == next.width as usize {
                    ColorImage::from_rgba_unmultiplied(
                        [bounds.width, bounds.height],
                        &next.rgba[bounds.y * stride..(bounds.y + bounds.height) * stride],
                    )
                } else {
                    let mut pixels = Vec::with_capacity(bounds.area());
                    for y in bounds.y..bounds.y + bounds.height {
                        let start = y * stride + bounds.x * 4;
                        pixels.extend(
                            next.rgba[start..start + bounds.width * 4]
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(straight_pixel),
                        );
                    }
                    ColorImage {
                        size: [bounds.width, bounds.height],
                        pixels,
                    }
                };
                FramePatch {
                    position: [bounds.x, bounds.y],
                    image: Arc::new(image),
                }
            })
            .into_iter()
            .collect();
        FrameUpload {
            patches,
            verified_damage: false,
        }
    }

    /// CPU preparation only: excludes Servo, IPC, GPU transfers and display.
    #[test]
    #[ignore = "explicit optimized CPU tiled preparation benchmark"]
    fn tiled_preparation_benchmark() {
        use genez_application::TiledFrame;
        assert!(
            !std::hint::black_box(cfg!(debug_assertions)),
            "Use --profile browser"
        );
        let (w, h) = (1920, 1080);
        let seed = PageSurface::Cpu(Arc::new(frame(w, h, 1)));
        let mut next = copy(seed.cpu().unwrap(), 2);
        // Same pixels in both modes. Keep a fixed 64px header and 72px rail.
        next.rgba.rotate_left((w * 32 * 4) as usize);
        let rects = [
            PageRect {
                x: 0,
                y: h - 32,
                width: w,
                height: 32,
            },
            PageRect {
                x: 0,
                y: 0,
                width: w,
                height: 64,
            },
            PageRect {
                x: 0,
                y: 64,
                width: 72,
                height: h - 96,
            },
        ];
        let mut data = Vec::new();
        for r in rects {
            for y in r.y..r.y + r.height {
                let at = (y * w * 4) as usize;
                let end = at + (r.width * 4) as usize;
                if y < h - 32 {
                    next.rgba[at..end].copy_from_slice(&seed.cpu().unwrap().rgba[at..end]);
                }
                data.extend_from_slice(&next.rgba[at..end]);
            }
        }
        let mixed = PageSurface::CpuTiled(Arc::new(
            TiledFrame::apply_scrolled(&seed, 2, &rects, &data, 32).unwrap(),
        ));
        let full = PageSurface::Cpu(Arc::new(next));
        let a = PageRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let b = PageRect {
            x: w - 1,
            y: h - 1,
            ..a
        };
        let first = PageSurface::CpuTiled(Arc::new(
            TiledFrame::apply(&seed, 2, &[a], &[77; 4]).unwrap(),
        ));
        let skipped = PageSurface::CpuTiled(Arc::new(
            TiledFrame::apply(&first, 3, &[b], &[33; 4]).unwrap(),
        ));
        for (case, pair) in [
            ("mixed", [(Some(&seed), &full), (Some(&seed), &mixed)]),
            ("skipped", [(None, &skipped), (Some(&seed), &skipped)]),
        ] {
            let mut converters = [FramePreparer::default(), FramePreparer::default()];
            let mut times = [Vec::new(), Vec::new()];
            let mut bytes = [0; 2];
            for index in 0..72 {
                for side in [index % 2, 1 - index % 2] {
                    let (base, surface) = pair[side];
                    let start = std::time::Instant::now();
                    let upload = converters[side].prepare_surface(base, surface).unwrap();
                    let us = start.elapsed().as_secs_f64() * 1e6;
                    bytes[side] = uploaded_pixels(&upload) * 4;
                    if index >= 8 {
                        times[side].push(us);
                    }
                    drop(std::hint::black_box(upload));
                }
            }
            assert!(bytes[1] < bytes[0]);
            for (side, samples) in times.iter_mut().enumerate() {
                samples.sort_by(f64::total_cmp);
                println!(
                    "{case} side={side} bytes={} p50_us={:.2} p95_us={:.2}",
                    bytes[side],
                    (samples[31] + samples[32]) / 2.0,
                    samples[60]
                );
            }
        }
    }

    #[test]
    #[ignore = "explicit optimized CPU frame-upload benchmark"]
    fn frame_upload_microbenchmark() {
        assert!(
            !std::hint::black_box(cfg!(debug_assertions)),
            "Use --profile browser for this benchmark"
        );
        let mut cases = Vec::new();
        for (width, height) in [(1920, 1080), (3840, 2160)] {
            let previous = Arc::new(frame(width, height, 1));
            for name in ["idle", "caret", "sparse_corners", "full", "alpha"] {
                let mut next = copy(&previous, 2);
                match name {
                    "caret" => {
                        for y in 300..320 {
                            for x in 400..402 {
                                change(&mut next, x, y, [20, 40, 80, 255]);
                            }
                        }
                    }
                    "sparse_corners" => {
                        change(&mut next, 0, 0, [20, 40, 80, 255]);
                        change(
                            &mut next,
                            width as usize - 1,
                            height as usize - 1,
                            [20, 40, 80, 255],
                        );
                    }
                    "full" | "alpha" => {
                        for (index, pixel) in
                            next.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate()
                        {
                            pixel[0] ^= 0x80;
                            pixel[1] ^= 0x40;
                            pixel[2] ^= 0x20;
                            if name == "alpha" {
                                pixel[3] = [0, 1, 127, 254, 255][index % 5];
                            }
                        }
                    }
                    _ => {}
                }
                let hinted = if name == "idle" {
                    serde_json::Value::Null
                } else {
                    use genez_application::PageRect;
                    let rects = match name {
                        "caret" => vec![PageRect {
                            x: 400,
                            y: 300,
                            width: 2,
                            height: 20,
                        }],
                        "sparse_corners" => vec![
                            PageRect {
                                x: 0,
                                y: 0,
                                width: 1,
                                height: 1,
                            },
                            PageRect {
                                x: width - 1,
                                y: height - 1,
                                width: 1,
                                height: 1,
                            },
                        ],
                        _ => vec![PageRect {
                            x: 0,
                            y: 0,
                            width,
                            height,
                        }],
                    };
                    let damage = PageDamage {
                        base_revision: previous.revision,
                        base: Arc::downgrade(&previous),
                        rects,
                    };
                    serde_json::json!({
                        "without_hint":same_direction_samples(&previous,&next,None),
                        "verified_hint":same_direction_samples(&previous,&next,Some(&damage)),
                    })
                };
                cases.push(serde_json::json!({
                    "case": name,
                    "dimensions": [width, height],
                    "legacy_bbox": samples(&previous, &next, true),
                    "adaptive": samples(&previous, &next, false),
                    "same_direction_damage_comparison":hinted,
                }));
            }
        }
        let report = serde_json::json!({
            "benchmark": "genez-frame-upload-cpu-v3",
            "measurement": "CPU exact damage and pixel preparation; excludes Servo, IPC, GPU uploads and display",
            "buffer_strategy": "adaptive recycles unshared patch images within one bounded batch; legacy allocates each image",
            "damage_comparison": "same A-to-B direction in both branches, same pixels and conversion buffer lifetime; verified hints require exact Arc base identity, revision and bounded disjoint rectangles; unchanged host frames are not emitted",
            "samples_per_case": 32,
            "warmup_samples": 6,
            "debug_assertions": cfg!(debug_assertions),
            "cases": cases,
        });
        println!("{report}");
        if let Ok(path) = std::env::var("GENEZ_FRAME_UPLOAD_BENCH_JSON") {
            std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        }
    }

    fn same_direction_samples(
        previous: &PageFrame,
        next: &PageFrame,
        damage: Option<&PageDamage>,
    ) -> serde_json::Value {
        let mut preparer = FramePreparer::default();
        let mut times = Vec::with_capacity(32);
        let mut bytes = 0;
        let mut patches = 0;
        for index in 0..38 {
            let started = std::time::Instant::now();
            let upload = preparer
                .prepare_with_damage(
                    std::hint::black_box(Some(previous)),
                    std::hint::black_box(next),
                    std::hint::black_box(damage),
                )
                .unwrap();
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(upload.verified_damage, damage.is_some());
            if index >= 6 {
                times.push(elapsed);
                bytes += uploaded_pixels(&upload) * 4;
                patches += upload.patches.len();
            }
            drop(std::hint::black_box(upload));
        }
        times.sort_by(f64::total_cmp);
        serde_json::json!({
            "cpu_p50_ms":times[times.len()/2],
            "cpu_p95_ms":times[(times.len()*95).div_ceil(100)-1],
            "cpu_p99_ms":times[(times.len()*99).div_ceil(100)-1],
            "prepared_bytes_per_sample":bytes/times.len(),
            "patches_per_sample":patches/times.len(),
        })
    }

    fn samples(previous: &PageFrame, next: &PageFrame, legacy: bool) -> serde_json::Value {
        let mut preparer = FramePreparer::default();
        let mut times = Vec::with_capacity(32);
        let mut bytes = 0;
        let mut patches = 0;
        for index in 0_usize..38 {
            let (previous, next) = if index.is_multiple_of(2) {
                (previous, next)
            } else {
                (next, previous)
            };
            let started = std::time::Instant::now();
            let upload = if legacy {
                reference_prepare(std::hint::black_box(previous), std::hint::black_box(next))
            } else {
                preparer
                    .prepare(
                        std::hint::black_box(Some(previous)),
                        std::hint::black_box(next),
                    )
                    .unwrap()
            };
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            if index >= 6 {
                times.push(elapsed);
                bytes += uploaded_pixels(&upload) * 4;
                patches += upload.patches.len();
            }
            drop(std::hint::black_box(upload));
        }
        times.sort_by(f64::total_cmp);
        serde_json::json!({
            "cpu_p50_ms": times[times.len() / 2],
            "cpu_p95_ms": times[(times.len() * 95).div_ceil(100) - 1],
            "cpu_p99_ms": times[(times.len() * 99).div_ceil(100) - 1],
            "prepared_bytes_per_sample": bytes / times.len(),
            "patches_per_sample": patches / times.len(),
        })
    }
}
