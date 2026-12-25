//! Deterministic offscreen captures of the actual egui meshes and texture atlas.
//! This adapter is only used by the preview command, never by the live renderer.
use std::{collections::HashMap, path::Path};

use eframe::egui::{
    self,
    epaint::{ClippedPrimitive, ImageData, Primitive, Vertex},
    Color32, TextureFilter, TextureId, TextureOptions, TextureWrapMode,
};

const MAX_PIXELS: usize = 16 * 1024 * 1024;
const MAX_TEXTURE_PIXELS: usize = 64 * 1024 * 1024;

struct Texture {
    size: [usize; 2],
    pixels: Vec<Color32>,
    options: TextureOptions,
}

#[derive(Default)]
pub struct PreviewRenderer {
    textures: HashMap<TextureId, Texture>,
}

impl PreviewRenderer {
    /// Consume every warmup frame with `None`, then pass `Some(path)` for the
    /// frame to capture. Texture patches are kept across frames, just as in the
    /// window renderer; texture frees happen after that frame has been painted.
    pub fn write(
        &mut self,
        ctx: &egui::Context,
        output: egui::FullOutput,
        size: [u32; 2],
        path: Option<&Path>,
    ) -> Result<(), String> {
        let egui::FullOutput {
            shapes,
            pixels_per_point,
            textures_delta,
            ..
        } = output;
        self.apply_textures(&textures_delta)?;
        let result = if let Some(path) = path {
            if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
                return Err("Échelle invalide pour la capture egui.".into());
            }
            let primitives = ctx.tessellate(shapes, pixels_per_point);
            self.render(&primitives, size, pixels_per_point)
                .and_then(|image| {
                    image
                        .save_with_format(path, image::ImageFormat::Png)
                        .map_err(|error| format!("Écriture de la capture PNG impossible : {error}"))
                })
        } else {
            Ok(())
        };
        for id in textures_delta.free {
            self.textures.remove(&id);
        }
        result
    }

    fn apply_textures(&mut self, delta: &egui::TexturesDelta) -> Result<(), String> {
        for (id, update) in &delta.set {
            let size = update.image.size();
            let count = checked_pixels(size, MAX_TEXTURE_PIXELS)?;
            let pixels: Vec<Color32> = match &update.image {
                ImageData::Color(image) => image.pixels.clone(),
                ImageData::Font(image) => image.srgba_pixels(None).collect(),
            };
            if pixels.len() != count {
                return Err("Texture egui incomplète dans la capture.".into());
            }
            if let Some([x, y]) = update.pos {
                let texture = self
                    .textures
                    .get_mut(id)
                    .ok_or("Patch egui reçu sans texture initiale.")?;
                if x.checked_add(size[0])
                    .is_none_or(|end| end > texture.size[0])
                    || y.checked_add(size[1])
                        .is_none_or(|end| end > texture.size[1])
                {
                    return Err("Patch egui hors des limites de sa texture.".into());
                }
                for row in 0..size[1] {
                    let destination = (y + row) * texture.size[0] + x;
                    texture.pixels[destination..destination + size[0]]
                        .copy_from_slice(&pixels[row * size[0]..(row + 1) * size[0]]);
                }
                texture.options = update.options;
            } else {
                let other_pixels = self
                    .textures
                    .iter()
                    .filter(|(other, _)| *other != id)
                    .map(|(_, texture)| texture.pixels.len())
                    .sum::<usize>();
                if other_pixels.saturating_add(count) > MAX_TEXTURE_PIXELS {
                    return Err("Budget des textures de capture dépassé.".into());
                }
                self.textures.insert(
                    *id,
                    Texture {
                        size,
                        pixels,
                        options: update.options,
                    },
                );
            }
        }
        Ok(())
    }

    fn render(
        &self,
        primitives: &[ClippedPrimitive],
        size: [u32; 2],
        pixels_per_point: f32,
    ) -> Result<image::RgbaImage, String> {
        let count = checked_pixels([size[0] as usize, size[1] as usize], MAX_PIXELS)?;
        let mut pixels = vec![[0_u8; 4]; count];
        for primitive in primitives {
            let Primitive::Mesh(mesh) = &primitive.primitive else {
                return Err("La capture CPU ne peut pas reproduire un callback GPU.".into());
            };
            if !mesh.is_valid() || mesh.indices.len() % 3 != 0 {
                return Err("Maillage egui invalide dans la capture.".into());
            }
            let texture = self
                .textures
                .get(&mesh.texture_id)
                .ok_or("Texture egui absente de la capture.")?;
            let clip = primitive.clip_rect;
            let clip = [
                (clip.min.x * pixels_per_point)
                    .round()
                    .clamp(0.0, size[0] as f32) as u32,
                (clip.min.y * pixels_per_point)
                    .round()
                    .clamp(0.0, size[1] as f32) as u32,
                (clip.max.x * pixels_per_point)
                    .round()
                    .clamp(0.0, size[0] as f32) as u32,
                (clip.max.y * pixels_per_point)
                    .round()
                    .clamp(0.0, size[1] as f32) as u32,
            ];
            if clip[0] >= clip[2] || clip[1] >= clip[3] {
                continue;
            }
            for indices in mesh.indices.as_chunks::<3>().0 {
                let vertices = [
                    mesh.vertices[indices[0] as usize],
                    mesh.vertices[indices[1] as usize],
                    mesh.vertices[indices[2] as usize],
                ];
                raster_triangle(
                    &mut pixels,
                    size[0] as usize,
                    vertices,
                    texture,
                    clip,
                    pixels_per_point,
                );
            }
        }
        // PNG stores straight alpha; epaint colors and the blending buffer use
        // premultiplied alpha. Opaque pixels need no conversion.
        let mut rgba = Vec::with_capacity(count * 4);
        for pixel in pixels {
            let [r, g, b, a] = pixel;
            if a > 0 && a < 255 {
                let straight = |channel: u8| {
                    ((u32::from(channel) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8
                };
                rgba.extend_from_slice(&[straight(r), straight(g), straight(b), a]);
            } else {
                rgba.extend_from_slice(&pixel);
            }
        }
        image::RgbaImage::from_raw(size[0], size[1], rgba)
            .ok_or_else(|| "Dimensions invalides pour le PNG de capture.".into())
    }
}

fn checked_pixels(size: [usize; 2], limit: usize) -> Result<usize, String> {
    size[0]
        .checked_mul(size[1])
        .filter(|&count| size[0] > 0 && size[1] > 0 && count <= limit)
        .ok_or_else(|| "Dimensions de capture ou de texture trop grandes.".into())
}

fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

fn top_left(a: [f32; 2], b: [f32; 2]) -> bool {
    let dy = b[1] - a[1];
    dy < 0.0 || (dy == 0.0 && b[0] > a[0])
}

fn raster_triangle(
    pixels: &mut [[u8; 4]],
    width: usize,
    mut vertices: [Vertex; 3],
    texture: &Texture,
    clip: [u32; 4],
    scale: f32,
) {
    let mut points = vertices.map(|vertex| [vertex.pos.x * scale, vertex.pos.y * scale]);
    if !points
        .iter()
        .flatten()
        .all(|coordinate| coordinate.is_finite())
    {
        return;
    }
    let mut area = edge(points[0], points[1], points[2]);
    if area.abs() < 0.00001 {
        return;
    }
    if area < 0.0 {
        vertices.swap(1, 2);
        points.swap(1, 2);
        area = -area;
    }
    let min_x = points
        .iter()
        .map(|point| point[0])
        .fold(f32::INFINITY, f32::min);
    let min_y = points
        .iter()
        .map(|point| point[1])
        .fold(f32::INFINITY, f32::min);
    let max_x = points
        .iter()
        .map(|point| point[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = points
        .iter()
        .map(|point| point[1])
        .fold(f32::NEG_INFINITY, f32::max);
    let x0 = min_x.floor().max(clip[0] as f32) as u32;
    let y0 = min_y.floor().max(clip[1] as f32) as u32;
    let x1 = max_x.ceil().min(clip[2] as f32).max(0.0) as u32;
    let y1 = max_y.ceil().min(clip[3] as f32).max(0.0) as u32;
    let colors = vertices.map(|vertex| vertex.color.to_array().map(f32::from));
    let inclusive = [
        top_left(points[1], points[2]),
        top_left(points[2], points[0]),
        top_left(points[0], points[1]),
    ];
    for y in y0..y1 {
        for x in x0..x1 {
            let point = [x as f32 + 0.5, y as f32 + 0.5];
            let edges = [
                edge(points[1], points[2], point),
                edge(points[2], points[0], point),
                edge(points[0], points[1], point),
            ];
            if edges
                .iter()
                .zip(inclusive)
                .any(|(&value, include)| value < 0.0 || (value == 0.0 && !include))
            {
                continue;
            }
            let weights = edges.map(|value| value / area);
            let uv = [
                weights[0] * vertices[0].uv.x
                    + weights[1] * vertices[1].uv.x
                    + weights[2] * vertices[2].uv.x,
                weights[0] * vertices[0].uv.y
                    + weights[1] * vertices[1].uv.y
                    + weights[2] * vertices[2].uv.y,
            ];
            let texel = sample(texture, uv);
            let source: [f32; 4] = std::array::from_fn(|channel| {
                (weights[0] * colors[0][channel]
                    + weights[1] * colors[1][channel]
                    + weights[2] * colors[2][channel])
                    * texel[channel]
                    / 255.0
            });
            let destination = &mut pixels[y as usize * width + x as usize];
            let remaining = 1.0 - source[3] / 255.0;
            for channel in 0..4 {
                destination[channel] = (source[channel]
                    + f32::from(destination[channel]) * remaining)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn sample(texture: &Texture, uv: [f32; 2]) -> [f32; 4] {
    let wrap = |value: f32| match texture.options.wrap_mode {
        TextureWrapMode::ClampToEdge => value.clamp(0.0, 1.0),
        TextureWrapMode::Repeat => value.rem_euclid(1.0),
        TextureWrapMode::MirroredRepeat => {
            let value = value.rem_euclid(2.0);
            if value > 1.0 {
                2.0 - value
            } else {
                value
            }
        }
    };
    let u = wrap(uv[0]);
    let v = wrap(uv[1]);
    let texel = |x: i64, y: i64| {
        let coordinate = |value: i64, length: usize| match texture.options.wrap_mode {
            TextureWrapMode::ClampToEdge => value.clamp(0, length as i64 - 1) as usize,
            TextureWrapMode::Repeat => value.rem_euclid(length as i64) as usize,
            TextureWrapMode::MirroredRepeat => {
                let value = value.rem_euclid(length as i64 * 2);
                if value >= length as i64 {
                    (length as i64 * 2 - value - 1) as usize
                } else {
                    value as usize
                }
            }
        };
        texture.pixels
            [coordinate(y, texture.size[1]) * texture.size[0] + coordinate(x, texture.size[0])]
        .to_array()
        .map(f32::from)
    };
    if texture.options.magnification == TextureFilter::Nearest
        && texture.options.minification == TextureFilter::Nearest
    {
        return texel(
            (u * texture.size[0] as f32).floor() as i64,
            (v * texture.size[1] as f32).floor() as i64,
        );
    }
    let x = u * texture.size[0] as f32 - 0.5;
    let y = v * texture.size[1] as f32 - 0.5;
    let tx = x - x.floor();
    let ty = y - y.floor();
    let samples = [
        texel(x.floor() as i64, y.floor() as i64),
        texel(x.floor() as i64 + 1, y.floor() as i64),
        texel(x.floor() as i64, y.floor() as i64 + 1),
        texel(x.floor() as i64 + 1, y.floor() as i64 + 1),
    ];
    std::array::from_fn(|channel| {
        (samples[0][channel] * (1.0 - tx) + samples[1][channel] * tx) * (1.0 - ty)
            + (samples[2][channel] * (1.0 - tx) + samples[3][channel] * tx) * ty
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_edges_blend_once_and_clipping_is_applied() {
        let mut preview = PreviewRenderer::default();
        preview.textures.insert(
            TextureId::Managed(0),
            Texture {
                size: [1, 1],
                pixels: vec![Color32::WHITE],
                options: TextureOptions::LINEAR,
            },
        );
        let mut mesh = egui::epaint::Mesh::default();
        mesh.add_colored_rect(
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(4.0, 4.0)),
            Color32::from_rgba_premultiplied(64, 0, 0, 128),
        );
        let image = preview
            .render(
                &[ClippedPrimitive {
                    clip_rect: egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(4.0, 4.0)),
                    primitive: Primitive::Mesh(mesh),
                }],
                [4, 4],
                1.0,
            )
            .unwrap();
        for y in 0..4 {
            assert_eq!(image.get_pixel(0, y).0, [0, 0, 0, 0]);
            for x in 1..4 {
                // In particular, pixels on the shared diagonal must not get
                // composited twice (which would raise their alpha to 192).
                assert_eq!(image.get_pixel(x, y).0, [128, 0, 0, 128]);
            }
        }
    }

    #[test]
    fn texture_patches_are_retained_and_out_of_bounds_updates_fail() {
        let mut preview = PreviewRenderer::default();
        let id = TextureId::Managed(7);
        let mut delta = egui::TexturesDelta::default();
        delta.set.push((
            id,
            egui::epaint::ImageDelta::full(
                egui::ColorImage::new([2, 2], Color32::BLACK),
                TextureOptions::NEAREST,
            ),
        ));
        preview.apply_textures(&delta).unwrap();
        delta.set[0].1 = egui::epaint::ImageDelta::partial(
            [1, 0],
            egui::ColorImage::new([1, 1], Color32::RED),
            TextureOptions::NEAREST,
        );
        preview.apply_textures(&delta).unwrap();
        let texture = &preview.textures[&id];
        assert_eq!(sample(texture, [0.75, 0.25]), [255.0, 0.0, 0.0, 255.0]);
        assert_eq!(sample(texture, [0.25, 0.25]), [0.0, 0.0, 0.0, 255.0]);
        delta.set[0].1.pos = Some([2, 0]);
        assert!(preview.apply_textures(&delta).is_err());
    }
}
