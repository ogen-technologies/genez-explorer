use crate::i18n::tr;
use eframe::egui::{self, RichText};
use genez_dom::NodeId;
use genez_engine::Block;
use genez_engine::PageSnapshot;
use std::sync::Arc;

use crate::{
    app::{GenezApp, View},
    theme, widgets,
};

pub fn show(app: &mut GenezApp, ui: &mut egui::Ui) {
    let colors = theme::colors(ui.ctx());
    let live_page = app.browser.active().and_then(|tab| {
        let surface = tab
            .surface
            .clone()
            .or_else(|| tab.frame.clone().map(genez_application::PageSurface::Cpu));
        (tab.live_page || (app.browser.uses_live_engine() && surface.is_some())).then_some((
            tab.id,
            surface,
            tab.script_delayed,
        ))
    });
    if let Some((tab, frame, delayed)) = live_page {
        let bounds = ui.available_rect_before_wrap();
        show_live(app, ui, tab, frame);
        if delayed {
            // Keep presentation credits flowing at the original viewport size.
            // Only the browser owns input until the script answers again.
            let mut overlay = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
            overlay.set_clip_rect(bounds.intersect(ui.clip_rect()));
            egui::Frame::new()
                .fill(colors.panel)
                .inner_margin(12)
                .show(&mut overlay, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(tr(
                            "Cette page met du temps à répondre. Reprise automatique en attente.",
                        ));
                        if widgets::secondary(ui, tr("Arrêter la page")).clicked() {
                            app.browser.stop();
                        }
                    });
                });
        }
        return;
    }
    app.live_renderer.invalidate();
    let has_document = app
        .browser
        .active()
        .and_then(|tab| tab.document.as_ref())
        .is_some();
    if !has_document || app.browser.uses_live_engine() {
        app.renderer.invalidate();
        if show_without_frame(app, ui) {
            return;
        }
        app.show_home(ui);
        return;
    }

    let styled_page = app.browser.active().and_then(|tab| {
        tab.document
            .as_ref()
            .and_then(|document| document.page.as_ref())
            .map(|page| (tab.id, page.clone()))
    });
    if let Some((tab_id, page)) = styled_page {
        show_styled(app, ui, &page, tab_id);
        return;
    }

    let mut navigation = None;
    if let Some(tab) = app.browser.active() {
        let document = tab.document.as_ref().expect("document checked above");
        ui.horizontal_wrapped(|ui| {
            widgets::activity_badge(ui, if app.browser.settings.javascript { "HTML5 + BOA" } else { tr("LECTURE HTML5") });
            ui.label(RichText::new(tr_format!("{} nœuds · {} estimés", "{} nodes · {} estimated", document.node_count, theme::bytes(document.estimated_bytes as u64))).size(10.0).color(colors.muted))
                .on_hover_text(tr("Estimation du document interprété en mémoire, hors allocations du processus et moteur graphique."));
            if tab.loading { ui.spinner(); ui.label(RichText::new(tr("Actualisation…")).size(11.0).color(colors.muted)); }
        });
        if let Some(error) = &tab.error {
            ui.label(RichText::new(tr(error)).size(12.0).color(colors.error));
        }
        if !document.warnings.is_empty() {
            ui.collapsing(
                tr_format!(
                    "{} remarque(s) du moteur",
                    "Engine notices • {}",
                    document.warnings.len()
                ),
                |ui| {
                    for warning in &document.warnings {
                        ui.label(RichText::new(tr(warning)).size(11.0).color(colors.warning));
                    }
                },
            );
        }
        ui.add_space(14.0);
        ui.separator();
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .id_salt(("document", tab.id, &tab.address))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let padding = ((ui.available_width() - 820.0) * 0.5).max(0.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(padding);
                    ui.vertical(|ui| {
                        ui.set_max_width(820.0);
                        ui.add_space(20.0);
                        for block in &document.blocks {
                            match block {
                                Block::Heading { level, text } => {
                                    ui.add_space(if *level == 1 { 10.0 } else { 15.0 });
                                    let size = match *level { 1 => 34.0, 2 => 25.0, 3 => 20.0, _ => 17.0 };
                                    ui.label(RichText::new(text).size(size).strong());
                                    ui.add_space(5.0);
                                }
                                Block::Paragraph(text) => {
                                    ui.label(RichText::new(text).size(15.0));
                                    ui.add_space(6.0);
                                }
                                Block::Link { text, url } => {
                                    if ui.add(egui::Link::new(RichText::new(text).size(14.0))).on_hover_text(url).clicked() {
                                        navigation = Some(url.clone());
                                    }
                                }
                                Block::ListItem(text) => {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("•").color(colors.activity));
                                        ui.label(RichText::new(text).size(14.0));
                                    });
                                }
                                Block::Preformatted(text) => {
                                    egui::Frame::new().fill(colors.panel).corner_radius(7).inner_margin(16).show(ui, |ui| {
                                        egui::ScrollArea::horizontal().id_salt(ui.next_auto_id()).show(ui, |ui| {
                                            ui.label(RichText::new(text).monospace().size(12.0));
                                        });
                                    });
                                }
                                Block::Separator => { ui.separator(); }
                                Block::Image { alt, url } => {
                                    egui::Frame::new().fill(colors.panel).corner_radius(7).inner_margin(12).show(ui, |ui| {
                                        ui.label(RichText::new(if alt.is_empty() { "Image" } else { alt }).size(13.0).color(colors.muted));
                                        ui.label(RichText::new(tr("Image détectée · chargement non pris en charge")).size(10.0).color(colors.muted)).on_hover_text(url);
                                    });
                                }
                            }
                        }
                        ui.add_space(40.0);
                    });
                });
            });
    }
    if let Some(address) = navigation {
        app.navigate(&address);
    }
}

fn show_live(
    app: &mut GenezApp,
    ui: &mut egui::Ui,
    tab: u64,
    frame: Option<genez_application::PageSurface>,
) {
    let colors = theme::colors(ui.ctx());
    let Some(frame) = frame else {
        app.live_renderer.invalidate();
        if !show_without_frame(app, ui) {
            app.show_home(ui);
        }
        return;
    };
    let rules = app.rules();
    let browser = &mut app.browser;
    let target = browser.presentation_target();
    if let Some((key, _)) = &target {
        app.live_renderer.set_generation(key.generation);
    }
    if let Some(page) = browser.active() {
        app.live_renderer
            .set_document(tab, page.document_epoch, page.root_scroll);
    }
    let notice = &mut app.notice;
    let tools = &mut app.tools;
    let mut zoom_steps = 0;
    let result = app
        .live_renderer
        .show_surface_with_input(ui, tab, &frame, |interaction| {
            if let Some(error) = interaction.error.take() {
                *notice = Some((error, true));
            }
            if browser.active().is_some_and(|tab| tab.live_page) {
                zoom_steps = interaction.zoom_steps;
                browser.set_viewport(interaction.width as f32, interaction.height as f32);
                for mut input in interaction.inputs.drain(..) {
                    if tools.intercept(&mut input, rules) {
                        continue;
                    }
                    if let Err(error) = browser.page_input(input) {
                        *notice = Some((error, true));
                        break;
                    }
                }
            }
        });
    if zoom_steps != 0 && result.is_ok() {
        app.zoom_by_steps(zoom_steps);
    }
    if let Some(target) = app.tools.open.take() {
        app.open_link_tab(&target.url, target.background);
    }
    if let Some((key, port)) = target {
        if result.is_ok() {
            app.live_renderer.track_presentation(key, port);
        } else if let Some(port) = port.upgrade() {
            port.presentation_feedback(
                key,
                frame.revision(),
                genez_application::PresentationStage::Discarded,
            );
        }
    }
    if let Err(error) = result {
        ui.label(RichText::new(tr(&error)).color(colors.error));
    }
}

#[derive(Clone, Copy)]
enum PageState<'a> {
    Error(&'a str),
    Timeout(&'a str),
    Waiting,
    NoImage,
}

#[derive(Clone, Copy)]
enum PageStateAction {
    Retry,
    Security,
}

/// This state is shown only while there are no page pixels to present.
fn show_without_frame(app: &mut GenezApp, ui: &mut egui::Ui) -> bool {
    let Some(tab) = app.browser.active() else {
        return false;
    };
    let state = if tab.lifecycle(true) == genez_application::TabLifecycle::Waiting {
        PageState::Waiting
    } else if let (
        genez_application::TabLifecycle::Failed(genez_application::PageFailure::Timeout),
        Some(error),
    ) = (tab.lifecycle(true), tab.error.as_deref())
    {
        PageState::Timeout(error)
    } else if let Some(error) = tab.error.as_deref() {
        PageState::Error(error)
    } else if tab.loading || tab.awaiting_fresh_surface() {
        let bounds = ui.available_rect_before_wrap();
        let size = 24.0_f32.min(bounds.width()).min(bounds.height()).max(0.0);
        ui.put(
            egui::Rect::from_center_size(bounds.center(), egui::Vec2::splat(size)),
            egui::Spinner::new().size(size),
        );
        return true;
    } else if app.browser.uses_live_engine() && !tab.address.is_empty() {
        PageState::NoImage
    } else {
        return false;
    };
    match page_state(ui, state) {
        Some(PageStateAction::Retry) => app.browser.reload(),
        Some(PageStateAction::Security) => app.open_view(ui.ctx(), View::Security),
        None => {}
    }
    true
}

fn page_state(ui: &mut egui::Ui, state: PageState<'_>) -> Option<PageStateAction> {
    let colors = theme::colors(ui.ctx());
    let mut action = None;
    let available = ui.available_size();
    let inset = if available.x < 440.0 { 16.0 } else { 24.0 };
    let surface_width = (available.x - inset * 2.0).clamp(0.0, theme::FORM_WIDTH);
    let margin = if surface_width < 400.0 { 20 } else { 28 };
    let top_space = ((available.y - 320.0) * 0.2).clamp(16.0, 80.0);
    egui::ScrollArea::vertical()
        .id_salt("page_without_frame")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(top_space);
            ui.horizontal_top(|ui| {
                ui.add_space(((ui.available_width() - surface_width) * 0.5).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(surface_width);
                    theme::card_for(ui.ctx())
                        .corner_radius(theme::RADIUS_PANEL)
                        .inner_margin(egui::Margin::same(margin))
                        .show(ui, |ui| {
                            ui.set_width((surface_width - f32::from(margin) * 2.0).max(0.0));
                            let title = match state {
                                PageState::Waiting=>tr("Cet onglet attend de la mémoire."),
                                PageState::Timeout(_) => tr("Cette page ne répond plus."),
                                PageState::Error(_) => tr("Cette page n’a pas pu être ouverte."),
                                PageState::NoImage => tr("Cette page n’a pas d’image disponible."),
                            };
                            ui.label(RichText::new(title).font(theme::heading(24.0)));
                            ui.add_space(12.0);
                            match state {
                                PageState::Waiting=>{ui.label(tr("Fermez un onglet ou libérez de la mémoire, puis réessayez. Les autres pages restent ouvertes."));}
                                PageState::Error(error) | PageState::Timeout(error) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr(error))
                                                .font(theme::body(14.0))
                                                .color(colors.text),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(12.0);
                                    if matches!(state, PageState::Timeout(_)) {
                                        theme::description(ui, tr("Vous pouvez recharger la page. Les autres onglets restent ouverts."));
                                    } else {
                                        theme::description(ui, tr("Vérifiez l’adresse, votre connexion ou les règles de sécurité appliquées à ce domaine."));
                                    }
                                }
                                PageState::NoImage => {
                                    theme::description(ui, tr("Le moteur ne fournit actuellement aucune image. Rechargez la page pour ouvrir un nouveau contexte."));
                                }
                            }
                            ui.add_space(24.0);
                            let retry_label = if matches!(state, PageState::Error(_)|PageState::Waiting) {
                                tr("Réessayer")
                            } else {
                                tr("Recharger la page")
                            };
                            let mut controls = |ui: &mut egui::Ui| {
                                if widgets::primary(ui, retry_label).clicked() {
                                    action = Some(PageStateAction::Retry);
                                }
                                if !matches!(state, PageState::Timeout(_)) && widgets::secondary(ui, tr("Ouvrir la sécurité")).clicked() {
                                    action = Some(PageStateAction::Security);
                                }
                            };
                            if ui.available_width() < 420.0 {
                                controls(ui);
                            } else {
                                ui.horizontal(|ui| controls(ui));
                            }
                        });
                });
            });
            ui.add_space(inset);
        });
    action
}

fn show_styled(app: &mut GenezApp, ui: &mut egui::Ui, page: &Arc<PageSnapshot>, tab_id: u64) {
    let colors = theme::colors(ui.ctx());
    if let Some(tab) = app.browser.active() {
        if let Some(document) = &tab.document {
            ui.horizontal_wrapped(|ui| {
                widgets::activity_badge(
                    ui,
                    if app.browser.settings.javascript {
                        "HTML5 · CSS · JAVASCRIPT"
                    } else {
                        "HTML5 · CSS"
                    },
                );
                ui.label(
                    RichText::new(tr_format!(
                        "{} nœuds · {} estimés",
                        "{} nodes · {} estimated",
                        document.node_count,
                        theme::bytes(document.estimated_bytes as u64)
                    ))
                    .size(10.0)
                    .color(colors.muted),
                );
                if tab.loading {
                    ui.spinner();
                    ui.label(
                        RichText::new(tr("Actualisation…"))
                            .size(11.0)
                            .color(colors.muted),
                    );
                }
            });
            if let Some(error) = &tab.error {
                ui.label(RichText::new(tr(error)).size(12.0).color(colors.error));
            }
            if !document.warnings.is_empty() {
                ui.collapsing(
                    tr_format!(
                        "{} remarque(s) du moteur",
                        "Engine notices • {}",
                        document.warnings.len()
                    ),
                    |ui| {
                        for warning in &document.warnings {
                            ui.label(RichText::new(tr(warning)).size(11.0).color(colors.warning));
                        }
                    },
                );
            }
        }
    }
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
    match app.renderer.show(ui, page, tab_id) {
        Ok(interaction) => {
            app.browser
                .set_viewport(interaction.viewport.width, interaction.viewport.height);
            if let Some(node) = interaction.clicked {
                click(app, page, node);
            }
        }
        Err(error) => {
            let error = tr(&error);
            ui.label(
                RichText::new(tr_format!(
                    "Le rendu de cette page a échoué : {error}",
                    "Could not render the page. {error}"
                ))
                .color(colors.error),
            );
        }
    }
}

fn click(app: &mut GenezApp, page: &PageSnapshot, target: NodeId) {
    let mut cursor = Some(target);
    let mut href = None;
    for _ in 0..genez_dom::MAX_TREE_DEPTH {
        let Some(node) = cursor else {
            break;
        };
        if let Some(element) = page.dom.element(node) {
            if element.attributes.contains_key("disabled") {
                return;
            }
            if element.tag == "a" {
                href = element
                    .attr("href")
                    .and_then(|href| page.url.join(href).ok())
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .map(|url| url.to_string());
                break;
            }
        }
        cursor = page.dom.get(node).and_then(|node| node.parent);
    }
    let script_session = app.browser.active().is_some_and(|tab| tab.script_session);
    if script_session {
        if let Some(selector) = genez_layout::selector_for_node(&page.dom, target) {
            if let Err(error) = app.browser.dispatch_event(&selector, "click", href) {
                app.notice = Some((error, true));
            }
        }
    } else if let Some(address) = href {
        app.navigate(&address);
    }
}
