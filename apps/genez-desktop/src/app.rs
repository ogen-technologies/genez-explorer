use crate::i18n::tr;
use crate::{
    analysis_view::AnalysisView,
    home_view::{HomeAction, HomeFavorite, HomeState},
    live_renderer::LiveRenderer,
    page_renderer::PageRenderer,
    security_view::SecurityEditor,
    theme,
};
use eframe::egui;
#[cfg(test)]
use eframe::egui::Key;
use genez_application::Browser;
use std::time::Duration;

mod shortcuts;
pub(crate) use shortcuts::HistoryDirection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    Browser,
    Security,
    Analysis,
    Favorites,
    Ai,
}

/// Transient browser tools never replace or resize the page being visited.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Menu,
    Diagnostic,
    Security,
    Wallet,
    Keyring,
    Favorites,
    History,
    Downloads,
    Extensions,
    Session,
    Protection,
    Analysis,
    Cloud,
    Profiles,
    Ai,
}

impl Panel {
    pub(super) fn is_module(self) -> bool {
        !matches!(self, Self::Menu | Self::Security | Self::Diagnostic)
    }

    pub(super) fn trigger(self) -> &'static str {
        match self {
            Self::Menu | Self::Session => "genez_menu",
            Self::Security => "address_security",
            Self::Diagnostic => crate::protection_ui::TRIGGER,
            Self::Wallet => "rail_wallet",
            Self::Keyring => "rail_keyring",
            Self::Favorites => "rail_favorites",
            Self::History => "rail_history",
            Self::Downloads => "rail_downloads",
            Self::Extensions => "rail_extensions",
            Self::Protection => "rail_security",
            Self::Analysis => "rail_analysis",
            Self::Cloud => "rail_cloud",
            Self::Profiles => "rail_profiles",
            Self::Ai => "genez_menu",
        }
    }
}

/// Presentation state only. The controller owns navigation and security state.
pub struct GenezApp {
    pub browser: Browser,
    pub(crate) tab_ui: crate::shell::TabUi,
    pub(super) navigation_status: crate::protection_ui::NavigationStatus,
    pub view: View,
    pub address: String,
    pub security: SecurityEditor,
    pub analysis: AnalysisView,
    pub notice: Option<(String, bool)>,
    notice_timer: Option<(String, f64)>,
    pub renderer: PageRenderer,
    pub live_renderer: LiveRenderer,
    pub(super) realtime: crate::realtime::Realtime,
    pub(super) tools: crate::web_tools::WebTools,
    pub(super) download_url: String,
    pub(super) destination: String,
    pub(super) downloads: Vec<genez_infrastructure::downloads::Download>,
    pub(super) site_rules: std::collections::BTreeMap<String, crate::web_tools::SiteRules>,
    pub(super) suggestions_open: bool,
    pub(super) focus_address: bool,
    pub(super) address_has_focus: bool,
    pub(super) confirm_clear: bool,
    pub(super) home: HomeState,
    pub(super) favorites: Vec<HomeFavorite>,
    pub(super) favorite_revision: u64,
    captured_icon: Option<(std::sync::Weak<[u8]>, u64)>,
    pub(super) visits: Vec<HomeFavorite>,
    pub(super) panel: Option<Panel>,
    pub(super) closing_panel: Option<Panel>,
    pub(super) last_module: Panel,
    panel_return_focus: Option<egui::Id>,
    module_glass: crate::glass::GlassBackdrop,
    settings_display: bool,
    pub(super) profiles: Option<crate::profiles_ui::ProfileManager>,
    pub(super) reduced_motion: bool,
    pub(super) panel_focus_pending: bool,
    pub(super) window_chrome: crate::window_chrome::WindowChrome,
    pub(super) resources: crate::resources::Resources,
    pub(super) site_icons: crate::site_icons::SiteIcons,
    pub(super) branding: crate::branding::Branding,
    pub(super) library: crate::shell::Library,
    observed_locations: std::collections::HashMap<u64, String>,
}

impl GenezApp {
    pub(super) fn from_context(ctx: &egui::Context, browser: Browser) -> Self {
        let repaint = ctx.clone();
        browser.set_waker(std::sync::Arc::new(move || repaint.request_repaint()));
        theme::install(ctx);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let reduced_motion = theme::reduced_motion(ctx);
        let security = SecurityEditor::new(&browser.settings);
        let view = if browser.active().is_some_and(|tab| !tab.address.is_empty()) {
            View::Browser
        } else {
            View::Home
        };
        let address = browser
            .active()
            .map(|tab| tab.address.clone())
            .unwrap_or_default();
        Self {
            browser,
            view,
            address,
            security,
            analysis: AnalysisView::default(),
            notice: None,
            notice_timer: None,
            renderer: PageRenderer::new(),
            live_renderer: LiveRenderer::default(),
            focus_address: false,
            address_has_focus: false,
            confirm_clear: false,
            home: HomeState::default(),
            favorites: HomeFavorite::defaults(),
            favorite_revision: 0,
            captured_icon: None,
            visits: Vec::new(),
            tools: Default::default(),
            download_url: String::new(),
            destination: String::new(),
            downloads: Vec::new(),
            site_rules: Default::default(),
            suggestions_open: false,
            panel: None,
            closing_panel: None,
            last_module: Panel::Favorites,
            panel_return_focus: None,
            module_glass: crate::glass::GlassBackdrop::default(),
            settings_display: true,
            tab_ui: Default::default(),
            navigation_status: Default::default(),
            profiles: None,
            reduced_motion,
            panel_focus_pending: false,
            window_chrome: crate::window_chrome::WindowChrome::default(),
            branding: Default::default(),
            site_icons: Default::default(),
            resources: Default::default(),
            library: Default::default(),
            observed_locations: std::collections::HashMap::new(),
            realtime: Default::default(),
        }
    }

    /// Exercise actual drawing and font tessellation without a display server.
    pub fn smoke_test(browser: Browser) -> Result<(), String> {
        if browser.uses_live_engine() {
            return Self::smoke_live_test(browser);
        }
        let ctx = egui::Context::default();
        let mut app = Self::from_context(&ctx, browser);
        let mut vertices = 0;
        for (index, view) in [
            View::Browser,
            View::Security,
            View::Analysis,
            View::Browser,
            View::Analysis,
        ]
        .into_iter()
        .enumerate()
        {
            if index == 3 {
                app.browser.open_demo()?;
                app.sync_address();
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while app
                    .browser
                    .active()
                    .and_then(|tab| tab.document.as_ref())
                    .is_none()
                {
                    app.browser.poll();
                    if std::time::Instant::now() >= deadline {
                        return Err(
                            "La démonstration n’a pas produit de document dans le délai du test."
                                .into(),
                        );
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                if app
                    .browser
                    .active()
                    .and_then(|tab| tab.document.as_ref())
                    .and_then(|document| document.page.as_ref())
                    .is_none()
                {
                    return Err("La démonstration doit utiliser le moteur DOM/CSS natif.".into());
                }
            }
            app.view = view;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1320.0, 860.0),
                    )),
                    focused: true,
                    ..Default::default()
                },
                |ctx| app.render(ctx),
            );
            if output.shapes.is_empty() {
                return Err("La vue native n’a produit aucune forme graphique.".into());
            }
            if index == 3 && app.renderer.cached_command_count() == 0 {
                return Err("Le document HTML/CSS n’a produit aucune commande de dessin.".into());
            }
            vertices += ctx
                .tessellate(output.shapes, output.pixels_per_point)
                .iter()
                .map(|primitive| match &primitive.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                    egui::epaint::Primitive::Callback(_) => 0,
                })
                .sum::<usize>();
        }
        println!(
            "Interface native vérifiée : 5 vues rendues, {vertices} sommets tessellés, {} commandes HTML/CSS peintes.",
            app.renderer.cached_command_count()
        );
        Ok(())
    }

    fn smoke_live_test(browser: Browser) -> Result<(), String> {
        use genez_application::{PageInput, PointerAction};

        let ctx = egui::Context::default();
        let mut app = Self::from_context(&ctx, browser);
        let mut vertices = 0;
        for view in [View::Browser, View::Security, View::Analysis] {
            app.view = view;
            vertices += app.smoke_draw(&ctx)?;
        }
        app.view = View::Browser;
        app.browser.set_page_presented(true);
        app.browser.open_demo()?;
        app.sync_address();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            app.browser.poll();
            if app
                .browser
                .active()
                .is_some_and(|tab| tab.live_page && tab.surface.is_some() && !tab.loading)
            {
                break;
            }
            if let Some(error) = app.browser.active().and_then(|tab| tab.error.as_ref()) {
                return Err(format!("La démonstration Servo a échoué : {error}"));
            }
            if std::time::Instant::now() >= deadline {
                return Err("Servo n’a pas produit d’image dans le délai du test.".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        app.view = View::Browser;
        let initial_revision = app
            .browser
            .active()
            .and_then(|tab| tab.surface.as_ref())
            .ok_or("Image Servo initiale absente")?
            .revision();
        vertices += app.smoke_present_cpu_frame(&ctx, initial_revision)?;
        let position = app.smoke_evaluate_string(
            "JSON.stringify((() => { const r = document.getElementById('increment').getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; })())",
        )?;
        let position: serde_json::Value = serde_json::from_str(&position)
            .map_err(|error| format!("Coordonnées Servo invalides : {error}"))?;
        let x = position["x"]
            .as_f64()
            .ok_or("Coordonnée x absente du bouton Servo")? as f32;
        let y = position["y"]
            .as_f64()
            .ok_or("Coordonnée y absente du bouton Servo")? as f32;
        let previous_revision = app
            .browser
            .active()
            .and_then(|tab| tab.surface.as_ref())
            .map_or(0, |frame| frame.revision());
        for _ in 0..2 {
            app.browser.page_input(PageInput::Pointer {
                x,
                y,
                action: PointerAction::Down,
            })?;
            app.browser.page_input(PageInput::Pointer {
                x,
                y,
                action: PointerAction::Up,
            })?;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let counter =
                app.smoke_evaluate_string("document.getElementById('counter').textContent")?;
            if counter == "2" {
                break;
            }
            if !matches!(counter.as_str(), "0" | "1") {
                return Err(format!(
                    "Le compteur Servo a une valeur inattendue : {counter}"
                ));
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!(
                    "Les deux clics Servo n’ont pas abouti : compteur={counter}"
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        app.browser.page_input(PageInput::Snapshot)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while app
            .browser
            .active()
            .and_then(|tab| tab.surface.as_ref())
            .is_none_or(|frame| frame.revision() <= previous_revision)
        {
            app.browser.poll();
            if std::time::Instant::now() >= deadline {
                return Err("L’image Servo n’a pas été renouvelée après les clics.".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let updated_revision = app
            .browser
            .active()
            .and_then(|tab| tab.surface.as_ref())
            .ok_or("Image Servo après interaction absente")?
            .revision();
        vertices += app.smoke_present_cpu_frame(&ctx, updated_revision)?;
        if app.live_renderer.upload_count() < 2 {
            return Err(
                "Le rendu doit présenter les images Servo avant et après les clics.".into(),
            );
        }
        let (width, height) = app
            .browser
            .active()
            .and_then(|tab| tab.surface.as_ref())
            .map(|surface| (surface.width(), surface.height()))
            .ok_or("Dimensions de la surface absentes.")?;
        app.view = View::Analysis;
        vertices += app.smoke_draw(&ctx)?;
        if app
            .browser
            .active()
            .is_some_and(|tab| tab.surface.is_some() || !tab.live_page)
        {
            return Err("La vue masquée doit libérer les pixels et conserver le document.".into());
        }
        println!(
            "Interface Servo vérifiée : 5 vues, {vertices} sommets tessellés, {} images réelles présentées, {}×{} pixels, deux clics DOM : compteur=2.",
            app.live_renderer.upload_count(),
            width,
            height,
        );
        Ok(())
    }

    fn smoke_present_cpu_frame(
        &mut self,
        ctx: &egui::Context,
        revision: u64,
    ) -> Result<usize, String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let vertices = self.smoke_draw(ctx)?;
            if self
                .live_renderer
                .presented_surface()
                .is_some_and(|surface| {
                    !matches!(surface, genez_application::PageSurface::External(_))
                        && surface.revision() >= revision
                })
            {
                return Ok(vertices);
            }
            if std::time::Instant::now() >= deadline {
                return Err("L’image préparée n’a pas été présentée dans le délai du test.".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn smoke_draw(&mut self, ctx: &egui::Context) -> Result<usize, String> {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1320.0, 860.0),
                )),
                focused: true,
                ..Default::default()
            },
            |ctx| self.render(ctx),
        );
        if output.shapes.is_empty() {
            return Err("La vue native n’a produit aucune forme graphique.".into());
        }
        Ok(ctx
            .tessellate(output.shapes, output.pixels_per_point)
            .iter()
            .map(|primitive| match &primitive.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                egui::epaint::Primitive::Callback(_) => 0,
            })
            .sum())
    }

    fn smoke_evaluate_string(&mut self, script: &str) -> Result<String, String> {
        let active = self.browser.active_tab;
        if let Some(tab) = self.browser.tabs.iter_mut().find(|tab| tab.id == active) {
            tab.page_evaluation = None;
        }
        self.browser
            .page_input(genez_application::PageInput::Evaluate {
                script: script.into(),
            })?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            self.browser.poll();
            if let Some(result) = self
                .browser
                .active()
                .and_then(|tab| tab.page_evaluation.as_ref())
            {
                let value: serde_json::Value = serde_json::from_str(result)
                    .map_err(|error| format!("Résultat Servo invalide : {error}"))?;
                return value["String"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("Le résultat Servo doit être une chaîne : {value}"));
            }
            if std::time::Instant::now() >= deadline {
                return Err("Servo n’a pas répondu à l’évaluation du test.".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn navigate(&mut self, input: &str) {
        self.clear_panel_sensitive_input();
        self.panel = None;
        self.closing_panel = None;
        self.view = View::Browser;
        self.release_page_pointer();
        match self.navigate_from_controls(input) {
            Ok(()) => {
                self.notice = None;
                self.sync_address();
            }
            Err(error) => self.notice = Some((error, true)),
        }
    }

    pub(super) fn sync_address(&mut self) {
        if let Some(tab) = self.browser.active() {
            if self.address != tab.address {
                self.address.clone_from(&tab.address);
            }
        } else {
            self.address.clear();
        }
    }

    pub(super) fn new_tab(&mut self) {
        if self.confirm_clear {
            return;
        }
        if self.browser.tabs.len() >= genez_application::MAX_TABS {
            self.notice = Some((
                tr_format!("La session est limitée à {} onglets pour maîtriser sa consommation de mémoire.", "This session supports up to {} tabs to limit memory use.",
                    genez_application::MAX_TABS
                ),
                true,
            ));
            return;
        }
        self.release_page_pointer();
        self.clear_panel_sensitive_input();
        self.panel = None;
        self.closing_panel = None;
        self.browser.new_tab();
        self.view = View::Home;
        self.home.clear_query();
        self.sync_address();
        self.focus_address = true;
    }

    pub(super) fn close_tab(&mut self, id: u64) {
        if self.confirm_clear {
            return;
        }
        self.clear_panel_sensitive_input();
        self.panel = None;
        self.closing_panel = None;
        if id == self.browser.active_tab {
            self.release_page_pointer();
        }
        self.realtime.close_tab(id);
        self.browser.close_tab(id);
        self.observed_locations.remove(&id);
        self.sync_address();
        self.view = self.active_tab_view();
    }

    pub(super) fn release_page_pointer(&mut self) {
        self.tools.cancel_link_press();
        for input in self.live_renderer.release_inputs() {
            let _ = self.browser.page_input(input);
        }
        if self.live_renderer.release_focus() {
            let _ = self
                .browser
                .page_input(genez_application::PageInput::Focus { focused: false });
        }
    }

    pub(super) fn forget_tools(&mut self) {
        self.tools = Default::default();
        self.suggestions_open = false;
        self.site_rules.clear();
        self.downloads.clear();
        self.download_url.clear();
        self.destination.clear();
    }
    pub(super) fn clear_panel_sensitive_input(&mut self) {
        self.library = Default::default();
        self.realtime.cancel_confirmation();
        if self.panel == Some(Panel::Downloads) {
            self.download_url.clear();
            self.destination.clear();
        }
        if self.panel == Some(Panel::Profiles) || self.closing_panel == Some(Panel::Profiles) {
            if let Some(profiles) = &mut self.profiles {
                profiles.clear_sensitive_input();
            }
        }
    }

    pub(super) fn toggle_panel(&mut self, ctx: &egui::Context, panel: Panel) {
        if self.confirm_clear {
            return;
        }
        if self.panel == Some(panel) {
            self.close_panel(ctx);
            return;
        }
        self.release_page_pointer();
        self.clear_panel_sensitive_input();
        self.closing_panel = None;
        self.panel = Some(panel);
        if panel.is_module() {
            self.last_module = panel;
        }
        let default = egui::Id::new(panel.trigger());
        self.panel_return_focus = Some(
            ctx.memory(|memory| memory.focused())
                .filter(|id| {
                    [
                        "genez_menu",
                        "genez_downloads",
                        "address_security",
                        "address_restriction",
                        "rail_toggle",
                        "rail_wallet",
                        "rail_keyring",
                        "rail_favorites",
                        "rail_history",
                        "rail_downloads",
                        "rail_extensions",
                        "rail_security",
                        "rail_analysis",
                        "rail_cloud",
                        "rail_profiles",
                    ]
                    .iter()
                    .any(|name| egui::Id::new(name) == *id)
                })
                .unwrap_or(default),
        );
        self.panel_focus_pending = self.panel.is_some();
        self.focus_address = false;
        self.address_has_focus = false;
        ctx.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
        self.sync_address();
        ctx.request_repaint();
    }

    pub(super) fn close_panel(&mut self, ctx: &egui::Context) {
        self.clear_panel_sensitive_input();
        let Some(panel) = self.panel.take() else {
            return;
        };
        self.closing_panel = Some(panel);
        self.release_page_pointer();
        self.panel_focus_pending = false;
        let trigger = self
            .panel_return_focus
            .take()
            .unwrap_or_else(|| egui::Id::new(panel.trigger()));
        ctx.memory_mut(|memory| memory.request_focus(trigger));
        ctx.request_repaint();
    }

    pub(super) fn toggle_last_module(&mut self, ctx: &egui::Context) {
        if self.panel.is_some_and(Panel::is_module) {
            self.close_panel(ctx);
        } else {
            self.toggle_panel(ctx, self.last_module);
        }
    }

    /// Legacy route intents share the same module controller as rail buttons.
    /// Opening a tool never changes the current page or its viewport.
    pub(super) fn open_view(&mut self, ctx: &egui::Context, view: View) {
        let module = match view {
            View::Home => {
                self.open_home_tab();
                return;
            }
            View::Browser => {
                self.clear_panel_sensitive_input();
                self.panel = None;
                self.closing_panel = None;
                self.view = self.active_tab_view();
                return;
            }
            View::Security => Panel::Protection,
            View::Analysis => Panel::Analysis,
            View::Favorites => Panel::Favorites,
            View::Ai => Panel::Ai,
        };
        self.toggle_panel(ctx, module);
    }

    pub(super) fn paint_module_glass(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        corners: egui::CornerRadius,
    ) {
        let surface = (self.view == View::Browser)
            .then(|| self.live_renderer.presented_surface())
            .flatten();
        self.module_glass.paint_surface(
            ui,
            surface.as_ref(),
            self.browser.current_session_key(),
            ui.ctx().available_rect(),
            rect,
            corners,
        );
    }

    pub(super) fn sensitive_panel_input(&self, panel: Panel) -> bool {
        panel == Panel::Profiles
            && !self.settings_display
            && self
                .profiles
                .as_ref()
                .is_some_and(crate::profiles_ui::ProfileManager::has_sensitive_visual_input)
    }

    pub(super) fn show_native_module(&mut self, ui: &mut egui::Ui, panel: Panel) {
        match panel {
            Panel::Protection => crate::security_view::show(self, ui),
            Panel::Analysis => self.analysis.show(&mut self.browser, ui),
            Panel::Profiles => {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.settings_display, tr("Affichage"))
                        .clicked()
                    {
                        if !self.settings_display {
                            self.clear_panel_sensitive_input();
                        }
                        self.settings_display = true;
                    }
                    if ui
                        .selectable_label(!self.settings_display, tr("Profils"))
                        .clicked()
                    {
                        self.settings_display = false;
                    }
                });
                ui.add_space(12.0);
                if self.settings_display {
                    theme::appearance_settings(ui, |ui| self.tab_ui.settings(ui));
                } else {
                    self.show_profiles(ui);
                }
            }
            Panel::Cloud | Panel::Ai => {
                egui::ScrollArea::vertical().id_salt("utility_module_scroll").auto_shrink([false, false]).max_height(ui.available_height()).show(ui, |ui| {
                    if panel == Panel::Cloud {
                        ui.heading(tr("Votre espace Cloud"));
                        theme::description(ui, tr("Cet espace accueillera vos futurs services Cloud."));
                        ui.add_space(16.0);
                        ui.label(tr("Aucun service n’est connecté. Aucun fichier n’est envoyé ou synchronisé."));
                    } else {
                        ui.heading(tr("Outils IA"));
                        theme::description(ui, tr("Ouvrez un service dans un onglet de navigation."));
                        ui.add_space(16.0);
                        for (label, address) in [("OpenAI", "https://openai.com/"), ("Hugging Face", "https://huggingface.co/")] {
                            if crate::widgets::secondary(ui, label).clicked() { self.navigate(address); }
                        }
                    }
                });
            }
            _ => {}
        }
    }

    pub(super) fn open_home_tab(&mut self) {
        if self.confirm_clear {
            return;
        }
        self.release_page_pointer();
        self.clear_panel_sensitive_input();
        self.panel = None;
        self.closing_panel = None;
        if let Some(id) = self
            .browser
            .tabs
            .iter()
            .find(|tab| tab.address.is_empty())
            .map(|tab| tab.id)
        {
            self.browser.select_tab(id);
            self.view = View::Home;
            self.sync_address();
        } else {
            self.new_tab();
        }
    }

    pub(super) fn show_profiles(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(ui.available_width().min(theme::FORM_WIDTH));
        theme::description(ui, tr("Réglages et onglets séparés par profil."));
        ui.add_space(8.0);
        let live = self.browser.uses_live_engine();
        if let Some(profiles) = &mut self.profiles {
            profiles.show(ui, live);
        } else {
            ui.label(tr(
                "Le sélecteur de profils est disponible au démarrage normal de Genez.",
            ));
        }
    }

    pub(super) fn apply_security(
        &mut self,
        settings: genez_domain::security::SecuritySettings,
    ) -> Result<(), String> {
        settings.validate()?;
        self.realtime.close();
        if let Some(profiles) = &mut self.profiles {
            profiles.restart_with_settings(settings)
        } else {
            self.browser.set_settings(settings.clone())?;
            self.security = SecurityEditor::new(&settings);
            Ok(())
        }
    }

    pub(super) fn active_tab_view(&self) -> View {
        if self
            .browser
            .active()
            .is_some_and(|tab| !tab.address.is_empty())
        {
            View::Browser
        } else {
            View::Home
        }
    }

    pub fn show_home(&mut self, ui: &mut egui::Ui) {
        if let Some(action) = crate::home_view::show(
            ui,
            &self.branding,
            &mut self.home,
            &self.favorites,
            self.favorite_revision,
            &self.site_icons,
        ) {
            match action {
                HomeAction::Navigate(address) => self.navigate(&address),
                HomeAction::ShowFavorites => {
                    self.toggle_panel(ui.ctx(), Panel::Favorites);
                }
                HomeAction::AddFavorite => {
                    self.open_view(ui.ctx(), View::Favorites);
                    self.library.create();
                }
                HomeAction::ShowHistory => self.toggle_panel(ui.ctx(), Panel::History),
                HomeAction::ShowDownloads => self.toggle_panel(ui.ctx(), Panel::Downloads),
                HomeAction::ShowSecurity => self.open_view(ui.ctx(), View::Security),
            }
        }
    }

    pub(super) fn set_history_enabled(&mut self, ctx: &egui::Context, enabled: bool) {
        if let Some(manager) = &mut self.profiles {
            if let Err(error) = manager.change_history(enabled) {
                self.notice = Some((error, true));
                return;
            }
        }
        self.tab_ui.cancel();
        self.browser.set_history_enabled(enabled);
        if !enabled {
            self.forget_tools();
        }
        self.security.settings.history_disabled = !enabled;
        self.observed_locations.clear();
        if !enabled {
            self.release_page_pointer();
            self.visits.clear();
            self.home.clear_query();
            self.analysis.invalidate();
            self.renderer.invalidate();
            self.live_renderer.invalidate();
            self.module_glass.clear();
            self.address.clear();
            self.focus_address = false;
            self.address_has_focus = false;
            self.notice = None;
            self.view = View::Home;
            ctx.data_mut(|data| {
                data.remove::<egui::text_edit::TextEditState>(egui::Id::new("address_input"))
            });
        }
    }

    fn capture_site_icon(&mut self) {
        let Some(tab) = self.browser.active() else {
            return;
        };
        let Some(pixels) = tab.favicon.as_ref() else {
            return;
        };
        if tab.location_is_private() || tab.loading || tab.error.is_some() {
            return;
        }
        let Some(address) = tab.committed_address() else {
            return;
        };
        if self
            .captured_icon
            .as_ref()
            .is_some_and(|(previous, revision)| {
                *revision == self.favorite_revision
                    && std::ptr::addr_eq(previous.as_ptr(), std::sync::Arc::as_ptr(pixels))
            })
        {
            return;
        }
        if let Some(visit) = self
            .visits
            .last_mut()
            .filter(|v| v.url == address && v.favicon.is_none())
        {
            visit.favicon = Some(pixels.clone());
        }
        // Only fill missing icons, avoiding profile writes for animated favicons.
        if let Some(item) = self
            .favorites
            .iter_mut()
            .find(|f| f.favicon.is_none() && f.url == address)
        {
            item.favicon = Some(pixels.clone());
            self.favorite_revision += 1;
        }
        self.captured_icon = Some((std::sync::Arc::downgrade(pixels), self.favorite_revision));
    }

    fn record_visit(&mut self) {
        if self.browser.settings.history_disabled {
            return;
        }
        let Some(tab) = self.browser.active() else {
            return;
        };
        if tab.location_is_private() || tab.address.is_empty() || tab.loading || tab.error.is_some()
        {
            return;
        }
        if self.observed_locations.get(&tab.id) == Some(&tab.address) {
            return;
        }
        self.observed_locations.insert(tab.id, tab.address.clone());
        self.visits.push(HomeFavorite {
            tags: Vec::new(),
            favicon: tab.favicon.clone(),
            title: tab.title.clone(),
            url: tab.address.clone(),
        });
        if self.visits.len() > 256 {
            self.visits.remove(0);
        }
    }

    pub(super) fn toggle_favorite(&mut self) {
        let Some(tab) = self.browser.active().filter(|tab| !tab.address.is_empty()) else {
            return;
        };
        if let Some(index) = self
            .favorites
            .iter()
            .position(|item| item.url == tab.address)
        {
            self.favorites.remove(index);
            self.favorite_revision += 1;
        } else if self.favorites.len() < 128 {
            let candidate = HomeFavorite {
                tags: Vec::new(),
                favicon: tab.favicon.clone(),
                title: if tab.title.is_empty() {
                    tab.address.chars().take(256).collect()
                } else {
                    tab.title.clone()
                },
                url: tab.address.clone(),
            };
            if HomeFavorite::validate_all(std::slice::from_ref(&candidate)).is_err() {
                self.notice = Some((
                    tr("Seules les adresses Web sans identifiants sont acceptées.").into(),
                    true,
                ));
                return;
            }
            self.favorites.push(candidate);
            self.favorite_revision += 1;
        } else {
            self.notice = Some((tr("La session est limitée à 128 favoris.").into(), true));
        }
    }

    pub(super) fn reset_observed_locations(&mut self) {
        self.observed_locations.clear();
    }

    fn render(&mut self, ctx: &egui::Context) {
        let _language = crate::i18n::enter(ctx);
        let colors = theme::colors(ctx);
        self.reduced_motion = theme::reduced_motion(ctx);
        self.update_notice(ctx);
        ctx.set_cursor_icon(egui::CursorIcon::Default);
        self.window_chrome.begin_frame(ctx);
        if self.browser.poll() && !self.address_has_focus {
            self.sync_address();
        }
        self.poll_realtime(ctx);
        self.live_renderer.set_cursor(
            self.browser
                .active()
                .map_or(genez_application::PageCursor::Default, |tab| tab.cursor),
        );
        self.record_visit();
        self.capture_site_icon();
        self.poll_tools(ctx);
        let overlay_was_open = self.panel.is_some() || self.confirm_clear || self.tools.blocks();
        let tab_input = self.tab_input(ctx);
        if !tab_input {
            self.shortcuts(ctx);
        }
        self.tab_strip(ctx);
        self.toolbar(ctx);
        self.sidebar(ctx);
        // Register floating layers before the page consumes raw input. Keep
        // the closing gesture blocked for its entire frame as well.
        self.overlays(ctx);
        self.show_web_tools(ctx);
        self.tab_popups(ctx);
        if !self.panel.is_some_and(Panel::is_module)
            && !self.closing_panel.is_some_and(Panel::is_module)
        {
            self.module_glass.clear();
        }
        let input_blocked = tab_input
            || self.tab_ui.blocked()
            || self.suggestions_open
            || overlay_was_open
            || self.tools.blocks()
            || self.panel.is_some()
            || self.confirm_clear
            || self.window_chrome.blocks_input();
        let window_minimized = ctx.input(|input| input.viewport().minimized.unwrap_or(false));
        let genspeak = self.shows_genspeak();
        // Let Servo finish navigation and publish its committed URL. Once the
        // native controls own the page, release its surfaces and stop input.
        let browser_visible = self.view == View::Browser && !window_minimized;
        let show_page = browser_visible && !genspeak;
        self.browser.set_page_presented(
            browser_visible && (!genspeak || self.browser.active().is_some_and(|tab| tab.loading)),
        );
        let block_page = input_blocked
            || self.browser.active().is_some_and(|tab| tab.script_delayed)
            || !ctx.input(|i| i.focused);
        if !show_page || block_page {
            self.release_page_pointer();
        }
        if !show_page {
            self.live_renderer.suspend();
            self.module_glass.clear();
        }
        self.live_renderer.set_input_blocked(block_page);
        let padded = !matches!(self.view, View::Home | View::Browser);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(colors.background)
                    .inner_margin(if padded { 28 } else { 0 }),
            )
            .show(ctx, |ui| {
                if window_minimized {
                    return;
                }
                if input_blocked {
                    // Exclude covered native controls from focus and input.
                    // LiveRenderer preserves the site's original pixels.
                    ui.disable();
                }
                // Establish the page viewport before the first network load or
                // compositor frame, including while the home screen is visible.
                if matches!(self.view, View::Home | View::Browser) {
                    let size = ui.available_size().floor();
                    self.browser.set_viewport(size.x, size.y);
                }
                match self.view {
                    View::Home => self.show_home(ui),
                    View::Browser if genspeak => self.genspeak_view(ui),
                    View::Browser => crate::browser_view::show(self, ui),
                    View::Security => crate::security_view::show(self, ui),
                    View::Analysis => self.analysis.show(&mut self.browser, ui),
                    _ => self.utility_view(ui),
                }
            });
        self.window_chrome.finish_frame(ctx);
        // Native frames, worker completions and watchdog errors wake the UI
        // directly. A stationary page must not rebuild the whole window at
        // 60 Hz. Poll only legacy PagePort implementations without wakeups;
        // egui widgets schedule their own animation/caret repaints as needed.
        if !self.browser.supports_page_wakeups()
            && self.browser.tabs.iter().any(|tab| tab.live_page)
        {
            ctx.request_repaint_after(Duration::from_millis(67));
        }
    }

    /// Confirmations are transient; errors stay available until dismissed.
    /// Only an actual notice schedules a deadline, never an idle timer.
    fn update_notice(&mut self, ctx: &egui::Context) {
        let Some((message, false)) = self.notice.as_ref() else {
            self.notice_timer = None;
            return;
        };
        let now = ctx.input(|input| input.time);
        if self
            .notice_timer
            .as_ref()
            .is_none_or(|(old, _)| old != message)
        {
            self.notice_timer = Some((message.clone(), now));
        }
        let remaining = 3.0 - (now - self.notice_timer.as_ref().map_or(now, |(_, time)| *time));
        if remaining <= 0.0 {
            self.notice = None;
            self.notice_timer = None;
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64(remaining));
        }
    }

    /// Export the real native interface using the same drawing code as the window.
    pub fn write_preview(
        browser: Browser,
        path: &std::path::Path,
        size: [u32; 2],
    ) -> Result<(), String> {
        let ctx = egui::Context::default();
        let mut app = Self::from_context(&ctx, browser);
        let mut preview = crate::preview::PreviewRenderer::default();
        for frame in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(size[0] as f32, size[1] as f32),
                    )),
                    focused: true,
                    time: Some(frame as f64 / 60.0),
                    ..Default::default()
                },
                |ctx| app.render(ctx),
            );
            preview.write(&ctx, output, size, (frame == 2).then_some(path))?;
        }
        println!(
            "Capture de l’interface native : {} ({}×{}).",
            path.display(),
            size[0],
            size[1]
        );
        Ok(())
    }
}

impl eframe::App for GenezApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.render(ctx);
    }
}

#[cfg(test)]
mod minimal_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::{
        FetchRequest, FetchResponse, NetworkPort, PageEvent, PageInput, PageOpen, PagePort,
        ScriptPort, SessionKey,
    };
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    };
    use std::time::Instant;

    struct NoNetwork;
    impl NetworkPort for NoNetwork {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            Err("Unexpected network request in offline UI test".into())
        }
    }

    struct NoScripts;
    impl ScriptPort for NoScripts {
        fn execute(
            &self,
            _: &genez_script::ScriptInput,
            _: &AtomicBool,
        ) -> Result<genez_script::ScriptOutput, String> {
            Err("The internal JavaScript runtime must not run in Servo mode".into())
        }
    }

    #[derive(Default)]
    struct FailingPage(Mutex<Vec<PageEvent>>);
    impl PagePort for FailingPage {
        fn open(&self, request: PageOpen) -> Result<(), String> {
            self.0.lock().unwrap().push(PageEvent::Error {
                key: request.key,
                message: "Servo stopped before its first frame".into(),
            });
            Ok(())
        }
        fn input(&self, _: SessionKey, _: PageInput) -> Result<(), String> {
            Err("The test page has stopped".into())
        }
        fn close(&self, _: SessionKey) {}
        fn poll(&self) -> Vec<PageEvent> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    type WakeCallback = Arc<dyn Fn() + Send + Sync>;

    #[derive(Default)]
    struct WakingPage {
        events: Mutex<Vec<PageEvent>>,
        wake: Mutex<Option<WakeCallback>>,
        presented: Mutex<Option<u64>>,
    }

    impl PagePort for WakingPage {
        fn open(&self, _: PageOpen) -> Result<(), String> {
            Ok(())
        }
        fn input(&self, _: SessionKey, _: PageInput) -> Result<(), String> {
            Ok(())
        }
        fn close(&self, _: SessionKey) {}
        fn poll(&self) -> Vec<PageEvent> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
        fn set_waker(&self, wake: WakeCallback) {
            *self.wake.lock().unwrap() = Some(wake);
        }
        fn supports_wakeups(&self) -> bool {
            true
        }
        fn set_presented(&self, tab: Option<u64>) {
            *self.presented.lock().unwrap() = tab;
        }
    }

    #[test]
    fn minimizing_hides_the_native_page_and_restoring_releases_it() {
        let ctx = egui::Context::default();
        let pages = Arc::new(WakingPage::default());
        let mut browser = Browser::with_page_runtime(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
            pages.clone(),
        )
        .unwrap();
        browser.tabs[0].address = "https://example.test/".into();
        browser.tabs[0].live_page = true;
        let tab = browser.active_tab;
        let mut app = GenezApp::from_context(&ctx, browser);
        for minimized in [false, true, true, false] {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1320.0, 860.0),
                )),
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .minimized = Some(minimized);
            let _ = ctx.run(input, |ctx| app.render(ctx));
            assert_eq!(
                *pages.presented.lock().unwrap(),
                (!minimized).then_some(tab)
            );
        }
    }

    #[test]
    fn completed_action_notice_expires_but_an_error_remains_available() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        app.notice = Some(("Profil enregistré".into(), false));
        for time in [10.0, 12.9] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| app.update_notice(ctx),
            );
            assert!(app.notice.is_some());
        }
        let _ = ctx.run(
            egui::RawInput {
                time: Some(13.1),
                ..Default::default()
            },
            |ctx| app.update_notice(ctx),
        );
        assert!(app.notice.is_none());
        app.notice = Some(("Échec de sauvegarde".into(), true));
        for time in [14.0, 90.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| app.update_notice(ctx),
            );
            assert_eq!(app.notice.as_ref().map(|(_, error)| *error), Some(true));
        }
    }

    #[test]
    fn stationary_native_pages_sleep_and_new_frames_wake_and_update_the_window() {
        let ctx = egui::Context::default();
        let wake_count = Arc::new(AtomicUsize::new(0));
        let observed = wake_count.clone();
        ctx.set_request_repaint_callback(move |_| {
            observed.fetch_add(1, Ordering::Relaxed);
        });
        let pages = Arc::new(WakingPage::default());
        let mut browser = Browser::with_page_runtime(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
            pages.clone(),
        )
        .unwrap();
        let tab = &mut browser.tabs[0];
        tab.address = "https://example.test/".into();
        tab.live_page = true;
        tab.frame = Some(Arc::new(genez_application::PageFrame {
            width: 800,
            height: 600,
            rgba: vec![255; 800 * 600 * 4],
            revision: 1,
            damage: None,
        }));
        let key = browser.current_session_key().unwrap();
        let mut app = GenezApp::from_context(&ctx, browser);
        let deadline = Instant::now() + Duration::from_secs(2);
        while app.live_renderer.upload_count() < 1 {
            input_frame(&mut app, &ctx, Vec::new());
            assert!(
                Instant::now() < deadline,
                "The real preparation worker must publish the initial image"
            );
            std::thread::yield_now();
        }
        let mut delay = Duration::ZERO;
        for tick in 0..6 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1320.0, 860.0),
                    )),
                    time: Some(tick as f64),
                    focused: true,
                    ..Default::default()
                },
                |ctx| app.render(ctx),
            );
            delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert!(
            delay >= Duration::from_secs(1),
            "idle page repaints after {delay:?}"
        );
        assert_eq!(app.live_renderer.upload_count(), 1);

        let before = wake_count.load(Ordering::Relaxed);
        pages.events.lock().unwrap().push(PageEvent::Frame {
            key,
            frame: Arc::new(genez_application::PageFrame {
                width: 800,
                height: 600,
                rgba: vec![0; 800 * 600 * 4],
                revision: 2,
                damage: None,
            }),
        });
        let wake = pages.wake.lock().unwrap().clone().unwrap();
        wake();
        assert!(wake_count.load(Ordering::Relaxed) > before);
        input_frame(&mut app, &ctx, Vec::new());
        let deadline = Instant::now() + Duration::from_secs(2);
        while app.live_renderer.upload_count() < 2 {
            input_frame(&mut app, &ctx, Vec::new());
            assert!(
                Instant::now() < deadline,
                "A completed asynchronous image must wake the window"
            );
            std::thread::yield_now();
        }
        assert_eq!(app.live_renderer.upload_count(), 2);
        assert_eq!(
            app.browser
                .active()
                .unwrap()
                .frame
                .as_ref()
                .unwrap()
                .revision,
            2
        );
    }

    #[test]
    fn native_shortcuts_open_close_find_zoom_and_restore_exactly_one_tab() {
        let ctx = egui::Context::default();
        let pages = Arc::new(WakingPage::default());
        let mut browser = Browser::with_page_runtime(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
            pages,
        )
        .unwrap();
        browser.navigate("https://example.test/").unwrap();
        let mut app = GenezApp::from_context(&ctx, browser);
        input_frame(&mut app, &ctx, vec![]);
        key_frame(&mut app, &ctx, Key::F, egui::Modifiers::COMMAND);
        assert!(app.tools.blocks());
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert!(!app.tools.blocks());
        key_frame(&mut app, &ctx, Key::Plus, egui::Modifiers::COMMAND);
        assert_eq!(app.browser.active().unwrap().zoom, 110);
        key_frame(&mut app, &ctx, Key::Num0, egui::Modifiers::COMMAND);
        assert_eq!(app.browser.active().unwrap().zoom, 100);
        app.close_tab(app.browser.active_tab);
        key_frame(
            &mut app,
            &ctx,
            Key::T,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        );
        assert_eq!(app.browser.tabs.len(), 2);
        assert_eq!(
            app.browser.active().unwrap().address,
            "https://example.test/"
        );
    }

    fn offline_app(ctx: &egui::Context) -> GenezApp {
        let browser = Browser::new(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
        )
        .unwrap();
        GenezApp::from_context(ctx, browser)
    }

    fn key_frame(app: &mut GenezApp, ctx: &egui::Context, key: Key, modifiers: egui::Modifiers) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1320.0, 860.0),
                )),
                focused: true,
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| app.render(ctx),
        );
    }

    fn input_frame(app: &mut GenezApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1320.0, 860.0),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| app.render(ctx),
        );
    }

    fn click_widget(app: &mut GenezApp, ctx: &egui::Context, id: egui::Id) {
        let center = ctx
            .read_response(id)
            .expect("The control is visible")
            .rect
            .center();
        for pressed in [true, false] {
            input_frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(center),
                    egui::Event::PointerButton {
                        pos: center,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn chrome_frame(
        app: &mut GenezApp,
        ctx: &egui::Context,
        size: [f32; 2],
        native_scale: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0], size[1]),
                )),
                focused: true,
                events,
                viewports: [(
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo {
                        native_pixels_per_point: Some(native_scale),
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            },
            |ctx| app.render(ctx),
        )
    }

    const LONG_ADDRESS: &str = "https://consent.example.test/m?continue=https%3A%2F%2Fsearch.example.test%2Fsearch%3Fq%3DRust%2Bcaf%C3%A9&locale=fr&source=genez";

    #[test]
    fn toolbar_controls_remain_aligned_at_desktop_widths_and_fractional_scales() {
        for scale in [1.0, 1.25, 2.0] {
            let ctx = egui::Context::default();
            let mut app = offline_app(&ctx);
            app.browser.tabs[0].address = LONG_ADDRESS.into();
            app.browser.tabs[0].title =
                "Avant d’accéder au moteur de recherche — un titre d’onglet volontairement long"
                    .into();
            app.sync_address();
            for width in [900.0, 1320.0, 1521.0, 1774.0] {
                for _ in 0..2 {
                    let _ = chrome_frame(&mut app, &ctx, [width, 895.0], scale, vec![]);
                }
                let response = |name: &str| {
                    ctx.read_response(egui::Id::new(name))
                        .unwrap_or_else(|| panic!("Missing {name}"))
                };
                let surface = response("address_surface").rect;
                let mut controls = Vec::new();
                for name in [
                    "genez_back",
                    "genez_forward",
                    "genez_reload",
                    "address_lock",
                    "address_display",
                    "address_favorite",
                    "genez_downloads",
                    "address_security",
                    "genez_menu",
                ] {
                    let rect = response(name).rect;
                    assert!(
                        (rect.center().y - surface.center().y).abs() <= 0.6 / scale,
                        "{name}: y={}, URL y={}, width={width}, scale={scale}",
                        rect.center().y,
                        surface.center().y
                    );
                    assert!(
                        rect.left() >= 0.0 && rect.right() <= width,
                        "{name} outside the window at width={width}, scale={scale}: {rect:?}"
                    );
                    controls.push((name, rect));
                }
                for adjacent in controls.windows(2) {
                    assert!(
                        adjacent[0].1.right() <= adjacent[1].1.left() + 0.1,
                        "Overlapping {} / {} at {width}",
                        adjacent[0].0,
                        adjacent[1].0
                    );
                }
                app.focus_address = true;
                let _ = chrome_frame(&mut app, &ctx, [width, 895.0], scale, vec![]);
                let editor = response("address_input").rect;
                assert!(
                    (editor.center().y - surface.center().y).abs() <= 0.6 / scale,
                    "URL editor left the shared axis at width={width}, scale={scale}: {editor:?}"
                );
                assert!(editor.left() >= response("address_lock").rect.right());
                assert!(editor.right() <= response("address_favorite").rect.left());
                ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new("address_input")));
                app.address_has_focus = false;
            }
        }
        export_chrome_refinement_preview_when_requested();
    }

    #[test]
    fn compact_address_click_edits_the_full_url_and_escape_restores_it() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        app.browser.tabs[0].address = LONG_ADDRESS.into();
        app.sync_address();
        input_frame(&mut app, &ctx, vec![]);
        input_frame(&mut app, &ctx, vec![]);
        click_widget(&mut app, &ctx, egui::Id::new("address_display"));
        // A display click may schedule TextEdit focus for the next frame.
        input_frame(&mut app, &ctx, vec![]);
        assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("address_input"))));
        assert_eq!(app.address, LONG_ADDRESS);
        app.address = "an unsubmitted replacement".into();
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert_eq!(app.address, LONG_ADDRESS);
        input_frame(&mut app, &ctx, vec![]);
        assert!(ctx
            .read_response(egui::Id::new("address_display"))
            .is_some());
        click_widget(&mut app, &ctx, egui::Id::new("address_display"));
        input_frame(&mut app, &ctx, vec![]);
        app.address = "another unsubmitted draft".into();
        click_widget(&mut app, &ctx, egui::Id::new("address_favorite"));
        input_frame(&mut app, &ctx, vec![]);
        assert_eq!(
            app.address, LONG_ADDRESS,
            "Leaving the editor must restore the actual page URL"
        );
    }

    fn export_chrome_refinement_preview_when_requested() {
        let Ok(directory) = std::env::var("GENEZ_UI_PREVIEW_DIR") else {
            return;
        };
        let directory = std::path::Path::new(&directory);
        assert!(directory.is_dir());
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        let chrome_height = (crate::shell::TABS_HEIGHT + crate::shell::TOOLBAR_HEIGHT) as u32;
        let viewport_width = 1521 - crate::shell::RAIL_WIDTH as u32;
        let viewport_height = 895 - chrome_height;
        let tab = &mut app.browser.tabs[0];
        tab.address = LONG_ADDRESS.into();
        tab.title =
            "Avant d’accéder au moteur de recherche — un titre d’onglet volontairement long".into();
        tab.live_page = true;
        tab.frame = Some(Arc::new(genez_application::PageFrame {
            width: viewport_width,
            height: viewport_height,
            rgba: vec![255; viewport_width as usize * viewport_height as usize * 4],
            revision: 1,
            damage: None,
        }));
        app.view = View::Browser;
        app.sync_address();
        let mut preview = crate::preview::PreviewRenderer::default();
        for frame in 0..3 {
            let output = chrome_frame(&mut app, &ctx, [1521.0, 895.0], 1.0, vec![]);
            preview
                .write(
                    &ctx,
                    output,
                    [1521, chrome_height],
                    (frame == 2).then_some(directory.join("chrome-refined.png").as_path()),
                )
                .unwrap();
        }
        app.focus_address = true;
        for frame in 0..3 {
            let output = chrome_frame(&mut app, &ctx, [1521.0, 895.0], 1.0, vec![]);
            preview
                .write(
                    &ctx,
                    output,
                    [1521, chrome_height],
                    (frame == 2).then_some(directory.join("chrome-editing.png").as_path()),
                )
                .unwrap();
        }
    }

    #[test]
    fn custom_titlebar_tabs_can_be_selected_and_closed_with_the_pointer() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        let first = app.browser.active_tab;
        app.new_tab();
        let second = app.browser.active_tab;
        input_frame(&mut app, &ctx, vec![]);
        input_frame(&mut app, &ctx, vec![]);
        click_widget(&mut app, &ctx, egui::Id::new(("browser_tab", first)));
        assert_eq!(app.browser.active_tab, first);
        click_widget(&mut app, &ctx, egui::Id::new(("close_tab", second)));
        assert_eq!(app.browser.active_tab, first);
        assert_eq!(app.browser.tabs.len(), 1);
    }

    #[test]
    fn home_suggests_tagged_sites_locally_and_clears_without_navigation() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        app.favorites = (0..12)
            .map(|id| HomeFavorite {
                title: format!("Exemple {id}"),
                url: format!("https://site{id}.example/"),
                tags: if id == 10 {
                    vec!["Équipe".into()]
                } else {
                    Vec::new()
                },
                favicon: None,
            })
            .collect();
        let search = egui::Id::new("home_search_input");
        let tile = |index: usize| egui::Id::new(("home_favorite", index));
        input_frame(&mut app, &ctx, vec![]);
        input_frame(&mut app, &ctx, vec![]);
        let initial = ctx.read_response(search).unwrap().rect;
        assert!(ctx.read_response(tile(8)).is_none());
        click_widget(&mut app, &ctx, search);
        input_frame(&mut app, &ctx, vec![egui::Event::Text("équi".into())]);
        input_frame(&mut app, &ctx, vec![]);
        assert!(ctx.read_response(tile(0)).is_none());
        assert!(ctx.read_response(tile(10)).is_some());
        assert_eq!(ctx.read_response(search).unwrap().rect.min, initial.min);
        assert!(app.browser.active().unwrap().address.is_empty());
        click_widget(&mut app, &ctx, egui::Id::new("home_search_clear"));
        input_frame(&mut app, &ctx, vec![]);
        assert!(app.home.query.is_empty() && ctx.memory(|m| m.has_focus(search)));
        assert!(ctx.read_response(tile(0)).is_some());
        input_frame(&mut app, &ctx, vec![egui::Event::Text("Exemple 11".into())]);
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert!(app.home.query.is_empty());
        assert!(ctx.memory(|m| m.has_focus(search)));
        input_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("site11.example".into())],
        );
        app.favorites.swap(0, 11);
        app.favorite_revision += 1;
        input_frame(&mut app, &ctx, vec![]);
        input_frame(&mut app, &ctx, vec![]);
        assert!(ctx.read_response(tile(11)).is_none());
        click_widget(&mut app, &ctx, tile(0));
        assert_eq!(
            app.browser.active().unwrap().address,
            "https://site11.example/"
        );
    }

    #[test]
    fn home_accessible_actions_open_their_existing_controllers() {
        for (label, panel) in [
            ("Téléchargements", Panel::Downloads),
            ("Historique", Panel::History),
            ("Tout afficher", Panel::Favorites),
        ] {
            let ctx = egui::Context::default();
            let mut app = offline_app(&ctx);
            input_frame(&mut app, &ctx, vec![]);
            input_frame(&mut app, &ctx, vec![]);
            let id = egui::Id::new(("home_link", label));
            ctx.memory_mut(|m| m.request_focus(id));
            key_frame(&mut app, &ctx, Key::Enter, egui::Modifiers::NONE);
            assert!(app.panel == Some(panel), "{label}");
        }
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        app.favorites.clear();
        input_frame(&mut app, &ctx, vec![]);
        input_frame(&mut app, &ctx, vec![]);
        click_widget(&mut app, &ctx, egui::Id::new("home_add_favorite"));
        assert!(app.panel == Some(Panel::Favorites));
        assert!(app.view == View::Home);
        assert!(app.browser.active().unwrap().address.is_empty());
    }

    #[test]
    fn home_search_submits_unicode_through_the_real_navigation_controller() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        input_frame(&mut app, &ctx, vec![]);
        input_frame(&mut app, &ctx, vec![]);
        click_widget(&mut app, &ctx, egui::Id::new("home_search_input"));
        input_frame(&mut app, &ctx, vec![egui::Event::Text("Rust café".into())]);
        key_frame(&mut app, &ctx, Key::Enter, egui::Modifiers::NONE);
        assert!(matches!(app.view, View::Browser));
        let address = &app.browser.active().unwrap().address;
        assert!(address.starts_with("https://duckduckgo.com/"), "{address}");
        assert!(address.contains("q=Rust+caf%C3%A9"), "{address}");
    }

    #[test]
    fn keyboard_tabs_cycle_in_both_directions_and_close_without_destroying_other_tabs() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        let first = app.browser.active_tab;
        key_frame(&mut app, &ctx, Key::T, egui::Modifiers::COMMAND);
        let second = app.browser.active_tab;
        assert_ne!(first, second);
        assert_eq!(app.browser.tabs.len(), 2);
        assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("address_input"))));

        key_frame(&mut app, &ctx, Key::Tab, egui::Modifiers::CTRL);
        assert_eq!(
            app.browser.active_tab, first,
            "The last tab wraps to the first"
        );
        key_frame(
            &mut app,
            &ctx,
            Key::Tab,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        );
        assert_eq!(app.browser.active_tab, second);
        key_frame(&mut app, &ctx, Key::W, egui::Modifiers::COMMAND);
        assert_eq!(app.browser.tabs.len(), 1);
        assert_eq!(app.browser.active_tab, first);
    }

    #[test]
    fn address_shortcuts_select_the_address_and_escape_discards_edits() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        app.browser.tabs[0].address = "https://example.com/".into();
        app.sync_address();
        key_frame(&mut app, &ctx, Key::L, egui::Modifiers::COMMAND);
        let id = egui::Id::new("address_input");
        assert!(ctx.memory(|memory| memory.has_focus(id)));
        let state = egui::TextEdit::load_state(&ctx, id).unwrap();
        let range = state.cursor.char_range().unwrap();
        assert_eq!(
            range.primary.index.abs_diff(range.secondary.index),
            app.address.chars().count()
        );
        app.address = "a search that has not been submitted".into();
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert_eq!(app.address, "https://example.com/");
        assert!(!ctx.memory(|memory| memory.has_focus(id)));
        assert!(!app.browser.active().unwrap().loading);
    }

    #[test]
    fn ordinary_page_text_and_escape_remain_available_to_the_web_renderer() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        let events = vec![
            egui::Event::Text("café".into()),
            egui::Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(
            egui::RawInput {
                events: events.clone(),
                focused: true,
                ..Default::default()
            },
            |ctx| {
                app.shortcuts(ctx);
                assert_eq!(ctx.input(|input| input.events.clone()), events);
            },
        );
    }

    #[test]
    fn switching_tabs_does_not_add_false_history_visits() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        let first = app.browser.active_tab;
        app.browser.tabs[0].address = "https://example.com/".into();
        app.record_visit();
        app.browser.new_tab();
        let second = app.browser.active_tab;
        app.browser.tabs[1].address = "https://example.org/".into();
        app.record_visit();
        for _ in 0..10 {
            app.browser.select_tab(first);
            app.record_visit();
            app.browser.select_tab(second);
            app.record_visit();
        }
        assert_eq!(app.visits.len(), 2);
        app.browser.tabs[1].address = "https://example.org/next".into();
        app.record_visit();
        assert_eq!(app.visits.len(), 3);
        app.browser.tabs[1].address = "https://example.org/".into();
        app.record_visit();
        assert_eq!(app.visits.len(), 4, "Returning to a page is a real visit");
    }

    #[test]
    fn favorite_uses_the_active_page_and_new_tab_clears_the_search_draft() {
        let ctx = egui::Context::default();
        let mut app = offline_app(&ctx);
        app.browser.tabs[0].address = "https://example.com/".into();
        app.address = "https://unsubmitted.example/".into();
        app.toggle_favorite();
        assert!(app
            .favorites
            .iter()
            .any(|item| item.url == "https://example.com/"));
        assert!(!app.favorites.iter().any(|item| item.url == app.address));
        app.toggle_favorite();
        assert!(!app
            .favorites
            .iter()
            .any(|item| item.url == "https://example.com/"));
        app.home.query = "a previous search".into();
        app.new_tab();
        assert!(app.home.query.is_empty());
        assert!(matches!(app.view, View::Home));
    }

    #[test]
    fn servo_failure_before_first_frame_never_paints_internal_inventory() {
        let mut browser = Browser::with_page_runtime(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
            Arc::new(FailingPage::default()),
        )
        .unwrap();
        browser.open_demo().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while browser.active().is_some_and(|tab| tab.loading) {
            browser.poll();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let tab = browser.active().unwrap();
        assert!(tab
            .document
            .as_ref()
            .is_some_and(|document| document.page.is_some()));
        assert!(tab.error.is_some());
        assert!(tab.frame.is_none());
        let ctx = egui::Context::default();
        let mut app = GenezApp::from_context(&ctx, browser);
        assert!(app.smoke_draw(&ctx).unwrap() > 0);
        assert_eq!(app.renderer.cached_command_count(), 0);
        assert_eq!(app.live_renderer.upload_count(), 0);
    }
}
