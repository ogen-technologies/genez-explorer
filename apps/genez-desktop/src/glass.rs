//! Region-only frosted glass from already presented page surfaces. No GPU
//! readback, additional page capture, page mutation or background worker.

use eframe::egui::{self, Color32, Rect};
use genez_application::{PageSurface, SessionKey};

use crate::theme;

const REFRESH_SECONDS: f64 = 1.0 / 15.0;
const SAMPLE_STEP: f32 = 6.0;
const MAX_WIDTH: usize = 96;
const MAX_HEIGHT: usize = 240;

#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    session: SessionKey,
    width: u32,
    height: u32,
    crop: Rect,
    background: Color32,
}

#[derive(Default)]
pub(super) struct GlassBackdrop {
    texture: Option<egui::TextureHandle>,
    geometry: Option<Geometry>,
    revision: Option<u64>,
    updated_at: f64,
    #[cfg(test)]
    updates: usize,
}

impl GlassBackdrop {
    pub fn clear(&mut self) {
        self.texture = None;
        self.geometry = None;
        self.revision = None;
    }

    pub fn paint_surface(
        &mut self,
        ui: &egui::Ui,
        surface: Option<&PageSurface>,
        session: Option<SessionKey>,
        page: Rect,
        panel: Rect,
        corners: egui::CornerRadius,
    ) {
        let visible = panel.intersect(ui.clip_rect());
        if !visible.is_positive() || ui.opacity() <= 0. {
            return;
        }
        let painter = ui.painter().with_clip_rect(visible);
        let colors = theme::colors(ui.ctx());
        if theme::performance_mode(ui.ctx()) {
            self.clear();
            painter.rect_filled(visible, corners, colors.panel);
            return;
        }

        // The layout owns the silhouette. Use it for every layer, regardless
        // of whether the current tab has a CPU frame, a GPU surface or neither.
        let tint = colors.panel.gamma_multiply(0.86);
        // Composite the blur under the tint as one fading surface. For panel
        // opacity p and tint t, source-over leaves (1 - p*t) of the blur
        // visible. Its contribution must be p*(1 - t), even mid-transition.
        let p = painter.opacity();
        let t = f32::from(tint.a()) / 255.;
        let mut blur = painter.clone();
        blur.set_opacity(p * (1. - t) / (1. - p * t));
        // Below half a color step the result is invisible. Avoid the texture
        // update or 25-sample GL pass at the very end of a transition.
        let draw_blur = blur.opacity() >= 0.5 / 255.;
        let fill = match (surface, session) {
            (Some(PageSurface::External(frame)), Some(session)) => {
                self.clear();
                if draw_blur {
                    if let Err(message) = crate::gpu::paint(
                        &blur,
                        session.tab,
                        frame.clone(),
                        page,
                        visible,
                        12.0,
                        corners,
                    ) {
                        genez_infrastructure::gpu_presentation::fail_external(
                            session.tab,
                            frame.epoch,
                            message,
                        );
                    }
                }
                tint
            }
            (Some(frame), Some(session)) if page.is_positive() && frame.is_valid() => {
                if draw_blur {
                    self.update_texture(ui.ctx(), frame, session, page, panel, colors.background);
                    if let Some(texture) = &self.texture {
                        blur.add(
                            egui::epaint::RectShape::filled(visible, corners, Color32::WHITE)
                                .with_texture(texture.id(), relative_rect(visible, panel)),
                        );
                    }
                }
                tint
            }
            _ => {
                // Home, loading or a missing frame must not retain site pixels.
                self.clear();
                colors.panel.gamma_multiply(0.94)
            }
        };
        painter.rect_filled(visible, corners, fill);
    }

    fn update_texture(
        &mut self,
        ctx: &egui::Context,
        frame: &PageSurface,
        session: SessionKey,
        page: Rect,
        panel: Rect,
        background: Color32,
    ) {
        let crop = relative_rect(panel, page);
        let geometry = Geometry {
            session,
            width: frame.width(),
            height: frame.height(),
            crop,
            background,
        };
        let now = ctx.input(|input| input.time);
        let geometry_changed = self.geometry != Some(geometry);
        let frame_changed = self.revision != Some(frame.revision());
        if geometry_changed || (frame_changed && now - self.updated_at >= REFRESH_SECONDS) {
            let size = [
                ((panel.width() / SAMPLE_STEP).ceil() as usize).clamp(1, MAX_WIDTH),
                ((panel.height() / SAMPLE_STEP).ceil() as usize).clamp(1, MAX_HEIGHT),
            ];
            let image = blurred_region(frame, crop, size, background);
            if let Some(texture) = &mut self.texture {
                texture.set(image, egui::TextureOptions::LINEAR);
            } else {
                self.texture = Some(ctx.load_texture(
                    "genez-module-frosted-region",
                    image,
                    egui::TextureOptions::LINEAR,
                ));
            }
            self.geometry = Some(geometry);
            self.revision = Some(frame.revision());
            self.updated_at = now;
            #[cfg(test)]
            {
                self.updates += 1;
            }
        } else if frame_changed {
            // One deadline only for a pending newer image. A stationary
            // page and a closed panel never start an animation timer.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                (REFRESH_SECONDS - (now - self.updated_at)).max(0.001),
            ));
        }
    }
}

// A docked panel can extend beyond the page. Preserve that offset when
// sampling, and crop its cached texture during the opening animation.
fn relative_rect(rect: Rect, source: Rect) -> Rect {
    Rect::from_min_max(
        ((rect.min - source.min) / source.size()).to_pos2(),
        ((rect.max - source.min) / source.size()).to_pos2(),
    )
}

fn blurred_region(
    frame: &PageSurface,
    crop: Rect,
    size: [usize; 2],
    background: Color32,
) -> egui::ColorImage {
    let [width, height] = size;
    let mut pixels = vec![[0_u8; 4]; width * height];
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0_u32; 3];
            // Four taps per reduced pixel prevent sharp sampling noise while
            // keeping the work bounded even for a 4K or larger web frame.
            for (offset_x, offset_y) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let source_x = crop.left() + (x as f32 + offset_x) / width as f32 * crop.width();
                let source_y = crop.top() + (y as f32 + offset_y) / height as f32 * crop.height();
                if !(0.0..1.0).contains(&source_x) || !(0.0..1.0).contains(&source_y) {
                    // The fixed rail is outside the page viewport. Keep that
                    // native background instead of stretching site pixels into it.
                    for channel in 0..3 {
                        sum[channel] += u32::from(background[channel]);
                    }
                    continue;
                }
                let px = (source_x * frame.width() as f32).clamp(0.0, (frame.width() - 1) as f32)
                    as usize;
                let py = (source_y * frame.height() as f32).clamp(0.0, (frame.height() - 1) as f32)
                    as usize;
                let index = (py * frame.width() as usize + px) * 4;
                let pixel = match frame {
                    PageSurface::Cpu(image) => &image.rgba[index..index + 4],
                    PageSurface::CpuTiled(image) => &image.run(px, py)[..4],
                    PageSurface::External(_) => unreachable!("GPU backdrop uses native sampling"),
                };
                let alpha = u32::from(pixel[3]);
                for channel in 0..3 {
                    sum[channel] += (u32::from(pixel[channel]) * alpha
                        + u32::from(background[channel]) * (255 - alpha)
                        + 127)
                        / 255;
                }
            }
            pixels[y * width + x] = [
                (sum[0] / 4) as u8,
                (sum[1] / 4) as u8,
                (sum[2] / 4) as u8,
                255,
            ];
        }
    }
    let mut scratch = pixels.clone();
    // Three separable box passes approximate a soft Gaussian on the small
    // region. At most 96x240 pixels, independent of the full page dimensions.
    for _ in 0..3 {
        box_pass(&pixels, &mut scratch, width, height, true);
        box_pass(&scratch, &mut pixels, width, height, false);
    }
    egui::ColorImage::from_rgba_unmultiplied(size, pixels.as_flattened())
}

fn box_pass(
    source: &[[u8; 4]],
    output: &mut [[u8; 4]],
    width: usize,
    height: usize,
    horizontal: bool,
) {
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0_u32; 3];
            for offset in -2..=2 {
                let sx = if horizontal {
                    (x as isize + offset).clamp(0, width as isize - 1) as usize
                } else {
                    x
                };
                let sy = if horizontal {
                    y
                } else {
                    (y as isize + offset).clamp(0, height as isize - 1) as usize
                };
                let sample = source[sy * width + sx];
                for channel in 0..3 {
                    sum[channel] += u32::from(sample[channel]);
                }
            }
            output[y * width + x] = [
                (sum[0] / 5) as u8,
                (sum[1] / 5) as u8,
                (sum[2] / 5) as u8,
                255,
            ];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::PageFrame;
    use std::sync::Arc;

    #[test]
    fn cache_reuses_static_pixels_bounds_updates_and_forgets_previous_sessions() {
        let ctx = egui::Context::default();
        let mut glass = GlassBackdrop::default();
        let page = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let panel = Rect::from_min_size(egui::pos2(12.0, 12.0), egui::vec2(384.0, 600.0));
        let first = Arc::new(PageFrame {
            width: 100,
            height: 70,
            rgba: vec![255; 100 * 70 * 4],
            revision: 1,
            damage: None,
        });
        let next = Arc::new(PageFrame {
            width: 100,
            height: 70,
            rgba: vec![127; 100 * 70 * 4],
            revision: 2,
            damage: None,
        });
        let session = SessionKey {
            tab: 1,
            generation: 1,
        };
        let draw = |glass: &mut GlassBackdrop, time, frame: Option<&Arc<PageFrame>>, session| {
            let surface = frame.cloned().map(PageSurface::Cpu);
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(page),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        glass.paint_surface(
                            ui,
                            surface.as_ref(),
                            session,
                            page,
                            panel,
                            egui::CornerRadius::same(12),
                        );
                    });
                },
            );
        };
        draw(&mut glass, 0.0, Some(&first), Some(session));
        let texture = glass.texture.as_ref().unwrap().id();
        draw(&mut glass, 0.01, Some(&first), Some(session));
        assert_eq!(glass.updates, 1, "A static page never rebuilds its glass");
        draw(&mut glass, 0.016, Some(&next), Some(session));
        assert_eq!(
            glass.updates, 1,
            "Animated frames respect the update budget"
        );
        draw(&mut glass, 0.09, Some(&next), Some(session));
        assert_eq!(glass.updates, 2);
        assert_eq!(glass.texture.as_ref().unwrap().id(), texture);
        draw(
            &mut glass,
            0.10,
            Some(&next),
            Some(SessionKey {
                generation: 2,
                ..session
            }),
        );
        assert_eq!(
            glass.updates, 3,
            "A new page cannot retain the previous page’s region"
        );
        draw(&mut glass, 0.11, None, None);
        assert!(glass.texture.is_none() && glass.geometry.is_none());
        theme::set_performance_mode(&ctx, true);
        draw(&mut glass, 0.12, Some(&first), Some(session));
        assert!(
            glass.texture.is_none(),
            "Opaque performance mode never samples a site"
        );
        assert_eq!(glass.updates, 3);
    }

    #[test]
    fn region_blur_preserves_flat_colour_and_composites_transparency() {
        let frame = PageFrame {
            width: 32,
            height: 32,
            rgba: [80, 120, 160, 255].repeat(32 * 32),
            revision: 1,
            damage: None,
        };
        let original = frame.rgba.clone();
        let frame = Arc::new(frame);
        let crop = Rect::from_min_max(egui::pos2(0.2, 0.3), egui::pos2(0.6, 0.9));
        let image = blurred_region(
            &PageSurface::Cpu(frame.clone()),
            crop,
            [8, 12],
            Color32::BLACK,
        );
        assert!(image
            .pixels
            .iter()
            .all(|pixel| *pixel == Color32::from_rgb(80, 120, 160)));
        assert_eq!(original, frame.rgba);
        let transparent = PageFrame {
            rgba: vec![0; 32 * 32 * 4],
            width: frame.width,
            height: frame.height,
            revision: frame.revision,
            damage: None,
        };
        let image = blurred_region(
            &PageSurface::Cpu(Arc::new(transparent)),
            crop,
            [8, 12],
            Color32::from_rgb(20, 40, 60),
        );
        assert!(image
            .pixels
            .iter()
            .all(|pixel| *pixel == Color32::from_rgb(20, 40, 60)));
    }

    #[test]
    fn a_joined_rail_outside_the_page_does_not_stretch_its_source_pixels() {
        let frame = PageFrame {
            width: 32,
            height: 32,
            rgba: [80, 120, 160, 255].repeat(32 * 32),
            revision: 1,
            damage: None,
        };
        let frame = Arc::new(frame);
        let background = Color32::from_rgb(10, 20, 30);
        let image = blurred_region(
            &PageSurface::Cpu(frame.clone()),
            Rect::from_min_max(egui::pos2(-1.0, 0.0), egui::pos2(1.0, 1.0)),
            [32, 32],
            background,
        );
        assert_eq!(image.pixels[16 * 32], background);
        assert_eq!(image.pixels[16 * 32 + 31], Color32::from_rgb(80, 120, 160));
        assert_eq!(&frame.rgba[..4], &[80, 120, 160, 255]);
    }

    #[test]
    fn region_blur_softens_real_edges() {
        let mut frame = PageFrame {
            width: 64,
            height: 64,
            rgba: vec![255; 64 * 64 * 4],
            revision: 1,
            damage: None,
        };
        for y in 0..64 {
            for x in 0..32 {
                frame.rgba[(y * 64 + x) * 4..(y * 64 + x) * 4 + 3].fill(0);
            }
        }
        let image = blurred_region(
            &PageSurface::Cpu(Arc::new(frame)),
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            [32, 32],
            Color32::BLACK,
        );
        assert!(image.pixels[16 * 32 + 15].r() > 0 && image.pixels[16 * 32 + 15].r() < 255);
        assert_eq!(image.pixels[16 * 32].r(), 0);
        assert_eq!(image.pixels[16 * 32 + 31].r(), 255);
    }

    #[test]
    fn revealing_the_rail_crops_the_cached_texture_without_stretching() {
        let bounds = Rect::from_min_size(egui::pos2(68.0, 100.0), egui::vec2(384.0, 500.0));
        let reveal = Rect::from_min_size(bounds.min, egui::vec2(96.0, bounds.height()));
        let uv = relative_rect(reveal, bounds);
        assert_eq!(uv.min, egui::Pos2::ZERO);
        assert_eq!(uv.max, egui::pos2(0.25, 1.0));
    }
}
