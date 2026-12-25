//! A single ordered collection. Filters index the original entries and never
//! mutate order. A draft follows its original URL, even if Ctrl+D changes the list.
use super::*;
use crate::i18n::tr;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Library {
    query: String,
    tag: Option<String>,
    expanded: bool,
    indexed_revision: Option<u64>,
    labels: BTreeMap<String, String>,
    draft: Option<Draft>,
}

#[derive(Default)]
struct Draft {
    original: Option<String>,
    title: String,
    address: String,
    tags: String,
    error: Option<String>,
}

impl Draft {
    fn edit(item: &HomeFavorite) -> Self {
        Self {
            original: Some(item.url.clone()),
            title: item.title.clone(),
            address: item.url.clone(),
            tags: item.tags.join(", "),
            error: None,
        }
    }

    fn save(&self, items: &mut Vec<HomeFavorite>) -> Result<(), String> {
        let url = genez_application::normalize_address(&self.address)
            .map_err(|error| error.to_string())?
            .to_string();
        let index = self
            .original
            .as_ref()
            .map(|original| {
                items
                    .iter()
                    .position(|f| f.url == *original)
                    .ok_or(tr("Ce favori a été retiré pendant la modification."))
            })
            .transpose()?;
        if items
            .iter()
            .enumerate()
            .any(|(i, f)| Some(i) != index && f.url == url)
        {
            return Err(tr("Cette adresse figure déjà dans les favoris.").into());
        }
        if index.is_none() && items.len() >= 128 {
            return Err(tr("La limite de 128 favoris est atteinte.").into());
        }
        let title = self.title.trim();
        let item = HomeFavorite {
            title: if title.is_empty() {
                url.chars().take(256).collect()
            } else {
                title.into()
            },
            tags: HomeFavorite::parse_tags(&self.tags)?,
            favicon: index
                .filter(|&i| items[i].url == url)
                .and_then(|i| items[i].favicon.clone()),
            url,
        };
        HomeFavorite::validate_all(std::slice::from_ref(&item))?;
        if let Some(i) = index {
            items[i] = item;
        } else {
            items.push(item);
        }
        Ok(())
    }
}

impl Library {
    pub(crate) fn create(&mut self) {
        self.draft = Some(Draft::default());
    }

    fn matches(&self, item: &HomeFavorite, query: &str) -> bool {
        self.tag.as_ref().is_none_or(|tag| {
            if tag.is_empty() {
                item.tags.is_empty()
            } else {
                item.tags.iter().any(|t| t.to_lowercase() == *tag)
            }
        }) && item.matches_query(query)
    }

    fn controls(&mut self, ui: &mut egui::Ui, items: &[HomeFavorite], revision: u64) {
        if self.indexed_revision != Some(revision) {
            self.labels.clear();
            for tag in items.iter().flat_map(|item| &item.tags) {
                self.labels
                    .entry(tag.to_lowercase())
                    .or_insert_with(|| tag.clone());
            }
            if self
                .tag
                .as_ref()
                .is_some_and(|t| !t.is_empty() && !self.labels.contains_key(t))
            {
                self.tag = None;
            }
            self.indexed_revision = Some(revision);
        }
        field(
            ui,
            "favorite_filter",
            &mut self.query,
            tr("Rechercher un site ou une étiquette"),
            128,
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let selected = match &self.tag {
                None => tr("Toutes les étiquettes"),
                Some(t) => self
                    .labels
                    .get(t)
                    .map(String::as_str)
                    .unwrap_or(tr("Sans étiquette")),
            };
            let colors = theme::colors(ui.ctx());
            let width = (ui.available_width() - 100.).max(60.);
            let filter = ui.add_sized(
                [width, 44.],
                egui::Button::new(
                    RichText::new(selected)
                        .font(theme::body(13.))
                        .color(colors.text),
                )
                .fill(if self.expanded {
                    colors.hover
                } else {
                    colors.card
                })
                .stroke(Stroke::new(
                    1.0_f32,
                    if self.tag.is_some() || self.expanded {
                        colors.accent
                    } else {
                        colors.border
                    },
                ))
                .corner_radius(22)
                .truncate(),
            );
            let center = filter.rect.right_center() - egui::vec2(17., 0.);
            let sign = if self.expanded { -1. } else { 1. };
            ui.painter().add(egui::Shape::line(
                vec![
                    center + egui::vec2(-4., -2. * sign),
                    center + egui::vec2(0., 2. * sign),
                    center + egui::vec2(4., -2. * sign),
                ],
                Stroke::new(1.5_f32, colors.muted),
            ));
            if filter.on_hover_text(tr("Filtrer par étiquette")).clicked() {
                self.expanded = !self.expanded;
            }
            if widgets::primary(ui, tr("Ajouter")).clicked() {
                self.create();
            }
        });
        // The entire library is already a foreground panel. Expanding in the
        // flow keeps the options above the page and below the panel header.
        if self.expanded {
            ui.add_space(6.);
            egui::ScrollArea::vertical()
                .id_salt("favorite_categories")
                .max_height((ui.available_height() * 0.48).clamp(72., 188.))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().interact_size.y = 34.;
                        let mut option = |key: Option<&str>, label: &str| {
                            if ui
                                .selectable_label(self.tag.as_deref() == key, label)
                                .clicked()
                            {
                                self.tag = key.map(str::to_owned);
                                self.expanded = false;
                            }
                        };
                        option(None, tr("Toutes"));
                        option(Some(""), tr("Sans étiquette"));
                        for (id, tag) in &self.labels {
                            option(Some(id), tag);
                        }
                    });
                });
        }
    }
}

fn field(ui: &mut egui::Ui, id: &'static str, text: &mut String, hint: &str, max: usize) {
    let id = egui::Id::new(id);
    widgets::text_field(
        ui,
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .char_limit(max)
            .desired_width(f32::INFINITY),
    );
    // Do not keep private profile data in the shared egui undo buffer.
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
        state.clear_undoer();
        state.store(ui.ctx(), id);
    }
}

impl GenezApp {
    fn favorite_editor(&mut self, ui: &mut egui::Ui) {
        let Some(draft) = self.library.draft.as_mut() else {
            return;
        };
        let mut close = false;
        let mut saved = false;
        egui::ScrollArea::vertical()
            .id_salt("favorite_editor")
            .show(ui, |ui| {
                ui.label(
                    RichText::new(if draft.original.is_some() {
                        tr("Modifier le favori")
                    } else {
                        tr("Nouveau favori")
                    })
                    .strong(),
                );
                ui.add_space(12.);
                ui.label(tr("Nom"));
                field(
                    ui,
                    "favorite_name",
                    &mut draft.title,
                    tr("Nom du site"),
                    256,
                );
                ui.label(tr("Adresse"));
                field(
                    ui,
                    "favorite_address",
                    &mut draft.address,
                    "https://exemple.fr",
                    8192,
                );
                ui.label(tr("Étiquettes"));
                field(
                    ui,
                    "favorite_tags",
                    &mut draft.tags,
                    tr("Travail, Rust, Lecture"),
                    224,
                );
                theme::description(ui, tr("Jusqu’à 8 étiquettes séparées par des virgules."));
                let mut tags = BTreeMap::new();
                for tag in self.favorites.iter().flat_map(|f| &f.tags) {
                    tags.entry(tag.to_lowercase()).or_insert(tag.as_str());
                }
                if !tags.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for (key, tag) in tags.into_iter().take(16) {
                            let present = draft
                                .tags
                                .split(',')
                                .any(|t| t.trim().to_lowercase() == key);
                            if ui.selectable_label(present, tag).clicked() {
                                let mut values: Vec<_> = draft
                                    .tags
                                    .split(',')
                                    .map(str::trim)
                                    .filter(|t| !t.is_empty() && t.to_lowercase() != key)
                                    .collect();
                                if !present {
                                    values.push(tag);
                                }
                                draft.tags = values.join(", ");
                            }
                        }
                    });
                }
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled_ui(!draft.address.trim().is_empty(), |ui| {
                            widgets::primary(ui, tr("Enregistrer"))
                        })
                        .inner
                        .clicked()
                    {
                        match draft.save(&mut self.favorites) {
                            Ok(()) => {
                                self.favorite_revision += 1;
                                saved = true;
                            }
                            Err(error) => draft.error = Some(error),
                        }
                    }
                    close |= widgets::secondary(ui, tr("Annuler")).clicked();
                });
                if let Some(error) = &draft.error {
                    ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
                }
            });
        if saved {
            self.library = Library::default();
        } else if close {
            self.library.draft = None;
        }
    }

    pub(super) fn library(&mut self, ui: &mut egui::Ui, favorites: bool) {
        let colors = theme::colors(ui.ctx());
        if favorites {
            if self.library.draft.is_some() {
                self.favorite_editor(ui);
                return;
            }
            self.library
                .controls(ui, &self.favorites, self.favorite_revision);
        } else {
            if self.browser.settings.history_disabled {
                ui.label(RichText::new(tr("Historique désactivé")).strong());
                theme::description(ui, tr("Seule la page courante de chaque onglet est conservée. Analyse et restauration suspendues. Les cookies et favoris suivent leurs propres réglages."));
                return;
            }
            theme::description(ui, tr("Désactiver ferme tous les onglets et efface les visites, l’analyse et la session enregistrée."));
        }
        ui.add_space(8.);
        let items = if favorites {
            &self.favorites
        } else {
            &self.visits
        };
        let query = self.library.query.trim().to_lowercase();
        let rows: Vec<usize> = if favorites {
            (0..items.len())
                .filter(|&i| self.library.matches(&items[i], &query))
                .collect()
        } else {
            (0..items.len()).rev().collect()
        };
        if rows.is_empty() {
            if !favorites {
                theme::description(
                    ui,
                    tr("Les pages ouvertes apparaîtront ici pendant cette session."),
                );
            } else if items.is_empty() {
                theme::description(
                    ui,
                    tr("Ajoutez un site ici ou utilisez l’étoile dans la barre d’adresse."),
                );
            } else {
                theme::description(ui, tr("Aucun favori ne correspond."));
                if widgets::secondary(ui, tr("Effacer les filtres")).clicked() {
                    self.library = Library::default();
                }
            }
            return;
        }
        if favorites {
            theme::description(
                ui,
                &tr_format!(
                    "{} sur {}  ·  Les 8 premiers figurent sur l’accueil.",
                    "{} of {}  ·  The first 8 appear on the home page.",
                    rows.len(),
                    items.len()
                ),
            );
        }
        let mut navigate = None;
        let mut remove = None;
        let mut promote = None;
        let height = if favorites { 78. } else { 58. };
        egui::ScrollArea::vertical()
            .id_salt(if favorites {
                "favorites_module_list"
            } else {
                "history_module_list"
            })
            .auto_shrink([false, false])
            .min_scrolled_height(0.)
            .max_height(ui.available_height())
            .show_rows(ui, height, rows.len(), |ui, range| {
                for row in range {
                    let index = rows[row];
                    let item = &items[index];
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), height),
                        Sense::hover(),
                    );
                    let mut target = rect;
                    if favorites {
                        target.max.x -= CONTROL_SIZE * 3.;
                    }
                    let response =
                        ui.interact(target, ui.id().with(("site", index)), Sense::click());
                    let title = if item.title.is_empty() {
                        &item.url
                    } else {
                        &item.title
                    };
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), title)
                    });
                    if response.hovered() || response.has_focus() {
                        ui.painter()
                            .rect_filled(target, theme::RADIUS_FIELD, colors.card);
                    }
                    if response.on_hover_text(&item.url).clicked() {
                        navigate = Some(item.url.clone());
                    }
                    let center = rect.min + egui::vec2(16., 21.);
                    if !self.site_icons.paint(
                        ui,
                        egui::Rect::from_center_size(center, egui::Vec2::splat(21.)),
                        item.favicon.as_ref(),
                    ) {
                        widgets::paint_icon(ui, center, Icon::Globe, colors.muted, 9.);
                    }
                    let text_rect = |y: f32, right: f32| {
                        egui::Rect::from_min_max(
                            rect.min + egui::vec2(36., y),
                            egui::pos2(right - 4., rect.top() + y + 20.),
                        )
                    };
                    paint_elided_text(
                        ui,
                        text_rect(5., target.right()),
                        title,
                        theme::strong(14.),
                        colors.text,
                    );
                    paint_elided_text(
                        ui,
                        text_rect(26., target.right()),
                        &item.url,
                        theme::body(12.),
                        colors.muted,
                    );
                    if favorites {
                        let tags = if item.tags.is_empty() {
                            tr("Sans étiquette").into()
                        } else {
                            item.tags.join("   ·   ")
                        };
                        paint_elided_text(
                            ui,
                            text_rect(47., rect.right()),
                            &tags,
                            theme::body(12.),
                            if item.tags.is_empty() {
                                colors.muted
                            } else {
                                colors.accent
                            },
                        );
                        let mut button = |n: f32, icon, label, enabled| {
                            let rect = control_rect(egui::pos2(
                                rect.right() - (n + 0.5) * CONTROL_SIZE,
                                rect.top() + 24.,
                            ));
                            let mut clicked = false;
                            widgets::in_rect(ui, rect, |ui| {
                                clicked = widgets::icon_button(ui, icon, label, enabled).clicked();
                            });
                            clicked
                        };
                        if button(
                            2.,
                            Icon::Home,
                            tr("Placer en tête de l’accueil"),
                            index != 0,
                        ) {
                            promote = Some(index);
                        }
                        if button(
                            1.,
                            Icon::Edit,
                            tr("Modifier le nom, l’adresse et les étiquettes"),
                            true,
                        ) {
                            self.library.draft = Some(Draft::edit(item));
                        }
                        if button(0., Icon::Close, tr("Retirer ce favori"), true) {
                            remove = Some(index);
                        }
                    }
                    ui.painter().hline(
                        rect.x_range(),
                        rect.bottom(),
                        Stroke::new(1.0_f32, colors.muted.gamma_multiply(0.15)),
                    );
                }
            });
        if let Some(index) = remove {
            self.favorites.remove(index);
            self.favorite_revision += 1;
        }
        if let Some(index) = promote {
            self.favorites[..=index].rotate_right(1);
            self.favorite_revision += 1;
        }
        if let Some(address) = navigate {
            self.navigate(&address);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_after_reordering_is_atomic_and_filters_combine() {
        let mut items = HomeFavorite::defaults();
        items[0].favicon = Some(vec![20; 4096].into());
        let mut draft = Draft::edit(&items[0]);
        items.swap(0, 1);
        draft.tags = "Rust, Web, RUST".into();
        draft.title = "Projets".into();
        draft.save(&mut items).unwrap();
        assert_eq!(items[1].title, "Projets");
        assert!(items[1].favicon.is_some());
        let filter = Library {
            tag: Some("rust".into()),
            ..Default::default()
        };
        assert!(filter.matches(&items[1], "web"));
        assert!(!filter.matches(&items[1], "absent"));
        assert!(!filter.matches(&items[0], ""));
        let saved = items.clone();
        draft.address = items[0].url.clone();
        assert!(draft.save(&mut items).is_err());
        assert!(saved == items);
        draft.address = "https://elsewhere.test/".into();
        draft.save(&mut items).unwrap();
        assert!(items[1].favicon.is_none());
        assert!(draft.save(&mut items).is_err());
    }
}
