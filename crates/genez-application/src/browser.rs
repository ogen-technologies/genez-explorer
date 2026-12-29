use crate::{
    cookies::SessionCookies,
    navigation::NavigationJob,
    normalize_address,
    profiles::{SessionSnapshot, SessionTab},
    runtime::{EventJob, PageEvent, Runtime},
    NetworkPort, PageCapabilities, PageCursor, PageEvent as LivePageEvent, PageFailure, PageFrame,
    PageInput, PagePort, PageStorageSite, PageSurface, ScriptPort, SessionKey, TabLifecycle,
    DEMO_HTML,
};
use genez_css::Viewport;
use genez_domain::{
    analysis::{AnalysisEvent, AnalysisStore, EventKind, EventOutcome},
    navigation::NavigationHistory,
    security::{RequestKind, SecuritySettings},
};
use genez_engine::{Document, WebEngine};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use url::Url;

pub const MAX_TABS: usize = crate::profiles::MAX_SESSION_TABS;
const ANALYSIS_CAPACITY: usize = 5_000;
const DEMO_URL: &str = "https://genez.local/welcome";

pub struct Tab {
    pub id: u64,
    pub(crate) group: Option<crate::TabGroupId>,
    pub route: Option<String>,
    // Do not backfill the page open when recording is re-enabled.
    private_location: bool,
    pub title: String,
    pub favicon: Option<Arc<[u8]>>,
    pub address: String,
    /// Last confirmed location, isolated from the editable or pending address.
    committed: Option<String>,
    failure: Option<PageFailure>,
    stopped: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub document: Option<Document>,
    pub history: NavigationHistory,
    pub script_session: bool,
    pub script_delayed: bool,
    pub live_page: bool,
    pub frame: Option<Arc<PageFrame>>,
    pub surface: Option<PageSurface>,
    pub capabilities: Option<PageCapabilities>,
    pub cursor: PageCursor,
    notices: VecDeque<genez_domain::interaction::Notice>,
    pub zoom: u16,
    pub document_epoch: u64,
    pub root_scroll: Option<genez_domain::interaction::RootScroll>,
    pub page_evaluation: Option<String>,
    pub page_complete: bool,
    pub storage_sites: Vec<PageStorageSite>,
    pub storage_clear_pending: bool,
    live_loaded: bool,
    live_title: Option<String>,
    native_navigation: bool,
    generation: u64,
    // Presentation may release the current external image while the page
    // session remains alive. Keep ordering independently of image ownership.
    surface_revision: Option<u64>,
    cancelled: Arc<AtomicBool>,
    demo: bool,
    pending_events: VecDeque<PageEvent>,
    script_viewport: Viewport,
    pending_restore: Option<String>,
}

impl Tab {
    pub fn session_key(&self) -> SessionKey {
        SessionKey {
            tab: self.id,
            generation: self.generation,
        }
    }

    pub fn committed_address(&self) -> Option<&str> {
        self.committed.as_deref()
    }
    pub fn lifecycle(&self, active: bool) -> TabLifecycle {
        if self.failure == Some(PageFailure::Capacity) {
            return TabLifecycle::Waiting;
        }
        if let Some(cause) = self.failure {
            return TabLifecycle::Failed(cause);
        }
        if self.pending_restore.is_some() {
            return TabLifecycle::Deferred;
        }
        if self.stopped {
            return TabLifecycle::Stopped;
        }
        if self.loading {
            return TabLifecycle::Loading;
        }
        if self.live_page || self.document.is_some() {
            return if active {
                TabLifecycle::Active
            } else {
                TabLifecycle::Background
            };
        }
        if self.address.is_empty() {
            TabLifecycle::Home
        } else {
            TabLifecycle::Stopped
        }
    }
    fn fail(&mut self, cause: PageFailure, error: &str) {
        self.cancel();
        self.frame = None;
        self.surface = None;
        self.page_evaluation = None;
        self.failure = Some(cause);
        self.error = Some(
            error
                .chars()
                .filter(|c| !c.is_control())
                .take(1024)
                .collect(),
        );
    }
    pub fn awaiting_fresh_surface(&self) -> bool {
        self.live_page
            && self.surface_revision.is_some()
            && self.surface.is_none()
            && self.frame.is_none()
    }
    pub fn location_is_private(&self) -> bool {
        self.private_location
    }

    fn new(id: u64) -> Self {
        Self {
            id,
            group: None,
            route: None,
            private_location: false,
            title: "Nouvel onglet".into(),
            address: String::new(),
            committed: None,
            failure: None,
            stopped: false,
            loading: false,
            error: None,
            document: None,
            history: NavigationHistory::default(),
            generation: 0,
            surface_revision: None,
            cancelled: Arc::new(AtomicBool::new(false)),
            demo: false,
            script_session: false,
            script_delayed: false,
            live_page: false,
            frame: None,
            surface: None,
            capabilities: None,
            cursor: PageCursor::Default,
            notices: VecDeque::new(),
            zoom: 100,
            document_epoch: 0,
            root_scroll: None,
            page_evaluation: None,
            page_complete: false,
            storage_sites: Vec::new(),
            storage_clear_pending: false,
            live_loaded: false,
            live_title: None,
            favicon: None,
            native_navigation: false,
            pending_events: VecDeque::new(),
            script_viewport: Viewport {
                width: 800.0,
                height: 600.0,
            },
            pending_restore: None,
        }
    }
    fn cancel(&mut self) {
        self.favicon = None;
        self.cancelled.store(true, Ordering::Release);
        self.generation = self.generation.wrapping_add(1);
        self.surface_revision = None;
        self.root_scroll = None;
        self.stopped = false;
        self.failure = None;
        self.notices.clear();
        self.zoom = 100;
        self.loading = false;
        self.script_session = false;
        self.script_delayed = false;
        self.live_page = false;
        self.capabilities = None;
        self.cursor = PageCursor::Default;
        self.native_navigation = false;
        self.storage_sites.clear();
        self.storage_clear_pending = false;
        self.pending_events.clear();
        self.pending_restore = None;
    }
}

/// UI-thread state. Only completed, current-generation navigation can commit.
pub struct Browser {
    pub tabs: Vec<Tab>,
    pub active_tab: u64,
    pub(crate) organization: crate::tabs::Organization,
    recently_closed: VecDeque<(String, Option<String>)>,
    pub settings: SecuritySettings,
    pub network: genez_domain::network::NetworkConfig,
    pub analysis: AnalysisStore,
    next_tab: u64,
    runtime: Runtime,
    access: Arc<dyn NetworkPort>,
    cookies: Arc<Mutex<SessionCookies>>,
    pub site_cookies: Arc<Mutex<crate::site_cookies::CookieStore>>,
    scripts: Arc<dyn ScriptPort>,
    viewport: Viewport,
    pages: Option<Arc<dyn PagePort>>,
}

impl Browser {
    pub fn new(
        network: Arc<dyn NetworkPort>,
        engine: Arc<dyn WebEngine>,
        scripts: Arc<dyn ScriptPort>,
    ) -> Result<Self, String> {
        Self::compose(network, engine, scripts, None)
    }

    pub fn with_page_runtime(
        network: Arc<dyn NetworkPort>,
        engine: Arc<dyn WebEngine>,
        scripts: Arc<dyn ScriptPort>,
        pages: Arc<dyn PagePort>,
    ) -> Result<Self, String> {
        Self::compose(network, engine, scripts, Some(pages))
    }

    fn compose(
        network: Arc<dyn NetworkPort>,
        engine: Arc<dyn WebEngine>,
        scripts: Arc<dyn ScriptPort>,
        pages: Option<Arc<dyn PagePort>>,
    ) -> Result<Self, String> {
        let site_cookies = pages
            .as_ref()
            .and_then(|p| p.cookie_store())
            .unwrap_or_default();
        let mut jar = SessionCookies::default();
        jar.sites = site_cookies.clone();
        let cookies = Arc::new(Mutex::new(jar));
        let runtime = Runtime::new(
            network.clone(),
            engine.clone(),
            scripts.clone(),
            cookies.clone(),
            pages.as_ref().map(Arc::downgrade),
        )?;
        Ok(Self {
            tabs: vec![Tab::new(1)],
            active_tab: 1,
            organization: Default::default(),
            recently_closed: VecDeque::new(),
            settings: SecuritySettings::default(),
            network: Default::default(),
            analysis: AnalysisStore::new(ANALYSIS_CAPACITY),
            next_tab: 2,
            runtime,
            access: network,
            cookies,
            site_cookies,
            scripts,
            pages,
            viewport: Viewport {
                width: 800.0,
                height: 600.0,
            },
        })
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == self.active_tab)
    }

    fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == self.active_tab)
    }

    pub fn resource_usage(&self) -> Option<crate::ResourceUsage> {
        self.pages.as_ref()?.resource_usage()
    }
    pub fn uses_live_engine(&self) -> bool {
        self.pages.is_some()
    }

    pub fn presentation_target(
        &self,
    ) -> Option<(SessionKey, std::sync::Weak<dyn crate::PagePort>)> {
        Some((
            self.current_session_key()?,
            Arc::downgrade(self.pages.as_ref()?),
        ))
    }

    pub fn current_session_key(&self) -> Option<SessionKey> {
        self.active().map(Tab::session_key)
    }

    pub fn take_notice(&mut self) -> Option<genez_domain::interaction::Notice> {
        self.active_mut()?.notices.pop_front()
    }
    pub fn zoom_to(&mut self, percent: u16) -> Result<(), String> {
        let percent = percent.clamp(50, 300);
        self.page_input(PageInput::Tool(genez_domain::interaction::Action::Zoom {
            percent,
        }))?;
        if let Some(tab) = self.active_mut() {
            tab.zoom = percent;
        }
        Ok(())
    }

    pub fn page_input(&mut self, input: PageInput) -> Result<(), String> {
        self.access.admit_navigation()?;
        let pages = self
            .pages
            .as_ref()
            .ok_or_else(|| "Aucun moteur de page vivant configuré.".to_string())?;
        let tab = self
            .active()
            .filter(|tab| tab.live_page)
            .ok_or_else(|| "La page n’a pas de session active.".to_string())?;
        pages.input(
            SessionKey {
                tab: tab.id,
                generation: tab.generation,
            },
            input,
        )
    }

    pub fn inspect_page_storage(&mut self) -> Result<(), String> {
        self.page_input(PageInput::InspectStorage)
    }

    /// The displayed snapshot changes only when the native engine confirms it.
    pub fn clear_page_storage(&mut self) -> Result<(), String> {
        if self.active().is_some_and(|tab| tab.storage_clear_pending) {
            return Err("Un effacement du stockage est déjà en cours.".into());
        }
        self.page_input(PageInput::ClearStorage)?;
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
            tab.storage_clear_pending = true;
        }
        Ok(())
    }

    fn poll_pages(&mut self) -> bool {
        let Some(pages) = self.pages.clone() else {
            return false;
        };
        let mut changed = false;
        for event in pages.poll().into_iter().take(256) {
            let key = event.key();
            let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|tab| tab.id == key.tab && tab.generation == key.generation && tab.live_page)
            else {
                continue;
            };
            match event {
                LivePageEvent::Tool { notice, .. } => {
                    if notice.valid() {
                        if tab.notices.len() >= 8 {
                            tab.notices.pop_front();
                        }
                        tab.notices.push_back(notice);
                    }
                }
                LivePageEvent::Opened { .. } => {}
                LivePageEvent::ScriptDelayed { delayed, .. } => tab.script_delayed = delayed,
                LivePageEvent::DocumentStarted { .. } => {
                    tab.script_delayed = false;
                    tab.favicon = None;
                    tab.document_epoch = tab.document_epoch.wrapping_add(1);
                    tab.root_scroll = None;
                    tab.cursor = crate::PageCursor::Default;
                    tab.frame = None;
                    tab.surface = None;
                    // Revisions remain monotonic within the same worker session.
                }
                LivePageEvent::RootScroll { scroll, .. } => {
                    tab.root_scroll = scroll.filter(|s| s.valid());
                }
                LivePageEvent::Cursor { cursor, .. } => tab.cursor = cursor,
                LivePageEvent::MediaStatus { status, .. } => {
                    if let Some(capabilities) = tab.capabilities.as_mut() {
                        match status {
                            crate::PageMediaStatus::AudioOutput { factory } => {
                                capabilities.audio_output = Some(factory);
                                capabilities.media_error = None;
                                capabilities.media_warning = None;
                            }
                            crate::PageMediaStatus::Warning { message } => {
                                capabilities.media_warning = Some(message)
                            }
                            crate::PageMediaStatus::Error { message } => {
                                capabilities.media_error = Some(message)
                            }
                        }
                    }
                }
                LivePageEvent::Capabilities { capabilities, .. } => {
                    tab.capabilities = Some(capabilities);
                }
                LivePageEvent::Load { complete, .. } => {
                    if !complete {
                        tab.cursor = crate::PageCursor::Default;
                    }
                    if tab.native_navigation {
                        tab.page_complete = complete;
                        tab.live_loaded = complete;
                    } else {
                        tab.page_complete |= complete;
                        tab.live_loaded |= complete;
                    }
                    tab.loading = !tab.live_loaded;
                }
                LivePageEvent::Favicon { origin, rgba, .. } => {
                    if rgba.len() == genez_domain::interaction::FAVICON_BYTES
                        && Url::parse(tab.committed_address().unwrap_or(&tab.address)).is_ok_and(
                            |url| {
                                matches!(url.scheme(), "http" | "https")
                                    && url.origin().ascii_serialization() == origin
                            },
                        )
                    {
                        tab.favicon = Some(rgba);
                    }
                }
                LivePageEvent::Title { title, .. } => {
                    tab.title = title
                        .chars()
                        .filter(|ch| !ch.is_control())
                        .take(256)
                        .collect();
                    tab.live_title = Some(tab.title.clone());
                }
                LivePageEvent::Frame { frame, .. } => {
                    let pixels = u64::from(frame.width) * u64::from(frame.height);
                    if frame.width == 0
                        || frame.height == 0
                        || frame.width > 4096
                        || frame.height > 4096
                        || pixels > 8_388_608
                        || frame.rgba.len() as u64 != pixels * 4
                    {
                        tab.fail(
                            PageFailure::InvalidSurface,
                            "Image du moteur hors des limites autorisées.",
                        );
                        pages.close(key);
                    } else if tab.surface_revision.is_none_or(|old| frame.revision > old) {
                        tab.surface_revision = Some(frame.revision);
                        tab.surface = Some(PageSurface::Cpu(frame.clone()));
                        tab.frame = Some(frame);
                        // Brokered documents can present before Complete.
                        // Native frames may still belong to the previous
                        // animated document, so Load alone owns their spinner.
                        if !tab.native_navigation {
                            tab.live_loaded = true;
                            tab.loading = false;
                        }
                    }
                }
                LivePageEvent::Surface { surface, .. } => {
                    if !surface.is_valid() {
                        tab.fail(
                            PageFailure::InvalidSurface,
                            "Surface du moteur hors des limites autorisées.",
                        );
                        pages.close(key);
                    } else if tab
                        .surface_revision
                        .is_none_or(|old| surface.revision() > old)
                    {
                        tab.surface_revision = Some(surface.revision());
                        tab.frame = surface.cpu().cloned();
                        tab.surface = Some(surface);
                        if !tab.native_navigation {
                            tab.live_loaded = true;
                            tab.loading = false;
                        }
                    }
                }
                LivePageEvent::Evaluation { value, .. } => {
                    tab.page_evaluation = Some(value.chars().take(65_536).collect());
                }
                LivePageEvent::Storage { sites, cleared, .. } => {
                    let mut sites: Vec<_> = sites
                        .into_iter()
                        .take(64)
                        .filter(|entry| {
                            entry.site.len() <= 253
                                && !entry.site.is_empty()
                                && !entry
                                    .site
                                    .chars()
                                    .any(|ch| ch.is_control() || ch.is_whitespace())
                                && !entry.site.contains(['/', '\\', '?', '#', '@'])
                                && (entry.local || entry.session)
                        })
                        .collect();
                    sites.sort_by(|a, b| a.site.cmp(&b.site));
                    sites.dedup_by(|a, b| a == b);
                    let modified = sites != tab.storage_sites;
                    tab.storage_sites = sites;
                    if cleared {
                        tab.storage_clear_pending = false;
                    }
                    if modified || cleared {
                        self.analysis.push(AnalysisEvent {
                            sequence: 0,
                            tab_id: tab.id,
                            domain: Url::parse(&tab.address).ok()
                                .and_then(|url| url.host_str().map(str::to_owned))
                                .unwrap_or_default(),
                            kind: EventKind::Storage,
                            outcome: EventOutcome::Observed,
                            resource: tab.address.clone(),
                            detail: if cleared {
                                "Effacement natif du stockage temporaire confirmé ; instantané actualisé."
                            } else {
                                "Présence du stockage Web inspectée par le moteur ; clés et valeurs exclues."
                            }.into(),
                            bytes: 0,
                        });
                    }
                }
                LivePageEvent::Audit { event, .. } => self.analysis.push(event),
                LivePageEvent::Failed { cause, message, .. } => {
                    tab.fail(cause, &message);
                    pages.close(key);
                }
                LivePageEvent::Error { message, .. } => {
                    tab.fail(PageFailure::Crash, &message);
                    pages.close(key);
                }
                LivePageEvent::Navigation { url, .. } => {
                    let active = self.active_tab;
                    self.active_tab = key.tab;
                    let _ = self.navigate(&url);
                    self.active_tab = active;
                }
                LivePageEvent::LocationCommitted { url, .. } if tab.native_navigation => {
                    tab.notices.clear();
                    // The native WebView already navigated, including forms and
                    // redirects. Reopening here would discard its cookie jar.
                    let bounded = if url.len() > 8_192 {
                        "about:genez-uri-omitted"
                    } else {
                        &url
                    };
                    if let Ok(url) = Url::parse(bounded) {
                        if matches!(url.scheme(), "http" | "https" | "blob" | "data" | "about") {
                            if tab.private_location && url.as_str() != tab.address {
                                // Keep Servo in replace-only mode up to the first public
                                // commit. Earlier navigation must never appear under Back.
                                if pages.input(key, PageInput::EnableHistory).is_ok() {
                                    tab.private_location = false;
                                }
                            }
                            tab.address = url.to_string();
                            if tab
                                .committed_address()
                                .and_then(|s| Url::parse(s).ok())
                                .is_some_and(|old| old.origin() != url.origin())
                            {
                                tab.favicon = None;
                            }
                            tab.committed = Some(tab.address.clone());
                            tab.stopped = false;
                            tab.document = None;
                            tab.page_evaluation = None;
                            tab.error = None;
                            tab.demo = false;
                            if tab.live_title.is_none() {
                                tab.title = url.host_str().unwrap_or("Genez").to_string();
                            }
                        }
                    }
                }
                LivePageEvent::History {
                    entries, current, ..
                } if tab.native_navigation => {
                    if !self.settings.history_disabled && !tab.private_location {
                        tab.history.replace_snapshot(entries, current);
                    }
                }
                LivePageEvent::LocationCommitted { .. } | LivePageEvent::History { .. } => {}
            }
            changed = true;
        }
        changed
    }

    pub fn new_tab(&mut self) -> u64 {
        if self.tabs.len() >= MAX_TABS {
            return self.active_tab;
        }
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(Tab::new(id));
        self.tabs_changed();
        self.active_tab = id;
        id
    }

    /// Tear down every generation without purging user history, cookies or profile data.
    pub fn suspend_navigation(&mut self) {
        for tab in &mut self.tabs {
            self.scripts.close_tab(tab.id);
            if let Some(pages) = &self.pages {
                pages.close(SessionKey {
                    tab: tab.id,
                    generation: tab.generation,
                });
            }
            let saved = (!tab.private_location)
                .then(|| SessionTab::from_address(tab.committed_address().unwrap_or(&tab.address)));
            tab.cancel();
            tab.document = None;
            tab.frame = None;
            tab.surface = None;
            tab.pending_restore = saved
                .as_ref()
                .and_then(|entry| entry.address().map(str::to_owned));
        }
    }

    pub fn select_tab(&mut self, id: u64) {
        if self.tabs.iter().any(|tab| tab.id == id) {
            self.active_tab = id;
            if self.access.admit_navigation().is_err() {
                return;
            }
            if let Some(address) = self.active_mut().and_then(|tab| tab.pending_restore.take()) {
                if let Err(error) = self.navigate(&address) {
                    if let Some(tab) = self.active_mut() {
                        tab.error = Some(error);
                        tab.pending_restore = Some(address);
                    }
                }
            }
            if self.active().is_some_and(|tab| tab.live_page) {
                let _ = self.page_input(PageInput::Resize {
                    width: self.viewport.width.round() as u32,
                    height: self.viewport.height.round() as u32,
                });
            }
        }
    }

    /// Expose availability to the chrome without disclosing a closed URL.
    /// The actual navigation and route checks stay in `reopen_closed`.
    pub fn has_closed_tab(&self) -> bool {
        !self.recently_closed.is_empty()
    }

    pub fn reopen_closed(&mut self) -> Result<(), String> {
        self.access.admit_navigation()?;
        if self.tabs.len() >= MAX_TABS {
            return Err("Limite d’onglets atteinte.".into());
        }
        let Some((url, route)) = self.recently_closed.front().cloned() else {
            return Err("Aucun onglet à rouvrir.".into());
        };
        self.network.resolve(route.as_deref())?;
        let id = self.new_tab();
        self.select_route(id, route)?;
        self.recently_closed.pop_front();
        self.navigate(&url)
    }
    pub fn close_tab(&mut self, id: u64) {
        self.scripts.close_tab(id);
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        if let Some(pages) = &self.pages {
            pages.close(SessionKey {
                tab: id,
                generation: self.tabs[index].generation,
            });
        }
        let tab = &self.tabs[index];
        if !self.settings.history_disabled && !tab.private_location {
            if let Some(url) =
                SessionTab::from_address(tab.committed_address().unwrap_or(&tab.address)).address()
            {
                self.recently_closed
                    .push_front((url.to_owned(), tab.route.clone()));
                self.recently_closed.truncate(10);
            }
        }
        self.tabs[index].cancel();
        self.tabs.remove(index);
        self.tabs_changed();
        if let Ok(mut cookies) = self.cookies.lock() {
            cookies.close_tab(id);
        }
        if self.tabs.is_empty() {
            self.new_tab();
        }
        if self.active_tab == id {
            self.select_tab(self.tabs[index.min(self.tabs.len() - 1)].id);
        }
    }

    /// Only addresses, routes, groups and selection are persisted. No page process, cookies,
    /// history, DOM, form values or storage cross this boundary.
    pub fn session_snapshot(&self) -> SessionSnapshot {
        if self.settings.history_disabled {
            return SessionSnapshot::default();
        }
        let Ok(mut session) = SessionSnapshot::new(
            self.tabs
                .iter()
                .map(|tab| {
                    let saved = if tab.private_location {
                        SessionTab::Home
                    } else {
                        SessionTab::from_address(tab.committed_address().unwrap_or(&tab.address))
                    };
                    match &tab.route {
                        None => saved,
                        Some(id) => SessionTab::Routed {
                            route: id.clone(),
                            url: saved.address().map(str::to_owned),
                        },
                    }
                })
                .collect(),
            self.tabs
                .iter()
                .position(|tab| tab.id == self.active_tab)
                .unwrap_or(0),
        ) else {
            return SessionSnapshot::default();
        };
        session.groups = self.saved_groups();
        session
    }

    /// Cheap change detection: parsing/sanitizing addresses is deferred until
    /// an actual tab change instead of running on every animation frame.
    pub fn session_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        self.active_tab.hash(&mut hash);
        self.tab_revision().hash(&mut hash);
        for tab in &self.tabs {
            tab.id.hash(&mut hash);
            tab.private_location.hash(&mut hash);
            if !tab.private_location {
                tab.committed_address()
                    .unwrap_or(&tab.address)
                    .hash(&mut hash);
            }
            tab.route.hash(&mut hash);
        }
        hash.finish()
    }

    /// Populate suspended tabs and start only the selected page. Restoring a
    /// large session must not create all native processes at startup.
    pub fn restore_session(&mut self, snapshot: &SessionSnapshot) -> Result<(), String> {
        self.restore_with_cookies(snapshot, Default::default())
    }
    pub fn restore_with_cookies(
        &mut self,
        snapshot: &SessionSnapshot,
        saved: crate::site_cookies::SavedCookies,
    ) -> Result<(), String> {
        let snapshot = if self.settings.history_disabled {
            SessionSnapshot::default()
        } else {
            snapshot.normalized()?
        };
        for tab in &mut self.tabs {
            self.scripts.close_tab(tab.id);
            if let Some(pages) = &self.pages {
                pages.close(SessionKey {
                    tab: tab.id,
                    generation: tab.generation,
                });
            }
            tab.cancel();
        }
        if let Ok(mut cookies) = self.cookies.lock() {
            cookies.clear();
        }
        if self.settings.cookies == genez_domain::security::CookiePolicy::Persistent {
            self.site_cookies
                .lock()
                .map_err(|_| "Cookies indisponibles.")?
                .restore(saved);
        }
        self.tabs.clear();
        for saved in snapshot.tabs {
            let mut tab = Tab::new(self.next_tab);
            self.next_tab += 1;
            if let SessionTab::Routed { route, .. } = &saved {
                tab.route = Some(route.clone())
            }
            if let Some(address) = saved.address() {
                tab.address = address.to_owned();
                tab.title = Url::parse(address)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "Onglet restauré".into());
                tab.pending_restore = Some(address.to_owned());
            }
            self.tabs.push(tab);
        }
        self.restore_groups(snapshot.groups);
        self.select_tab(self.tabs[snapshot.active_index].id);
        Ok(())
    }

    /// Resolve native input with the same fragment policy as navigation,
    /// without submitting it to the renderer or adding it to history.
    pub fn navigation_url(&self, input: &str) -> Result<Url, String> {
        crate::navigation::normalize_address_for_navigation(
            input,
            self.pages.is_some() && self.settings.profile.native_network(),
        )
    }

    pub fn navigate(&mut self, input: &str) -> Result<(), String> {
        self.begin(self.navigation_url(input)?, true)
    }

    fn begin(&mut self, url: Url, commit_history: bool) -> Result<(), String> {
        self.access.admit_navigation()?;
        let settings = self.settings_for(self.active_tab)?;
        if !self.active().is_some_and(|t| t.live_page)
            && self.resource_usage().is_some_and(|u| u.active >= u.limit)
        {
            if let Some(tab) = self.active_mut() {
                tab.address = url.to_string();
                tab.committed = None;
                tab.title = "En attente".into();
                tab.fail(PageFailure::Capacity,"La capacité de navigation est atteinte. Fermez une page ou attendez que la mémoire se libère, puis réessayez.");
            }
            return Ok(());
        }
        if self.pages.is_some() && self.settings.profile.native_network() {
            return self.begin_native(url, settings);
        }
        self.close_active_session();
        let decision = self.settings.evaluate(&url, &url, RequestKind::Document);
        if !decision.allowed {
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                tab.cancel();
                tab.error = Some(decision.reason.clone());
            }
            self.analysis.push(AnalysisEvent {
                sequence: 0,
                tab_id: self.active_tab,
                domain: url.host_str().unwrap_or("local").to_string(),
                kind: EventKind::Security,
                outcome: EventOutcome::Blocked,
                resource: url.to_string(),
                detail: decision.reason.clone(),
                bytes: 0,
            });
            return Err(decision.reason);
        }
        let epoch = self
            .cookies
            .lock()
            .map_err(|_| "Mémoire des cookies indisponible.".to_string())?
            .epoch;
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) else {
            return Err("Onglet absent.".into());
        };
        tab.cancel();
        tab.cancelled = Arc::new(AtomicBool::new(false));
        tab.live_page = self.pages.is_some();
        tab.live_loaded = false;
        tab.live_title = None;
        tab.frame = None;
        tab.surface = None;
        tab.page_evaluation = None;
        tab.page_complete = false;
        let job = NavigationJob {
            tab_id: tab.id,
            generation: tab.generation,
            epoch,
            url: url.clone(),
            settings,
            cancelled: tab.cancelled.clone(),
            local_html: None,
            viewport: self.viewport,
        };
        if let Err(error) = self.runtime.submit(job) {
            tab.error = Some(error.clone());
            return Err(error);
        }
        tab.private_location = false;
        tab.address = url.to_string();
        if commit_history && !self.settings.history_disabled {
            tab.history.commit(tab.address.clone());
        }
        tab.title = url.host_str().unwrap_or("Chargement").to_string();
        tab.document = None;
        tab.error = None;
        tab.loading = true;
        tab.demo = false;
        tab.script_viewport = self.viewport;
        Ok(())
    }

    fn begin_native(&mut self, url: Url, settings: SecuritySettings) -> Result<(), String> {
        self.settings.validate()?;
        let decision = self.settings.evaluate(&url, &url, RequestKind::Document);
        if !decision.allowed {
            return Err(decision.reason);
        }
        let pages = self.pages.clone().ok_or("Aucun moteur natif configuré.")?;
        // The socket broker receives a local-network grant at process startup.
        // Never carry it between a public page and a user-entered local address.
        let local = url
            .host_str()
            .is_some_and(genez_domain::network::explicit_local);
        if self.active().is_some_and(|tab| {
            tab.live_page
                && tab.native_navigation
                && Url::parse(tab.committed_address().unwrap_or(&tab.address))
                    .ok()
                    .is_some_and(|old| {
                        old.host_str()
                            .is_some_and(genez_domain::network::explicit_local)
                            == local
                    })
        }) {
            self.page_input(PageInput::Navigate {
                url: url.to_string(),
            })?;
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                if !tab.private_location {
                    tab.address = url.to_string();
                }
                tab.favicon = None;
                tab.title = url.host_str().unwrap_or("Chargement").to_string();
                tab.stopped = false;
                tab.live_title = None;
                tab.loading = true;
                tab.live_loaded = false;
                tab.page_complete = false;
                tab.error = None;
                tab.page_evaluation = None;
                tab.document = None;
                tab.storage_sites.clear();
                tab.storage_clear_pending = false;
            }
            return Ok(());
        }
        self.close_active_session();
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == self.active_tab)
            .ok_or("Onglet absent.")?;
        tab.cancel();
        tab.cancelled = Arc::new(AtomicBool::new(false));
        let key = SessionKey {
            tab: tab.id,
            generation: tab.generation,
        };
        let request = crate::PageOpen {
            key,
            url: url.clone(),
            native_navigation: true,
            html: String::new(),
            original_html: None,
            headers: Vec::new(),
            settings,
            width: self.viewport.width.round().clamp(1.0, 4096.0) as u32,
            height: self.viewport.height.round() as u32,
            local: false,
            cancelled: tab.cancelled.clone(),
        };
        tab.committed = None;
        if let Err(error) = pages.open(request) {
            tab.address = url.to_string();
            tab.fail(
                if pages.resource_usage().is_some_and(|u| u.active >= u.limit) {
                    PageFailure::Capacity
                } else {
                    PageFailure::Crash
                },
                &error,
            );
            return Err(error);
        }
        tab.native_navigation = true;
        tab.live_page = true;
        tab.live_loaded = false;
        tab.live_title = None;
        tab.frame = None;
        tab.surface = None;
        tab.document = None;
        tab.page_evaluation = None;
        tab.page_complete = false;
        tab.history = NavigationHistory::default();
        tab.private_location = false;
        tab.address = url.to_string();
        tab.title = url.host_str().unwrap_or("Chargement").to_string();
        tab.loading = true;
        tab.error = None;
        tab.demo = false;
        tab.script_viewport = self.viewport;
        Ok(())
    }

    pub fn back(&mut self) {
        if self.access.admit_navigation().is_err() {
            return;
        }
        if self.settings.history_disabled {
            return;
        }
        if self
            .active()
            .is_some_and(|tab| tab.live_page && tab.native_navigation)
        {
            if self.active().is_some_and(|tab| tab.history.can_back()) {
                self.native_history_input(PageInput::Back);
            }
            return;
        }
        let destination = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == self.active_tab)
            .and_then(|tab| tab.history.back());
        if let Some(destination) = destination {
            self.visit_history(&destination);
        }
    }

    pub fn forward(&mut self) {
        if self.access.admit_navigation().is_err() {
            return;
        }
        if self.settings.history_disabled {
            return;
        }
        if self
            .active()
            .is_some_and(|tab| tab.live_page && tab.native_navigation)
        {
            if self.active().is_some_and(|tab| tab.history.can_forward()) {
                self.native_history_input(PageInput::Forward);
            }
            return;
        }
        let destination = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == self.active_tab)
            .and_then(|tab| tab.history.forward());
        if let Some(destination) = destination {
            self.visit_history(&destination);
        }
    }

    fn visit_history(&mut self, destination: &str) {
        if destination == DEMO_URL {
            let _ = self.open_demo();
        } else if let Ok(url) = crate::navigation::normalize_address_for_navigation(
            destination,
            self.pages.is_some() && self.settings.profile.native_network(),
        ) {
            let _ = self.begin(url, false);
        }
    }

    pub fn reload(&mut self) {
        if self.access.admit_navigation().is_err() {
            return;
        }
        if self
            .active()
            .is_some_and(|tab| tab.live_page && tab.native_navigation)
        {
            self.native_history_input(PageInput::Reload);
            return;
        }
        if let Some(tab) = self.active() {
            let (address, demo) = (tab.address.clone(), tab.demo);
            if demo {
                let _ = self.open_demo();
            } else if !address.is_empty() {
                let _ = self.navigate(&address);
            }
        }
    }

    pub fn stop(&mut self) {
        // A blocked document cannot process an ordinary Stop command. Only
        // explicit user action can discard this still-recoverable session.
        if self
            .active()
            .is_some_and(|tab| tab.live_page && tab.script_delayed)
        {
            self.close_active_session();
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                tab.cancel();
                tab.frame = None;
                tab.surface = None;
                tab.page_evaluation = None;
                tab.stopped = true;
            }
            return;
        }
        if self
            .active()
            .is_some_and(|tab| tab.live_page && tab.native_navigation)
        {
            if let Err(error) = self.page_input(PageInput::Stop) {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                    tab.error = Some(error);
                }
            } else if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                tab.loading = false;
                tab.stopped = true;
                if let Some(url) = &tab.committed {
                    tab.address = url.clone();
                }
            }
            return;
        }
        self.close_active_session();
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
            tab.cancel();
        }
    }

    fn native_history_input(&mut self, input: PageInput) {
        match self.page_input(input) {
            Ok(()) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                    tab.loading = true;
                    tab.stopped = false;
                    tab.live_loaded = false;
                    tab.page_complete = false;
                    tab.error = None;
                    tab.page_evaluation = None;
                    tab.live_title = None;
                    tab.storage_sites.clear();
                    tab.storage_clear_pending = false;
                }
            }
            Err(error) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) {
                    tab.error = Some(error);
                }
            }
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        // A frame never consumes an unbounded stream.
        for _ in 0..32 {
            let Ok(completion) = self.runtime.results.try_recv() else {
                break;
            };
            let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|tab| tab.id == completion.tab && tab.generation == completion.generation)
            else {
                continue;
            };
            tab.loading = completion.report.page_session && !tab.live_loaded;
            tab.error = completion.report.error;
            if tab.error.is_some() {
                tab.failure = Some(PageFailure::Network);
                tab.live_page = false;
            }
            tab.script_session = completion.report.session_active;
            if let Some(document) = completion.report.document {
                tab.title = if completion.report.page_session {
                    tab.live_title
                        .clone()
                        .unwrap_or_else(|| document.title.clone())
                } else {
                    document.title.clone()
                };
                tab.address = completion.report.url;
                tab.committed = Some(tab.address.clone());
                if !self.settings.history_disabled && !tab.private_location {
                    tab.history.replace_current(tab.address.clone());
                }
                tab.document = Some(document);
            }
            for event in completion.report.events {
                self.analysis.push(event);
            }
            let tab_id = tab.id;
            let next = if tab.error.is_none() && tab.script_session {
                tab.pending_events.pop_front()
            } else {
                tab.pending_events.clear();
                None
            };
            let navigate = completion.report.default_navigation;
            let resize = tab.script_session && tab.script_viewport != self.viewport;
            if let Some(address) = navigate {
                let active = self.active_tab;
                self.active_tab = tab_id;
                let _ = self.navigate(&address);
                self.active_tab = active;
            } else if let Some(event) = next {
                let _ = self.enqueue_event(tab_id, event);
            } else if resize {
                let _ = self.enqueue_event(tab_id, PageEvent::Resize(self.viewport));
            }
            changed = true;
        }
        changed |= self.poll_pages();
        changed
    }

    pub fn set_waker(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.runtime.set_waker(wake.clone());
        if let Some(pages) = &self.pages {
            pages.set_waker(wake.clone());
        }
        // Cover results that were published before registration.
        wake();
    }

    pub fn supports_page_wakeups(&self) -> bool {
        self.pages
            .as_ref()
            .is_some_and(|pages| pages.supports_wakeups())
    }

    pub fn set_page_presented(&mut self, presented: bool) {
        let release = self
            .pages
            .as_ref()
            .is_some_and(|pages| pages.release_hidden_images());
        for tab in &mut self.tabs {
            if (!presented || tab.id != self.active_tab)
                && (release || matches!(tab.surface, Some(PageSurface::External(_))))
            {
                tab.surface = None;
                tab.frame = None;
            }
        }
        if let Some(pages) = &self.pages {
            pages.set_presented(presented.then_some(self.active_tab));
        }
    }

    pub fn set_settings(&mut self, settings: SecuritySettings) -> Result<(), String> {
        settings.validate()?;
        if self.pages.is_some()
            && settings.cookies == genez_domain::security::CookiePolicy::SessionFirstParty
        {
            return Err("Le filtrage des cookies propriétaires seuls n’est pas disponible avec Servo. Choisissez les cookies temporaires ou leur refus.".into());
        }
        if self.pages.is_some()
            && settings.cookies == genez_domain::security::CookiePolicy::Session
            && !settings.profile.native_network()
        {
            return Err(
                "Les cookies natifs temporaires nécessitent le profil Standard ou Équilibré."
                    .into(),
            );
        }
        for tab in &mut self.tabs {
            if let Some(pages) = &self.pages {
                pages.close(SessionKey {
                    tab: tab.id,
                    generation: tab.generation,
                });
            }
            self.scripts.close_session(SessionKey {
                tab: tab.id,
                generation: tab.generation,
            });
            tab.cancel();
            tab.frame = None;
            tab.surface = None;
        }
        self.recently_closed.clear();
        self.cookies
            .lock()
            .map_err(|_| "Mémoire des cookies indisponible.".to_string())?
            .clear();
        self.analysis.set_enabled(!settings.history_disabled);
        self.settings = settings;
        Ok(())
    }

    pub fn settings_for(&self, id: u64) -> Result<SecuritySettings, String> {
        let route = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("Onglet absent.")?
            .route
            .as_deref();
        let mut settings = self.settings.clone();
        settings.route = self.network.resolve(route)?.cloned().map(Arc::new);
        Ok(settings)
    }

    /// Never replay a form, follow a redirect or reuse storage across identities.
    pub fn select_route(&mut self, id: u64, route: Option<String>) -> Result<(), String> {
        self.network.resolve(route.as_deref())?;
        if self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("Onglet absent.")?
            .route
            == route
        {
            return Ok(());
        }
        // Never wake a suspended tab on the old route.
        self.active_tab = id;
        self.close_active_session();
        if let Ok(mut jar) = self.cookies.lock() {
            jar.close_tab(self.active_tab);
        }
        let tab = self.active_mut().ok_or("Onglet absent.")?;
        tab.cancel();
        let generation = tab.generation;
        let group = tab.group;
        *tab = Tab::new(tab.id);
        tab.group = group;
        tab.generation = generation;
        tab.route = route;
        Ok(())
    }

    pub fn set_history_enabled(&mut self, enabled: bool) {
        if self.settings.history_disabled != enabled {
            return;
        }
        self.recently_closed.clear();
        self.clear_groups();
        self.settings.history_disabled = !enabled;
        self.analysis.set_enabled(enabled);
        if enabled {
            for tab in &mut self.tabs {
                tab.private_location = !tab.address.is_empty();
            }
        } else {
            self.discard_documents();
            for tab in self.tabs.drain(..) {
                self.scripts.close_tab(tab.id);
            }
            if let Ok(mut cookies) = self.cookies.lock() {
                cookies.discard_tab_sessions();
            }
            self.new_tab();
        }
    }

    pub fn clear_private_data(&mut self) {
        self.clear_groups();
        self.recently_closed.clear();
        self.discard_documents();
        // Keep only tab identities, generations and route choices after a purge.
        for tab in &mut self.tabs {
            let mut empty = Tab::new(tab.id);
            empty.generation = tab.generation;
            empty.route = tab.route.take();
            *tab = empty;
        }
        if let Ok(mut cookies) = self.cookies.lock() {
            cookies.clear();
        }
    }

    fn discard_documents(&mut self) {
        for tab in &mut self.tabs {
            if let Some(pages) = &self.pages {
                pages.close(SessionKey {
                    tab: tab.id,
                    generation: tab.generation,
                });
            }
            self.scripts.close_session(SessionKey {
                tab: tab.id,
                generation: tab.generation,
            });
            tab.cancel();
        }
        self.analysis.clear();
    }

    pub fn open_demo(&mut self) -> Result<(), String> {
        self.access.admit_navigation()?;
        let settings = self.settings_for(self.active_tab)?;
        self.close_active_session();
        let url = Url::parse(DEMO_URL).map_err(|_| "URL de démonstration invalide.".to_string())?;
        let epoch = self
            .cookies
            .lock()
            .map_err(|_| "Mémoire des cookies indisponible.".to_string())?
            .epoch;
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == self.active_tab) else {
            return Err("Onglet absent.".into());
        };
        tab.cancel();
        tab.cancelled = Arc::new(AtomicBool::new(false));
        tab.live_page = self.pages.is_some();
        tab.live_loaded = false;
        tab.live_title = None;
        tab.frame = None;
        tab.surface = None;
        tab.page_evaluation = None;
        tab.page_complete = false;
        let job = NavigationJob {
            tab_id: tab.id,
            generation: tab.generation,
            epoch,
            url,
            settings,
            cancelled: tab.cancelled.clone(),
            local_html: Some(DEMO_HTML.to_string()),
            viewport: self.viewport,
        };
        self.runtime.submit(job)?;
        tab.title = "Laboratoire Genez".into();
        tab.private_location = false;
        tab.address = DEMO_URL.into();
        if !self.settings.history_disabled {
            tab.history.commit(DEMO_URL.into());
        }
        tab.document = None;
        tab.loading = true;
        tab.demo = true;
        tab.error = None;
        tab.script_viewport = self.viewport;
        Ok(())
    }

    // A navigation closes one generation. Only destroying an actual tab may
    // permanently retire its identity in the process pool.
    fn close_active_session(&self) {
        if let Some(tab) = self.active() {
            self.scripts.close_session(SessionKey {
                tab: tab.id,
                generation: tab.generation,
            });
            if let Some(pages) = &self.pages {
                pages.close(SessionKey {
                    tab: tab.id,
                    generation: tab.generation,
                });
            }
        }
    }

    pub fn set_viewport(&mut self, width: f32, height: f32) {
        if !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
            || width > 32768.0
            || height > 32768.0
        {
            return;
        }
        let viewport = if self.pages.is_some() {
            let (width, height) =
                crate::PageFrame::bounded_dimensions(width.round() as u32, height.round() as u32);
            Viewport {
                width: width as f32,
                height: height as f32,
            }
        } else {
            Viewport { width, height }
        };
        if viewport == self.viewport {
            return;
        }
        self.viewport = viewport;
        if self.active().is_some_and(|tab| tab.live_page) {
            let _ = self.page_input(PageInput::Resize {
                width: viewport.width.round() as u32,
                height: viewport.height.round() as u32,
            });
        }
        if self.active().is_some_and(|tab| tab.script_session) {
            let _ = self.enqueue_event(self.active_tab, PageEvent::Resize(viewport));
        }
    }

    pub fn dispatch_event(
        &mut self,
        selector: &str,
        event_type: &str,
        default_navigation: Option<String>,
    ) -> Result<(), String> {
        if selector.len() > 4096
            || !matches!(
                event_type,
                "click" | "input" | "change" | "keydown" | "keyup" | "focus" | "blur"
            )
        {
            return Err("Événement DOM non pris en charge.".into());
        }
        self.enqueue_event(
            self.active_tab,
            PageEvent::Dispatch {
                selector: selector.to_string(),
                event_type: event_type.to_string(),
                default_navigation,
            },
        )
    }

    fn enqueue_event(&mut self, id: u64, event: PageEvent) -> Result<(), String> {
        let settings = self.settings_for(id)?;
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .ok_or_else(|| "Onglet absent.".to_string())?;
        if !tab.script_session {
            return Err("Cette page n’a pas de contexte JavaScript actif.".into());
        }
        if tab.loading {
            if matches!(event, PageEvent::Resize(_)) {
                tab.pending_events
                    .retain(|queued| !matches!(queued, PageEvent::Resize(_)));
            }
            if tab.pending_events.len() >= 8 {
                return Err("File des événements DOM pleine.".into());
            }
            tab.pending_events.push_back(event);
            return Ok(());
        }
        let page = tab
            .document
            .as_ref()
            .ok_or_else(|| "Document absent.".to_string())?;
        let styles = page
            .page
            .as_ref()
            .map_or_else(Vec::new, |page| page.external_styles.clone());
        let url = normalize_address(&tab.address)?;
        if let PageEvent::Resize(viewport) = event {
            tab.script_viewport = viewport;
        }
        let job = EventJob {
            key: SessionKey {
                tab: id,
                generation: tab.generation,
            },
            url,
            event,
            styles,
            viewport: self.viewport,
            known_resources: page.resources.clone(),
            settings,
            cancelled: tab.cancelled.clone(),
        };
        self.runtime.event(job)?;
        tab.loading = true;
        tab.error = None;
        Ok(())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        for tab in &mut self.tabs {
            if let Some(pages) = &self.pages {
                pages.close(SessionKey {
                    tab: tab.id,
                    generation: tab.generation,
                });
            }
            self.scripts.close_tab(tab.id);
            tab.cancel();
        }
        if let Ok(mut cookies) = self.cookies.lock() {
            cookies.clear();
        }
    }
}

#[cfg(test)]
mod native_navigation_regressions {
    use super::*;
    use crate::{FetchRequest, FetchResponse, PageOpen};

    struct NoNetwork;
    impl NetworkPort for NoNetwork {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            Err("Native navigation must not fetch in the parent".into())
        }
    }

    struct NoScripts;
    impl ScriptPort for NoScripts {
        fn execute(
            &self,
            _: &genez_script::ScriptInput,
            _: &AtomicBool,
        ) -> Result<genez_script::ScriptOutput, String> {
            Err("Native navigation must not execute Boa".into())
        }
    }

    #[derive(Default)]
    struct Pages {
        opened: Mutex<Vec<(SessionKey, Url)>>,
        dimensions: Mutex<Vec<(u32, u32)>>,
        inputs: Mutex<Vec<PageInput>>,
        events: Mutex<Vec<LivePageEvent>>,
    }

    impl PagePort for Pages {
        fn release_hidden_images(&self) -> bool {
            true
        }
        fn open(&self, request: PageOpen) -> Result<(), String> {
            assert!(request.native_navigation);
            self.dimensions
                .lock()
                .unwrap()
                .push((request.width, request.height));
            self.opened.lock().unwrap().push((request.key, request.url));
            Ok(())
        }
        fn input(&self, _: SessionKey, input: PageInput) -> Result<(), String> {
            self.inputs.lock().unwrap().push(input);
            Ok(())
        }
        fn close(&self, _: SessionKey) {}
        fn poll(&self) -> Vec<LivePageEvent> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
    }

    #[test]
    fn tab_groups_move_without_replacing_live_pages_and_keep_routes() {
        use crate::{TabDrop::*, TabItem::*, TabMove};
        let (mut b, pages) = browser();
        let first = b.active_tab;
        b.navigate("https://work.example/").unwrap();
        let generation = b.active().unwrap().generation;
        let second = b.new_tab();
        let third = b.new_tab();
        let fourth = b.new_tab();
        let group = b
            .create_group(first, Some(third), " Travail ", [54, 99, 160])
            .unwrap();
        b.select_route(third, Some(genez_domain::network::DIRECT.into()))
            .unwrap();
        assert_eq!(b.active().unwrap().group(), Some(group));
        let other = b
            .create_group(second, Some(fourth), "Perso", [10, 33, 81])
            .unwrap();
        let snapshot = b.session_fingerprint();
        b.toggle_group(group);
        assert_ne!(snapshot, b.session_fingerprint());
        b.move_tabs(TabMove {
            source: Group(group),
            destination: After(Tab(second)),
        })
        .unwrap();
        let ids = |b: &Browser| b.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(&b), [second, fourth, first, third]);
        assert_eq!(b.active_tab, third);
        assert_eq!(b.tabs[2].generation, generation);
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
        assert!(b
            .move_tabs(TabMove {
                source: Group(other),
                destination: Into(group)
            })
            .is_err());
        assert!(b
            .move_tabs(TabMove {
                source: Tab(first),
                destination: Before(Tab(999))
            })
            .is_err());
        assert_eq!(ids(&b), [second, fourth, first, third]);
        b.move_tabs(TabMove {
            source: Tab(first),
            destination: Before(Tab(fourth)),
        })
        .unwrap();
        assert_eq!(ids(&b), [second, first, fourth, third]);
        b.ungroup_tab(first).unwrap();
        assert_eq!(ids(&b), [second, fourth, first, third]);
        b.edit_group(group, "Renommé", [1, 2, 3]).unwrap();
        assert_eq!(b.tab_group(group).unwrap().name, "Renommé");
        b.close_tab(third);
        assert!(b.tab_group(group).is_none());
        b.dissolve_group(other);
        assert!(b.tabs.iter().all(|tab| tab.group().is_none()));
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
    }

    #[test]
    fn tab_groups_stay_contiguous_for_every_source_and_insertion_edge() {
        use crate::{TabDrop::*, TabItem::*, TabMove};
        let (mut b, _) = browser();
        let a = b.active_tab;
        let x = b.new_tab();
        let y = b.new_tab();
        let z = b.new_tab();
        let last = b.new_tab();
        b.create_group(a, Some(x), "A", [1; 3]).unwrap();
        b.create_group(y, Some(z), "B", [2; 3]).unwrap();
        let initial = b.session_snapshot();
        let subjects = b.tabs.len() + b.tab_groups().len();
        // Restoring assigns fresh IDs. Resolve each pair against the live model.
        for source in 0..subjects {
            for target in 0..subjects {
                for after in [false, true] {
                    b.restore_session(&initial).unwrap();
                    let item = |i: usize| {
                        if i < b.tabs.len() {
                            Tab(b.tabs[i].id)
                        } else {
                            Group(b.tab_groups()[i - b.tabs.len()].id)
                        }
                    };
                    let selected = b.active_tab;
                    let ids = b.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
                    let dest = item(target);
                    b.move_tabs(TabMove {
                        source: item(source),
                        destination: if after { After(dest) } else { Before(dest) },
                    })
                    .unwrap();
                    assert_eq!(b.active_tab, selected);
                    let mut moved = b.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
                    moved.sort_unstable();
                    assert_eq!(moved, ids);
                    for g in b.tab_groups() {
                        let span = b.item_span(Group(g.id)).unwrap();
                        assert_eq!(
                            span.len(),
                            b.tabs.iter().filter(|t| t.group() == Some(g.id)).count()
                        );
                    }
                    b.session_snapshot().validate().unwrap();
                }
            }
        }
        assert!(b.item_span(Tab(last)).is_none());
    }

    #[test]
    fn tab_groups_restore_subsets_and_forget_private_metadata() {
        let (mut b, _) = browser();
        let a = b.active_tab;
        let x = b.new_tab();
        let y = b.new_tab();
        let id = b.create_group(a, Some(x), "Projet", [1, 2, 3]).unwrap();
        b.toggle_group(id);
        b.create_group(y, None, "Notes", [7, 8, 9]).unwrap();
        let s = b.session_snapshot();
        let subset = s.selected(&[false, true, true]).unwrap();
        assert_eq!(subset.active_index, 1);
        assert_eq!(subset.groups[0].count, 1);
        assert_eq!(subset.groups[1].start, 1);
        assert_eq!(
            s.selected(&[false, false, false]).unwrap(),
            SessionSnapshot::default()
        );
        let mut bad = s.clone();
        bad.groups[0].count = usize::MAX;
        assert!(b.restore_session(&bad).is_err());
        bad.groups[0].count = 3;
        assert!(b.restore_session(&bad).is_err());
        assert_eq!(b.session_snapshot(), s);
        b.restore_session(&subset).unwrap();
        assert_eq!(b.session_snapshot(), subset);
        assert_eq!(b.active_tab, b.tabs[1].id);
        b.set_history_enabled(false);
        assert!(b.tab_groups().is_empty());
        b.create_group(b.active_tab, None, "Privé", [1; 3]).unwrap();
        assert_eq!(b.session_snapshot(), SessionSnapshot::default());
        b.set_history_enabled(true);
        assert!(b.tab_groups().is_empty());
        b.create_group(b.active_tab, None, "Autre", [1; 3]).unwrap();
        b.clear_private_data();
        assert!(b.tab_groups().is_empty());
        assert!(b.create_group(b.active_tab, None, "  ", [1; 3]).is_err());
    }

    fn browser() -> (Browser, Arc<Pages>) {
        let pages = Arc::new(Pages::default());
        let browser = Browser::with_page_runtime(
            Arc::new(NoNetwork),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
            pages.clone(),
        )
        .unwrap();
        (browser, pages)
    }

    #[test]
    fn idle_navigation_threads_do_not_keep_the_page_runtime_alive() {
        let (browser, pages) = browser();
        let runtime = Arc::downgrade(&pages);
        drop(pages);
        assert_eq!(runtime.strong_count(), 1);
        drop(browser);
        assert!(runtime.upgrade().is_none());
    }

    fn frame(key: SessionKey, revision: u64) -> LivePageEvent {
        LivePageEvent::Frame {
            key,
            frame: Arc::new(PageFrame {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                revision,
                damage: None,
            }),
        }
    }

    #[test]
    fn hiding_releases_both_image_owners_without_reloading_or_losing_the_stamp() {
        let (mut browser, pages) = browser();
        browser.navigate("https://render.test/").unwrap();
        let key = browser.current_session_key().unwrap();
        pages.events.lock().unwrap().push(frame(key, 2));
        browser.poll();
        let owner = Arc::downgrade(browser.active().unwrap().frame.as_ref().unwrap());
        browser.set_page_presented(false);
        assert!(owner.upgrade().is_none());
        assert!(browser.active().unwrap().surface.is_none());
        assert!(browser.active().unwrap().live_page);
        assert!(browser.active().unwrap().awaiting_fresh_surface());
        browser.set_page_presented(true);
        pages.events.lock().unwrap().push(frame(key, 1));
        browser.poll();
        assert!(browser.active().unwrap().surface.is_none());
        pages.events.lock().unwrap().push(frame(key, 3));
        browser.poll();
        assert_eq!(
            browser
                .active()
                .unwrap()
                .surface
                .as_ref()
                .unwrap()
                .revision(),
            3
        );
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
    }

    #[test]
    fn native_open_and_resize_preserve_4k_and_portrait_within_the_rgba_budget() {
        let (mut browser, pages) = browser();
        browser.set_viewport(3840.0, 2160.0);
        browser.navigate("https://viewport.test/").unwrap();
        assert_eq!(*pages.dimensions.lock().unwrap(), [(3840, 2160)]);
        browser.set_viewport(2160.0, 3840.0);
        assert!(matches!(
            pages.inputs.lock().unwrap().last(),
            Some(PageInput::Resize {
                width: 2160,
                height: 3840
            })
        ));
        browser.set_viewport(4096.0, 4096.0);
        assert!(matches!(
            pages.inputs.lock().unwrap().last(),
            Some(PageInput::Resize {
                width: 4096,
                height: 2048
            })
        ));
    }

    #[test]
    fn confinement_blocks_restore_and_navigation_without_losing_tabs() {
        struct Access(AtomicBool);
        impl NetworkPort for Access {
            fn admit_navigation(&self) -> Result<(), String> {
                self.0
                    .load(Ordering::Acquire)
                    .then_some(())
                    .ok_or("blocked".into())
            }
            fn fetch(&self, _: &crate::FetchRequest) -> Result<crate::FetchResponse, String> {
                panic!("unexpected HTTP")
            }
        }
        let access = Arc::new(Access(AtomicBool::new(false)));
        let pages = Arc::new(Pages::default());
        let mut browser = Browser::with_page_runtime(
            access.clone(),
            Arc::new(genez_engine::BrowserEngine::new()),
            Arc::new(NoScripts),
            pages.clone(),
        )
        .unwrap();
        let session = SessionSnapshot::new(
            vec![SessionTab::from_address("https://site.test/original")],
            0,
        )
        .unwrap();
        browser.restore_session(&session).unwrap();
        assert!(browser.navigate("https://other.test/").is_err());
        assert!(browser.open_demo().is_err());
        browser.reload();
        assert_eq!(browser.session_snapshot(), session);
        assert!(pages.opened.lock().unwrap().is_empty());
        access.0.store(true, Ordering::Release);
        browser.select_tab(browser.active_tab);
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
        access.0.store(false, Ordering::Release);
        browser.suspend_navigation();
        assert!(!browser.active().unwrap().live_page);
        assert_eq!(browser.session_snapshot(), session);
        assert!(browser.page_input(PageInput::Reload).is_err());
    }

    #[test]
    fn restoration_starts_only_selected_tab_and_suspended_tabs_load_on_selection() {
        let (mut browser, pages) = browser();
        let tabs = (0..24)
            .map(|index| SessionTab::from_address(&format!("https://site{index}.test/page")))
            .collect();
        let snapshot = SessionSnapshot::new(tabs, 9).unwrap();
        browser.restore_session(&snapshot).unwrap();
        assert_eq!(browser.tabs.len(), 24);
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
        assert_eq!(browser.active().unwrap().address, "https://site9.test/page");
        assert_eq!(browser.session_snapshot(), snapshot);
        let before = browser.session_fingerprint();
        let pending = browser.tabs[0].id;
        browser.select_tab(pending);
        assert_ne!(browser.session_fingerprint(), before);
        assert_eq!(pages.opened.lock().unwrap().len(), 2);
        browser.select_tab(pending);
        assert_eq!(pages.opened.lock().unwrap().len(), 2);
        assert!(browser.tabs.iter().all(|tab| tab.document.is_none()));
    }

    #[test]
    fn closing_selected_restored_tab_wakes_the_new_selection_and_bad_session_is_atomic() {
        let (mut browser, pages) = browser();
        let snapshot = SessionSnapshot::new(
            vec![
                SessionTab::Home,
                SessionTab::from_address("https://one.test"),
                SessionTab::from_address("https://two.test"),
            ],
            1,
        )
        .unwrap();
        browser.restore_session(&snapshot).unwrap();
        let selected = browser.active_tab;
        browser.close_tab(selected);
        assert_eq!(browser.active().unwrap().address, "https://two.test/");
        assert_eq!(pages.opened.lock().unwrap().len(), 2);
        let before = browser.session_snapshot();
        let mut bad = before.clone();
        bad.active_index = 99;
        assert!(browser.restore_session(&bad).is_err());
        assert_eq!(browser.session_snapshot(), before);
    }

    #[test]
    fn pasted_spa_routes_reach_initial_and_reused_native_webviews_with_their_fragments() {
        let (mut browser, pages) = browser();
        browser.navigate("app.test/#/wallet?network=main").unwrap();
        let key = browser.current_session_key().unwrap();
        assert_eq!(
            pages.opened.lock().unwrap()[0].1.as_str(),
            "https://app.test/#/wallet?network=main"
        );
        browser.navigate("https://app.test/#/transactions").unwrap();
        assert_eq!(browser.current_session_key(), Some(key));
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
        assert!(
            matches!(&pages.inputs.lock().unwrap()[0], PageInput::Navigate { url } if url == "https://app.test/#/transactions")
        );
        assert_eq!(
            browser.active().unwrap().address,
            "https://app.test/#/transactions"
        );
    }

    #[test]
    fn active_document_icons_follow_the_committed_origin_and_session() {
        let (mut browser, pages) = browser();
        browser.navigate("https://app.test/first").unwrap();
        let key = browser.current_session_key().unwrap();
        let event = |key, origin: &str| LivePageEvent::Favicon {
            key,
            origin: origin.into(),
            rgba: vec![255; 4096].into(),
        };
        pages.events.lock().unwrap().extend([
            LivePageEvent::LocationCommitted {
                key,
                url: "https://app.test/first".into(),
            },
            event(key, "https://different.test"),
            event(
                SessionKey {
                    generation: key.generation + 1,
                    ..key
                },
                "https://app.test",
            ),
        ]);
        browser.poll();
        assert!(browser.active().unwrap().favicon.is_none());
        pages
            .events
            .lock()
            .unwrap()
            .push(event(key, "https://app.test"));
        browser.poll();
        assert!(browser.active().unwrap().favicon.is_some());
        pages
            .events
            .lock()
            .unwrap()
            .push(LivePageEvent::DocumentStarted { key });
        browser.poll();
        assert!(browser.active().unwrap().favicon.is_none());
    }

    #[test]
    fn script_delay_recovers_in_place_or_stops_only_on_user_request() {
        let (mut browser, pages) = browser();
        browser.navigate("https://app.test/form").unwrap();
        let key = browser.current_session_key().unwrap();
        let delay = |delayed| LivePageEvent::ScriptDelayed { key, delayed };
        pages
            .events
            .lock()
            .unwrap()
            .extend([frame(key, 1), delay(true)]);
        browser.poll();
        assert!(browser.active().unwrap().script_delayed);
        assert!(browser.active().unwrap().frame.is_some());
        pages.events.lock().unwrap().push(delay(false));
        browser.poll();
        assert_eq!(browser.current_session_key(), Some(key));
        assert!(!browser.active().unwrap().script_delayed);
        pages.events.lock().unwrap().push(delay(true));
        browser.poll();
        browser.stop();
        pages
            .events
            .lock()
            .unwrap()
            .extend([delay(true), frame(key, 2)]);
        browser.poll();
        let tab = browser.active().unwrap();
        assert!(!tab.script_delayed && !tab.live_page && tab.frame.is_none());
        assert_eq!(tab.lifecycle(true), TabLifecycle::Stopped);
    }

    #[test]
    fn root_document_replacement_clears_the_previous_frame_but_keeps_revision_order() {
        let (mut browser, pages) = browser();
        browser.navigate("https://app.test/first").unwrap();
        let key = browser.current_session_key().unwrap();
        pages.events.lock().unwrap().extend([
            LivePageEvent::RootScroll {
                key,
                scroll: Some(genez_domain::interaction::RootScroll {
                    position: 0.5,
                    visible: 0.1,
                }),
            },
            frame(key, 7),
        ]);
        browser.poll();
        assert!(browser.active().unwrap().root_scroll.is_some());
        let previous = browser.active().unwrap().document_epoch;
        pages.events.lock().unwrap().extend([
            LivePageEvent::DocumentStarted { key },
            LivePageEvent::Load {
                key,
                complete: true,
            },
            frame(key, 6),
        ]);
        browser.poll();
        let tab = browser.active().unwrap();
        assert_ne!(tab.document_epoch, previous);
        assert!(tab.frame.is_none() && tab.surface.is_none() && tab.root_scroll.is_none());
        pages.events.lock().unwrap().push(frame(key, 8));
        browser.poll();
        assert_eq!(
            browser.active().unwrap().frame.as_ref().unwrap().revision,
            8
        );
    }

    #[test]
    fn old_animated_frames_do_not_hide_stop_while_a_new_native_document_is_loading() {
        let (mut browser, pages) = browser();
        browser.navigate("https://app.test/first").unwrap();
        let key = browser.current_session_key().unwrap();
        pages.events.lock().unwrap().extend([
            LivePageEvent::Load {
                key,
                complete: true,
            },
            frame(key, 1),
        ]);
        browser.poll();
        assert!(!browser.active().unwrap().loading);
        browser.navigate("https://app.test/slow-next").unwrap();
        pages.events.lock().unwrap().extend([
            LivePageEvent::Load {
                key,
                complete: false,
            },
            frame(key, 2),
        ]);
        browser.poll();
        let tab = browser.active().unwrap();
        assert!(tab.frame.is_some(), "The old image may remain visible");
        assert!(
            tab.loading,
            "An old animation must not replace Stop with Reload"
        );
        assert!(!tab.page_complete);
        pages.events.lock().unwrap().push(LivePageEvent::Load {
            key,
            complete: true,
        });
        browser.poll();
        assert!(!browser.active().unwrap().loading);
    }

    #[test]
    fn native_blob_and_data_locations_keep_the_worker_and_native_history_controls() {
        let (mut browser, pages) = browser();
        browser.navigate("https://app.test/").unwrap();
        let key = browser.current_session_key().unwrap();
        let blob = "blob:https://app.test/467f44ea-5733-4ad9-af29-c4fc00325770";
        let data = "data:text/html,%3Cp%3Elocal%3C/p%3E";
        for url in [blob, data, "about:blank"] {
            pages
                .events
                .lock()
                .unwrap()
                .push(LivePageEvent::LocationCommitted {
                    key,
                    url: url.into(),
                });
            browser.poll();
            assert_eq!(browser.active().unwrap().address, url);
            assert!(browser.active().unwrap().live_page);
            assert_eq!(browser.current_session_key(), Some(key));
        }
        pages
            .events
            .lock()
            .unwrap()
            .push(LivePageEvent::LocationCommitted {
                key,
                url: format!("data:text/html,{}", "x".repeat(64 * 1024)),
            });
        browser.poll();
        assert_eq!(browser.active().unwrap().address, "about:genez-uri-omitted");
        assert!(browser.active().unwrap().live_page);
        pages.events.lock().unwrap().push(LivePageEvent::History {
            key,
            entries: vec![
                "https://app.test/".into(),
                data.into(),
                "about:blank".into(),
            ],
            current: 2,
        });
        browser.poll();
        browser.back();
        assert!(matches!(
            pages.inputs.lock().unwrap().last(),
            Some(PageInput::Back)
        ));
        assert_eq!(pages.opened.lock().unwrap().len(), 1);
    }
}
