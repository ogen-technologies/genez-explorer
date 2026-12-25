//! Immutable, flat copy-on-write tile map. No chain of previous frames.
//! Unchanged tiles point into one shared full frame until their first write.
use crate::{PageFrame, PageRect, PageSurface};
use std::sync::{Arc, Weak};

pub const TILE: usize = 128;

#[derive(Debug)]
enum Predecessor {
    Linear(Weak<PageFrame>),
    Tiled(Weak<TiledFrame>),
}

#[derive(Debug)]
pub struct TiledFrame {
    seed: Option<Arc<PageFrame>>,
    width: u32,
    height: u32,
    tiles: Vec<Option<Arc<Vec<u8>>>>,
    predecessor: Predecessor,
    changed: Vec<PageRect>,
    revision: u64,
    copied: usize,
    origin: u32,
}

impl TiledFrame {
    pub fn apply(
        previous: &PageSurface,
        revision: u64,
        rects: &[PageRect],
        data: &[u8],
    ) -> Result<Self, String> {
        Self::apply_scrolled(previous, revision, rects, data, 0)
    }
    /// Circular physical rows keep both the texture and untouched tiles in
    /// place. Update the exposed band and any corrections in logical order.
    pub fn apply_scrolled(
        previous: &PageSurface,
        revision: u64,
        rects: &[PageRect],
        data: &[u8],
        dy: i32,
    ) -> Result<Self, String> {
        if revision <= previous.revision()
            || !previous.is_valid()
            || rects.is_empty()
            || rects.len() > 16
        {
            return Err("Base de tuiles non valide.".into());
        }
        let (w, h) = (previous.width(), previous.height());
        let mut length = 0;
        for (index, r) in rects.iter().enumerate() {
            if !r.fits(w, h) || rects[..index].iter().any(|old| r.overlaps(old)) {
                return Err("Zone de tuiles non valide.".into());
            }
            length += (r.width * r.height * 4) as usize;
        }
        if length != data.len() {
            return Err("Données de tuiles incomplètes.".into());
        }
        if dy != 0 && PageRect::scroll_band(w, h, dy).as_ref() != rects.first() {
            return Err("Translation non vérifiable.".into());
        }
        let (seed, tiles, predecessor) = match previous {
            PageSurface::Cpu(seed) => (
                Some(seed.clone()),
                vec![None; (w as usize).div_ceil(TILE) * (h as usize).div_ceil(TILE)],
                Predecessor::Linear(Arc::downgrade(seed)),
            ),
            PageSurface::CpuTiled(frame) => (
                frame.seed.clone(),
                frame.tiles.clone(),
                Predecessor::Tiled(Arc::downgrade(frame)),
            ),
            PageSurface::External(_) => return Err("Surface CPU requise.".into()),
        };
        let origin = (previous.texture_origin() as i32 + dy).rem_euclid(h as i32) as u32;
        let mut changed = Vec::with_capacity(rects.len() + 1);
        for r in rects {
            let y = (r.y + origin) % h;
            let height = r.height.min(h - y);
            changed.push(PageRect { y, height, ..*r });
            if height < r.height {
                changed.push(PageRect {
                    y: 0,
                    height: r.height - height,
                    ..*r
                });
            }
        }
        let mut next = Self {
            seed,
            width: w,
            height: h,
            tiles,
            predecessor,
            revision,
            changed,
            origin,
            copied: 0,
        };
        let mut offset = 0;
        for r in &next.changed {
            let stride = r.width as usize * 4;
            for ty in r.y as usize / TILE..=(r.y + r.height - 1) as usize / TILE {
                for tx in r.x as usize / TILE..=(r.x + r.width - 1) as usize / TILE {
                    let x = tx * TILE;
                    let y = ty * TILE;
                    let tw = TILE.min(w as usize - x);
                    let th = TILE.min(h as usize - y);
                    let index = ty * (w as usize).div_ceil(TILE) + tx;
                    let left = x.max(r.x as usize);
                    let right = (x + tw).min((r.x + r.width) as usize);
                    let top = y.max(r.y as usize);
                    let bottom = (y + th).min((r.y + r.height) as usize);
                    let cell = &mut next.tiles[index];
                    if left == x && right == x + tw && top == y && bottom == y + th {
                        let mut pixels = Vec::with_capacity(tw * th * 4);
                        for row in top..bottom {
                            let at =
                                offset + (row - r.y as usize) * stride + (left - r.x as usize) * 4;
                            pixels.extend_from_slice(&data[at..at + tw * 4]);
                        }
                        *cell = Some(Arc::new(pixels));
                        continue;
                    }
                    if cell
                        .as_ref()
                        .is_none_or(|pixels| Arc::strong_count(pixels) > 1)
                    {
                        next.copied += tw * th * 4;
                    }
                    let pixels = cell.get_or_insert_with(|| {
                        let mut pixels = Vec::with_capacity(tw * th * 4);
                        for row in y..y + th {
                            let at = (row * w as usize + x) * 4;
                            pixels.extend_from_slice(
                                &next
                                    .seed
                                    .as_ref()
                                    .expect("unmodified tile requires a seed")
                                    .rgba[at..at + tw * 4],
                            );
                        }
                        Arc::new(pixels)
                    });
                    let pixels = Arc::make_mut(pixels);
                    for row in top..bottom {
                        let src =
                            offset + (row - r.y as usize) * stride + (left - r.x as usize) * 4;
                        let dst = ((row - y) * tw + (left - x)) * 4;
                        let bytes = (right - left) * 4;
                        pixels[dst..dst + bytes].copy_from_slice(&data[src..src + bytes]);
                    }
                }
            }
            offset += stride * r.height as usize;
        }
        if next.seed.is_some() && next.tiles.iter().all(Option::is_some) {
            next.seed = None;
        }
        Ok(next)
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn copied_bytes(&self) -> usize {
        self.copied
    }
    pub fn texture_origin(&self) -> u32 {
        self.origin
    }
    /// Damage is expressed in physical texture coordinates.
    pub fn changed_from(&self, previous: &PageSurface) -> Option<&[PageRect]> {
        match (previous, &self.predecessor) {
            (PageSurface::Cpu(seed), Predecessor::Linear(weak))
                if std::ptr::eq(Arc::as_ptr(seed), weak.as_ptr()) =>
            {
                Some(&self.changed)
            }
            (PageSurface::CpuTiled(base), Predecessor::Tiled(weak))
                if std::ptr::eq(Arc::as_ptr(base), weak.as_ptr()) =>
            {
                Some(&self.changed)
            }
            _ => None,
        }
    }
    /// Recover sparse damage after the presenter skipped one or more updates.
    /// Both maps use physical texture rows, even when their logical origins
    /// differ. An untouched cell is identical only with the same backing seed.
    /// No pixel reads or additional frame history are required.
    pub fn changed_tiles_from(&self, previous: &PageSurface) -> Option<Vec<PageRect>> {
        if (previous.width(), previous.height()) != (self.width, self.height) {
            return None;
        }
        let (old_tiles, old_seed) = match previous {
            PageSurface::Cpu(frame) => (None, Some(frame)),
            PageSurface::CpuTiled(frame) => (Some(&frame.tiles), frame.seed.as_ref()),
            PageSurface::External(_) => return None,
        };
        let same_seed = self
            .seed
            .as_ref()
            .zip(old_seed)
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
        let changed = |index: usize| {
            let old = old_tiles.and_then(|tiles| tiles[index].as_ref());
            match (&self.tiles[index], old) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                (None, None) => !same_seed,
                _ => true,
            }
        };
        let columns = (self.width as usize).div_ceil(TILE);
        let mut patches: Vec<PageRect> = Vec::new();
        let mut area = 0;
        for row in 0..(self.height as usize).div_ceil(TILE) {
            let y = (row * TILE) as u32;
            let height = (self.height - y).min(TILE as u32);
            let mut col = 0;
            while col < columns {
                if !changed(row * columns + col) {
                    col += 1;
                    continue;
                }
                let x = (col * TILE) as u32;
                col += 1;
                while col < columns && changed(row * columns + col) {
                    col += 1;
                }
                let width = self.width.min((col * TILE) as u32) - x;
                area += width * height;
                if area * 4 >= self.width * self.height * 3 {
                    return None;
                }
                if let Some(rect) = patches
                    .iter_mut()
                    .find(|r| r.x == x && r.width == width && r.y + r.height == y)
                {
                    rect.height += height;
                } else {
                    if patches.len() == 16 {
                        return None;
                    }
                    patches.push(PageRect {
                        x,
                        y,
                        width,
                        height,
                    });
                }
            }
        }
        Some(patches)
    }

    /// Contiguous part of the row starting at (x,y), up to a tile boundary.
    pub fn run(&self, x: usize, y: usize) -> &[u8] {
        if y >= self.height() as usize {
            return &[];
        }
        self.texture_run(x, (y + self.origin as usize) % self.height() as usize)
    }
    pub fn texture_run(&self, x: usize, y: usize) -> &[u8] {
        let w = self.width() as usize;
        if x >= w || y >= self.height() as usize {
            return &[];
        }
        let tx = x / TILE;
        let tw = TILE.min(w - tx * TILE);
        let count = (tw - x % TILE) * 4;
        if let Some(tile) = &self.tiles[(y / TILE) * w.div_ceil(TILE) + tx] {
            let at = ((y % TILE) * tw + x % TILE) * 4;
            &tile[at..at + count]
        } else {
            let at = (y * w + x) * 4;
            &self
                .seed
                .as_ref()
                .expect("unmodified tile requires a seed")
                .rgba[at..at + count]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patches_across_edges_are_immutable_and_skips_cannot_alias_the_base() {
        let seed = PageSurface::Cpu(Arc::new(PageFrame {
            width: 259,
            height: 132,
            revision: 1,
            rgba: vec![0; 259 * 132 * 4],
            damage: None,
        }));
        let rect = PageRect {
            x: 126,
            y: 126,
            width: 133,
            height: 6,
        };
        let pixels: Vec<_> = (0..133 * 6 * 4).map(|i| (i % 251) as u8).collect();
        let first = Arc::new(TiledFrame::apply(&seed, 2, &[rect], &pixels).unwrap());
        let base = PageSurface::CpuTiled(first.clone());
        let tiny = PageRect {
            x: 257,
            y: 130,
            width: 1,
            height: 1,
        };
        let second = TiledFrame::apply(&base, 3, &[tiny], &[7; 4]).unwrap();
        assert!(
            first.seed.is_none(),
            "All tiles own their pixels and release the seed"
        );
        assert_eq!(first.changed_from(&seed), Some([rect].as_slice()));
        assert!(second.changed_from(&seed).is_none());
        assert_eq!(second.changed_from(&base), Some([tiny].as_slice()));
        assert_eq!(second.copied_bytes(), 3 * 4 * 4);
        for y in 0..132 {
            for x in 0..259 {
                let v = if x >= 126 && y >= 126 {
                    let at = ((y - 126) * 133 + x - 126) * 4;
                    &pixels[at..at + 4]
                } else {
                    &[0; 4]
                };
                assert_eq!(&first.run(x, y)[..4], v);
                assert_eq!(
                    &second.run(x, y)[..4],
                    if (x, y) == (257, 130) { &[7; 4] } else { v }
                );
            }
        }
        assert!(TiledFrame::apply(&base, 4, &[tiny, tiny], &[0; 8]).is_err());
    }
}
