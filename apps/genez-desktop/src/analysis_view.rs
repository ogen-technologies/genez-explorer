use crate::i18n::tr;
use eframe::egui::{self, RichText};
use genez_application::Browser;
use genez_domain::analysis::{AnalysisEvent, EventKind, EventOutcome};

use crate::{theme, widgets};

#[derive(Clone, Default, PartialEq, Eq)]
struct Filters {
    domain: String,
    kind: Option<EventKind>,
    outcome: Option<EventOutcome>,
    query: String,
}

/// Cached indices point into the bounded event ring; payloads are never copied.
/// Filtering runs only when a filter or the ring's sequence changes. Painting
/// visits only the rows intersecting the viewport.
#[derive(Default)]
pub struct AnalysisView {
    filters: Filters,
    cached_filters: Filters,
    cached_language: crate::i18n::Language,
    ring_key: Option<(u64, u64, usize)>,
    indices: Vec<usize>,
    domains: Vec<String>,
    selected: Option<u64>,
    storage_notice: Option<String>,
    storage_key: Option<genez_application::SessionKey>,
}

impl AnalysisView {
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }

    pub fn show(&mut self, browser: &mut Browser, ui: &mut egui::Ui) {
        if browser.settings.history_disabled {
            theme::description(
                ui,
                tr("L’analyse est suspendue tant que l’historique est désactivé."),
            );
            return;
        }
        let colors = theme::colors(ui.ctx());
        let compact = ui.available_width() <= 600.0;
        let key = {
            let events = browser.analysis.indexed_events();
            (
                events.front().map_or(0, |event| event.sequence),
                events.back().map_or(0, |event| event.sequence),
                events.len(),
            )
        };
        if self.ring_key != Some(key) {
            self.domains = browser.analysis.domains();
        }
        if compact {
            // A bounded control region has its own scroll only when disclosure
            // is expanded. The event list and its detail remain reachable.
            let height = (ui.available_height() * 0.36)
                .clamp(88.0, 168.0)
                .min((ui.available_height() - 96.0).max(0.0));
            egui::ScrollArea::vertical()
                .id_salt("analysis_compact_controls")
                .auto_shrink([false, true])
                .min_scrolled_height(0.0)
                .max_height(height)
                .show(ui, |ui| {
                    egui::CollapsingHeader::new(tr("Résumé et portée"))
                        .id_salt("analysis_summary")
                        .show(ui, |ui| self.summary(browser, ui, true));
                    let count = usize::from(!self.filters.domain.is_empty())
                        + usize::from(self.filters.kind.is_some())
                        + usize::from(self.filters.outcome.is_some())
                        + usize::from(!self.filters.query.is_empty());
                    egui::CollapsingHeader::new(if count == 0 {
                        tr("Filtres").into()
                    } else {
                        tr_format!("Filtres · {count} actifs", "Filters · {count} active")
                    })
                    .id_salt("analysis_filters")
                    .show(ui, |ui| self.filter_controls(ui, true));
                    self.storage_disclosure(browser, ui);
                });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.heading(tr("Analyse de navigation"));
                widgets::badge(ui, tr("Journal en mémoire"), colors.muted);
            });
            theme::description(
                ui,
                tr("Requêtes, ressources et décisions de navigation, filtrées par domaine."),
            );
            self.summary(browser, ui, false);
            self.storage_disclosure(browser, ui);
            ui.add_space(16.0);
            self.filter_controls(ui, false);
        }
        let events = browser.analysis.indexed_events();
        let language = crate::i18n::current();
        if self.ring_key != Some(key)
            || self.cached_filters != self.filters
            || self.cached_language != language
        {
            self.cached_language = language;
            let query = self.filters.query.to_lowercase();
            self.indices.clear();
            self.indices.extend(
                events
                    .iter()
                    .enumerate()
                    .rev()
                    .filter_map(|(index, event)| {
                        let matches = (self.filters.domain.is_empty()
                            || event.domain == self.filters.domain)
                            && self.filters.kind.is_none_or(|kind| event.kind == kind)
                            && self
                                .filters
                                .outcome
                                .is_none_or(|outcome| event.outcome == outcome)
                            && (query.is_empty()
                                || event.domain.to_lowercase().contains(&query)
                                || event.resource.to_lowercase().contains(&query)
                                || tr(&event.detail).to_lowercase().contains(&query));
                        matches.then_some(index)
                    }),
            );
            self.ring_key = Some(key);
            self.cached_filters = self.filters.clone();
        }

        ui.add_space(8.0);
        if compact {
            ui.add(
                egui::Label::new(
                    RichText::new(tr_format!(
                        "{} résultat(s) · plus récents en premier",
                        "Results • {} · Newest first",
                        self.indices.len()
                    ))
                    .font(theme::body(12.0))
                    .color(colors.muted),
                )
                .truncate(),
            );
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr_format!(
                        "{} résultat(s)",
                        "Results • {}",
                        self.indices.len()
                    ))
                    .size(12.0)
                    .color(colors.muted),
                );
                ui.separator();
                ui.label(
                    RichText::new(tr("Plus récents en premier"))
                        .size(12.0)
                        .color(colors.muted),
                );
            });
        }
        if browser.analysis.dropped() > 0 {
            ui.add(
                egui::Label::new(
                    RichText::new(tr_format!(
                        "{} anciens événements évincés",
                        "Older events removed • {}",
                        browser.analysis.dropped()
                    ))
                    .size(12.0)
                    .color(colors.warning),
                )
                .truncate(),
            );
        }
        ui.add_space(6.0);
        if events.is_empty() || self.indices.is_empty() {
            egui::ScrollArea::vertical().id_salt("analysis_empty")
                .auto_shrink([false, false]).min_scrolled_height(0.0)
                .max_height(ui.available_height()).show(ui, |ui| {
                    if events.is_empty() {
                        self.empty_state(ui, tr("Votre navigation laisse des indices."), tr("Ouvrez une page pour observer ses requêtes, ses cookies proposés et ses ressources externes. La démonstration locale inventorie son propre HTML sans trafic réseau."));
                    } else {
                        self.empty_state(ui, tr("Aucun échange ne correspond à ces filtres."), tr("Essayez un autre domaine, un autre type ou effacez la recherche."));
                    }
                });
            return;
        }
        let widths = table_widths(ui.available_width());
        if !compact {
            egui::Frame::new()
                .fill(colors.panel)
                .corner_radius(theme::RADIUS_FIELD)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (label, width) in ["N°", "TYPE", "DOMAINE", "RÉSULTAT", "RESSOURCE"]
                            .into_iter()
                            .zip(widths)
                        {
                            cell(ui, tr(label), width, colors.muted, 9.0);
                        }
                    });
                });
        }
        let selected_event = self
            .selected
            .and_then(|sequence| {
                events
                    .binary_search_by_key(&sequence, |event| event.sequence)
                    .ok()
            })
            .and_then(|index| events.get(index));
        let available = ui.available_height();
        let details_height = if selected_event.is_some() {
            (available * 0.48).clamp(96.0, 164.0).min(available * 0.60)
        } else {
            44.0_f32.min(available * 0.30)
        };
        // ScrollArea advances the parent by its normal item spacing before
        // the explicit eight-point gap; reserve both before the fixed detail.
        let detail_gap = ui.spacing().item_spacing.y + 8.0;
        let height = (available - details_height - detail_gap).max(0.0);
        let row_height = if compact { 80.0 } else { 44.0 };
        egui::ScrollArea::vertical()
            .id_salt("analysis_rows")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_height(height)
            .show_rows(ui, row_height, self.indices.len(), |ui, range| {
                for visible_index in range {
                    let event = &events[self.indices[visible_index]];
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), row_height),
                        egui::Sense::click(),
                    );
                    if compact || self.selected == Some(event.sequence) || response.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            f32::from(theme::RADIUS_FIELD),
                            if self.selected == Some(event.sequence) {
                                colors.rail_selected
                            } else if response.hovered() {
                                colors.card
                            } else {
                                colors.panel
                            },
                        );
                    }
                    if compact {
                        compact_row(ui, rect, event);
                    } else {
                        widgets::in_rect(ui, rect.shrink2(egui::vec2(8.0, 2.0)), |ui| {
                            ui.horizontal(|ui| {
                                cell(
                                    ui,
                                    &event.sequence.to_string(),
                                    widths[0],
                                    colors.muted,
                                    11.0,
                                );
                                cell(ui, tr(event.kind.label()), widths[1], colors.text, 11.0);
                                cell(
                                    ui,
                                    if event.domain.is_empty() {
                                        "Local"
                                    } else {
                                        &event.domain
                                    },
                                    widths[2],
                                    colors.text,
                                    11.0,
                                );
                                cell(
                                    ui,
                                    tr(event.outcome.label()),
                                    widths[3],
                                    outcome_color(ui.ctx(), event.outcome),
                                    11.0,
                                );
                                cell(ui, &event.resource, widths[4], colors.muted, 11.0);
                            });
                        });
                    }
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            ui.is_enabled(),
                            self.selected == Some(event.sequence),
                            format!(
                                "{} · {} · {}",
                                tr(event.kind.label()),
                                event.domain,
                                tr(event.outcome.label())
                            ),
                        )
                    });
                    if response.has_focus() {
                        widgets::focus_ring(
                            ui,
                            rect.shrink(1.0),
                            f32::from(theme::RADIUS_FIELD),
                            colors.accent,
                        );
                    }
                    if response.clicked() {
                        self.selected = Some(event.sequence);
                        ui.ctx().request_repaint();
                    }
                }
            });
        ui.add_space(8.0);
        if let Some(event) = selected_event {
            detail(ui, event, &mut self.selected, details_height);
        } else {
            egui::ScrollArea::vertical().id_salt("analysis_detail_hint")
                .auto_shrink([false, true]).min_scrolled_height(0.0).max_height(details_height)
                .show(ui, |ui| theme::description(ui, if compact {
                    tr("Sélectionnez un échange pour voir le détail.")
                } else {
                    tr("Sélectionnez un échange pour afficher son détail. Les valeurs de cookies et les paramètres d’URL sont exclus du journal.")
                }));
        }
    }

    fn summary(&self, browser: &Browser, ui: &mut egui::Ui, compact: bool) {
        let colors = theme::colors(ui.ctx());
        let stats = browser.analysis.stats();
        if let Some(caps) = browser.active().and_then(|tab| tab.capabilities.as_ref()) {
            ui.label(if caps.sandboxed {
                tr("Processus Servo · confinement Linux confirmé")
            } else {
                tr("Processus Servo · confinement Linux inactif")
            });
        }
        if let Some(usage) = browser.resource_usage() {
            ui.label(tr_format!(
                "Pages actives • {} / {}",
                "Active pages • {} / {}",
                usage.active,
                usage.limit
            ));
            let amount = |v: Option<u64>| {
                v.map(theme::bytes)
                    .unwrap_or_else(|| tr("Mesure indisponible").to_string())
            };
            ui.label(format!(
                "RSS {} · PSS {}",
                amount(usage.resident),
                amount(usage.proportional)
            ))
            .on_hover_text(
                tr("Processus principal et pages Servo. La RSS inclut les pages partagées. La PSS des onglets masqués stables est relevée environ toutes les 30 s."),
            );
            ui.label(tr_format!(
                "Réserve CPU {} · Surfaces GPU {}",
                "CPU reserve {} · GPU surfaces {}",
                theme::bytes(usage.cpu_pool as u64),
                theme::bytes(usage.gpu_pool)
            ));
            if usage.pressure {
                ui.colored_label(theme::colors(ui.ctx()).warning, tr("Mémoire sous pression"));
            }
            if let Some(hz) = usage.submitted_hz {
                ui.label(tr_format!(
                    "Présentation récente {hz:.1} Hz",
                    "Recent frame rate {hz:.1} Hz"
                ));
            }
            if let Some(ms) = usage.input_to_swap_ms {
                ui.label(tr_format!(
                    "Dernière entrée → soumission {ms:.1} ms",
                    "Last input → submission {ms:.1} ms"
                ));
            }
        }
        if compact {
            ui.label(
                RichText::new(tr_format!(
                    "{} événements retenus · {} bloqués",
                    "{} events retained · {} blocked",
                    stats.events,
                    stats.blocked
                ))
                .font(theme::body(14.0)),
            );
            theme::description(
                ui,
                &tr_format!(
                    "{} domaines · {} journalisés",
                    "{} domains · {} logged",
                    stats.domains,
                    theme::bytes(stats.bytes)
                ),
            );
        } else {
            ui.add_space(12.0);
            theme::card_for(ui.ctx()).show(ui, |ui| {
                ui.columns(4, |columns| {
                    widgets::metric(
                        &mut columns[0],
                        &stats.events.to_string(),
                        tr("ÉVÉNEMENTS RETENUS"),
                    );
                    widgets::metric(&mut columns[1], &stats.blocked.to_string(), tr("BLOQUÉS"));
                    widgets::metric(
                        &mut columns[2],
                        &stats.domains.to_string(),
                        tr("DOMAINES OBSERVÉS"),
                    );
                    widgets::metric(
                        &mut columns[3],
                        &theme::bytes(stats.bytes),
                        tr("OCTETS JOURNALISÉS"),
                    );
                });
            });
        }
        ui.add_space(8.0);
        theme::description(ui, tr("En Standard, le journal observe les demandes natives. Les profils protégés mesurent aussi les réponses du courtier."));
        if browser.uses_live_engine()
            && browser.settings.profile == genez_domain::security::SecurityProfile::Standard
        {
            theme::description(ui, tr("Les statuts HTTP, volumes des réponses et valeurs des cookies ne sont pas collectés ici. Une demande observée ne prouve pas la réussite du téléchargement."));
        }
        if let Some(document) = browser.active().and_then(|tab| tab.document.as_ref()) {
            ui.add_space(8.0);
            ui.label(RichText::new(tr_format!("{} : {} nœuds · {} de mémoire estimée · {} métadonnées · {} script(s) déclaré(s)", "{} • {} nodes · {} estimated memory · {} metadata entries · {} scripts declared",
                if browser.uses_live_engine() { tr("Inventaire HTML initial") } else { tr("Document actif") },
                document.node_count, theme::bytes(document.estimated_bytes as u64), document.metadata.len(),
                document.resources.iter().filter(|resource| resource.kind == genez_engine::ResourceKind::Script).count()))
                .size(12.0).color(colors.muted))
                .on_hover_text(tr("L’inventaire provient du HTML retenu. La mémoire est une estimation de ce document, hors processus, frames et moteur graphique."));
        }
        theme::description(
            ui,
            tr("Les valeurs de cookies et les paramètres d’URL sont exclus du journal."),
        );
    }

    fn filter_controls(&mut self, ui: &mut egui::Ui, compact: bool) {
        let controls = |ui: &mut egui::Ui| {
            let domain_width = if compact { ui.available_width() } else { 170.0 };
            egui::ComboBox::from_id_salt("analysis_domain")
                .truncate()
                .width(domain_width)
                .selected_text(if self.filters.domain.is_empty() {
                    tr("Tous les domaines")
                } else {
                    &self.filters.domain
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.filters.domain,
                        String::new(),
                        tr("Tous les domaines"),
                    );
                    for domain in &self.domains {
                        ui.selectable_value(&mut self.filters.domain, domain.clone(), domain);
                    }
                });
            let kind_width = if compact { ui.available_width() } else { 125.0 };
            egui::ComboBox::from_id_salt("analysis_kind")
                .truncate()
                .width(kind_width)
                .selected_text(
                    self.filters
                        .kind
                        .map_or(tr("Tous les types"), EventKind::label),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filters.kind, None, tr("Tous les types"));
                    for kind in [
                        EventKind::Request,
                        EventKind::Cookie,
                        EventKind::Script,
                        EventKind::Storage,
                        EventKind::Metadata,
                        EventKind::Security,
                    ] {
                        ui.selectable_value(&mut self.filters.kind, Some(kind), tr(kind.label()));
                    }
                });
            let outcome_width = if compact { ui.available_width() } else { 135.0 };
            egui::ComboBox::from_id_salt("analysis_outcome")
                .truncate()
                .width(outcome_width)
                .selected_text(
                    self.filters
                        .outcome
                        .map_or(tr("Tous les résultats"), EventOutcome::label),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filters.outcome, None, tr("Tous les résultats"));
                    for outcome in [
                        EventOutcome::Allowed,
                        EventOutcome::Blocked,
                        EventOutcome::Observed,
                        EventOutcome::Failed,
                    ] {
                        ui.selectable_value(
                            &mut self.filters.outcome,
                            Some(outcome),
                            tr(outcome.label()),
                        );
                    }
                });
            let search_width = if compact { ui.available_width() } else { 180.0 };
            widgets::text_field(
                ui,
                egui::TextEdit::singleline(&mut self.filters.query)
                    .desired_width(search_width)
                    .min_size(egui::vec2(0.0, theme::ICON_TARGET))
                    .char_limit(128)
                    .hint_text(tr("Rechercher une ressource…")),
            );
            if self.filters != Filters::default()
                && widgets::secondary(ui, tr("Réinitialiser")).clicked()
            {
                self.filters = Filters::default();
            }
        };
        if compact {
            ui.vertical(controls);
        } else {
            ui.horizontal_wrapped(controls);
        }
    }

    fn storage_disclosure(&mut self, browser: &mut Browser, ui: &mut egui::Ui) {
        if browser.uses_live_engine()
            && browser.settings.storage == genez_domain::security::StoragePolicy::PageMemory
        {
            egui::CollapsingHeader::new(tr("Stockage Web de la page"))
                .id_salt("analysis_storage_disclosure")
                .show(ui, |ui| self.storage_panel(browser, ui));
        }
    }

    fn storage_panel(&mut self, browser: &mut Browser, ui: &mut egui::Ui) {
        let colors = theme::colors(ui.ctx());
        let key = browser.current_session_key();
        if self.storage_key != key {
            self.storage_key = key;
            self.storage_notice = None;
        }
        let Some(tab) = browser.active() else {
            return;
        };
        let active = tab.live_page;
        let clearing = tab.storage_clear_pending;
        let sites = &tab.storage_sites;
        let mut refresh = false;
        let mut clear = false;
        ui.add_space(12.0);
        ui.scope(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("Stockage Web de la page")).size(13.0).strong());
                ui.add_enabled_ui(active && !clearing, |ui| {
                    refresh = widgets::secondary(ui, tr("Inspecter")).clicked();
                    clear = widgets::secondary(ui, tr("Effacer le stockage")).clicked();
                });
                if clearing {
                    ui.spinner();
                    ui.label(RichText::new(tr("Effacement en cours…")).size(11.0).color(colors.muted));
                }
            });
            theme::description(ui, if browser.settings.profile == genez_domain::security::SecurityProfile::Standard {
                tr("Zones localStorage/sessionStorage de cet onglet, conservées pendant les navigations et rechargements. Clés, valeurs, tailles, cookies et bases IndexedDB ne sont pas inclus dans cette vue.")
            } else {
                tr("Inspection native Local/Session sans clés, valeurs ou tailles. Ce stockage des profils protégés est perdu au rechargement ou à la fermeture de la page.")
            });
            if let Some(error) = &self.storage_notice {
                ui.label(RichText::new(tr(error)).size(11.0).color(colors.error));
            }
            if sites.is_empty() {
                ui.label(RichText::new(if active {
                    tr("Aucune zone signalée. Inspectez pour actualiser cette vue.")
                } else {
                    tr("Le contexte de page est fermé ; aucune inspection active disponible.")
                }).size(11.0).color(colors.muted));
            } else {
                for site in sites {
                    let zones = match (site.local, site.session) {
                        (true, true) => "localStorage · sessionStorage",
                        (true, false) => "localStorage",
                        (false, true) => "sessionStorage",
                        (false, false) => tr("aucune zone signalée"),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&site.site).size(11.0).monospace());
                        ui.label(RichText::new(zones).size(11.0).color(colors.muted));
                    });
                }
            }
        });
        if refresh {
            self.storage_notice = browser.inspect_page_storage().err();
            ui.ctx().request_repaint();
        }
        if clear {
            self.storage_notice = browser.clear_page_storage().err();
            ui.ctx().request_repaint();
        }
    }

    fn empty_state(&self, ui: &mut egui::Ui, title: &str, description: &str) {
        let colors = theme::colors(ui.ctx());
        let content_width = ui.available_width().min(510.0);
        ui.add_space(35.0);
        ui.vertical_centered(|ui| {
            // Allocate the bounded region before centring its contents.
            // set_max_width on an already-centred cursor shifts its origin.
            ui.allocate_ui_with_layout(
                egui::vec2(content_width, 0.0),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    widgets::icon(ui, widgets::Icon::Analysis, colors.activity, 47.0);
                    ui.add_space(16.0);
                    ui.add(egui::Label::new(RichText::new(title).size(19.0).strong()).wrap());
                    ui.add_space(7.0);
                    theme::description(ui, description);
                },
            );
        });
    }
}

fn table_widths(available: f32) -> [f32; 5] {
    // Five cells and their spacing, plus the row's horizontal insets.
    let content = (available - 56.0).max(420.0);
    [
        42.0,
        85.0,
        content * 0.22,
        80.0,
        (content * 0.78 - 207.0).max(75.0),
    ]
}

fn cell(ui: &mut egui::Ui, text: &str, width: f32, color: egui::Color32, size: f32) {
    ui.add_sized(
        [width, 36.0],
        egui::Label::new(RichText::new(text).size(size).color(color)).truncate(),
    )
    .on_hover_text(text);
}

fn outcome_color(ctx: &egui::Context, outcome: EventOutcome) -> egui::Color32 {
    let colors = theme::colors(ctx);
    match outcome {
        EventOutcome::Allowed => colors.activity,
        EventOutcome::Blocked => colors.warning,
        EventOutcome::Observed => colors.muted,
        EventOutcome::Failed => colors.error,
    }
}

fn text_line(ui: &egui::Ui, rect: egui::Rect, text: &str, color: egui::Color32, size: f32) {
    let mut layout =
        egui::text::LayoutJob::simple_singleline(text.to_owned(), theme::body(size), color);
    layout.wrap.max_width = rect.width().max(0.0);
    layout.wrap.max_rows = 1;
    layout.wrap.break_anywhere = true;
    let galley = ui.fonts(|fonts| fonts.layout_job(layout));
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .galley(
            egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
}

fn compact_row(ui: &egui::Ui, rect: egui::Rect, event: &AnalysisEvent) {
    let colors = theme::colors(ui.ctx());
    let content = rect.shrink2(egui::vec2(10.0, 6.0));
    let line = |top: f32, height: f32| {
        egui::Rect::from_min_size(
            egui::pos2(content.left(), content.top() + top),
            egui::vec2(content.width(), height),
        )
    };
    text_line(
        ui,
        line(0.0, 23.0),
        if event.domain.is_empty() {
            "Local"
        } else {
            &event.domain
        },
        colors.text,
        14.0,
    );
    let status = line(24.0, 20.0);
    let split = status.left() + status.width() * 0.48;
    text_line(
        ui,
        egui::Rect::from_min_max(status.min, egui::pos2(split, status.bottom())),
        tr(event.kind.label()),
        colors.muted,
        12.0,
    );
    text_line(
        ui,
        egui::Rect::from_min_max(egui::pos2(split + 8.0, status.top()), status.max),
        tr(event.outcome.label()),
        outcome_color(ui.ctx(), event.outcome),
        12.0,
    );
    text_line(ui, line(46.0, 20.0), &event.resource, colors.muted, 12.0);
}

fn detail(
    ui: &mut egui::Ui,
    event: &AnalysisEvent,
    selected: &mut Option<u64>,
    maximum_height: f32,
) {
    let colors = theme::colors(ui.ctx());
    egui::Frame::new().fill(colors.card).corner_radius(theme::RADIUS_FIELD)
        .inner_margin(8).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.set_height((maximum_height - 16.0).max(0.0));
            let (header, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::hover());
            let close = egui::Rect::from_min_size(egui::pos2(header.right() - 76.0, header.top()), egui::vec2(76.0, 44.0));
            let heading = egui::Rect::from_min_max(header.min, egui::pos2(close.left() - 8.0, header.top() + 22.0));
            text_line(ui, heading, &tr_format!("{} · n°{}", "{} · #{}", tr(event.kind.label()), event.sequence), colors.text, 13.0);
            text_line(ui, heading.translate(egui::vec2(0.0, 22.0)), tr(event.outcome.label()), outcome_color(ui.ctx(), event.outcome), 12.0);
            widgets::in_rect(ui, close, |ui| {
                if widgets::secondary(ui, tr("Fermer")).clicked() {
                    *selected = None;
                    ui.ctx().request_repaint();
                }
            });
            egui::ScrollArea::vertical().id_salt("analysis_detail_body")
                .auto_shrink([false, false]).min_scrolled_height(0.0).max_height(ui.available_height().max(0.0))
                .show(ui, |ui| {
                    ui.label(RichText::new(tr_format!("Onglet {} · {}", "Tab {} · {}", event.tab_id, theme::bytes(event.bytes))).size(12.0).color(colors.muted));
                    ui.add(egui::Label::new(RichText::new(&event.resource).size(12.0).monospace()).wrap());
                    ui.label(RichText::new(tr(&event.detail)).size(12.0).color(colors.muted));
                    if event.kind == EventKind::Cookie {
                        theme::description(ui, tr("Valeur exclue du journal. Une proposition ou une décision ne prouve pas la conservation du cookie."));
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicBool, Arc};

    struct NoNetwork;
    impl genez_application::NetworkPort for NoNetwork {
        fn fetch(
            &self,
            _: &genez_application::FetchRequest,
        ) -> Result<genez_application::FetchResponse, String> {
            Err("Analysis UI tests must not fetch resources".into())
        }
    }

    struct NoScripts;
    impl genez_application::ScriptPort for NoScripts {
        fn execute(
            &self,
            _: &genez_script::ScriptInput,
            _: &AtomicBool,
        ) -> Result<genez_script::ScriptOutput, String> {
            Err("Analysis UI tests must not run scripts".into())
        }
    }

    fn browser() -> Browser {
        Browser::new(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
        )
        .unwrap()
    }

    fn event(index: usize) -> AnalysisEvent {
        AnalysisEvent {
            sequence: 0,
            tab_id: 1,
            domain: "assets.example.test".into(),
            kind: EventKind::Script,
            outcome: EventOutcome::Blocked,
            resource: format!("https://assets.example.test/asset-{index}.js"),
            detail: "Ressource bloquée par les règles du profil.".into(),
            bytes: 128,
        }
    }

    fn draw(
        view: &mut AnalysisView,
        browser: &mut Browser,
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, egui::Rect) {
        let mut content = egui::Rect::NOTHING;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().inner_margin(0))
                    .show(ctx, |ui| {
                        view.show(browser, ui);
                        content = ui.min_rect();
                    });
            },
        );
        (output, content)
    }

    fn text_rect(output: &egui::FullOutput, value: &str) -> Option<egui::Rect> {
        fn find(shape: &egui::Shape, value: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == value => {
                    Some(shape.visual_bounding_rect())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, value)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, value))
    }

    #[test]
    fn compact_empty_and_filtered_states_stay_within_the_module_width() {
        for filtered in [false, true] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut browser = browser();
            let mut view = AnalysisView::default();
            if filtered {
                browser.analysis.push(event(0));
                view.filters.query = "resource-absent-from-the-journal".into();
            }
            let size = egui::vec2(352.0, 320.0);
            let _ = draw(&mut view, &mut browser, &ctx, size, Vec::new());
            let (output, content) = draw(&mut view, &mut browser, &ctx, size, Vec::new());
            assert!(
                content.right() <= size.x + 1.0,
                "Empty state widens the module: {content:?}"
            );
            let title = if filtered {
                "Aucun échange ne correspond à ces filtres."
            } else {
                "Votre navigation laisse des indices."
            };
            let heading =
                text_rect(&output, title).expect("The genuine empty state must be rendered");
            assert!(
                heading.left() >= 0.0 && heading.right() <= size.x + 1.0,
                "Empty-state heading exceeds the module: {heading:?}"
            );
        }
    }

    #[test]
    fn compact_journal_virtualizes_long_rings_and_keeps_detail_close_reachable() {
        for height in [320.0, 404.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut browser = browser();
            for index in 0..2_000 {
                browser.analysis.push(event(index));
            }
            let mut view = AnalysisView {
                selected: Some(2_000),
                ..Default::default()
            };
            let size = egui::vec2(352.0, height);
            let _ = draw(&mut view, &mut browser, &ctx, size, Vec::new());
            let (output, content) = draw(&mut view, &mut browser, &ctx, size, Vec::new());
            assert!(
                content.right() <= size.x + 1.0 && content.bottom() <= size.y + 1.0,
                "Compact journal overflow: {content:?} in {size:?}"
            );
            assert!(
                output.shapes.len() < 200,
                "The compact journal must build visible rows only, not 2,000 cards"
            );
            let close = text_rect(&output, "Fermer")
                .expect("The selected event must retain its close action");
            assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(close));
            for pressed in [true, false] {
                let _ = draw(
                    &mut view,
                    &mut browser,
                    &ctx,
                    size,
                    vec![
                        egui::Event::PointerMoved(close.center()),
                        egui::Event::PointerButton {
                            pos: close.center(),
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(
                view.selected, None,
                "The visible detail close action must work in the compact module"
            );
            assert_eq!(view.indices.len(), 2_000);
            assert_eq!(browser.analysis.indexed_events().len(), 2_000);
        }
    }

    #[test]
    fn compact_and_wide_views_share_filters_and_refresh_indices_after_ring_eviction() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut browser = browser();
        browser.analysis = genez_domain::analysis::AnalysisStore::new(4);
        let mut first = event(0);
        first.kind = EventKind::Request;
        browser.analysis.push(first);
        browser.analysis.push(event(1));
        let mut other = event(2);
        other.domain = "other.example.test".into();
        browser.analysis.push(other);
        browser.analysis.push(event(3));
        let mut view = AnalysisView {
            filters: Filters {
                domain: "assets.example.test".into(),
                kind: Some(EventKind::Script),
                outcome: Some(EventOutcome::Blocked),
                query: "ASSET-".into(),
            },
            ..Default::default()
        };
        let _ = draw(
            &mut view,
            &mut browser,
            &ctx,
            egui::vec2(352.0, 404.0),
            Vec::new(),
        );
        assert_eq!(view.indices, [3, 1]);
        let allocation = view.indices.as_ptr();
        let key = view.ring_key;
        let _ = draw(
            &mut view,
            &mut browser,
            &ctx,
            egui::vec2(960.0, 900.0),
            Vec::new(),
        );
        assert_eq!(view.indices, [3, 1]);
        assert_eq!(view.indices.as_ptr(), allocation);
        assert_eq!(view.ring_key, key);
        browser.analysis.push(event(4));
        let _ = draw(
            &mut view,
            &mut browser,
            &ctx,
            egui::vec2(352.0, 404.0),
            Vec::new(),
        );
        assert_eq!(view.indices, [3, 2, 0]);
        assert_ne!(view.ring_key, key);
        assert_eq!(browser.analysis.dropped(), 1);
    }

    #[test]
    fn private_data_purge_forgets_filters_domains_selection_and_storage_errors() {
        let mut view = AnalysisView {
            filters: Filters {
                domain: "private.test".into(),
                query: "private search".into(),
                ..Default::default()
            },
            domains: vec!["private.test".into()],
            selected: Some(7),
            storage_notice: Some("private origin storage error".into()),
            storage_key: Some(genez_application::SessionKey {
                tab: 1,
                generation: 3,
            }),
            ..Default::default()
        };
        view.cached_filters = view.filters.clone();
        view.invalidate();
        assert!(view.filters == Filters::default());
        assert!(view.cached_filters == Filters::default());
        assert!(view.domains.is_empty());
        assert!(view.indices.is_empty());
        assert!(view.selected.is_none());
        assert!(view.storage_notice.is_none());
        assert!(view.storage_key.is_none());
    }
}
