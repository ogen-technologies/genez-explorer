//! A single static field of contour lines. Only the current window geometry
//! is retained. The scene uses the font atlas white pixel, with no new texture.
use eframe::egui::{self, Color32, Mesh, Rect, Shape};
use std::sync::Arc;

use crate::theme;

#[derive(Clone, Copy, PartialEq)]
struct Key {
    bounds: Rect,
    axis: f32,
    scale: f32,
    colors: theme::Palette,
}

#[derive(Default)]
pub(super) struct Horizon(Option<(Key, Arc<Mesh>)>);

impl Horizon {
    pub fn paint(&mut self, ui: &egui::Ui, bounds: Rect, axis: f32, colors: theme::Palette) {
        let painter = ui
            .painter()
            .with_clip_rect(bounds.intersect(ui.clip_rect()));
        if theme::performance_mode(ui.ctx()) {
            self.0 = None;
            painter.rect_filled(bounds, 0., colors.background);
            return;
        }
        let key = Key {
            bounds,
            axis,
            scale: ui.ctx().pixels_per_point(),
            colors,
        };
        if self.0.as_ref().is_none_or(|(previous, _)| *previous != key) {
            self.0 = Some((key, Arc::new(draw(key))));
        }
        if let Some((_, mesh)) = &self.0 {
            painter.add(Shape::Mesh(mesh.clone()));
        }
    }
}

fn draw(key: Key) -> Mesh {
    let Key {
        bounds,
        axis,
        scale,
        colors,
    } = key;
    let mut mesh = Mesh::default();
    let dark = theme::relative_luminance(colors.background) < 0.18;
    let [sea, sky] = if dark {
        [
            Color32::from_rgb(63, 225, 203),
            Color32::from_rgb(119, 152, 254),
        ]
    } else {
        [
            Color32::from_rgb(4, 137, 140),
            Color32::from_rgb(73, 100, 185),
        ]
    };
    let tint = |color: Color32| color.lerp_to_gamma(colors.accent, 0.14);
    let sea = tint(sea);
    let sky = tint(sky);
    let height = bounds.height().clamp(360., 1050.);
    let width = bounds.width();
    let origin = bounds.left_top();
    let vignette = |x: f32, y: f32| {
        let distance = x * x + y * y;
        (1. - distance.min(1.)).powi(3)
    };

    // Soft light behind the crests and a much dimmer glow behind the mark.
    const COLUMNS: u32 = 34;
    const ROWS: u32 = 24;
    for row in 0..=ROWS {
        let y = bounds.height() * row as f32 / ROWS as f32;
        let v = (y - axis) / height;
        for col in 0..=COLUMNS {
            let u = col as f32 / COLUMNS as f32;
            let a = vignette((u - 0.07) / 0.44, (v + 0.09) / 0.53);
            let b = vignette((u - 0.95) / 0.42, (v + 0.12) / 0.57);
            let center = vignette((u - 0.49) / 0.57, (v + 0.22) / 0.65);
            let base = colors
                .background
                .lerp_to_gamma(colors.panel, 0.24 + 0.55 * center)
                .lerp_to_gamma(sea, a * 0.16)
                .lerp_to_gamma(sky, b * 0.18);
            mesh.colored_vertex(origin + egui::vec2(width * u, y), base);
            if col > 0 && row > 0 {
                let i = row * (COLUMNS + 1) + col;
                mesh.add_triangle(i - COLUMNS - 2, i - 1, i);
                mesh.add_triangle(i - COLUMNS - 2, i, i - COLUMNS - 1);
            }
        }
    }

    // Each line is a translucent strip with a one-pixel falloff on both
    // sides. The center stays clear at every aspect ratio.
    let samples = ((width / 16.).ceil() as u32).clamp(32, 90);
    let bands = if width >= 820. { 33 } else { 23 };
    for right in [false, true] {
        let side = if right { -1. } else { 1. };
        for band in 0..bands {
            let f = band as f32 / (bands - 1) as f32;
            let ink = if right {
                sky.lerp_to_gamma(sea, f * 0.44)
            } else {
                sea.lerp_to_gamma(sky, f * 0.62)
            };
            let mut last = None;
            for step in 0..=samples {
                let t = step as f32 / samples as f32;
                let x = t * width * 0.46;
                let phase = if right { 0.28 } else { -0.32 };
                let curve = (4.65 * t + f * 2.85 + phase).sin();
                let wave = (1. - t) * (0.23 * (f - 0.5) - 0.214 * curve)
                    - 0.09 * (3.4 * t + phase).sin()
                    + 0.015;
                let pos = egui::pos2(
                    if right { bounds.right() } else { bounds.left() } + side * x,
                    bounds.top() + axis + height * wave,
                );
                // Fade before the bookmark heading, including in compact windows.
                let fade = ((64. - height * wave) / 82.).clamp(0., 1.);
                let strength = (1. - t * t).powi(3) * (1. - f * 0.74) * fade;
                let opacity = strength * if dark { 0.60 } else { 0.44 };
                let radius = (0.62 + 0.68 / scale) * (1. - 0.26 * f);
                let i = mesh.vertices.len() as u32;
                mesh.colored_vertex(pos - egui::vec2(0., radius), Color32::TRANSPARENT);
                mesh.colored_vertex(pos, ink.gamma_multiply(opacity));
                mesh.colored_vertex(pos + egui::vec2(0., radius), Color32::TRANSPARENT);
                if let Some(j) = last {
                    mesh.add_triangle(j, j + 1, i);
                    mesh.add_triangle(i, j + 1, i + 1);
                    mesh.add_triangle(j + 1, j + 2, i + 1);
                    mesh.add_triangle(i + 1, j + 2, i + 2);
                }
                last = Some(i);
            }
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_backdrop_reuses_geometry_and_releases_it_in_performance_mode() {
        let ctx = egui::Context::default();
        let mut horizon = Horizon::default();
        let mut render = |axis| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    horizon.paint(ui, ui.max_rect(), axis, theme::colors(ctx));
                });
            });
            horizon.0.as_ref().map(|(_, mesh)| Arc::clone(mesh))
        };
        let first = render(120.).unwrap();
        assert!(first.is_valid() && !first.is_empty());
        assert!(Arc::ptr_eq(&first, &render(120.).unwrap()));
        assert!(!Arc::ptr_eq(&first, &render(130.).unwrap()));
        theme::set_performance_mode(&ctx, true);
        assert!(render(130.).is_none());
    }
}
