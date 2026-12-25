use super::*;
use crate::i18n::tr;
use crate::widgets::menu::{Item, List, Outcome, Popup};
use genez_application::validate_group_name;
use genez_domain::network::DIRECT;

const COLORS: [[u8; 3]; 8] = [
    [85, 161, 255],
    [39, 196, 159],
    [247, 179, 68],
    [181, 133, 255],
    [255, 116, 135],
    [64, 190, 215],
    [152, 195, 86],
    [143, 156, 176],
];

pub(super) enum Action {
    Menu(Option<TabItem>, Pos2, bool),
    NewTab,
    Reopen,
    Placement(TabPlacement),
    Reload(u64),
    Select(u64),
    Close(u64),
    Route(u64, Option<String>),
    Move(TabMove),
    Create(u64, Option<u64>),
    Edit(TabGroupId),
    Toggle(TabGroupId),
    New(TabGroupId),
    Leave(u64),
    Dissolve(TabGroupId),
}

pub(super) struct TabMenu {
    pub(super) item: Option<TabItem>,
    popup: Popup,
}

enum EditTarget {
    Existing(TabGroupId),
    Create(u64, Option<u64>),
}

pub(super) struct GroupEditor {
    target: EditTarget,
    name: String,
    color: [u8; 3],
    hex: String,
    focus: bool,
}

impl GroupEditor {
    pub(super) fn clear_input(ctx: &egui::Context) {
        // Undo buffers must not leak names across dialogs.
        ctx.data_mut(|data| {
            for id in ["tab_group_name", "tab_group_hex"] {
                data.remove::<egui::text_edit::TextEditState>(Id::new(id));
            }
        });
    }

    fn new(target: EditTarget, name: String, color: [u8; 3]) -> Self {
        Self {
            target,
            name,
            color,
            hex: theme::hex(Color32::from_rgb(color[0], color[1], color[2])),
            focus: true,
        }
    }

    fn show(&mut self, ctx: &egui::Context, browser: &mut Browser) -> Result<bool, String> {
        let colors = theme::colors(ctx);
        let create = matches!(self.target, EditTarget::Create(..));
        let modal = egui::Modal::new(Id::new("tab_group_editor"))
            .frame(panel_frame(ctx).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(328.0);
                ui.heading(if create {
                    tr("Nouveau groupe")
                } else {
                    tr("Modifier le groupe")
                });
                ui.add_space(8.0);
                ui.label(tr("Nom du groupe"));
                let input = ui.add_sized(
                    [328., CONTROL_SIZE],
                    egui::TextEdit::singleline(&mut self.name)
                        .id(Id::new("tab_group_name"))
                        .hint_text(tr("Travail, lecture…"))
                        .char_limit(48)
                        .vertical_align(Align::Center),
                );
                if self.focus && ctx.memory(|m| m.allows_interaction(ui.layer_id())) {
                    use egui::text::{CCursor, CCursorRange};
                    input.request_focus();
                    let mut state = egui::text_edit::TextEditState::default();
                    state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(self.name.chars().count()),
                    )));
                    state.store(ctx, input.id);
                    self.focus = false;
                }
                ui.add_space(6.0);
                ui.label(tr("Couleur"));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.;
                    for rgb in COLORS {
                        let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                        let (rect, choice) =
                            ui.allocate_exact_size(Vec2::splat(36.), Sense::click());
                        if choice.clicked() {
                            self.color = rgb;
                            self.hex = theme::hex(color);
                        }
                        ui.painter().circle_filled(rect.center(), 11., color);
                        if self.color == rgb || choice.hovered() || choice.has_focus() {
                            ui.painter().circle_stroke(
                                rect.center(),
                                15.,
                                Stroke::new(1.5_f32, colors.text),
                            );
                        }
                        choice.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                true,
                                self.color == rgb,
                                theme::hex(color),
                            )
                        });
                        choice.on_hover_text(theme::hex(color));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Personnalisée"));
                    if ui.color_edit_button_srgb(&mut self.color).changed() {
                        let [r, g, b] = self.color;
                        self.hex = theme::hex(Color32::from_rgb(r, g, b));
                    }
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.hex)
                                .id(Id::new("tab_group_hex"))
                                .char_limit(7)
                                .desired_width(88.),
                        )
                        .changed()
                    {
                        if let Ok(color) = theme::parse_hex(&self.hex) {
                            self.color = [color.r(), color.g(), color.b()];
                        }
                    }
                });
                let (preview, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.), Sense::hover());
                let [r, g, b] = self.color;
                ui.painter().rect_filled(preview, 12., colors.card);
                ui.painter().circle_filled(
                    preview.left_center() + egui::vec2(20., 0.),
                    7.,
                    Color32::from_rgb(r, g, b),
                );
                paint_elided_text(
                    ui,
                    Rect::from_min_max(
                        preview.min + egui::vec2(39., 0.),
                        preview.max - egui::vec2(12., 0.),
                    ),
                    self.name.trim(),
                    theme::strong(14.),
                    colors.text,
                );
                let valid = validate_group_name(self.name.trim())
                    .and_then(|_| theme::parse_hex(&self.hex).map(|_| ()));
                if let Err(message) = &valid {
                    ui.colored_label(colors.error, tr(message));
                }
                ui.add_space(6.);
                ui.horizontal(|ui| {
                    if widgets::secondary(ui, tr("Annuler")).clicked() {
                        return Some(false);
                    }
                    let commit = ui
                        .add_enabled_ui(valid.is_ok(), |ui| {
                            widgets::primary(
                                ui,
                                if create {
                                    tr("Créer le groupe")
                                } else {
                                    tr("Enregistrer")
                                },
                            )
                        })
                        .inner;
                    (valid.is_ok()
                        && (commit.clicked()
                            || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))))
                    .then_some(true)
                })
                .inner
            });
        if modal.inner == Some(true) {
            match self.target {
                EditTarget::Existing(id) => browser.edit_group(id, &self.name, self.color)?,
                EditTarget::Create(tab, also) => {
                    browser.create_group(tab, also, &self.name, self.color)?;
                }
            }
            return Ok(true);
        }
        Ok(modal.inner.is_some() || modal.should_close())
    }
}

impl TabMenu {
    fn choices<'a>(
        &self,
        browser: &'a Browser,
        placement: TabPlacement,
    ) -> Option<List<'a, Action>> {
        let mut menu = List::new();
        if !matches!(self.item, Some(TabItem::Group(_))) {
            menu.add(new_tab_item(browser), Action::NewTab);
            menu.add(reopen_item(browser), Action::Reopen);
        }
        match self.item {
            None => {
                menu.divide();
                menu.section(tr("Position des onglets"));
                for (target, label) in [
                    (TabPlacement::Top, tr("En haut")),
                    (TabPlacement::Left, tr("À gauche")),
                    (TabPlacement::Right, tr("À droite")),
                ] {
                    menu.add(
                        Item::new(Icon::Tabs(target), label).selected(placement == target),
                        Action::Placement(target),
                    );
                }
            }
            Some(TabItem::Tab(id)) => {
                let tab = browser.tabs.iter().find(|t| t.id == id)?;
                let active = id == browser.active_tab;
                if active && !tab.address.is_empty() {
                    menu.add(
                        Item::new(Icon::Refresh, tr("Actualiser")).hint("Ctrl+R"),
                        Action::Reload(id),
                    );
                }
                menu.divide();
                menu.add(
                    Item::new(Icon::Folder, tr("Créer un groupe…")),
                    Action::Create(id, None),
                );
                if let Some(group) = tab.group() {
                    menu.add(
                        Item::new(Icon::Edit, tr("Modifier le groupe…")),
                        Action::Edit(group),
                    );
                    menu.add(
                        Item::new(Icon::Remove, tr("Retirer du groupe")),
                        Action::Leave(id),
                    );
                }
                let mut groups = browser
                    .tab_groups()
                    .iter()
                    .filter(|g| Some(g.id) != tab.group())
                    .peekable();
                if groups.peek().is_some() {
                    menu.section(tr("Ajouter au groupe"));
                    for group in groups {
                        menu.add(
                            Item::group(&group.name, group.color),
                            Action::Move(TabMove {
                                source: TabItem::Tab(id),
                                destination: TabDrop::Into(group.id),
                            }),
                        );
                    }
                }
                if !browser.network.routes.is_empty() || tab.route.is_some() {
                    menu.divide();
                    menu.section(tr("Accès de cet onglet"));
                    menu.note(tr("Changer d’accès ferme la page courante. Chaque route possède ses propres cookies."));
                    let mut route = |icon, label, route: Option<&str>| {
                        menu.add(
                            Item::new(icon, label).selected(tab.route.as_deref() == route),
                            Action::Route(id, route.map(str::to_owned)),
                        );
                    };
                    route(Icon::User, tr("Hériter du profil"), None);
                    route(Icon::Globe, tr("Connexion directe"), Some(DIRECT));
                    for r in &browser.network.routes {
                        route(Icon::Shield, &r.name, Some(&r.id));
                    }
                }
                menu.divide();
                let close = Item::new(Icon::Close, tr("Fermer l’onglet")).danger();
                menu.add(
                    if active { close.hint("Ctrl+W") } else { close },
                    Action::Close(id),
                );
            }
            Some(TabItem::Group(id)) => {
                let group = browser.tab_group(id)?;
                menu.add(
                    Item::new(Icon::Edit, tr("Modifier le groupe…")),
                    Action::Edit(id),
                );
                menu.add(
                    Item::new(Icon::Plus, tr("Nouvel onglet dans le groupe"))
                        .enabled(browser.tabs.len() < genez_application::MAX_TABS),
                    Action::New(id),
                );
                let (icon, label) = if group.collapsed {
                    (Icon::ChevronRight, tr("Déplier le groupe"))
                } else {
                    (Icon::ChevronLeft, tr("Replier le groupe"))
                };
                menu.add(Item::new(icon, label), Action::Toggle(id));
                menu.divide();
                menu.add(
                    Item::new(Icon::Remove, tr("Dissocier les onglets")).danger(),
                    Action::Dissolve(id),
                );
            }
        }
        Some(menu)
    }
}

impl TabUi {
    pub(super) fn dismiss(&mut self, ctx: &egui::Context) {
        let target = if let Some(editor) = &self.editor {
            GroupEditor::clear_input(ctx);
            Some(widget_id(match editor.target {
                EditTarget::Existing(group) => TabItem::Group(group),
                EditTarget::Create(id, _) => TabItem::Tab(id),
            }))
        } else {
            self.menu.as_ref().map(|menu| {
                menu.item.map(widget_id).unwrap_or_else(|| {
                    Id::new(if self.side() {
                        "genez_home"
                    } else {
                        "genez_new_tab"
                    })
                })
            })
        };
        self.cancel();
        self.pending_focus = target;
        ctx.request_repaint();
    }
}

impl GenezApp {
    pub(crate) fn tab_popups(&mut self, ctx: &egui::Context) {
        if let Some(mut menu) = self.tab_ui.menu.take() {
            let Some(list) = menu.choices(&self.browser, self.tab_ui.layout.placement) else {
                return;
            };
            match menu
                .popup
                .show(ctx, Id::new("tab_context_menu"), panel_frame(ctx), list)
            {
                Outcome::Open => self.tab_ui.menu = Some(menu),
                Outcome::Dismiss => ctx.request_repaint(),
                Outcome::Run(command) => {
                    // Let the popup release its modal layer before opening an
                    // editor. Its activation key must not also confirm the form.
                    self.tab_action(ctx, command);
                    return;
                }
            }
        }
        if let Some(mut editor) = self.tab_ui.editor.take() {
            match editor.show(ctx, &mut self.browser) {
                Ok(false) => self.tab_ui.editor = Some(editor),
                Ok(true) => ctx.request_repaint(),
                Err(error) => self.notice = Some((error, true)),
            }
            if self.tab_ui.editor.is_none() {
                GroupEditor::clear_input(ctx);
            }
        }
    }

    pub(super) fn tab_action(&mut self, ctx: &egui::Context, action: Action) {
        if self.confirm_clear || self.window_chrome.blocks_input() {
            return;
        }
        ctx.request_repaint();
        let result = match action {
            Action::Menu(item, position, keyboard) => {
                self.release_page_pointer();
                self.clear_panel_sensitive_input();
                self.panel = None;
                self.closing_panel = None;
                self.suggestions_open = false;
                self.tab_ui.menu = Some(TabMenu {
                    item,
                    popup: Popup::new(position, keyboard),
                });
                Ok(())
            }
            Action::NewTab => {
                self.new_tab();
                Ok(())
            }
            Action::Reopen => {
                self.reopen_tab(ctx);
                Ok(())
            }
            Action::Placement(placement) => {
                self.tab_ui.set_layout(TabLayoutPreferences {
                    placement,
                    ..self.tab_ui.layout
                });
                Ok(())
            }
            Action::Reload(id) => {
                if self.browser.active_tab == id {
                    self.browser.reload();
                }
                Ok(())
            }
            Action::Select(id) => {
                self.select_browser_tab(id);
                Ok(())
            }
            Action::Close(id) => {
                self.close_tab(id);
                Ok(())
            }
            Action::Route(id, route) => {
                // A click on the checked route must never tear down a live page.
                if !self
                    .browser
                    .tabs
                    .iter()
                    .any(|t| t.id == id && t.route != route)
                {
                    return;
                }
                self.release_page_pointer();
                self.browser.select_route(id, route).map(|()| {
                    self.renderer.invalidate();
                    self.live_renderer.invalidate();
                    self.reset_observed_locations();
                    self.tab_action(ctx, Action::Select(id));
                })
            }
            Action::New(group) => {
                let old = self.browser.active_tab;
                self.new_tab();
                let id = self.browser.active_tab;
                if old == id {
                    return;
                }
                self.browser.move_tabs(TabMove {
                    source: TabItem::Tab(id),
                    destination: TabDrop::Into(group),
                })
            }
            Action::Move(change) => self.browser.move_tabs(change),
            Action::Create(tab, also) => {
                let groups = self.browser.tab_groups();
                let n = groups.len();
                let mut index = n + 1;
                let mut name = tr_format!("Groupe {index}", "Group {index}");
                while groups.iter().any(|g| g.name == name) {
                    index += 1;
                    name = tr_format!("Groupe {index}", "Group {index}");
                }
                self.tab_ui.editor = Some(GroupEditor::new(
                    EditTarget::Create(tab, also),
                    name,
                    COLORS[n % COLORS.len()],
                ));
                Ok(())
            }
            Action::Edit(id) => {
                if let Some(group) = self.browser.tab_group(id) {
                    self.tab_ui.editor = Some(GroupEditor::new(
                        EditTarget::Existing(id),
                        group.name.clone(),
                        group.color,
                    ));
                }
                Ok(())
            }
            Action::Dissolve(id) => {
                self.browser.dissolve_group(id);
                Ok(())
            }
            Action::Leave(id) => self.browser.ungroup_tab(id),
            Action::Toggle(id) => {
                self.browser.toggle_group(id);
                Ok(())
            }
        };
        if let Err(message) = result {
            self.notice = Some((message, true));
        }
    }
}
