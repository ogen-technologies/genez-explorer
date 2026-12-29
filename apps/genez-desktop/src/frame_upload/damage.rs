//! Compare independent 64-row bands once. Empty bands need no further work.
//! The validated 4096-pixel dimensions bound both the stack array and bit mask.
use super::{conversion, PageFrame, PixelRect, MAX_PATCHES, MIN_TILED_AREA, TILE};

const MAX_BANDS: usize = 4096 / TILE;
const _: () = assert!(MAX_BANDS <= u64::BITS as usize);

pub(super) fn rectangles(previous: &PageFrame, next: &PageFrame) -> Vec<PixelRect> {
    let height = next.height as usize;
    let mut storage = [None; MAX_BANDS];
    let bands = &mut storage[..height.div_ceil(TILE)];
    conversion::split_work(next.rgba.len() / 4, 1, bands, |first, stripe| {
        for (index, band) in stripe.iter_mut().enumerate() {
            let start = (first + index) * TILE;
            *band = bounds(previous, next, start, (start + TILE).min(height));
        }
    });
    let Some(extent) = bands.iter().flatten().copied().reduce(union) else {
        return Vec::new();
    };
    if extent.area() < MIN_TILED_AREA {
        return vec![extent];
    }
    sparse(previous, next, bands, extent.area()).unwrap_or_else(|| vec![extent])
}

fn union(a: PixelRect, b: PixelRect) -> PixelRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    PixelRect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

pub(super) fn bounds(
    previous: &PageFrame,
    next: &PageFrame,
    start: usize,
    end: usize,
) -> Option<PixelRect> {
    let width = next.width as usize;
    let stride = width * 4;
    let bytes = start * stride..end * stride;
    let mut rows = previous.rgba[bytes.clone()]
        .chunks_exact(stride)
        .zip(next.rgba[bytes].chunks_exact(stride));
    let top = start + rows.position(|(old, new)| old != new)?;
    let bottom = rows
        .rposition(|(old, new)| old != new)
        .map_or(top, |row| top + 1 + row);
    let mut left = width;
    let mut right = 0;
    for row in top..=bottom {
        let old = &previous.rgba[row * stride..(row + 1) * stride];
        let new = &next.rgba[row * stride..(row + 1) * stride];
        if left > 0 && old[..left * 4] != new[..left * 4] {
            left = old[..left * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new[..left * 4].as_chunks::<4>().0.iter())
                .position(|(old, new)| old != new)
                .expect("different prefixes contain a changed pixel");
        }
        if right < width && old[right * 4..] != new[right * 4..] {
            right += old[right * 4..]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new[right * 4..].as_chunks::<4>().0.iter())
                .rposition(|(old, new)| old != new)
                .expect("different suffixes contain a changed pixel")
                + 1;
        }
        if left == 0 && right == width {
            break;
        }
    }
    Some(PixelRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top + 1,
    })
}

// Both ends of the tight band are known to be dirty, including the final
// partial column. Compare only the interior tiles that could still be clean.
fn columns(previous: &PageFrame, next: &PageFrame, band: PixelRect) -> u64 {
    let count = band.width.div_ceil(TILE);
    let mut mask = 1 | (1 << (count - 1));
    if count <= 2 {
        return mask;
    }
    let full = u64::MAX >> (64 - count);
    let stride = next.width as usize * 4;
    for y in band.y..band.y + band.height {
        let start = y * stride + band.x * 4;
        let interior = start + TILE * 4..start + (count - 1) * TILE * 4;
        if previous.rgba[interior.clone()] == next.rgba[interior] {
            continue;
        }
        let mut unknown = full & !mask;
        while unknown != 0 {
            let col = unknown.trailing_zeros();
            unknown &= unknown - 1;
            let at = start + col as usize * TILE * 4;
            if previous.rgba[at..at + TILE * 4] != next.rgba[at..at + TILE * 4] {
                mask |= 1 << col;
            }
        }
        if mask == full {
            break;
        }
    }
    mask
}

fn sparse(
    previous: &PageFrame,
    next: &PageFrame,
    bands: &[Option<PixelRect>],
    area: usize,
) -> Option<Vec<PixelRect>> {
    let mut rectangles: Vec<PixelRect> = Vec::with_capacity(MAX_PATCHES);
    let mut covered = 0;
    for &band in bands.iter().flatten() {
        let mut mask = columns(previous, next, band);
        while mask != 0 {
            let first = mask.trailing_zeros();
            let count = (mask >> first).trailing_ones();
            let left = first as usize * TILE;
            let width = (count as usize * TILE).min(band.width - left);
            let x = band.x + left;
            covered += width * band.height;
            if covered * 4 >= area * 3 {
                return None;
            }
            if let Some(rect) = rectangles
                .iter_mut()
                .find(|r| r.x == x && r.width == width && r.y + r.height == band.y)
            {
                rect.height += band.height;
            } else {
                if rectangles.len() == MAX_PATCHES {
                    return None;
                }
                rectangles.push(PixelRect { x, width, ..band });
            }
            // Avoid shifting by 64 when the entire band is dirty.
            mask &= !((u64::MAX >> (64 - count)) << first);
        }
    }
    Some(rectangles)
}
