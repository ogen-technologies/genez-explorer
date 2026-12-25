//! Exact straight RGBA to egui's gamma-aware premultiplied RGBA.
//! Only large CPU rectangles use helpers. Jobs borrow the source and write
//! disjoint stripes of the final allocation, with no intermediate image.
use eframe::egui::Color32;
use rayon_core::{ThreadPool, ThreadPoolBuilder};
use std::sync::OnceLock;

const PARALLEL_PIXELS: usize = 512 * 1024;
const MAX_LANES: usize = 4;
const CHUNK_PIXELS: usize = 4096;

fn helper_count(logical_cpus: usize, limit: Option<usize>) -> usize {
    let lanes = limit
        .filter(|n| (1..=MAX_LANES).contains(n))
        .unwrap_or(MAX_LANES);
    (logical_cpus / 2).min(lanes).saturating_sub(1)
}

fn helpers() -> Option<&'static ThreadPool> {
    static POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let limit = std::env::var("GENEZ_CPU_LANES")
            .ok()
            .and_then(|n| n.parse().ok());
        let count = helper_count(std::thread::available_parallelism().ok()?.get(), limit);
        if count == 0 {
            return None;
        }
        ThreadPoolBuilder::new()
            .num_threads(count)
            .thread_name(|index| format!("genez-rgba-{index}"))
            .build()
            .ok()
    })
    .as_ref()
}

/// The calling preparation thread handles the first stripe itself. A scoped
/// job cannot outlive this frame or publish a partially converted rectangle.
pub(super) fn fill(
    [width, height]: [usize; 2],
    pixels: &mut Vec<Color32>,
    rows: impl Fn(usize, &mut [Color32]) + Sync,
) {
    let area = width * height;
    pixels.resize(area, Color32::TRANSPARENT);
    split_work(area, width, pixels, rows);
}

pub(super) fn split_work<T: Send>(
    area: usize,
    width: usize,
    items: &mut [T],
    work: impl Fn(usize, &mut [T]) + Sync,
) {
    let pool = if area >= PARALLEL_PIXELS {
        helpers()
    } else {
        None
    };
    stripes(width, items, pool, work);
}

fn stripes<T: Send>(
    width: usize,
    pixels: &mut [T],
    pool: Option<&ThreadPool>,
    rows: impl Fn(usize, &mut [T]) + Sync,
) {
    let Some(pool) = pool else {
        return rows(0, pixels);
    };
    let height = pixels.len() / width;
    let step = height.div_ceil(pool.current_num_threads() + 1);
    let (first, rest) = pixels.split_at_mut(step * width);
    let rows = &rows;
    pool.in_place_scope(|scope| {
        for (index, stripe) in rest.chunks_mut(step * width).enumerate() {
            scope.spawn(move |_| rows((index + 1) * step, stripe));
        }
        rows(0, first);
    });
}

const ALPHA: u128 = u128::from_ne_bytes([0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);

/// The common aligned tile row has a known width, so the compiler can
/// reduce its alpha lanes together and copy it without a variable-size loop.
#[inline]
pub(super) fn convert_tile(dst: &mut [Color32], rgba: &[u8]) {
    if let Ok(row) = <&[u8; super::TILE * 4]>::try_from(rgba) {
        let alpha = row
            .as_chunks::<16>()
            .0
            .iter()
            .fold(ALPHA, |bits, lane| bits & u128::from_ne_bytes(*lane));
        if alpha == ALPHA {
            copy_opaque(dst, row);
            return;
        }
    }
    convert_chunk(dst, rgba);
}

/// Validate alpha before copying the four bytes of an opaque pixel as-is.
/// Both source layouts can start at any byte alignment.
pub(super) fn convert(dst: &mut [Color32], rgba: &[u8]) {
    debug_assert_eq!(dst.len() * 4, rgba.len());
    for (out, src) in dst
        .chunks_mut(CHUNK_PIXELS)
        .zip(rgba.chunks(CHUNK_PIXELS * 4))
    {
        convert_chunk(out, src);
    }
}

fn convert_chunk(dst: &mut [Color32], rgba: &[u8]) {
    let (blocks, tail) = rgba.as_chunks::<64>();
    let mut opaque_start = 0;
    for (index, block) in blocks.iter().enumerate() {
        let alpha = block
            .as_chunks::<16>()
            .0
            .iter()
            .fold(ALPHA, |bits, lane| bits & u128::from_ne_bytes(*lane));
        if alpha != ALPHA {
            let at = index * 16;
            if at != opaque_start {
                copy_opaque(&mut dst[opaque_start..at], &rgba[opaque_start * 4..at * 4]);
            }
            let pixels = block.as_chunks::<4>().0;
            let colors: [Color32; 16] = std::array::from_fn(|i| straight_pixel(&pixels[i]));
            dst[at..at + 16].copy_from_slice(&colors);
            opaque_start = at + 16;
        }
    }
    let pixels = tail.as_chunks::<4>().0;
    if pixels.iter().all(|pixel| pixel[3] == 255) {
        copy_opaque(&mut dst[opaque_start..], &rgba[opaque_start * 4..]);
    } else {
        let at = blocks.len() * 16;
        copy_opaque(&mut dst[opaque_start..at], &rgba[opaque_start * 4..at * 4]);
        for (out, pixel) in dst[at..].iter_mut().zip(pixels) {
            *out = straight_pixel(pixel);
        }
    }
}

fn copy_opaque(dst: &mut [Color32], rgba: &[u8]) {
    // egui_glow enables Color32's Pod layout (four RGBA bytes, alignment 1).
    dst.copy_from_slice(bytemuck::cast_slice(rgba));
}

pub(super) fn straight_pixel(pixel: &[u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(pixel[0], pixel[1], pixel[2], pixel[3])
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::ColorImage;

    #[test]
    fn caller_and_helpers_share_a_bounded_budget() {
        for (cpus, expected) in [(0, 0), (1, 0), (3, 0), (4, 1), (6, 2), (8, 3), (64, 3)] {
            assert_eq!(helper_count(cpus, None), expected);
            assert_eq!(helper_count(cpus, Some(1)), 0);
            assert_eq!(helper_count(cpus, Some(2)), expected.min(1));
            assert_eq!(helper_count(cpus, Some(0)), expected);
            assert_eq!(helper_count(cpus, Some(100)), expected);
        }
    }

    #[test]
    fn tile_rows_preserve_each_alpha_lane_and_short_right_edges() {
        for width in [1, 15, 16, 63, 64] {
            for location in 0..=width {
                let mut rgba: Vec<u8> = (0..width * 4)
                    .map(|i| if i % 4 == 3 { 255 } else { i as u8 })
                    .collect();
                if location < width {
                    rgba[location * 4 + 3] = 87;
                }
                let mut dst = vec![Color32::WHITE; width];
                convert_tile(&mut dst, &rgba);
                assert_eq!(
                    dst,
                    ColorImage::from_rgba_unmultiplied([width, 1], &rgba).pixels
                );
            }
        }
    }

    #[test]
    fn stripes_preserve_nonzero_origin_odd_sizes_and_unaligned_partial_rows() {
        let pool = ThreadPoolBuilder::new().num_threads(3).build().unwrap();
        for (width, height) in [(1, 1), (3, 5), (1919, 557), (4095, 65)] {
            let len = width * height;
            let bytes: Vec<u8> = (0..len * 4 + 1).map(|i| (i * 47 + i / 17) as u8).collect();
            let src = &bytes[1..];
            let expected = ColorImage::from_rgba_unmultiplied([width, height], src);
            for mode in [Some(&pool), None] {
                let mut dst = vec![Color32::WHITE; len];
                stripes(width, &mut dst, mode, |first, stripe| {
                    let start = first * width * 4;
                    convert(stripe, &src[start..start + stripe.len() * 4]);
                });
                assert_eq!(dst, expected.pixels);
            }
        }
    }
}
