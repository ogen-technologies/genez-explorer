//! Native Genez artwork. A single coverage texture serves both colours at each size.
use std::{
    cell::RefCell,
    sync::{Arc, LazyLock},
};

use eframe::egui::{self, Color32, ColorImage, Rect, TextureHandle, TextureOptions};
use image::{imageops, GrayImage, ImageFormat};

const ARTWORK_CACHE_LIMIT: usize = 4;
// The supplied GENEZ wordmark is a 600 × 144 viewport at (200, 24)
// in the 800 × 192 signature. Both layouts share its transparent margins.
const WORDMARK_SIZE: egui::Vec2 = egui::vec2(600.0, 144.0);
const WORDMARK_ASPECT: f32 = WORDMARK_SIZE.x / WORDMARK_SIZE.y;
static SYMBOL: LazyLock<GrayImage> =
    LazyLock::new(|| mask(include_bytes!("../assets/brand/symbol-mask.png")));
static WORDMARK: LazyLock<GrayImage> =
    LazyLock::new(|| mask(include_bytes!("../assets/brand/wordmark-mask.png")));

fn mask(bytes: &[u8]) -> GrayImage {
    image::load_from_memory_with_format(bytes, ImageFormat::Png)
        .expect("Bundled Genez coverage mask")
        .into_luma8()
}

/// The palette can be edited independently of the desktop's system theme.
/// This is the relative luminance where black and white have equal contrast.
fn ink(background: Color32) -> Color32 {
    if crate::theme::relative_luminance(background) > 0.179_128_78 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

fn decode_icon(bytes: &[u8]) -> Arc<egui::IconData> {
    let image = image::load_from_memory_with_format(bytes, ImageFormat::Png)
        .expect("Bundled Genez window icon")
        .into_rgba8();
    Arc::new(egui::IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

/// Window APIs take straight RGBA. Keep the two original PNG exports separate
/// from the premultiplied images used by egui.
pub(super) fn window_icon(background: Color32) -> Arc<egui::IconData> {
    static WHITE: LazyLock<Arc<egui::IconData>> =
        LazyLock::new(|| decode_icon(include_bytes!("../assets/brand/icon-white.png")));
    static BLACK: LazyLock<Arc<egui::IconData>> =
        LazyLock::new(|| decode_icon(include_bytes!("../assets/brand/icon-black.png")));
    if ink(background) == Color32::BLACK {
        Arc::clone(&BLACK)
    } else {
        Arc::clone(&WHITE)
    }
}

pub(super) fn update_window_icon(ctx: &egui::Context, previous: Color32, background: Color32) {
    if ink(previous) != ink(background) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(window_icon(background))));
    }
}

struct CachedTexture {
    size: [usize; 2],
    handle: TextureHandle,
}

#[derive(Default)]
struct TextureCache(RefCell<Vec<CachedTexture>>);

impl TextureCache {
    fn texture(
        &self,
        ctx: &egui::Context,
        source: &GrayImage,
        size: [usize; 2],
    ) -> egui::TextureId {
        let mut textures = self.0.borrow_mut();
        if let Some(last) = textures.last().filter(|entry| entry.size == size) {
            return last.handle.id();
        }
        if let Some(index) = textures.iter().position(|entry| entry.size == size) {
            textures[index..].rotate_left(1);
        } else {
            // Resample coverage alone. No RGB matte can bleed through the edges.
            let alpha = imageops::resize(
                source,
                size[0] as u32,
                size[1] as u32,
                imageops::FilterType::Triangle,
            );
            let image = ColorImage {
                size,
                // Both egui's GL backend and the CPU preview blend sRGB bytes.
                // Keep white coverage equal to alpha to avoid a bright fringe.
                pixels: alpha
                    .iter()
                    .map(|&a| Color32::from_rgba_premultiplied(a, a, a, a))
                    .collect(),
            };
            if textures.len() == ARTWORK_CACHE_LIMIT {
                textures.remove(0);
            }
            let handle = ctx.load_texture("genez-brand", image, TextureOptions::LINEAR);
            textures.push(CachedTexture { size, handle });
        }
        textures.last().expect("visible artwork").handle.id()
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, mask: &LazyLock<GrayImage>, background: Color32) {
        if !rect.is_positive() || !ui.is_rect_visible(rect) {
            return;
        }
        let scale = ui.ctx().pixels_per_point();
        let pixels = Rect::from_min_max((rect.min * scale).ceil(), (rect.max * scale).floor());
        if pixels.width() < 1.0 || pixels.height() < 1.0 {
            return;
        }
        let aspect = mask.width() as f32 / mask.height() as f32;
        // Fit to physical pixels before deciding which axis constrains the
        // drawing. A fractional row can otherwise cost several columns of text.
        let height = (pixels.width() / aspect).round().max(1.0);
        let physical = if height <= pixels.height() {
            egui::vec2(pixels.width(), height)
        } else {
            egui::vec2((pixels.height() * aspect).round().max(1.0), pixels.height())
        };
        let size = [physical.x as usize, physical.y as usize];
        let origin = (pixels.center() - physical * 0.5).round() / scale;
        ui.painter().image(
            self.texture(ui.ctx(), mask, size),
            Rect::from_min_size(origin, physical / scale),
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            ink(background),
        );
    }
}

#[derive(Default)]
pub(super) struct Branding {
    symbol: TextureCache,
    wordmark: TextureCache,
}

impl Branding {
    pub(super) fn paint_symbol(&self, ui: &egui::Ui, rect: Rect, background: Color32) {
        self.symbol.paint(ui, rect, &SYMBOL, background);
    }

    fn paint_wordmark(&self, ui: &egui::Ui, rect: Rect, background: Color32) {
        self.wordmark.paint(ui, rect, &WORDMARK, background);
    }

    /// Keep the symbol and lettering centered on the same vertical axis.
    pub(super) fn paint_stacked(&self, ui: &egui::Ui, rect: Rect, background: Color32) {
        const NAME_WIDTH: f32 = 30.0 * WORDMARK_ASPECT;
        let unit = (rect.height() / 100.0).min(rect.width() / NAME_WIDTH);
        let center = rect.center();
        let symbol = Rect::from_center_size(
            center - egui::vec2(0.0, 20.0 * unit),
            egui::Vec2::splat(60.0 * unit),
        );
        let name = Rect::from_center_size(
            center + egui::vec2(0.0, 35.0 * unit),
            egui::vec2(NAME_WIDTH, 30.0) * unit,
        );
        self.paint_symbol(ui, symbol, background);
        self.paint_wordmark(ui, name, background);
    }

    /// Keep the supplied horizontal layout in the small editor title bar.
    pub(super) fn paint_inline(&self, ui: &egui::Ui, rect: Rect, background: Color32) {
        let unit = (rect.width() / 800.0).min(rect.height() / 192.0);
        let center = rect.center();
        let symbol = Rect::from_center_size(
            center - egui::vec2(304.5 * unit, 0.0),
            egui::Vec2::splat(1024.0 / 6.0 * unit),
        );
        let name =
            Rect::from_center_size(center + egui::vec2(100.0 * unit, 0.0), WORDMARK_SIZE * unit);
        self.paint_symbol(ui, symbol, background);
        self.paint_wordmark(ui, name, background);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn palettes() -> [(&'static str, crate::theme::Palette, Color32); 2] {
        let gray = Color32::from_gray;
        let light = crate::theme::Palette {
            background: gray(248),
            panel: gray(242),
            card: Color32::WHITE,
            toolbar: gray(245),
            input: Color32::WHITE,
            hover: gray(228),
            pressed: gray(210),
            border: gray(180),
            border_subtle: gray(225),
            text: gray(18),
            muted: gray(75),
            disabled: gray(110),
            accent: gray(40),
            accent_text: Color32::WHITE,
            rail_selected: gray(232),
            rail_selected_text: gray(18),
            ..Default::default()
        };
        [
            ("dark", crate::theme::Palette::default(), Color32::WHITE),
            ("light", light, Color32::BLACK),
        ]
    }

    pub(crate) fn capture_dir(variable: &str) -> Option<std::path::PathBuf> {
        let directory = std::path::PathBuf::from(std::env::var_os(variable)?);
        std::fs::create_dir_all(&directory).unwrap();
        Some(directory)
    }

    pub(crate) fn painted_marks(output: &egui::FullOutput, ink: Color32) -> Vec<Rect> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                    assert!(mesh.vertices.iter().all(|v| v.color == ink));
                    let bounds = mesh.calc_bounds();
                    assert!(shape.clip_rect.expand(0.001).contains_rect(bounds));
                    Some(bounds)
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn assert_stacked(marks: &[Rect], center_x: f32, scale: f32) {
        let [symbol, name] = marks else {
            panic!("Expected exactly the symbol and lettering, got {marks:?}");
        };
        assert!((symbol.width() - symbol.height()).abs() < 0.01);
        assert!((name.height() - name.width() / WORDMARK_ASPECT).abs() * scale <= 0.63);
        assert!(symbol.bottom() < name.top());
        for rect in marks {
            assert!(
                (rect.center().x - center_x).abs() * scale <= 1.01,
                "{rect:?} vs {center_x}"
            );
        }
    }

    #[test]
    fn coverage_preserves_transparency_edges_and_the_original_aspects() {
        assert_eq!(SYMBOL.dimensions(), (384, 384));
        assert_eq!(WORDMARK.dimensions(), (800, 192));
        assert_eq!(
            WORDMARK.width() as f32 / WORDMARK.height() as f32,
            WORDMARK_ASPECT
        );
        for mask in [&*SYMBOL, &*WORDMARK] {
            assert!(mask.contains(&255));
            assert!(mask.iter().any(|&a| (1..255).contains(&a)));
            for (x, y, pixel) in mask.enumerate_pixels() {
                if x == 0 || y == 0 || x + 1 == mask.width() || y + 1 == mask.height() {
                    assert_eq!(pixel[0], 0);
                }
            }
        }
    }

    #[test]
    fn compact_profile_header_matches_the_supplied_horizontal_signature() {
        let ctx = egui::Context::default();
        let brand = Branding::default();
        let rect = Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(100.0, 24.0));
        for scale in [1.0, 1.25, 2.0] {
            ctx.set_pixels_per_point(scale);
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    brand.paint_inline(ui, rect, Color32::BLACK);
                });
            });
            let marks = painted_marks(&output, Color32::WHITE);
            let [symbol, name] = marks.as_slice() else {
                panic!("Missing horizontal signature");
            };
            assert!(rect.contains_rect(*symbol) && rect.contains_rect(*name));
            assert!(symbol.right() < name.left());
            assert!((symbol.center().y - name.center().y).abs() * scale <= 1.0);
            // The supplied signature places the lettering at (200, 24) in 800 × 192.
            let expected =
                Rect::from_min_size(rect.min + egui::vec2(25.0, 3.0), egui::vec2(75.0, 18.0));
            for (actual, target) in [(name.min, expected.min), (name.max, expected.max)] {
                assert!(((actual - target) * scale).abs().max_elem() <= 1.5);
            }
        }
    }

    #[test]
    fn icons_are_shared_straight_rgba_and_follow_the_palette() {
        for (background, expected) in [(Color32::WHITE, 0), (Color32::BLACK, 255)] {
            let icon = window_icon(background);
            assert!(Arc::ptr_eq(&icon, &window_icon(background)));
            assert_eq!((icon.width, icon.height), (128, 128));
            assert_eq!(icon.rgba.len(), 128 * 128 * 4);
            assert_eq!(icon.rgba[3], 0);
            let mut opaque = 0;
            for pixel in icon
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] == 255)
            {
                assert_eq!(&pixel[..3], &[expected; 3]);
                opaque += 1;
            }
            assert!(opaque > 4096);
        }
        let launcher = crate::startup::launcher_viewport();
        assert_eq!(launcher.icon.unwrap(), window_icon(crate::theme::BG));
    }

    #[test]
    fn theme_changes_reuse_both_textures_and_only_switch_the_icon_on_contrast_changes() {
        let ctx = egui::Context::default();
        let brand = Branding::default();
        let backgrounds = [
            (crate::theme::BG, Color32::WHITE, false),
            (Color32::WHITE, Color32::BLACK, true),
            (Color32::from_rgb(15, 220, 40), Color32::BLACK, false),
            (Color32::from_rgb(5, 15, 225), Color32::WHITE, true),
        ];
        for (index, (background, expected, switch)) in backgrounds.into_iter().enumerate() {
            let output = ctx.run(Default::default(), |ctx| {
                crate::theme::set_colors(
                    ctx,
                    crate::theme::Palette {
                        background,
                        ..Default::default()
                    },
                )
                .unwrap();
                egui::CentralPanel::default().show(ctx, |ui| {
                    let color = crate::theme::colors(ctx).background;
                    brand.paint_symbol(
                        ui,
                        Rect::from_min_size(egui::pos2(16.0, 16.0), egui::Vec2::splat(28.0)),
                        color,
                    );
                    brand.paint_wordmark(
                        ui,
                        Rect::from_min_size(egui::pos2(16.0, 60.0), egui::vec2(200.0, 48.0)),
                        color,
                    );
                });
            });
            for cache in [&brand.symbol, &brand.wordmark] {
                let textures = cache.0.borrow();
                assert_eq!(textures.len(), 1);
                let texture = textures[0].handle.id();
                let mesh = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Mesh(mesh) if mesh.texture_id == texture => Some(mesh),
                        _ => None,
                    })
                    .unwrap();
                assert!(mesh.vertices.iter().all(|v| v.color == expected));
                let upload = output
                    .textures_delta
                    .set
                    .iter()
                    .find(|(id, _)| *id == texture);
                assert_eq!(upload.is_some(), index == 0);
                if let Some((_, delta)) = upload {
                    let egui::ImageData::Color(image) = &delta.image else {
                        panic!("Expected an RGBA mask");
                    };
                    assert!(image
                        .pixels
                        .iter()
                        .all(|pixel| pixel.to_array() == [pixel.a(); 4]));
                }
            }
            let icons: Vec<_> = output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .filter_map(|command| match command {
                    egui::ViewportCommand::Icon(Some(icon)) => Some(icon),
                    _ => None,
                })
                .collect();
            assert_eq!(icons.len(), usize::from(switch));
            if switch {
                assert!(Arc::ptr_eq(icons[0], &window_icon(background)));
            }
        }
    }

    #[test]
    fn current_symbol_fits_existing_controls_without_layout_changes_and_reuses_its_texture() {
        let ctx = egui::Context::default();
        let branding = Branding::default();
        assert!(branding.symbol.0.borrow().is_empty());
        assert!(branding.wordmark.0.borrow().is_empty());
        let mut previous = None;
        for size in [
            egui::vec2(28.0, 28.0),
            egui::vec2(28.0, 28.0),
            egui::vec2(64.0, 18.0),
        ] {
            let control = Rect::from_min_size(egui::pos2(24.0, 24.0), size);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 120.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let cursor = ui.cursor();
                        branding.paint_symbol(ui, control, Color32::BLACK);
                        assert_eq!(ui.cursor(), cursor);
                    });
                },
            );
            let cache = branding.symbol.0.borrow();
            let texture = cache.last().unwrap().handle.id();
            let options = ctx.tex_manager().read().meta(texture).unwrap().options;
            assert_eq!(options.minification, egui::TextureFilter::Linear);
            assert_eq!(options.magnification, egui::TextureFilter::Linear);
            assert_eq!(options.mipmap_mode, None);
            assert_eq!(options.wrap_mode, egui::TextureWrapMode::ClampToEdge);
            let logo = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Mesh(mesh) if mesh.texture_id == texture => Some(mesh),
                    _ => None,
                })
                .expect("The logo uses the cached texture");
            let bounds = logo.calc_bounds();
            assert!(control.expand(0.0001).contains_rect(bounds));
            assert!(bounds.center().distance(control.center()) < 0.0001);
            assert!((bounds.width() - bounds.height()).abs() < 0.0001);
            assert!(logo.vertices.iter().all(|vertex| {
                (vertex.uv.x == 0.0 || vertex.uv.x == 1.0)
                    && (vertex.uv.y == 0.0 || vertex.uv.y == 1.0)
                    && vertex.color == Color32::WHITE
            }));
            assert_eq!(
                output
                    .textures_delta
                    .set
                    .iter()
                    .filter(|(id, _)| *id == texture)
                    .count(),
                usize::from(previous != Some(texture)),
                "An unchanged display size reuses its symbol texture",
            );
            previous = Some(texture);
            assert!(branding.wordmark.0.borrow().is_empty());
        }
    }

    #[test]
    fn symbol_and_wordmark_use_physical_pixel_textures_and_bounded_caches_across_density_changes() {
        let ctx = egui::Context::default();
        let branding = Branding::default();
        let control =
            |height| Rect::from_min_size(egui::pos2(23.3, 20.7), egui::vec2(220.3, height));
        for symbol in [true, false] {
            let mut previous = None;
            for scale in [1.0, 1.25, 2.0] {
                ctx.set_pixels_per_point(scale);
                let heights = if symbol {
                    [30.6, 30.6, 24.0, 26.0, 32.0, 28.0]
                } else {
                    [24.0, 24.0, 31.7, 44.5, 56.1, 84.3]
                };
                for height in heights {
                    let rect = control(height);
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(320.0, 280.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                let cursor = ui.cursor();
                                if symbol {
                                    branding.paint_symbol(ui, rect, Color32::BLACK);
                                } else {
                                    branding.paint_wordmark(ui, rect, Color32::BLACK);
                                }
                                assert_eq!(cursor, ui.cursor());
                            });
                        },
                    );
                    let textures = if symbol {
                        branding.symbol.0.borrow()
                    } else {
                        branding.wordmark.0.borrow()
                    };
                    assert!(textures.len() <= ARTWORK_CACHE_LIMIT);
                    let texture = textures.last().unwrap();
                    let mesh = output
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Mesh(mesh) if mesh.texture_id == texture.handle.id() => {
                                Some(mesh)
                            }
                            _ => None,
                        })
                        .expect("The entire wordmark must be painted");
                    let bounds = mesh.calc_bounds();
                    assert!(rect.expand(0.001).contains_rect(bounds));
                    let physical = bounds * output.pixels_per_point;
                    let ratio = if symbol { 1.0 } else { WORDMARK_ASPECT.recip() };
                    assert!((physical.height() - physical.width() * ratio).abs() <= 0.75);
                    for coordinate in [
                        physical.min.x,
                        physical.min.y,
                        physical.max.x,
                        physical.max.y,
                    ] {
                        assert!((coordinate - coordinate.round()).abs() < 0.001);
                    }
                    assert!((physical.width() - texture.size[0] as f32).abs() < 0.001);
                    assert!((physical.height() - texture.size[1] as f32).abs() < 0.001);
                    if previous == Some((scale, height)) {
                        assert!(!output
                            .textures_delta
                            .set
                            .iter()
                            .any(|(id, _)| *id == texture.handle.id()));
                    }
                    previous = Some((scale, height));
                }
            }
        }
    }
}
