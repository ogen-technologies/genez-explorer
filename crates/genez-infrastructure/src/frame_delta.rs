//! Exact bounded RGBA patches. Wire stamps are scoped to one actor/session;
//! presentation hints additionally bind the immutable base allocation.
use crate::frame_pool::FramePool;
use genez_application::{PageDamage, PageFrame, PageRect, PageSurface, SessionKey, TiledFrame};
use serde_json::Value;
use std::sync::Arc;

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_RECTS: usize = 16;

pub(crate) struct DeltaHeader {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frame_id: u64,
    pub(crate) base_id: Option<u64>,
    pub(crate) byte_len: usize,
    pub(crate) rects: Vec<PageRect>,
    pub(crate) scroll_y: i32,
}

impl DeltaHeader {
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        let integer = |object: &Value, field| {
            object
                .get(field)
                .and_then(Value::as_u64)
                .ok_or_else(|| "Entier de capture delta invalide.".to_owned())
        };
        let coordinate = |object, field| {
            u32::try_from(integer(object, field)?)
                .map_err(|_| "Coordonnée de capture delta invalide.".to_owned())
        };
        let width = coordinate(value, "width")?;
        let height = coordinate(value, "height")?;
        let frame_bytes = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or("Dimensions de capture delta invalides.")?;
        let frame_id = integer(value, "frame_id")?;
        let base_id = match value.get("base_id") {
            Some(Value::Null) => None,
            Some(base) => Some(
                base.as_u64()
                    .filter(|base| *base > 0 && *base < frame_id)
                    .ok_or("Référence de capture delta invalide.")?,
            ),
            None => return Err("Référence de capture delta absente.".into()),
        };
        let byte_len = integer(value, "byte_len")?;
        if width == 0
            || height == 0
            || width > 4096
            || height > 4096
            || frame_bytes > MAX_BYTES as u64
            || byte_len > MAX_BYTES as u64
            || frame_id == 0
            || value.get("format").and_then(Value::as_str) != Some("rgba8")
        {
            return Err("Format ou dimensions de capture delta invalides.".into());
        }
        let wire_rects = value
            .get("rects")
            .and_then(Value::as_array)
            .filter(|rects| rects.len() <= MAX_RECTS)
            .ok_or("Rectangles de capture delta invalides.")?;
        let mut rects = Vec::with_capacity(wire_rects.len());
        let mut expected = 0u64;
        for rect in wire_rects {
            let rect = PageRect {
                x: coordinate(rect, "x")?,
                y: coordinate(rect, "y")?,
                width: coordinate(rect, "width")?,
                height: coordinate(rect, "height")?,
            };
            if !rect.fits(width, height) || rects.iter().any(|old| rect.overlaps(old)) {
                return Err("Rectangles delta hors image ou superposés.".into());
            }
            expected += u64::from(rect.width) * u64::from(rect.height) * 4;
            rects.push(rect);
        }
        if expected != byte_len {
            return Err("Taille du contenu delta incohérente.".into());
        }
        if base_id.is_none()
            && rects.as_slice()
                != [PageRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }]
        {
            return Err("Une capture delta initiale doit contenir l’image entière.".into());
        }
        let scroll_y = if let Some(value) = value.get("scroll_y") {
            let dy = value
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or("Translation invalide.")?;
            if base_id.is_none()
                || rects.is_empty()
                || PageRect::scroll_band(width, height, dy).as_ref() != rects.first()
            {
                return Err("Bande de défilement invalide.".into());
            }
            dy
        } else {
            0
        };
        Ok(Self {
            width,
            height,
            scroll_y,
            frame_id,
            base_id,
            byte_len: byte_len as usize,
            rects,
        })
    }
}

struct Base {
    id: u64,
    frame: Arc<PageFrame>,
}

pub(crate) struct DeltaFrames {
    key: SessionKey,
    base: Option<Base>,
    surface: Option<(u64, PageSurface)>,
}

impl DeltaFrames {
    pub(crate) fn new(key: SessionKey) -> Self {
        Self {
            key,
            base: None,
            surface: None,
        }
    }

    pub(crate) fn frame_id(&self) -> Option<u64> {
        self.surface
            .as_ref()
            .map(|s| s.0)
            .or_else(|| self.base.as_ref().map(|base| base.id))
    }

    pub(crate) fn apply_surface(
        &mut self,
        key: SessionKey,
        header: DeltaHeader,
        payload: Vec<u8>,
        revision: u64,
        pool: &FramePool,
    ) -> Result<Option<PageSurface>, String> {
        if self.key != key
            || header.byte_len != payload.len()
            || self
                .surface
                .as_ref()
                .is_some_and(|(id, base)| *id >= header.frame_id || base.revision() >= revision)
        {
            return Err("Session ou séquence de capture invalide.".into());
        }
        let base = if let Some(id) = header.base_id {
            let (stamp, base) = self.surface.as_mut().ok_or("Base de capture absente.")?;
            if *stamp != id || (base.width(), base.height()) != (header.width, header.height) {
                return Err("Base de capture périmée.".into());
            }
            if header.rects.is_empty() {
                *stamp = header.frame_id;
                return Ok(None);
            }
            Some(base)
        } else {
            None
        };
        let surface = match base {
            Some(base)
                if header.rects.len() != 1
                    || header.byte_len != header.width as usize * header.height as usize * 4 =>
            {
                PageSurface::CpuTiled(Arc::new(TiledFrame::apply_scrolled(
                    base,
                    revision,
                    &header.rects,
                    &payload,
                    header.scroll_y,
                )?))
            }
            _ => {
                let image = Arc::new(PageFrame {
                    width: header.width,
                    height: header.height,
                    rgba: payload,
                    revision,
                    damage: None,
                });
                pool.remember(image.clone());
                PageSurface::Cpu(image)
            }
        };
        self.surface = Some((header.frame_id, surface.clone()));
        Ok(Some(surface))
    }

    /// The caller checks the command id and tab before this operation. All
    /// bounds and base checks precede mutation, including for empty patches.
    pub(crate) fn apply(
        &mut self,
        key: SessionKey,
        header: DeltaHeader,
        payload: Vec<u8>,
        revision: u64,
        pool: &FramePool,
    ) -> Result<Option<Arc<PageFrame>>, String> {
        if key != self.key || payload.len() != header.byte_len || header.scroll_y != 0 {
            return Err("Session ou contenu de capture delta incohérent.".into());
        }
        if self
            .base
            .as_ref()
            .is_some_and(|base| header.frame_id <= base.id || revision <= base.frame.revision)
        {
            return Err("Identifiant de capture delta périmé.".into());
        }
        if let Some(base_id) = header.base_id {
            let base = self
                .base
                .as_mut()
                .ok_or("Image de référence delta absente.")?;
            if base.id != base_id
                || base.frame.width != header.width
                || base.frame.height != header.height
                || base.frame.rgba.len() != header.width as usize * header.height as usize * 4
                || revision <= base.frame.revision
            {
                return Err("Image de référence delta incorrecte.".into());
            }
            if header.rects.is_empty() {
                // No pixel or GUI update. The producer's stamp still advances.
                base.id = header.frame_id;
                return Ok(None);
            }
        }
        let (mut rgba, damage) = if header.base_id.is_none() {
            (payload, None)
        } else {
            let base = self.base.take().expect("validated delta base");
            let damage = PageDamage {
                base_revision: base.frame.revision,
                base: Arc::downgrade(&base.frame),
                rects: header.rects.clone(),
            };
            let byte_len = header.width as usize * header.height as usize * 4;
            let rgba = if header.rects.len() == 1 && header.byte_len == byte_len {
                // A full-sized patch needs no copy of the previous pixels.
                payload
            } else {
                pool.forget(&base.frame);
                let mut rgba = match Arc::try_unwrap(base.frame) {
                    Ok(frame) => frame.rgba,
                    Err(frame) => {
                        let mut rgba = pool.take(byte_len).unwrap_or_else(|| vec![0; byte_len]);
                        rgba.copy_from_slice(&frame.rgba);
                        pool.remember(frame);
                        rgba
                    }
                };
                let stride = header.width as usize * 4;
                let mut offset = 0;
                for rect in &header.rects {
                    let row_bytes = rect.width as usize * 4;
                    for y in rect.y..rect.y + rect.height {
                        let start = y as usize * stride + rect.x as usize * 4;
                        rgba[start..start + row_bytes]
                            .copy_from_slice(&payload[offset..offset + row_bytes]);
                        offset += row_bytes;
                    }
                }
                rgba
            };
            (rgba, Some(damage))
        };
        // Full frames and patches retain their exact unpremultiplied alpha.
        rgba.truncate(header.width as usize * header.height as usize * 4);
        let frame = Arc::new(PageFrame {
            width: header.width,
            height: header.height,
            rgba,
            revision,
            damage,
        });
        self.base = Some(Base {
            id: header.frame_id,
            frame: frame.clone(),
        });
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key() -> SessionKey {
        SessionKey {
            tab: 1,
            generation: 3,
        }
    }
    fn header(frame_id: u64, base_id: Option<u64>, rects: Value, byte_len: usize) -> Value {
        json!({"frame_id":frame_id,"base_id":base_id,"width":3,"height":2,
            "format":"rgba8","rects":rects,"byte_len":byte_len})
    }
    fn full() -> Value {
        header(1, None, json!([{"x":0,"y":0,"width":3,"height":2}]), 24)
    }
    fn patch(frame_id: u64, base_id: u64) -> Value {
        header(
            frame_id,
            Some(base_id),
            json!([{"x":1,"y":0,"width":1,"height":2}]),
            8,
        )
    }

    #[test]
    fn mixed_scroll_requires_an_exact_first_band_and_disjoint_bounded_corrections() {
        let mut wire = header(
            2,
            Some(1),
            json!([
                {"x":0,"y":1,"width":3,"height":1},
                {"x":1,"y":0,"width":1,"height":1}
            ]),
            16,
        );
        wire["scroll_y"] = 1.into();
        let delta = DeltaHeader::parse(&wire).unwrap();
        assert_eq!(delta.scroll_y, 1);
        assert_eq!(delta.rects.len(), 2);
        for (field, value) in [("y", 1), ("x", 3), ("x", u32::MAX)] {
            let mut bad = wire.clone();
            bad["rects"][1][field] = value.into();
            assert!(DeltaHeader::parse(&bad).is_err());
        }
        wire["rects"].as_array_mut().unwrap().reverse();
        assert!(DeltaHeader::parse(&wire).is_err());
        let mut empty = header(2, Some(1), json!([]), 0);
        empty["scroll_y"] = i32::MIN.into();
        assert!(DeltaHeader::parse(&empty).is_err());
    }

    #[test]
    fn surface_stamps_bind_scroll_bands_and_support_unchanged_updates() {
        let pool = FramePool::default();
        let mut history = DeltaFrames::new(key());
        let base = history
            .apply_surface(
                key(),
                DeltaHeader::parse(&full()).unwrap(),
                (0..24).collect(),
                1,
                &pool,
            )
            .unwrap()
            .unwrap();
        let empty = header(2, Some(1), json!([]), 0);
        assert!(history
            .apply_surface(key(), DeltaHeader::parse(&empty).unwrap(), vec![], 2, &pool)
            .unwrap()
            .is_none());
        let mut band = header(3, Some(2), json!([{"x":0,"y":1,"width":3,"height":1}]), 12);
        for bad in [0, -1, 2, i32::MIN] {
            band["scroll_y"] = bad.into();
            assert!(DeltaHeader::parse(&band).is_err());
        }
        band["scroll_y"] = 1.into();
        let header = DeltaHeader::parse(&band).unwrap();
        let surface = history
            .apply_surface(key(), header, vec![42; 12], 2, &pool)
            .unwrap()
            .unwrap();
        let PageSurface::CpuTiled(frame) = surface else {
            panic!()
        };
        assert_eq!(frame.run(0, 0), &base.cpu().unwrap().rgba[12..]);
        assert_eq!(frame.run(0, 1), &[42; 12]);
        assert!(history
            .apply_surface(
                key(),
                DeltaHeader::parse(&patch(4, 2)).unwrap(),
                vec![0; 8],
                3,
                &pool
            )
            .is_err());
        assert_eq!(history.frame_id(), Some(3));
    }

    #[test]
    fn disjoint_patches_reconstruct_exact_pixels_without_mutating_the_displayed_base() {
        let pool = FramePool::default();
        let mut frames = DeltaFrames::new(key());
        let base = frames
            .apply(
                key(),
                DeltaHeader::parse(&full()).unwrap(),
                vec![17; 24],
                1,
                &pool,
            )
            .unwrap()
            .unwrap();
        pool.remember(base.clone());
        let pixels = vec![0, 1, 2, 3, 4, 5, 6, 128];
        let next = frames
            .apply(
                key(),
                DeltaHeader::parse(&patch(2, 1)).unwrap(),
                pixels,
                2,
                &pool,
            )
            .unwrap()
            .unwrap();
        assert_eq!(base.rgba, [17; 24]);
        assert_eq!(&next.rgba[4..8], &[0, 1, 2, 3]);
        assert_eq!(&next.rgba[16..20], &[4, 5, 6, 128]);
        assert_eq!(&next.rgba[..4], &[17; 4]);
        assert!(next.damage.as_ref().unwrap().matches(&base, &next));
        let unrelated = PageFrame {
            width: 3,
            height: 2,
            rgba: vec![17; 24],
            revision: 1,
            damage: None,
        };
        assert!(!next.damage.as_ref().unwrap().matches(&unrelated, &next));
    }

    #[test]
    fn empty_patches_advance_the_wire_stamp_without_allocating_or_publishing_a_frame() {
        let pool = FramePool::default();
        let mut frames = DeltaFrames::new(key());
        let base = frames
            .apply(
                key(),
                DeltaHeader::parse(&full()).unwrap(),
                vec![0; 24],
                1,
                &pool,
            )
            .unwrap()
            .unwrap();
        assert!(frames
            .apply(
                key(),
                DeltaHeader::parse(&header(2, Some(1), json!([]), 0)).unwrap(),
                vec![],
                2,
                &pool
            )
            .unwrap()
            .is_none());
        assert_eq!(frames.frame_id(), Some(2));
        let next = frames
            .apply(
                key(),
                DeltaHeader::parse(&patch(3, 2)).unwrap(),
                vec![9; 8],
                3,
                &pool,
            )
            .unwrap()
            .unwrap();
        assert!(next.damage.as_ref().unwrap().matches(&base, &next));
        assert_eq!(next.damage.as_ref().unwrap().base_revision, 1);
    }

    #[test]
    fn an_exclusively_owned_base_reuses_its_allocation_after_leaving_the_pool() {
        let pool = FramePool::default();
        let mut frames = DeltaFrames::new(key());
        let base = frames
            .apply(
                key(),
                DeltaHeader::parse(&full()).unwrap(),
                vec![0; 24],
                1,
                &pool,
            )
            .unwrap()
            .unwrap();
        let pointer = base.rgba.as_ptr();
        pool.remember(base.clone());
        drop(base);
        let next = frames
            .apply(
                key(),
                DeltaHeader::parse(&patch(2, 1)).unwrap(),
                vec![9; 8],
                2,
                &pool,
            )
            .unwrap()
            .unwrap();
        assert_eq!(next.rgba.as_ptr(), pointer);
    }

    #[test]
    fn stale_bases_generations_and_payloads_never_change_the_current_reference() {
        let pool = FramePool::default();
        let mut frames = DeltaFrames::new(key());
        let base = frames
            .apply(
                key(),
                DeltaHeader::parse(&full()).unwrap(),
                vec![17; 24],
                1,
                &pool,
            )
            .unwrap()
            .unwrap();
        for (session, wire, payload) in [
            (key(), patch(3, 2), vec![9; 8]),
            (
                SessionKey {
                    generation: 4,
                    ..key()
                },
                patch(2, 1),
                vec![9; 8],
            ),
            (key(), patch(2, 1), vec![9; 7]),
            (key(), full(), vec![9; 24]),
        ] {
            assert!(frames
                .apply(
                    session,
                    DeltaHeader::parse(&wire).unwrap(),
                    payload,
                    2,
                    &pool
                )
                .is_err());
            assert_eq!(frames.frame_id(), Some(1));
            assert_eq!(base.rgba, [17; 24]);
        }
    }

    #[test]
    fn headers_reject_overlaps_out_of_bounds_overflows_and_incomplete_full_frames() {
        for rects in [
            json!([{"x":0,"y":0,"width":2,"height":1},{"x":1,"y":0,"width":1,"height":1}]),
            json!([{"x":3,"y":0,"width":1,"height":1}]),
            json!([{"x":4294967295u64,"y":0,"width":2,"height":1}]),
            json!([{"x":0,"y":0,"width":0,"height":1}]),
            Value::Array(vec![json!({"x":0,"y":0,"width":1,"height":1}); 17]),
        ] {
            assert!(DeltaHeader::parse(&header(2, Some(1), rects, 4)).is_err());
        }
        assert!(DeltaHeader::parse(&header(1, None, json!([]), 0)).is_err());
        let mut invalid = full();
        invalid["width"] = json!(4097);
        assert!(DeltaHeader::parse(&invalid).is_err());
        let mut invalid = full();
        invalid["byte_len"] = json!(23);
        assert!(DeltaHeader::parse(&invalid).is_err());
    }
}
