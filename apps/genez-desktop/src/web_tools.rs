//! Ephemeral controls bound to the active WebView generation and committed URL.
use crate::app::{GenezApp, View};
use crate::i18n::tr;
use eframe::egui::{self, Key, Modifiers};
use genez_application::{MouseButton, PageInput, PointerAction, SessionKey};
use genez_domain::{
    interaction::{web_origin, Action, Notice},
    network::Secret,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SiteRules {
    pub block_copy: bool,
    pub block_auth: bool,
    pub block_save: bool,
}

#[derive(Default)]
struct Search {
    query: String,
    index: usize,
    count: usize,
    request: u64,
    focus: bool,
    due: Option<Instant>,
}

impl Search {
    fn step(&mut self, previous: bool) {
        if self.count > 0 {
            self.index = (self.index + if previous { self.count - 1 } else { 1 }) % self.count;
        }
        self.due = Some(Instant::now());
        self.focus = true;
    }
}

pub(super) struct LinkTarget {
    pub url: String,
    pub background: bool,
}

#[derive(Default)]
pub(super) struct WebTools {
    owner: Option<SessionKey>,
    location: String,
    sequence: u64,
    search: Option<Search>,
    prompt: Option<Notice>,
    credentials: (Secret, Secret),
    link: Option<String>,
    copy: Option<(u64, Instant)>,
    pressed: Option<(MouseButton, LinkTarget)>,
    pub open: Option<LinkTarget>,
}

impl WebTools {
    pub(super) fn cancel_link_press(&mut self) {
        self.pressed = None;
        self.open = None;
    }

    fn finish_link_press(&mut self) {
        if let Some((_, target)) = self.pressed.take() {
            self.open = (self.link.as_ref() == Some(&target.url)).then_some(target);
        }
    }

    pub(super) fn prompt_open(&self) -> bool {
        self.prompt.is_some()
    }

    pub(super) fn find(&mut self, previous: Option<bool>) {
        let search = self.search.get_or_insert_with(Default::default);
        search.focus = true;
        if let Some(previous) = previous.filter(|_| !search.query.is_empty()) {
            search.step(previous);
        }
    }

    pub fn blocks(&self) -> bool {
        self.search.is_some() || self.prompt.is_some()
    }
    fn next(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }
    pub fn intercept(&mut self, input: &mut PageInput, rules: SiteRules) -> bool {
        match input {
            PageInput::Tool(Action::Copy { request, .. }) => {
                if rules.block_copy {
                    return true;
                }
                *request = self.next();
                self.copy = Some((*request, Instant::now()));
            }
            PageInput::Mouse {
                action,
                button,
                modifiers,
                ..
            } => {
                if *action == PointerAction::Down
                    && (*button == MouseButton::Middle
                        || (*button == MouseButton::Primary && (modifiers.ctrl || modifiers.meta)))
                {
                    // Capture the disposition with the original URL. Modifiers
                    // can be released before the button, or the link can change.
                    self.pressed = self.link.clone().map(|url| {
                        (
                            *button,
                            LinkTarget {
                                url,
                                background: !modifiers.shift,
                            },
                        )
                    });
                    return self.pressed.is_some();
                }
                if *action == PointerAction::Up
                    && self.pressed.as_ref().is_some_and(|(b, _)| b == button)
                {
                    self.finish_link_press();
                    return true;
                }
            }
            // The modifier may be released before the primary mouse button.
            PageInput::Pointer {
                action: PointerAction::Up,
                ..
            } if matches!(self.pressed, Some((MouseButton::Primary, _))) => {
                self.finish_link_press();
                return true;
            }
            PageInput::PointerLeave | PageInput::Focus { focused: false } => {
                self.pressed = None;
                self.link = None;
            }
            _ => {}
        }
        false
    }
}

impl GenezApp {
    pub(super) fn open_link_tab(&mut self, url: &str, background: bool) {
        if !genez_domain::interaction::web_link(url) {
            return;
        }
        if !background {
            self.release_page_pointer();
        }
        let previous = self.browser.active_tab;
        let route = self.browser.active().and_then(|t| t.route.clone());
        let next = self.browser.new_tab();
        if previous == next {
            self.notice = Some((tr("Limite d’onglets atteinte.").into(), true));
            return;
        }
        if let Err(message) = self
            .browser
            .select_route(next, route)
            .and_then(|_| self.browser.navigate(url))
        {
            self.browser.close_tab(next);
            self.notice = Some((message, true));
        }
        if background {
            self.browser.select_tab(previous);
        }
        self.sync_address();
    }
    pub(super) fn rules(&self) -> SiteRules {
        if self.site_rules.is_empty() {
            return SiteRules::default();
        }
        self.browser
            .active()
            .and_then(|t| t.committed_address())
            .and_then(web_origin)
            .and_then(|origin| self.site_rules.get(&origin).copied())
            .unwrap_or_default()
    }

    fn tool(&mut self, action: Action) {
        if let Err(reason) = self.browser.page_input(PageInput::Tool(action)) {
            self.notice = Some((reason, true));
        }
    }
    pub(super) fn poll_tools(&mut self, ctx: &egui::Context) {
        let key = self.browser.current_session_key();
        let location = self
            .browser
            .active()
            .and_then(|t| t.committed_address())
            .unwrap_or_default();
        if self.tools.owner != key || self.tools.location != location {
            self.tools = WebTools {
                owner: key,
                location: location.into(),
                sequence: self.tools.sequence,
                ..Default::default()
            };
        }
        let rules = self.rules();
        if self.tools.prompt.is_some() {
            return;
        }
        while let Some(note) = self.browser.take_notice() {
            match note {
                Notice::Found { request, count } => {
                    if let Some(search) =
                        self.tools.search.as_mut().filter(|s| s.request == request)
                    {
                        search.count = count;
                        if search.index >= count {
                            search.index = 0;
                        }
                    }
                }
                Notice::Link { url } => self.tools.link = url,
                Notice::Clipboard { request, text } => {
                    if !rules.block_copy
                        && self.tools.copy.is_some_and(|(id, t)| {
                            id == request && t.elapsed() < Duration::from_secs(1)
                        })
                        && ctx.input(|i| i.focused)
                    {
                        self.tools.copy = None;
                        ctx.copy_text(text);
                    }
                }
                Notice::Authentication {
                    request,
                    ref origin,
                } if rules.block_auth
                    || web_origin(&self.tools.location).as_ref() != Some(origin) =>
                {
                    let _ = self
                        .browser
                        .page_input(PageInput::Tool(Action::Authenticate {
                            request,
                            credentials: None,
                        }));
                }
                note => {
                    self.tools.prompt = Some(note);
                    self.tools.credentials = Default::default();
                    break;
                }
            }
        }
    }

    pub(super) fn reopen_tab(&mut self, ctx: &egui::Context) {
        self.release_page_pointer();
        if let Err(reason) = self.browser.reopen_closed() {
            self.notice = Some((reason, true));
        }
        self.view = self.active_tab_view();
        self.sync_address();
        self.close_panel(ctx);
    }

    pub(super) fn set_page_zoom(&mut self, target: u16) {
        match self.browser.zoom_to(target) {
            Ok(()) => {
                self.notice = Some((
                    tr_format!("Zoom {} %", "Zoom {}%", target.clamp(50, 300)),
                    false,
                ))
            }
            Err(error) => self.notice = Some((error, true)),
        }
    }

    pub(super) fn zoom_by_steps(&mut self, steps: i16) {
        let Some(tab) = self.browser.active().filter(|t| t.live_page) else {
            return;
        };
        let target = tab
            .zoom
            .saturating_add_signed(steps.saturating_mul(10))
            .clamp(50, 300);
        if tab.zoom != target {
            self.set_page_zoom(target);
        }
    }

    pub(super) fn show_web_tools(&mut self, ctx: &egui::Context) {
        if self.browser.current_session_key() != self.tools.owner
            || self.view != View::Browser
            || self.panel.is_some()
            || self.confirm_clear
        {
            return;
        }
        if let Some(prompt) = self.tools.prompt.take() {
            let mut action = None;
            let mut close = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            egui::Window::new(tr("Page web"))
                .id(egui::Id::new("web_control"))
                .collapsible(false)
                .resizable(false)
                .default_width(340.)
                .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
                .show(ctx, |ui| {
                    ui.strong(web_origin(&self.tools.location).unwrap_or_default());
                    ui.separator();
                    match &prompt {
                        Notice::Select {
                            request,
                            options,
                            selected,
                        } => {
                            egui::ScrollArea::vertical()
                                .max_height(280.)
                                .show(ui, |ui| {
                                    for (id, label) in options {
                                        if ui
                                            .selectable_label(Some(*id) == *selected, label)
                                            .clicked()
                                        {
                                            action = Some(Action::Choose {
                                                request: *request,
                                                selection: Some(*id),
                                            });
                                            close = true;
                                        }
                                    }
                                });
                        }
                        Notice::Authentication { request, .. } => {
                            ui.label(tr("Authentification HTTP"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.tools.credentials.0 .0)
                                    .hint_text(tr("Identifiant"))
                                    .char_limit(128),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.tools.credentials.1 .0)
                                    .password(true)
                                    .hint_text(tr("Mot de passe"))
                                    .char_limit(1024),
                            );
                            if ui.button(tr("Se connecter")).clicked() {
                                action = Some(Action::Authenticate {
                                    request: *request,
                                    credentials: Some(std::mem::take(&mut self.tools.credentials)),
                                });
                                close = true;
                            }
                        }
                        Notice::Context { link, image } => {
                            for (title, url) in [(tr("Lien"), link), ("Image", image)] {
                                if let Some(url) = url {
                                    ui.label(title);
                                    ui.add(egui::Label::new(url).truncate()).on_hover_text(url);
                                    if ui.button(tr("Ouvrir dans un nouvel onglet")).clicked() {
                                        self.open_link_tab(url, false);
                                        close = true;
                                    }
                                    if ui.button(tr("Copier l’adresse")).clicked() {
                                        ctx.copy_text(url.clone());
                                        close = true;
                                    }
                                    if !self.rules().block_save
                                        && ui.button(tr("Enregistrer sous…")).clicked()
                                    {
                                        self.toggle_panel(ctx, crate::app::Panel::Downloads);
                                        self.download_url = url.clone();
                                        close = true;
                                    }
                                }
                            }
                            if !self.rules().block_copy
                                && ui.button(tr("Copier la sélection")).clicked()
                            {
                                let request = self.tools.next();
                                self.tools.copy = Some((request, Instant::now()));
                                action = Some(Action::Copy {
                                    request,
                                    cut: false,
                                });
                                close = true;
                            }
                        }
                        _ => {}
                    }
                    close |= ui.button(tr("Fermer")).clicked();
                });
            if close {
                self.tools.credentials = Default::default();
                if let Some(action) = action.or(match prompt {
                    Notice::Select { request, .. } => Some(Action::Choose {
                        request,
                        selection: None,
                    }),
                    Notice::Authentication { request, .. } => Some(Action::Authenticate {
                        request,
                        credentials: None,
                    }),
                    _ => None,
                }) {
                    self.tool(action);
                }
            } else {
                self.tools.prompt = Some(prompt)
            }
            return;
        }
        if let Some(mut search) = self.tools.search.take() {
            let mut close = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            let (mut prev, mut next) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::SHIFT, Key::Enter),
                    i.consume_key(Modifiers::NONE, Key::Enter),
                )
            });
            egui::Area::new("find_on_page".into())
                .anchor(egui::Align2::RIGHT_TOP, [-14., 106.])
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut search.query)
                                    .desired_width(185.)
                                    .char_limit(128)
                                    .hint_text(tr("Rechercher dans la page")),
                            );
                            if search.focus {
                                edit.request_focus();
                                search.focus = false;
                            }
                            if edit.changed() {
                                search.index = 0;
                                search.count = 0;
                                search.due = Some(Instant::now() + Duration::from_millis(100));
                            }
                            ui.label(format!(
                                "{}/{}",
                                if search.count == 0 {
                                    0
                                } else {
                                    search.index + 1
                                },
                                search.count
                            ));
                            prev |= ui
                                .button("↑")
                                .on_hover_text(tr("Résultat précédent · Maj+F3"))
                                .clicked();
                            next |= ui
                                .button("↓")
                                .on_hover_text(tr("Résultat suivant · F3"))
                                .clicked();
                            close |= ui.button("×").on_hover_text(tr("Fermer")).clicked();
                        });
                    });
                });
            if prev || next {
                search.step(prev);
            }
            if close || search.due.is_some_and(|d| Instant::now() >= d) {
                search.request = self.tools.next();
                search.due = None;
                self.tool(Action::Find {
                    request: search.request,
                    index: search.index,
                    query: if close {
                        String::new()
                    } else {
                        search.query.clone()
                    },
                });
            }
            if let Some(due) = search.due {
                ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            }
            if !close {
                self.tools.search = Some(search);
            }
        } else if let Some(link) = &self.tools.link {
            egui::Area::new("hovered_link".into())
                .anchor(egui::Align2::LEFT_BOTTOM, [8., -8.])
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width((ctx.screen_rect().width() * 0.7).min(700.));
                        ui.add(egui::Label::new(link).truncate());
                    });
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::InputModifiers;

    #[test]
    fn modified_click_opens_only_the_unchanged_link_and_consumes_release() {
        let mut tools = WebTools {
            link: Some("https://site.test/a".into()),
            ..Default::default()
        };
        let mut down = PageInput::Mouse {
            x: 1.,
            y: 2.,
            action: PointerAction::Down,
            button: MouseButton::Primary,
            modifiers: InputModifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        let mut up = PageInput::Pointer {
            x: 1.,
            y: 2.,
            action: PointerAction::Up,
        };
        assert!(tools.intercept(&mut down, Default::default()));
        tools.link = Some("https://site.test/b".into());
        assert!(tools.intercept(&mut up, Default::default()));
        assert!(tools.open.is_none());
        assert!(tools.intercept(&mut down, Default::default()));
        assert!(tools.intercept(&mut up, Default::default()));
        let opened = tools.open.take().unwrap();
        assert_eq!(opened.url, "https://site.test/b");
        assert!(opened.background);
        if let PageInput::Mouse { modifiers, .. } = &mut down {
            modifiers.shift = true;
        }
        assert!(tools.intercept(&mut down, Default::default()));
        assert!(tools.intercept(&mut up, Default::default()));
        assert!(!tools.open.take().unwrap().background);
        assert!(tools.intercept(&mut down, Default::default()));
        tools.cancel_link_press();
        assert!(!tools.intercept(&mut up, Default::default()));
        assert!(tools.open.is_none());
    }

    #[test]
    fn site_restriction_prevents_arming_a_clipboard_request() {
        let mut tools = WebTools::default();
        let mut input = PageInput::Tool(Action::Copy {
            request: 0,
            cut: false,
        });
        assert!(tools.intercept(
            &mut input,
            SiteRules {
                block_copy: true,
                ..Default::default()
            }
        ));
        assert!(tools.copy.is_none());
        assert!(!tools.intercept(&mut input, Default::default()));
        assert_eq!(tools.copy.map(|(id, _)| id), Some(1));
    }
}
