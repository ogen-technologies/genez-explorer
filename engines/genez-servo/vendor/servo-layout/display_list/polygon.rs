/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Small CSS polygons share a single-channel coverage texture within a
//! document. Its key excludes the element position, opacity and transform.

use paint_api::{CrossProcessPaintApi, SerializableImageData};
use servo_base::generic_channel::GenericSharedMemory;
use smallvec::SmallVec;
use style::values::computed::Length;
use style::values::computed::basic_shape::{BasicShape, ClipPath};
use style::values::generics::basic_shape::{FillRule, ShapeBox, ShapeGeometryBox};
use tiny_skia::{Mask, PathBuilder, Transform};
use webrender_api::units::{LayoutPoint, LayoutRect};
use webrender_api::{
    self as wr, ClipChainId, ImageDescriptorFlags, ImageFormat, ImageKey, SpatialId,
};

use super::{BuilderForBoxFragment, DisplayListBuilder};

const MAX_KEYS: usize = 128;
const MAX_BYTES: usize = 4 * 1024 * 1024;

type Points = SmallVec<[LayoutPoint; 8]>;

#[derive(PartialEq)]
struct Shape {
    width: u32,
    height: u32,
    even_odd: bool,
    points: Points,
}

struct Entry {
    shape: Shape,
    image: ImageKey,
    used: bool,
}

pub(crate) struct PolygonCache {
    paint: CrossProcessPaintApi,
    entries: Vec<Entry>,
    bytes: usize,
}

impl PolygonCache {
    pub(crate) fn new(paint: CrossProcessPaintApi) -> Self {
        Self {
            paint,
            entries: Vec::new(),
            bytes: 0,
        }
    }

    /// Retire old masks only after submitting the replacement display list.
    pub(crate) fn finish_frame(&mut self) {
        self.entries.retain_mut(|entry| {
            if std::mem::take(&mut entry.used) {
                return true;
            }
            self.paint.delete_image(entry.image);
            self.bytes -= (entry.shape.width * entry.shape.height) as usize;
            false
        });
    }

    fn image(
        &mut self,
        shape: Shape,
        allocate: impl FnOnce() -> Option<ImageKey>,
    ) -> Option<ImageKey> {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.shape == shape) {
            entry.used = true;
            return Some(entry.image);
        }
        let bytes = (shape.width * shape.height) as usize;
        if self.entries.len() >= MAX_KEYS || bytes > MAX_BYTES - self.bytes {
            return None;
        }
        let mut path = PathBuilder::new();
        let first = shape.points.first()?;
        path.move_to(first.x, first.y);
        for p in &shape.points[1..] {
            path.line_to(p.x, p.y);
        }
        path.close();
        let path = path.finish()?;
        let mut coverage = Mask::new(shape.width, shape.height)?;
        let rule = if shape.even_odd {
            tiny_skia::FillRule::EvenOdd
        } else {
            tiny_skia::FillRule::Winding
        };
        coverage.fill_path(&path, rule, true, Transform::identity());
        let image = allocate()?;
        let descriptor = wr::ImageDescriptor::new(
            shape.width as i32,
            shape.height as i32,
            ImageFormat::R8,
            ImageDescriptorFlags::empty(),
        );
        let data = SerializableImageData::Raw(GenericSharedMemory::from_bytes(coverage.data()));
        self.paint.add_image(image, descriptor, data, false);
        self.bytes += bytes;
        self.entries.push(Entry {
            shape,
            image,
            used: true,
        });
        Some(image)
    }
}

impl Drop for PolygonCache {
    fn drop(&mut self) {
        for entry in &self.entries {
            self.paint.delete_image(entry.image);
        }
    }
}

impl DisplayListBuilder<'_> {
    pub(super) fn polygon_clip(
        &mut self,
        geometry: &BuilderForBoxFragment<'_>,
        spatial: SpatialId,
        parent: Option<ClipChainId>,
    ) -> Option<ClipChainId> {
        let style = geometry.fragment.style();
        let ClipPath::Shape(shape, reference) = &style.get_svg().clip_path else {
            return parent;
        };
        let BasicShape::Polygon(polygon) = &**shape else {
            return parent;
        };
        let rect: LayoutRect = match reference {
            ShapeGeometryBox::ShapeBox(ShapeBox::ContentBox) => *geometry.content_rect(),
            ShapeGeometryBox::ShapeBox(ShapeBox::PaddingBox) => *geometry.padding_rect(),
            ShapeGeometryBox::ShapeBox(ShapeBox::MarginBox) => *geometry.margin_rect(),
            _ => geometry.border_rect,
        };
        if rect.is_empty()
            || !(3..=wr::POLYGON_CLIP_VERTEX_MAX).contains(&polygon.coordinates.len())
        {
            return parent;
        }
        let width = Length::new(rect.width());
        let height = Length::new(rect.height());
        let mut points = Points::with_capacity(polygon.coordinates.len());
        for p in polygon.coordinates.iter() {
            points.push(LayoutPoint::new(
                p.0.resolve(width).px(),
                p.1.resolve(height).px(),
            ));
        }
        // Keep subpixel edges on small icons. Bound memory and CPU cost on
        // extreme dimensions and do not send huge coordinates to the rasterizer.
        let scale = self.device_pixel_ratio.get();
        let dimension = |length: f32| (length * scale).ceil().clamp(16., 1024.) as u32;
        let w = dimension(rect.width()).next_multiple_of(4);
        let h = dimension(rect.height());
        let mut scaled = Points::with_capacity(points.len());
        for point in &points {
            let x = point.x / rect.width() * w as f32;
            let y = point.y / rect.height() * h as f32;
            if !x.is_finite() || !y.is_finite() || x.abs() > 32768. || y.abs() > 32768. {
                return parent;
            }
            scaled.push(LayoutPoint::new(x, y));
        }
        let even_odd = matches!(polygon.fill, FillRule::Evenodd);
        let shape = Shape {
            width: w,
            height: h,
            points: scaled,
            even_odd,
        };
        let Some(image) = self
            .polygons
            .image(shape, || self.image_resolver.image_cache.get_image_key())
        else {
            return parent;
        };
        let rule = if even_odd {
            wr::FillRule::Evenodd
        } else {
            wr::FillRule::Nonzero
        };
        let clip =
            self.wr()
                .define_clip_image_mask(spatial, wr::ImageMask { rect, image }, &points, rule);
        Some(self.wr().define_clip_chain(parent, [clip]))
    }
}
