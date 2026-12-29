//! Resolve browser commands before the page consumes native events.
//! Text, IME, unsupported combinations and ordinary clicks remain with the owner.
use super::{GenezApp, Panel, View};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton};

#[derive(Clone, Copy)]
pub(crate) enum HistoryDirection {
    Back,
    Forward,
}

#[derive(Clone, Copy)]
enum Shortcut {
    Traverse(HistoryDirection),
    FocusAddress,
    Home,
    NewTab,
    CloseTab,
    ReopenTab,
    Reload,
    Cycle(i32),
    MoveTab(bool),
    Tab(usize),
    LastTab,
    Bookmark,
    History,
    Downloads,
    Drawer,
    Fullscreen,
    Find,
    FindStep(bool),
    Zoom(i16),
    ResetZoom,
    Escape,
}

#[derive(Clone, Copy)]
struct Targets {
    escape: bool,
    live: bool,
    side_buttons: bool,
}

impl Targets {
    fn binding(self, key: Key, mods: Modifiers) -> Option<Shortcut> {
        use Shortcut::*;
        // Match modifiers exactly. In particular, Ctrl+Alt can be AltGr.
        let command = mods.command || mods.ctrl || mods.mac_cmd;
        Some(match (command, mods.alt, mods.shift, key) {
            (false, true, false, Key::ArrowLeft) => Traverse(HistoryDirection::Back),
            (false, true, false, Key::ArrowRight) => Traverse(HistoryDirection::Forward),
            (false, true, false, Key::Home) => Home,
            (false, true, false, Key::D)
            | (false, false, false, Key::F6)
            | (true, false, false, Key::L | Key::K | Key::E) => FocusAddress,
            (true, false, false, Key::T) => NewTab,
            (true, false, true, Key::T) => ReopenTab,
            (true, false, false, Key::W | Key::F4) => CloseTab,
            (true, false, false, Key::Tab | Key::PageDown) => Cycle(1),
            (true, false, true, Key::Tab) | (true, false, false, Key::PageUp) => Cycle(-1),
            (true, false, true, Key::PageUp) => MoveTab(false),
            (true, false, true, Key::PageDown) => MoveTab(true),
            (true, false, false, Key::Num9) => LastTab,
            (true, false, false, Key::Num1) => Tab(0),
            (true, false, false, Key::Num2) => Tab(1),
            (true, false, false, Key::Num3) => Tab(2),
            (true, false, false, Key::Num4) => Tab(3),
            (true, false, false, Key::Num5) => Tab(4),
            (true, false, false, Key::Num6) => Tab(5),
            (true, false, false, Key::Num7) => Tab(6),
            (true, false, false, Key::Num8) => Tab(7),
            (true, false, false, Key::R) | (false, false, false, Key::F5) => Reload,
            (true, false, false, Key::D) => Bookmark,
            (true, false, false, Key::H) => History,
            (true, false, false, Key::J) => Downloads,
            (true, false, true, Key::B) => Drawer,
            (false, false, false, Key::F11) => Fullscreen,
            (false, false, false, Key::Escape) if self.escape => Escape,
            (true, false, false, Key::F) if self.live => Find,
            (true, false, shift, Key::G) | (false, false, shift, Key::F3) if self.live => {
                FindStep(shift)
            }
            (true, false, _, Key::Plus | Key::Equals) if self.live => Zoom(1),
            (true, false, false, Key::Minus) if self.live => Zoom(-1),
            (true, false, false, Key::Num0) if self.live => ResetZoom,
            _ => return None,
        })
    }

    fn take(self, input: &mut egui::InputState) -> Option<Shortcut> {
        let mut selected = None;
        let screen = input.screen_rect();
        let button = |pressed: bool, pos: egui::Pos2, direction: HistoryDirection| {
            if pressed && self.side_buttons && pos.is_finite() && screen.contains(pos) {
                Some(Shortcut::Traverse(direction))
            } else {
                None
            }
        };
        // At most one command for this frame's owner. Never apply the rest
        // of a batch to a tab that was just opened or selected by the first.
        let mut alt_d = false;
        input.events.retain(|event| {
            // On Linux winit may follow Alt+D with a printable character.
            // Suppress only that paired text event, never a paste or an IME.
            if std::mem::take(&mut alt_d)
                && matches!(event, Event::Text(s) if s.eq_ignore_ascii_case("d"))
            {
                return false;
            }
            let action = match *event {
                Event::PointerButton {
                    button: PointerButton::Extra1,
                    pressed,
                    pos,
                    ..
                } => button(pressed, pos, HistoryDirection::Back),
                Event::PointerButton {
                    button: PointerButton::Extra2,
                    pressed,
                    pos,
                    ..
                } => button(pressed, pos, HistoryDirection::Forward),
                Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } => {
                    let Some(action) = self.binding(key, modifiers) else {
                        return true;
                    };
                    alt_d = modifiers.alt && key == Key::D;
                    // A held shortcut must never close several tabs or start
                    // multiple navigations. Cycling and zoom support repeats.
                    (!repeat
                        || matches!(
                            action,
                            Shortcut::Cycle(_) | Shortcut::Zoom(_) | Shortcut::FindStep(_)
                        ))
                    .then_some(action)
                }
                _ => return true,
            };
            selected = selected.or(action);
            false
        });
        selected
    }
}

impl GenezApp {
    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.window_chrome.blocks_input()
            || !ctx.input(|i| {
                i.focused
                    && i.events.iter().any(|e| {
                        matches!(
                            e,
                            Event::PointerButton {
                                button: PointerButton::Extra1 | PointerButton::Extra2,
                                ..
                            } | Event::Key { pressed: true, .. }
                        )
                    })
            })
        {
            return;
        }
        if self.confirm_clear {
            if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                self.confirm_clear = false;
                ctx.request_repaint();
            }
            return;
        }
        if self.tools.prompt_open() {
            return;
        }
        let cancellation_target = |name| {
            ctx.memory(|memory| {
                let id = egui::Id::new(name);
                // Escape can surrender a TextEdit before the application runs.
                memory.has_focus(id)
                    || (memory.focused().is_none() && memory.had_focus_last_frame(id))
            })
        };
        let address_focused = cancellation_target("address_input");
        let clear_home = self.view == View::Home
            && !self.home.query.is_empty()
            && cancellation_target("home_search_input");
        let page = self.panel.is_none() && self.view == View::Browser;
        let targets = Targets {
            escape: self.panel.is_some()
                || (!self.tools.blocks()
                    && (address_focused
                        || clear_home
                        || self.browser.active().is_some_and(|tab| tab.loading))),
            live: page && self.browser.active().is_some_and(|tab| tab.live_page),
            side_buttons: page
                && !self.tools.blocks()
                && !self.suggestions_open
                && !ctx.input(|i| {
                    i.pointer.primary_down()
                        || i.pointer.secondary_down()
                        || i.pointer.middle_down()
                }),
        };
        let Some(command) = ctx.input_mut(|input| targets.take(input)) else {
            return;
        };
        use Shortcut::*;
        match command {
            Traverse(direction) => self.traverse_history(ctx, direction),
            FocusAddress => {
                self.leave_page();
                self.focus_address = true;
            }
            Home => self.open_home_tab(),
            NewTab => self.new_tab(),
            CloseTab => self.close_tab(self.browser.active_tab),
            ReopenTab => self.reopen_tab(ctx),
            Reload => self.reload_page(),
            MoveTab(forward) => {
                if let Err(message) = self.browser.move_active_tab(forward) {
                    self.notice = Some((message, true));
                }
            }
            Cycle(direction) => {
                if let Some(index) = self
                    .browser
                    .tabs
                    .iter()
                    .position(|tab| tab.id == self.browser.active_tab)
                {
                    let index =
                        (index as i32 + direction).rem_euclid(self.browser.tabs.len() as i32);
                    self.select_browser_tab(self.browser.tabs[index as usize].id);
                }
            }
            Tab(index) => {
                if let Some(tab) = self.browser.tabs.get(index) {
                    self.select_browser_tab(tab.id);
                }
            }
            LastTab => {
                if let Some(tab) = self.browser.tabs.last() {
                    self.select_browser_tab(tab.id);
                }
            }
            Bookmark => self.toggle_favorite(),
            History => self.toggle_panel(ctx, Panel::History),
            Downloads => self.toggle_panel(ctx, Panel::Downloads),
            Drawer => self.toggle_last_module(ctx),
            Fullscreen => {
                let active = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!active));
            }
            Find => self.tools.find(None),
            FindStep(previous) => self.tools.find(Some(previous)),
            Zoom(steps) => self.zoom_by_steps(steps),
            ResetZoom => self.set_page_zoom(100),
            Escape if self.panel.is_some() => self.close_panel(ctx),
            Escape if address_focused => {
                self.sync_address();
                self.focus_address = false;
                self.address_has_focus = false;
                ctx.memory_mut(|m| m.surrender_focus(egui::Id::new("address_input")));
            }
            Escape if clear_home => {
                self.home.clear_query();
                ctx.memory_mut(|m| m.request_focus(egui::Id::new("home_search_input")));
            }
            Escape => self.browser.stop(),
        }
        ctx.request_repaint();
    }

    fn leave_page(&mut self) {
        self.clear_panel_sensitive_input();
        self.panel = None;
        self.closing_panel = None;
        self.release_page_pointer();
    }

    pub(crate) fn select_browser_tab(&mut self, id: u64) {
        self.leave_page();
        self.browser.select_tab(id);
        self.view = self.active_tab_view();
        self.sync_address();
    }

    pub(crate) fn reload_page(&mut self) {
        self.leave_page();
        self.browser.reload();
    }

    pub(crate) fn can_traverse(&self, direction: HistoryDirection) -> bool {
        !self.browser.settings.history_disabled
            && self.browser.active().is_some_and(|tab| match direction {
                HistoryDirection::Back => tab.history.can_back(),
                HistoryDirection::Forward => tab.history.can_forward(),
            })
    }

    pub(crate) fn traverse_history(&mut self, ctx: &egui::Context, direction: HistoryDirection) {
        if !self.can_traverse(direction) || self.confirm_clear || self.tools.prompt_open() {
            return;
        }
        self.leave_page();
        self.focus_address = false;
        self.address_has_focus = false;
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::new("address_input")));
        match direction {
            HistoryDirection::Back => self.browser.back(),
            HistoryDirection::Forward => self.browser.forward(),
        }
        self.sync_address();
        self.view = self.active_tab_view();
    }
}
