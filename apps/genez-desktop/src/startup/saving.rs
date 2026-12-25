//! Profile transitions replace the whole page, including its private pixels.
//! Only the service's matching flush acknowledgement can complete a transition.
use super::Transition;
use crate::{
    branding::Branding,
    i18n::tr,
    theme,
    widgets::{self, Icon},
};
use eframe::egui::{self, vec2, Align, Color32, Rect, Stroke, Vec2};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Retry,
    Return,
}

fn mark(ui: &egui::Ui, branding: &Branding, area: Rect, failed: bool, colors: theme::Palette) {
    let center = area.center();
    let radius = area.height() * 0.44;
    let painter = ui.painter();
    let ink = if failed {
        theme::error_ink(colors.error, colors.panel)
    } else {
        colors.accent
    };
    let simple = theme::performance_mode(ui.ctx());
    if !simple {
        // Echo the home page contours on each side of the mark.
        for sign in [-1., 1.] {
            let tone = if failed {
                ink
            } else if sign < 0. {
                Color32::from_rgb(44, 190, 170)
            } else {
                Color32::from_rgb(112, 145, 234)
            };
            for i in 0..6 {
                let t = i as f32 / 5.;
                let point = |x: f32, y: f32| {
                    center
                        + vec2(
                            sign * (radius + 14. + (area.width() * 0.5 - radius - 14.) * x),
                            y,
                        )
                };
                painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                    [
                        point(0., 2. + t * 4.),
                        point(0.39, -38. + t * 26.),
                        point(0.63, 26. + t * 9.),
                        point(1., -5. + t * 13.),
                    ],
                    false,
                    Color32::TRANSPARENT,
                    Stroke::new(1.0_f32, tone.gamma_multiply(0.40 - t * 0.25)),
                ));
            }
        }
    }
    painter.circle_filled(center, radius, colors.card);
    painter.circle_stroke(center, radius, Stroke::new(1.5_f32, colors.border));
    if failed {
        widgets::paint_icon(ui, center, Icon::Alert, ink, radius * 0.55);
        return;
    }
    branding.paint_symbol(
        ui,
        Rect::from_center_size(center, Vec2::splat(radius * 1.04)),
        colors.card,
    );
    if simple || theme::reduced_motion(ui.ctx()) {
        painter.circle_stroke(center, radius, Stroke::new(2.0_f32, ink));
        return;
    }
    let phase = ui.input(|i| (i.time * 4.4).rem_euclid(std::f64::consts::TAU) as f32);
    let arc = (0..=24)
        .map(|i| center + Vec2::angled(phase + 2.1 * i as f32 / 24.) * radius)
        .collect();
    painter.add(egui::Shape::line(arc, Stroke::new(2.5_f32, ink)));
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
}

pub(super) fn show(
    ctx: &egui::Context,
    branding: &Branding,
    action: &Transition,
    failure: Option<&str>,
) -> Option<Decision> {
    let colors = theme::colors(ctx);
    let failed = failure.is_some();
    let (title, details) = match failure {
        Some(error) => (tr("Sauvegarde incomplète"), tr(error)),
        None => match action {
            Transition::Exit => (
                tr("Enregistrement du profil…"),
                tr("Genez se fermera automatiquement."),
            ),
            Transition::Switch(_) => (
                tr("Changement de profil…"),
                tr("Enregistrement de la session en cours."),
            ),
            Transition::Lock => (
                tr("Verrouillage du profil…"),
                tr("Enregistrement de la session en cours."),
            ),
        },
    };
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(colors.background))
        .show(ctx, |ui| {
            let bounds = ui.max_rect();
            let width = (bounds.width() - 32.).clamp(1., 424.);
            let narrow = width < 360.;
            let pad = if narrow { 18. } else { 30. };
            let inner_width = (width - 2. * pad).max(1.);
            let measure = |text: &str, font, color| {
                let mut job =
                    egui::text::LayoutJob::simple(text.to_owned(), font, color, inner_width);
                job.halign = Align::Center;
                ui.fonts(|fonts| fonts.layout_job(job))
            };
            let heading = measure(
                title,
                theme::heading(if narrow { 18. } else { 21. }),
                colors.text,
            );
            let body = measure(details, theme::body(14.), colors.muted);
            // Measure before painting so even a single frame is centered. Only a
            // long diagnostic scrolls. Its actions stay outside the scroll area.
            let symbol = 80.;
            let actions = if failed { 20. + 52. + 8. + 44. } else { 0. };
            let fixed = 2. * pad + symbol + 16. + heading.size().y + 8. + actions;
            let lines = body
                .size()
                .y
                .min((bounds.height() - fixed - 32.).clamp(36., 144.));
            let card = Rect::from_center_size(bounds.center(), vec2(width, fixed + lines));
            let inside = card.shrink(pad);
            ui.painter().rect_filled(card, 24., colors.panel);
            ui.painter().rect_stroke(
                card,
                24.,
                Stroke::new(1.0_f32, colors.border),
                egui::StrokeKind::Inside,
            );
            mark(
                ui,
                branding,
                Rect::from_min_size(inside.min, vec2(inner_width, symbol)),
                failed,
                colors,
            );

            let mut content = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("profile_saving", failed))
                    .max_rect(Rect::from_min_max(
                        inside.min + vec2(0., symbol + 16.),
                        inside.max,
                    ))
                    .layout(egui::Layout::top_down(Align::Center)),
            );
            content.spacing_mut().item_spacing.y = 0.;
            content.add(egui::Label::new(heading).selectable(false));
            content.add_space(8.);
            if body.size().y > lines {
                egui::ScrollArea::vertical()
                    .id_salt("save_error_details")
                    .max_height(lines)
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show(&mut content, |ui| {
                        ui.add(egui::Label::new(body));
                    });
            } else {
                content.add(egui::Label::new(body).selectable(false));
            }
            if failed {
                content.add_space(20.);
                if widgets::primary_sized(&mut content, tr("Réessayer"), vec2(inner_width, 52.))
                    .clicked()
                {
                    return Some(Decision::Retry);
                }
                content.add_space(8.);
                if widgets::secondary_sized(
                    &mut content,
                    tr("Revenir au navigateur"),
                    vec2(inner_width, 44.),
                )
                .clicked()
                    || ctx.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                    })
                {
                    return Some(Decision::Return);
                }
            }
            None
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        branding::tests::{capture_dir, palettes},
        i18n::Language,
        preview::PreviewRenderer,
        profiles_ui_tests::{button_surface_rect, painted_text_rect},
    };

    fn frame(
        ctx: &egui::Context,
        branding: &Branding,
        size: [u32; 2],
        failure: Option<&str>,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Decision>) {
        let mut choice = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(size[0] as f32, size[1] as f32),
                )),
                time: Some(0.7),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| {
                let _language = crate::i18n::enter(ctx);
                choice = show(ctx, branding, &Transition::Exit, failure);
            },
        );
        (output, choice)
    }

    #[test]
    fn saving_card_is_centered_from_the_first_frame_with_visible_actions() {
        let captures = capture_dir("GENEZ_LANGUAGE_CAPTURE_DIR");
        for (skin, palette, _) in palettes() {
            for (lang, title) in [
                (Language::French, "Enregistrement du profil…"),
                (Language::English, "Saving your profile…"),
            ] {
                for size in [[340, 560], [900, 620], [1440, 900]] {
                    let ctx = egui::Context::default();
                    theme::install(&ctx);
                    theme::set_colors(&ctx, palette).unwrap();
                    theme::set_language(&ctx, lang);
                    let brand = Branding::default();
                    let mut renderer = PreviewRenderer::default();
                    for failure in [
                        None,
                        Some("La dernière sauvegarde de session n’a pas été confirmée."),
                    ] {
                        let (output, choice) = frame(&ctx, &brand, size, failure, vec![]);
                        assert_eq!(choice, None);
                        let card = output
                            .shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                egui::Shape::Rect(r) if r.fill == palette.panel => Some(r.rect),
                                _ => None,
                            })
                            .unwrap();
                        let screen = ctx.screen_rect();
                        assert!(screen.contains_rect(card));
                        assert!((card.center() - screen.center()).length() < 1.);
                        let heading = painted_text_rect(
                            &output,
                            if failure.is_some() {
                                lang.translate("Sauvegarde incomplète")
                            } else {
                                title
                            },
                        );
                        assert!(
                            (heading.center().x - card.center().x).abs() < 4.,
                            "{heading:?} in {card:?}"
                        );
                        if failure.is_some() {
                            for label in ["Réessayer", "Revenir au navigateur"] {
                                let button = button_surface_rect(&output, lang.translate(label));
                                assert!(card.contains_rect(button) && button.height() >= 44.);
                            }
                        }
                        if let Some(dir) = &captures {
                            if size != [1440, 900] {
                                let name = if failure.is_some() {
                                    "failure"
                                } else {
                                    "saving"
                                };
                                let path = dir.join(format!(
                                    "{name}-{}-{skin}-{}.png",
                                    lang.code(),
                                    size[0]
                                ));
                                renderer.write(&ctx, output, size, Some(&path)).unwrap();
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn saving_failure_keeps_retry_and_return_available_for_long_errors() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::set_language(&ctx, Language::English);
        theme::set_reduced_motion(&ctx, true);
        let brand = Branding::default();
        let long = "The profile file could not be saved. ".repeat(120);
        let size = [340, 560];
        for (label, expected) in [
            ("Retry", Decision::Retry),
            ("Return to browser", Decision::Return),
        ] {
            let (output, _) = frame(&ctx, &brand, size, Some(&long), vec![]);
            let pos = button_surface_rect(&output, label).center();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let (_, choice) = frame(
                &ctx,
                &brand,
                size,
                Some(&long),
                vec![egui::Event::PointerMoved(pos), click(true), click(false)],
            );
            assert_eq!(choice, Some(expected));
        }
    }
}
