use crate::i18n::tr;
mod idle;
mod saving;
use crate::{
    app::GenezApp,
    branding::Branding,
    profile_service::{Command, Event, ProfileService},
    profiles_ui::ProfileManager,
    protection_ui::{NavigationStatus, BADGE_WIDTH},
    theme,
    window_chrome::WindowChrome,
};
use eframe::egui;
use genez_infrastructure::worker_launcher::{self as security, Protection};
use std::sync::Arc;

/// Closing the sender stops the idle watcher without a blocking UI join.
struct ResetWatch {
    _stop: std::sync::mpsc::Sender<()>,
    authenticated: Arc<std::sync::atomic::AtomicBool>,
}
impl ResetWatch {
    fn start(
        vault: genez_infrastructure::AppDataVault,
        ctx: egui::Context,
    ) -> Result<Self, String> {
        let (stop, rx) = std::sync::mpsc::channel();
        let authenticated = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let confirmed = authenticated.clone();
        std::thread::Builder::new()
            .name("genez-reset-watch".into())
            .spawn(move || {
                while matches!(
                    rx.recv_timeout(std::time::Duration::from_millis(350)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    if vault.reset_requested() && vault.authenticated_reset() == Ok(true) {
                        confirmed.store(true, std::sync::atomic::Ordering::Release);
                        ctx.request_repaint();
                        break;
                    }
                }
            })
            .map_err(|e| {
                tr_format!(
                    "Surveillance du profil impossible ({e})",
                    "Could not monitor the profile ({e})"
                )
            })?;
        Ok(Self {
            _stop: stop,
            authenticated,
        })
    }
}

use genez_application::profiles::SessionSnapshot;

enum Transition {
    Exit,
    Switch(Box<Command>),
    Lock,
}
struct Recovery {
    session: SessionSnapshot,
    selected: Vec<bool>,
    cookies: genez_application::site_cookies::SavedCookies,
}

impl Recovery {
    fn choose(&mut self, ui: &mut egui::Ui) -> Option<SessionSnapshot> {
        ui.set_max_width(380.);
        ui.heading(tr("Reprendre la session interrompue"));
        ui.label(tr(
            "Choisissez les pages à rouvrir. Aucun formulaire ne sera renvoyé.",
        ));
        egui::ScrollArea::vertical()
            .max_height(280.)
            .show(ui, |ui| {
                for (tab, selected) in self.session.tabs.iter().zip(&mut self.selected) {
                    let name = tab
                        .address()
                        .unwrap_or(tr("Accueil"))
                        .split(['?', '#'])
                        .next()
                        .unwrap_or(tr("Accueil"));
                    ui.checkbox(selected, name.chars().take(90).collect::<String>());
                }
            });
        if crate::widgets::primary(ui, tr("Restaurer la sélection")).clicked() {
            return Some(self.session.selected(&self.selected).unwrap_or_default());
        }
        crate::widgets::secondary(ui, tr("Démarrer sans les onglets"))
            .clicked()
            .then(SessionSnapshot::default)
    }
}

/// The launcher and browser share one native window/context. A profile switch
/// replaces the Browser and every page worker, without spawning another GUI.
pub struct StartupApp {
    service: ProfileService,
    vault: genez_infrastructure::AppDataVault,
    stopping: bool,
    reset_watch: ResetWatch,
    launcher: ProfileManager,
    running: Option<Box<GenezApp>>,
    branding: Branding,
    live: bool,
    last_session: Option<u64>,
    last_cookies: u64,
    last_favorites: u64,
    transition: Option<Transition>,
    revision: u64,
    allow_exit: bool,
    recovery: Option<Recovery>,
    idle_timer: idle::IdleTimer,
    draft_timer: idle::IdleTimer,
    failed_transition: Option<(Transition, String)>,
    cookie_offer: Option<(genez_application::profiles::BrowserProfile, bool)>,
    checking: Option<std::thread::JoinHandle<()>>,
    blocked: bool,
    launcher_status: NavigationStatus,
    appearance_context: egui::Context,
    appearance_path: Option<std::path::PathBuf>,
    appearance_notice: Option<String>,
    window_chrome: WindowChrome,
}
impl StartupApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        live: bool,
        vault: genez_infrastructure::AppDataVault,
        restart: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self, String> {
        let ctx = &cc.egui_ctx;
        theme::install(ctx);

        let repaint = ctx.clone();
        let store = genez_infrastructure::XgenProfileStore::with_vault(vault.clone())?;
        let service = ProfileService::new(
            Arc::new(store),
            Arc::new(move || repaint.request_repaint()),
            restart,
        )?;
        Ok(Self {
            checking: Some(Self::probe(ctx, live)?),
            blocked: false,
            launcher_status: NavigationStatus::default(),
            service,
            reset_watch: ResetWatch::start(vault.clone(), ctx.clone())?,
            vault,
            stopping: false,

            launcher: ProfileManager::default(),
            running: None,
            branding: Branding::default(),
            live,
            last_session: None,
            last_cookies: 0,
            last_favorites: 0,
            transition: None,
            revision: 0,
            allow_exit: false,
            recovery: None,
            idle_timer: idle::IdleTimer::default(),
            draft_timer: idle::IdleTimer::default(),
            failed_transition: None,
            cookie_offer: None,
            appearance_context: ctx.clone(),
            appearance_path: Some(theme::discover_appearance_path()?),
            appearance_notice: None,
            window_chrome: WindowChrome::default(),
        })
    }
    fn probe(ctx: &egui::Context, live: bool) -> Result<std::thread::JoinHandle<()>, String> {
        let repaint = ctx.clone();
        std::thread::Builder::new()
            .name("genez-protection".into())
            .spawn(move || {
                security::check(live);
                repaint.request_repaint();
            })
            .map_err(|_| tr("Impossible de lancer le diagnostic Linux.").into())
    }

    fn status(&mut self) -> &mut NavigationStatus {
        match &mut self.running {
            Some(app) => &mut app.navigation_status,
            None => &mut self.launcher_status,
        }
    }

    fn protection(&mut self, ctx: &egui::Context) {
        if self.checking.as_ref().is_some_and(|job| job.is_finished()) {
            let _ = self.checking.take().unwrap().join();
        }
        let state = security::protection();
        if self.checking.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if state.permits_navigation() {
            if self.blocked {
                if let Some(app) = &mut self.running {
                    if app.panel == Some(crate::app::Panel::Diagnostic) {
                        app.close_panel(ctx);
                        app.closing_panel = None;
                    }
                    app.notice = Some((
                        tr("Protection rétablie. Sélectionnez une page pour la recharger.").into(),
                        false,
                    ));
                }
            }
            self.blocked = false;
        } else if !self.blocked && state != Protection::Checking {
            if let Some(app) = &mut self.running {
                app.downloads.clear();
                app.browser.suspend_navigation();
                app.release_page_pointer();
            }
            self.blocked = true;
        }
        // Checking the first time is silent. During a retry the original
        // suspension remains visible until the workers acknowledge the probe.
        let blocked = self.blocked;
        let display = if self.checking.is_some() && blocked {
            Protection::Checking
        } else {
            state
        };
        self.status().update(display, blocked);
    }

    fn retry_protection(&mut self, ctx: &egui::Context) {
        if self.status().take_retry() && self.checking.is_none() && self.blocked {
            self.status().error = None;
            match Self::probe(ctx, self.live) {
                Ok(job) => self.checking = Some(job),
                Err(message) => self.status().error = Some(message),
            }
            ctx.request_repaint();
        }
    }
    fn manager(&mut self) -> &mut ProfileManager {
        match &mut self.running {
            Some(app) => app.profiles.as_mut().expect("profile browser"),
            None => &mut self.launcher,
        }
    }
    fn checkpoint(&mut self, closing: bool) {
        if let Some(app) = &mut self.running {
            // Independent of history, cookie and session restoration choices.
            if app.tab_ui.layout_dirty {
                if let Some(id) = app.profiles.as_ref().and_then(|m| m.active.as_ref()) {
                    match self
                        .service
                        .send(Command::TabLayout(id.clone(), app.tab_ui.layout))
                    {
                        Ok(()) => app.tab_ui.layout_dirty = false,
                        Err(error) => app.notice = Some((error, true)),
                    }
                }
            }
            if self.last_favorites != app.favorite_revision {
                if let Some(id) = app
                    .profiles
                    .as_ref()
                    .and_then(|manager| manager.active.as_ref())
                {
                    self.service
                        .checkpoint_favorites(id.clone(), app.favorites.clone());
                    self.last_favorites = app.favorite_revision;
                }
            }
            // A local-only session must never overwrite the pending recovery or its cookie jar.
            if self.recovery.is_some() {
                return;
            }
            if app.browser.settings.cookies == genez_domain::security::CookiePolicy::Persistent {
                if let Some(id) = app
                    .profiles
                    .as_ref()
                    .and_then(|manager| manager.active.as_ref())
                {
                    let jar = &app.browser.site_cookies;
                    let guard = if closing {
                        jar.lock().ok()
                    } else {
                        jar.try_lock().ok()
                    };
                    if let Some(store) = guard {
                        if self.last_cookies != store.revision() {
                            self.service
                                .checkpoint_cookies(id.clone(), store.snapshot());
                            self.last_cookies = store.revision();
                        }
                    }
                }
            }
            if app.browser.settings.history_disabled || !security::protection().permits_navigation()
            {
                return;
            }
            let fingerprint = app.browser.session_fingerprint();
            if self.last_session != Some(fingerprint) {
                if let Some(profile) = app
                    .profiles
                    .as_ref()
                    .and_then(ProfileManager::active_profile)
                {
                    if profile.restore_tabs && !app.browser.settings.history_disabled {
                        self.service
                            .checkpoint(profile.id.clone(), app.browser.session_snapshot());
                    }
                }
                self.last_session = Some(fingerprint);
            }
        }
    }
    fn events(&mut self, ctx: &egui::Context) {
        while let Some(event) = self.service.poll() {
            match event {
                Event::LayoutSaved(id, layout) => {
                    if let Some(profile) = self
                        .manager()
                        .catalog
                        .as_mut()
                        .and_then(|c| c.profiles.iter_mut().find(|p| p.id == id && !p.locked))
                    {
                        profile.tab_layout = layout;
                    }
                }
                Event::Catalog(catalog) => {
                    // The worker has opened the vault. A keyring prompt must
                    // never block the native window's creation or event loop.
                    if let Some(path) = self.appearance_path.take() {
                        self.appearance_notice =
                            theme::initialize_appearance_with_vault(ctx, path, self.vault.clone())
                                .err();
                    }
                    self.manager().set_catalog(catalog);
                    self.last_session = None;
                }
                Event::Deleted { id, outcome } => {
                    self.manager().profile_deleted(id, outcome);
                }
                Event::Flushed(rev, result) => {
                    if rev == self.revision {
                        if let Some(action) = self.transition.take() {
                            match (action, result) {
                                (Transition::Lock, _) => self.finish(ctx, Transition::Lock),
                                (action, Ok(())) => self.finish(ctx, action),
                                (action, Err(error)) => {
                                    self.failed_transition = Some((action, error))
                                }
                            }
                        }
                    }
                }
                Event::Error(error) => {
                    if let Some(app) = &mut self.running {
                        app.notice = Some((error.clone(), true));
                    }
                    self.manager().error = Some(error);
                    self.manager().busy = false;
                }
                Event::Launched {
                    catalog,
                    profile,
                    session,
                    cookies,
                    favorites,
                    recover,
                } => {
                    self.idle_timer = idle::IdleTimer::default();
                    self.last_favorites = 0;
                    self.last_cookies = 0;
                    self.recovery = None;
                    let result = crate::create_browser(self.live).and_then(|mut browser| {
                        browser.network = profile.network.clone();
                        browser.set_settings(profile.settings.clone())?;
                        if recover {
                            self.recovery = Some(Recovery {
                                selected: vec![true; session.tabs.len()],
                                session,
                                cookies,
                            });
                        } else {
                            browser.restore_with_cookies(&session, cookies)?;
                        }
                        Ok(browser)
                    });
                    match result {
                        Ok(browser) => {
                            let mut manager = std::mem::take(&mut self.launcher);
                            manager.set_catalog(catalog);
                            manager.active = Some(profile.id);
                            let mut app = GenezApp::from_context(ctx, browser);
                            app.tab_ui.layout = profile.tab_layout;
                            app.profiles = Some(manager);
                            app.favorites = favorites;
                            if let Some(error) = self.appearance_notice.take() {
                                app.notice = Some((
                                    tr_format!(
                                        "Apparence : {error} Les couleurs de base sont utilisées.",
                                        "Appearance · {error} Default colors are in use."
                                    ),
                                    true,
                                ));
                            }
                            self.running = Some(Box::new(app));
                            self.last_session = None;
                            restore_browser_window(ctx, &profile.name);
                        }
                        Err(error) => {
                            self.launcher.error = Some(error);
                            self.launcher.busy = false;
                        }
                    }
                }
                Event::Reset => {
                    self.stopping = true;
                    return;
                }
                Event::Stopped => {}
            }
        }
    }
    fn action(&mut self, ctx: &egui::Context) {
        if self.cookie_offer.is_some() {
            let modal =
                egui::Modal::new(egui::Id::new("cookie_upgrade")).show(ctx, cookie_upgrade_prompt);
            if modal.inner.is_none() && !modal.should_close() {
                return;
            }
            if let Some((mut profile, default)) = self.cookie_offer.take() {
                profile.cookie_choice_made = true;
                if modal.inner == Some(true) {
                    profile.settings.cookies = genez_domain::security::CookiePolicy::Persistent;
                }
                self.manager().action = Some(Command::Save {
                    profile,
                    default,
                    launch: true,
                });
            }
        }
        let Some(command) = self.manager().action.take() else {
            return;
        };
        if let Command::Save {
            profile,
            default,
            launch: true,
        } = &command
        {
            if !profile.cookie_choice_made
                && profile.settings.profile == genez_domain::security::SecurityProfile::Standard
                && profile.settings.cookies == genez_domain::security::CookiePolicy::Session
            {
                self.cookie_offer = Some((profile.clone(), *default));
                ctx.request_repaint();
                return;
            }
        }
        if self.running.is_some() && command.starts_browser(self.manager().active_profile()) {
            self.begin(Transition::Switch(Box::new(command)));
        } else {
            self.submit(command);
        }
    }
    fn submit(&mut self, command: Command) {
        if let Err(error) = self.service.send(command) {
            self.manager().error = Some(error);
            self.manager().busy = false;
        }
    }
    fn begin(&mut self, action: Transition) {
        if let Some(app) = &mut self.running {
            app.realtime.close();
        }
        self.checkpoint(true);
        self.revision = self.revision.wrapping_add(1);
        match self.service.send(Command::Flush(self.revision)) {
            Ok(()) => self.transition = Some(action),
            Err(error) if matches!(action, Transition::Lock) => {
                self.failed_transition = Some((action, error));
                self.appearance_context
                    .request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(error) => self.failed_transition = Some((action, error)),
        }
        self.appearance_context.request_repaint();
    }
    fn finish(&mut self, ctx: &egui::Context, action: Transition) {
        if matches!(action, Transition::Exit) {
            self.allow_exit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let locking = matches!(action, Transition::Lock);
        if locking {
            self.launcher = ProfileManager::default();
            self.cookie_offer = None;
            self.recovery = None;
            self.idle_timer = idle::IdleTimer::default();
            self.draft_timer = idle::IdleTimer::default();
        }
        if let Some(mut app) = self.running.take() {
            app.release_page_pointer();
            app.clear_panel_sensitive_input();
            if !locking {
                self.launcher = app.profiles.take().expect("profile browser");
            }
            drop(app);
            theme::clear_profile_data(ctx);
            self.window_chrome = WindowChrome::default();
            restore_launcher_window(ctx);
        } else if locking {
            theme::clear_profile_data(ctx);
        }
        self.submit(match action {
            Transition::Switch(cmd) => *cmd,
            Transition::Lock => Command::Lock,
            Transition::Exit => return,
        });
    }
    fn manage_transitions(&mut self, ctx: &egui::Context) -> bool {
        if self.allow_exit {
            return true;
        }
        // A saturated queue must not turn automatic locking into a prompt
        // requiring a click. Keep the page hidden until the barrier is sent.
        if matches!(self.failed_transition, Some((Transition::Lock, _))) {
            self.failed_transition = None;
            if self.service.stopped() {
                self.finish(ctx, Transition::Lock);
            } else {
                self.begin(Transition::Lock);
            }
            return true;
        }
        if self.transition.is_none() {
            let delay = idle::delay(self.manager().catalog.as_ref());
            if self.idle_timer.expired(ctx, delay) {
                self.failed_transition = None;
                self.manager().clear_sensitive_input();
                self.begin(Transition::Lock);
                return true;
            }
        }
        if self.running.is_none() && self.transition.is_none() && self.failed_transition.is_none() {
            return false;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.transition.is_none() && self.failed_transition.is_none() {
                self.begin(Transition::Exit);
            }
        }
        if let Some((action, message)) = &self.failed_transition {
            if let Some(decision) = saving::show(ctx, &self.branding, action, Some(message)) {
                let (action, _) = self.failed_transition.take().unwrap();
                match decision {
                    saving::Decision::Retry => self.begin(action),
                    saving::Decision::Return => {
                        self.manager().busy = false;
                        ctx.request_repaint();
                    }
                }
            }
            return true;
        }
        if let Some(action) = &self.transition {
            saving::show(ctx, &self.branding, action, None);
            return true;
        }
        if !security::protection().permits_navigation() {
            return false;
        }
        if let Some(recovery) = &mut self.recovery {
            let choice = egui::Modal::new(egui::Id::new("recover_tabs"))
                .show(ctx, |ui| recovery.choose(ui))
                .inner;
            if let Some(snapshot) = choice {
                let saved = self.recovery.take().unwrap();
                let app = self.running.as_mut().unwrap();
                if let Err(e) = app.browser.restore_with_cookies(&snapshot, saved.cookies) {
                    app.notice = Some((e, true));
                }
                app.sync_address();
                app.view = app.active_tab_view();
                self.last_session = None;
                self.checkpoint(false);
                ctx.request_repaint();
            }
            return true;
        }
        false
    }
}
fn cookie_upgrade_prompt(ui: &mut egui::Ui) -> Option<bool> {
    ui.set_max_width(320.0);
    ui.heading(tr("Rester connecté aux sites"));
    ui.label(tr("Autoriser les sites à conserver leurs cookies jusqu’à expiration ? Genez les chiffre avec XGEN v7. Les cookies de session restent temporaires."));
    let size = egui::vec2(ui.available_width(), 48.0);
    if crate::widgets::primary_sized(ui, tr("Selon le site"), size).clicked() {
        return Some(true);
    }
    if crate::widgets::secondary(ui, tr("Session uniquement")).clicked() {
        return Some(false);
    }
    None
}

impl eframe::App for StartupApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.running.is_some() {
            theme::colors(&self.appearance_context)
                .background
                .to_normalized_gamma_f32()
        } else {
            // The undecorated launcher paints its own rounded opaque surface.
            // Clearing the rest of its alpha-capable native window preserves
            // actual transparent corners instead of drawing a rectangular mat.
            egui::Color32::TRANSPARENT.to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.events(ctx);
        let _language = crate::i18n::enter(ctx);
        self.stopping |= self
            .reset_watch
            .authenticated
            .load(std::sync::atomic::Ordering::Acquire);
        if self.stopping {
            self.running.take();
            self.service.discard_pending();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.protection(ctx);
        if self.manage_transitions(ctx) {
            return;
        }
        // A locked launcher can hold a complete phrase or the first step of
        // a confirmation even when there is no unlocked profile to time out.
        if self.draft_timer.draft_expired(ctx) {
            self.draft_timer = idle::IdleTimer::default();
            self.manager().clear_sensitive_input();
            self.manager().error =
                Some(tr("Saisie effacée après cinq minutes d’inactivité.").into());
            ctx.request_repaint();
            return;
        }
        if let Some(app) = &mut self.running {
            eframe::App::update(app.as_mut(), ctx, frame);
        } else {
            show_launcher(
                ctx,
                &self.branding,
                &mut self.launcher,
                self.live,
                &mut self.window_chrome,
                &mut self.launcher_status,
            );
        }
        self.retry_protection(ctx);
        self.action(ctx);
        let pending = self.manager().has_pending_secret();
        self.draft_timer.arm_draft(ctx, pending);
        self.checkpoint(false);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.stopping || self.vault.reset_requested() {
            self.service.discard_pending();
            self.running.take();
            let _ = self.service.shutdown();
            return;
        }
        if let Err(error) =
            theme::flush_appearance(&self.appearance_context, std::time::Duration::from_secs(1))
        {
            eprintln!("Genez — apparence : {error}");
        }
        self.checkpoint(true);
        if let Some(mut app) = self.running.take() {
            app.release_page_pointer();
            drop(app);
        }
        // Atomic writes leave the previous snapshot intact if a filesystem
        // stalls. The UI never waits indefinitely during close.
        if let Err(error) = self.service.shutdown() {
            eprintln!("Genez : {error}");
        }
    }
}

const LAUNCHER_SIZE: egui::Vec2 = egui::vec2(363.0, 684.0);
const LAUNCHER_MIN_SIZE: egui::Vec2 = egui::vec2(340.0, 560.0);

pub(super) fn launcher_viewport() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        // Keep the Wayland app_id and X11 class tied to genez-explorer.desktop
        // even after the visible title changes to include the active profile.
        .with_app_id("genez-explorer")
        .with_inner_size(LAUNCHER_SIZE)
        .with_min_inner_size(LAUNCHER_MIN_SIZE)
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(true)
        .with_icon(crate::branding::window_icon(theme::BG))
        .with_title("genez-explorer")
}

pub(super) fn restore_launcher_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Transparent(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(LAUNCHER_MIN_SIZE));
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(LAUNCHER_SIZE));
    ctx.send_viewport_cmd(egui::ViewportCommand::Title("genez-explorer".into()));
}

pub(super) fn restore_browser_window(ctx: &egui::Context, profile_name: &str) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Transparent(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
        900.0, 620.0,
    )));
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(1520.0, 900.0)));
    ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
        "genez-explorer · {profile_name}"
    )));
}

pub(super) fn show_launcher(
    ctx: &egui::Context,
    branding: &Branding,
    manager: &mut ProfileManager,
    live: bool,
    window_chrome: &mut WindowChrome,
    status: &mut NavigationStatus,
) {
    let colors = theme::colors(ctx);
    let _language = crate::i18n::enter(ctx);
    let compact = ctx.screen_rect().width() < 560.0;
    let narrow = ctx.screen_rect().width() < 440.0;
    let low_height = ctx.screen_rect().height() < 600.0;
    let selecting = manager.launcher_is_selecting();
    let unlocking = manager.launcher_is_unlocking();
    let expanded = ctx.input(|input| {
        input.viewport().maximized.unwrap_or(false) || input.viewport().fullscreen.unwrap_or(false)
    });
    ctx.set_cursor_icon(egui::CursorIcon::Default);
    window_chrome.begin_frame(ctx);
    let resizing = window_chrome.blocks_input();
    let disable_widgets = window_chrome.resizing();
    if resizing {
        // Native resizing owns this gesture, including its release. Pointer
        // state has already been resolved by egui; do not forward text/keys to
        // the profile editor while the compositor handles the window.
        ctx.input_mut(|input| input.events.clear());
    }
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(colors.background)
                .corner_radius(if expanded { 0 } else { 18 })
                .stroke(egui::Stroke::new(1.0_f32, colors.border_subtle))
                .inner_margin(if narrow || ((compact || unlocking) && low_height) {
                    16
                } else if compact {
                    20
                } else {
                    32
                }),
        )
        .show(ctx, |ui| {
            // All decoration stays inside the rounded surface. A fullscreen
            // backdrop here would paint the transparent native corners again.
            ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                let width = ui.available_width().min(theme::FORM_WIDTH);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        launcher_header(ui, window_chrome, branding, manager, status);
                        // The native rounded window is the group's surface;
                        // profile rows and fields own their individual states.
                        let content_margin = if narrow {
                            egui::Margin::symmetric(4, if low_height { 4 } else { 8 })
                        } else if unlocking || (compact && !selecting) {
                            // Focused compact journeys reserve room for the
                            // complete pattern, its status and fixed actions.
                            egui::Margin::symmetric(20, if low_height { 4 } else { 8 })
                        } else {
                            egui::Margin::same(if compact { 20 } else { 24 })
                        };
                        egui::Frame::new()
                            .inner_margin(content_margin)
                            .show(ui, |ui| {
                                // Register enabled widgets on the release frame:
                                // egui uses the preceding frame for hit testing.
                                // They were disabled during the press, so this
                                // release cannot activate them, and the very next
                                // click is immediately usable.
                                if disable_widgets {
                                    ui.disable();
                                }
                                if status.launcher_details {
                                    status.launcher_diagnostic(ui);
                                } else {
                                    manager.show_launcher(ui, live);
                                }
                            });
                    },
                );
            });
        });
    window_chrome.finish_frame(ctx);
}

fn launcher_header(
    ui: &mut egui::Ui,
    window_chrome: &mut WindowChrome,
    branding: &Branding,
    manager: &mut ProfileManager,
    status: &mut NavigationStatus,
) {
    let (header, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::hover());
    let controls = egui::Rect::from_min_size(
        egui::pos2(header.right() - 132.0, header.center().y - 22.0),
        egui::vec2(132.0, 44.0),
    );
    let mut drag_start = header.min;
    if status.visible() {
        let target =
            egui::Rect::from_min_size(header.min, egui::vec2(BADGE_WIDTH, header.height()));
        drag_start.x = target.right() + 4.;
        if status.badge(ui, target, status.launcher_details) && !window_chrome.blocks_input() {
            status.launcher_details = !status.launcher_details;
            if status.launcher_details && manager.has_sensitive_visual_input() {
                manager.clear_sensitive_input();
            }
            ui.ctx().request_repaint();
        }
    }
    let drag = egui::Rect::from_min_max(
        drag_start,
        egui::pos2(controls.left() - 8.0, header.bottom()),
    );
    window_chrome.title_bar(ui, drag, ui.id().with("launcher_drag"));
    window_chrome.controls(ui, controls);

    let background = theme::colors(ui.ctx()).background;
    let screen = ui.ctx().screen_rect();
    let unlocking = manager.launcher_is_unlocking() && !status.launcher_details;
    // Keep room for the entire 4×4 pad, expanded keyboard help and actions.
    // In short windows the symbol shares the title row, with the wider
    // lettering below the controls. Both stay on the window center line.
    if unlocking && ui.available_height() < 588.0 {
        let rect = egui::Rect::from_center_size(
            egui::pos2(header.center().x, header.bottom() - 6.0),
            egui::vec2(header.width(), 56.0),
        );
        branding.paint_stacked(ui, rect, background);
        ui.add_space(rect.bottom() - header.bottom());
        return;
    }

    let compact = screen.width() < 560.0;
    ui.add_space(if screen.height() < 600.0 {
        0.0
    } else if screen.width() < 440.0 {
        8.0
    } else if compact {
        12.0
    } else {
        16.0
    });
    if status.launcher_details && screen.height() < 640. {
        ui.add_space(12.);
        return;
    }
    if !status.launcher_details && !unlocking && !manager.launcher_is_selecting() {
        if status.visible() {
            return;
        }
        let rect = egui::Rect::from_center_size(
            egui::pos2(header.left() + 50.0, header.center().y),
            egui::vec2(100.0, 24.0),
        );
        branding.paint_inline(ui, rect, background);
        return;
    }

    let (height, gap) = if unlocking || status.launcher_details {
        (92.0, 4.0)
    } else if screen.height() < 640.0 {
        (72.0, 12.0)
    } else if compact {
        (120.0, 12.0)
    } else {
        (144.0, 20.0)
    };
    let (row, _) = ui.allocate_exact_size(egui::vec2(header.width(), height), egui::Sense::hover());
    branding.paint_stacked(ui, row, background);
    ui.add_space(gap);
}
