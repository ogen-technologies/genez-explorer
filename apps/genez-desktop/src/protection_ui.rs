//! Native presentation only. Only the worker launcher can admit navigation.
use crate::i18n::tr;
use crate::{
    theme,
    widgets::{self, Icon},
};
use eframe::egui::{self, Align2, Id, Rect, RichText, Sense, Stroke};
use genez_infrastructure::worker_launcher::Protection;

pub(super) const TRIGGER: &str = "local_mode";
pub(super) const BADGE_WIDTH: f32 = 116.0;

#[derive(Default)]
pub(super) struct NavigationStatus {
    issue: Option<Protection>,
    pub(super) launcher_details: bool,
    retry: bool,
    pub(super) error: Option<String>,
}

impl NavigationStatus {
    pub(super) fn update(&mut self, state: Protection, suspended: bool) {
        if state.permits_navigation() || !suspended {
            *self = Self::default();
        } else {
            self.issue = Some(state);
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.issue.is_some()
    }

    pub(super) fn take_retry(&mut self) -> bool {
        std::mem::take(&mut self.retry)
    }

    /// The hit region belongs to the existing title or address row. Painting a
    /// shorter capsule keeps the native 44-point launcher target intact.
    pub(super) fn badge(&self, ui: &mut egui::Ui, target: Rect, selected: bool) -> bool {
        let c = theme::colors(ui.ctx());
        let response = ui.interact(target, Id::new(TRIGGER), Sense::click());
        let label = if selected {
            tr("Fermer le diagnostic")
        } else {
            tr("Navigation suspendue · Ouvrir le diagnostic")
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
        });
        let height = (target.height() - 4.).clamp(0., 32.);
        let rect = Rect::from_center_size(target.center(), egui::vec2(target.width(), height));
        let hovered = response.hovered() || response.has_focus();
        let fill = if response.is_pointer_button_down_on() {
            c.pressed
        } else if hovered || selected {
            c.hover
        } else {
            c.card
        };
        ui.painter().rect_filled(rect, 16., fill);
        ui.painter().rect_stroke(
            rect,
            16.,
            Stroke::new(1.0_f32, c.border),
            egui::StrokeKind::Inside,
        );
        if response.has_focus() {
            widgets::focus_ring(ui, rect, 16., c.accent);
        }
        let icon = rect.left_center() + egui::vec2(17., 0.);
        if self.issue == Some(Protection::Checking) {
            egui::Spinner::new()
                .color(c.muted)
                .paint_at(ui, Rect::from_center_size(icon, egui::Vec2::splat(14.)));
        } else {
            widgets::paint_icon(ui, icon, Icon::Alert, c.warning, (height * 0.3).min(9.));
        }
        ui.painter().text(
            rect.left_center() + egui::vec2(31., 0.),
            Align2::LEFT_CENTER,
            tr("Mode local"),
            theme::strong(12.),
            c.text,
        );
        widgets::paint_icon(
            ui,
            rect.right_center() - egui::vec2(13., 0.),
            if selected {
                Icon::ChevronLeft
            } else {
                Icon::ChevronRight
            },
            c.muted,
            7.,
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
            .clicked()
    }

    /// Leave both actions reachable even with technical details expanded in
    /// the smallest launcher. No overlay paints outside the rounded surface.
    pub(super) fn launcher_diagnostic(&mut self, ui: &mut egui::Ui) {
        let actions = 52. + theme::ICON_TARGET + 2. * ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical()
            .id_salt("launcher_diagnostic")
            .auto_shrink([false, false])
            .max_height((ui.available_height() - actions).max(0.))
            .show(ui, |ui| self.explanation(ui));
        let size = egui::vec2(ui.available_width(), theme::ICON_TARGET);
        if widgets::secondary_sized(ui, tr("Retour"), size).clicked()
            || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.launcher_details = false;
            ui.ctx().memory_mut(|m| m.request_focus(Id::new(TRIGGER)));
            ui.ctx().request_repaint();
        }
        self.retry_button(ui);
    }

    pub(super) fn browser_diagnostic(&mut self, ui: &mut egui::Ui) {
        self.explanation(ui);
        ui.add_space(8.);
        self.retry_button(ui);
    }

    fn explanation(&self, ui: &mut egui::Ui) {
        let Some(state) = self.issue else { return };
        let c = theme::colors(ui.ctx());
        let checking = state == Protection::Checking;
        ui.label(
            RichText::new(tr("Navigation suspendue"))
                .font(theme::heading(20.))
                .color(c.text),
        );
        theme::description(ui, tr("Les sites et les téléchargements sont en pause. Vos profils et favoris restent accessibles sur cet appareil."));
        ui.add_space(8.);
        egui::Frame::new()
            .inner_margin(14)
            .fill(c.card)
            .corner_radius(theme::RADIUS_CONTROL)
            .stroke(Stroke::new(1.0_f32, c.border_subtle))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    widgets::icon(ui, Icon::Shield, c.warning, 18.);
                    ui.label(RichText::new(tr("Confinement Linux")).font(theme::strong(14.)));
                });
                theme::description(
                    ui,
                    if checking {
                        tr("Vérification en cours…")
                    } else if state == Protection::Failed {
                        tr("Un processus du navigateur n’a pas confirmé son isolation.")
                    } else {
                        tr("Genez n’a pas pu vérifier l’isolation des processus au démarrage.")
                    },
                );
                if !checking {
                    egui::CollapsingHeader::new(tr("Détails techniques"))
                        .id_salt("linux_protection_details")
                        .show(ui, |ui| theme::description(ui, tr(state.description())));
                }
            });
        if let Some(error) = &self.error {
            ui.colored_label(c.error, error);
        }
    }

    fn retry_button(&mut self, ui: &mut egui::Ui) {
        let checking = self.issue == Some(Protection::Checking);
        let width = ui.available_width();
        let retry = ui
            .add_enabled_ui(!checking, |ui| {
                widgets::primary_sized(
                    ui,
                    if checking {
                        tr("Vérification…")
                    } else {
                        tr("Réessayer")
                    },
                    egui::vec2(width, 52.),
                )
            })
            .inner;
        if retry.clicked() && !checking {
            self.retry = true;
        }
    }
}
