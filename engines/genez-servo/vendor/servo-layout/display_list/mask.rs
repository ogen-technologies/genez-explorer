/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! CSS URL masks reuse the image cache and the compositor's image clips.
//! The source texture stays in its native format at every device scale.

use app_units::Au;
use pixels::CorsStatus;
use servo_url::ServoUrl;
use style::computed_values::mask_clip::single_value::T as Clip;
use style::computed_values::mask_composite::single_value::T as Composite;
use style::computed_values::mask_mode::single_value::T as Mode;
use style::computed_values::mask_origin::single_value::T as Origin;
use style::properties::ComputedValues;
use style::values::computed::background::BackgroundSize;
use style::values::computed::image::Gradient;
use style::values::computed::image::Image;
use style::values::generics::image::GradientItem;
use webrender_api::units::{DeviceIntSize, LayoutRect, LayoutVector2D};
use webrender_api::{ClipChainId, ClipMode, ComplexClipRegion, FillRule, ImageMask, SpatialId};

use super::background::get_cyclic;
use super::{
    BuilderForBoxFragment, DisplayListBuilder, NaturalSizes, ResolvedImage, ToWebRender,
    background, offset_radii,
};

/// Two fully opaque fills clipped to nested CSS boxes reduce to a pair of
/// geometric clips. Keep the animated content inside them on the GPU.
fn opaque_gradient(style: &ComputedValues, image: &Image) -> bool {
    let Image::Gradient(gradient) = image else {
        return false;
    };
    match &**gradient {
        Gradient::Linear { items, .. } | Gradient::Radial { items, .. } => {
            items.iter().all(|item| match item {
                GradientItem::SimpleColorStop(color)
                | GradientItem::ComplexColorStop { color, .. } => {
                    style.resolve_color(color).alpha == 1.
                }
                GradientItem::InterpolationHint(_) => true,
            })
        }
        _ => false,
    }
}

fn layer_clip(
    geometry: &BuilderForBoxFragment<'_>,
    clip: &Clip,
    mode: ClipMode,
) -> ComplexClipRegion {
    let radius = geometry.border_radius();
    let fragment = geometry.fragment;
    let (rect, radii) = match clip {
        Clip::BorderBox | Clip::BorderArea => (geometry.border_rect, radius),
        Clip::PaddingBox => (
            *geometry.padding_rect(),
            offset_radii(radius, -fragment.border.to_webrender()),
        ),
        Clip::ContentBox => (
            *geometry.content_rect(),
            offset_radii(radius, -(fragment.border + fragment.padding).to_webrender()),
        ),
    };
    ComplexClipRegion { rect, radii, mode }
}

impl DisplayListBuilder<'_> {
    pub(super) fn image_mask_clip(
        &mut self,
        geometry: &BuilderForBoxFragment<'_>,
        spatial: SpatialId,
        parent: Option<ClipChainId>,
    ) -> Option<ClipChainId> {
        let style = geometry.fragment.style();
        let svg = style.get_svg();
        if svg
            .mask_mode
            .0
            .iter()
            .any(|mode| matches!(mode, Mode::Luminance))
        {
            return parent;
        }
        if svg.mask_image.0.len() == 2 {
            if !svg
                .mask_image
                .0
                .iter()
                .all(|image| opaque_gradient(style, image))
                || !svg
                    .mask_size
                    .0
                    .iter()
                    .all(|size| *size == BackgroundSize::auto())
            {
                return parent;
            }
            // With auto sizing a gradient covers its positioning area. Avoid
            // assuming that a smaller, non-repeating fill covers a larger clip.
            for i in 0..2 {
                let origin = get_cyclic(&svg.mask_origin.0, i);
                let clip = get_cyclic(&svg.mask_clip.0, i);
                if !matches!(
                    (origin, clip),
                    (Origin::BorderBox, _)
                        | (Origin::PaddingBox, Clip::PaddingBox | Clip::ContentBox)
                        | (Origin::ContentBox, Clip::ContentBox)
                ) {
                    return parent;
                }
            }
            let mut first = layer_clip(geometry, get_cyclic(&svg.mask_clip.0, 0), ClipMode::Clip);
            let mut second = layer_clip(geometry, get_cyclic(&svg.mask_clip.0, 1), ClipMode::Clip);
            let op = get_cyclic(&svg.mask_composite.0, 0);
            let exclude = matches!(op, Composite::Exclude | Composite::Subtract);
            if !matches!(op, Composite::Subtract) && second.rect.contains_box(&first.rect) {
                std::mem::swap(&mut first, &mut second);
            }
            if matches!(op, Composite::Intersect) {
                first = second;
            }
            let outer = self.wr().define_clip_rounded_rect(spatial, first);
            if !exclude || second.rect.is_empty() {
                return Some(self.wr().define_clip_chain(parent, [outer]));
            }
            second.mode = ClipMode::ClipOut;
            let inner = self.wr().define_clip_rounded_rect(spatial, second);
            return Some(self.wr().define_clip_chain(parent, [outer, inner]));
        }
        let Some((mask, bounds)) = self.resolve_mask(geometry) else {
            // A pending, blocked or failed URL contributes transparent black.
            // Never flash the element's unmasked background during loading.
            let empty = self.wr().define_clip_rect(spatial, LayoutRect::zero());
            return Some(self.wr().define_clip_chain(parent, [empty]));
        };
        let rect = self.wr().define_clip_rect(spatial, bounds);
        let image = self
            .wr()
            .define_clip_image_mask(spatial, mask, &[], FillRule::Nonzero);
        Some(self.wr().define_clip_chain(parent, [rect, image]))
    }

    fn resolve_mask(
        &self,
        geometry: &BuilderForBoxFragment<'_>,
    ) -> Option<(ImageMask, LayoutRect)> {
        let style = geometry.fragment.style();
        let svg = style.get_svg();
        let source = svg.mask_image.0.first()?;
        let Image::Url(url) = source else { return None };
        let url: ServoUrl = url.url()?.clone().into();
        // This cache uses ordinary CSS image requests. Until it supports a
        // separate anonymous CORS request, never fetch a foreign mask as a
        // background. Also check the final response after redirects.
        if url.scheme() != "data" && url.origin() != self.image_resolver.origin {
            return None;
        }
        let node = geometry.fragment.base.tag.map(|tag| tag.node);
        let ResolvedImage::Image { image, size } =
            self.image_resolver.resolve_image(node, source).ok()?
        else {
            return None;
        };
        if image.cors_status() != CorsStatus::Safe {
            return None;
        }
        let origin = match svg.mask_origin.0.first()? {
            Origin::BorderBox => geometry.border_rect,
            Origin::PaddingBox => *geometry.padding_rect(),
            Origin::ContentBox => *geometry.content_rect(),
        };
        let bounds = match svg.mask_clip.0.first()? {
            Clip::BorderBox | Clip::BorderArea => geometry.border_rect,
            Clip::PaddingBox => *geometry.padding_rect(),
            Clip::ContentBox => *geometry.content_rect(),
        };
        if origin.is_empty() || bounds.is_empty() {
            return None;
        }
        let tile = background::image_layer_size(
            origin,
            svg.mask_size.0.first()?,
            NaturalSizes::from_width_and_height(size.width, size.height),
        );
        if !(tile.width > 0.
            && tile.height > 0.
            && tile.width.is_finite()
            && tile.height.is_finite())
        {
            return None;
        }
        let free = origin.size() - tile;
        let offset = LayoutVector2D::new(
            svg.mask_position_x
                .0
                .first()?
                .to_used_value(Au::from_f32_px(free.width))
                .to_f32_px(),
            svg.mask_position_y
                .0
                .first()?
                .to_used_value(Au::from_f32_px(free.height))
                .to_f32_px(),
        );
        let rect = LayoutRect::from_origin_and_size(origin.min + offset, tile);
        let bounds = bounds.intersection(&rect)?;
        let scale = self.device_pixel_ratio.get();
        let raster_size = DeviceIntSize::new(
            (tile.width * scale).round().clamp(1., 4096.) as i32,
            (tile.height * scale).round().clamp(1., 4096.) as i32,
        );
        let image = self
            .image_resolver
            .image_key_from_cached_image(&image, raster_size, node)?;
        Some((ImageMask { image, rect }, bounds))
    }
}
