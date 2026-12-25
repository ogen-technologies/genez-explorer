//! One browser-initiated multimedia session. A renderer cannot launch it,
//! supply command-line arguments or inherit the browser profile.
use crate::i18n::tr;
mod genspeak;
mod policy;

use crate::{
    app::{GenezApp, Panel, View},
    theme,
    widgets::{self, Icon},
};
use eframe::egui;
use genez_application::SessionKey;
use genez_domain::interaction::web_origin;
use genez_infrastructure::worker_launcher;
use genspeak::public_form;
use policy::CallPolicy;
use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const HTTPS: &str = "Ouvrez d’abord une page HTTPS et attendez la fin du chargement.";
const UNAVAILABLE: &str =
    "Fenêtre multimédia indisponible. Vérifiez le paquet Genez et python3-pyqt6.qtwebengine.";
const FAILURE: &str = "La fenêtre multimédia s’est arrêtée de façon inattendue.";
struct Target {
    key: SessionKey,
    document: u64,
    origin: String,
    url: Zeroizing<String>,
    policy: CallPolicy,
}

// Parent-to-companion after the launch frame. This channel cannot carry
// a URL, a device choice or a permission decision.
const SHOW_PERMISSIONS: &[u8] = b"?";

struct Running {
    owner: Target,
    // Dropping the sender closes the child's input pipe via the supervisor.
    show_permissions: SyncSender<()>,
    result: Receiver<Result<(), &'static str>>,
}

struct GenSpeakRequest {
    key: SessionKey,
    started: Instant,
    invitation: Option<Zeroizing<String>>,
}

struct Invitation {
    owner: Target,
    link: Zeroizing<String>,
}

#[derive(Default)]
pub(super) struct Realtime {
    pending: Option<Target>,
    running: Option<Running>,
    request: Option<GenSpeakRequest>,
    invitation: Option<Invitation>,
    browse_only: Option<(SessionKey, u64)>,
}

impl Realtime {
    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn cancel_confirmation(&mut self) {
        self.pending = None;
        self.request = None;
    }

    pub fn close_tab(&mut self, tab: u64) {
        if self
            .invitation
            .as_ref()
            .is_some_and(|i| i.owner.key.tab == tab)
        {
            self.invitation = None;
        }
        if self
            .running
            .as_ref()
            .is_some_and(|s| s.owner.key.tab == tab)
        {
            self.close();
        }
    }
}

fn site(url: &str) -> Option<String> {
    // Committed URLs are already canonicalized by the browser. Reject any
    // authority that would need parsing repairs on the other side of the pipe.
    let origin = web_origin(url)?;
    let path = url.strip_prefix(&origin)?;
    (origin.starts_with("https://")
        && origin != "https://genez.local"
        && !origin.ends_with(":0")
        && path.starts_with('/')
        && !url.contains('\\')
        && !url.chars().any(char::is_whitespace))
    .then_some(origin)
}

impl GenezApp {
    fn multimedia_target(&self) -> Result<Target, &'static str> {
        let browser = &self.browser;
        let tab = browser.active().ok_or(HTTPS)?;
        if self.view != View::Browser
            || !browser.uses_live_engine()
            || !tab.live_page
            || tab.loading
            || tab.error.is_some()
        {
            return Err(HTTPS);
        }
        let url = tab.committed_address().ok_or(HTTPS)?;
        let origin = site(url).ok_or(HTTPS)?;
        if !worker_launcher::protection().permits_navigation() {
            return Err(worker_launcher::BLOCKED);
        }
        match browser.network.resolve(tab.route.as_deref()) {
            Ok(None) => {}
            Ok(Some(_)) => return Err(policy::ROUTE),
            Err(_) => return Err(policy::MISSING_ROUTE),
        }
        if self.site_rules.contains_key(&origin) {
            return Err(policy::SITE_RULES);
        }
        let policy = CallPolicy::from_settings(&browser.settings, genspeak::is_site(url))?;
        Ok(Target {
            key: tab.session_key(),
            document: tab.document_epoch,
            origin,
            url: Zeroizing::new(url.to_owned()),
            policy,
        })
    }

    // Re-check the owning document even when the user has selected another
    // tab. Do not compare the address bar draft or close calls on tab switches.
    fn still_bound(&self, target: &Target) -> bool {
        self.browser.tabs.iter().any(|tab| {
            tab.session_key() == target.key
                && tab.document_epoch == target.document
                && tab.live_page
                && !tab.loading
                && tab.error.is_none()
                && tab.committed_address().is_some_and(|url| {
                    url == target.url.as_str() || (public_form(url) && public_form(&target.url))
                })
                && matches!(self.browser.network.resolve(tab.route.as_deref()), Ok(None))
        }) && target.policy.matches(&self.browser.settings)
            && !self.site_rules.contains_key(&target.origin)
            && worker_launcher::protection().permits_navigation()
    }

    pub(super) fn poll_realtime(&mut self, ctx: &egui::Context) {
        if self
            .realtime
            .invitation
            .as_ref()
            .is_some_and(|i| !self.still_bound(&i.owner))
        {
            self.realtime.invitation = None;
        }
        if self.take_genspeak_home()
            && ctx.input(|i| i.focused && !i.viewport().minimized.unwrap_or(false))
        {
            self.open_multimedia(ctx, None);
        }
        if let Some(target) = &self.realtime.pending {
            if self.panel != Some(Panel::Menu)
                || self.view != View::Browser
                || self.browser.active_tab != target.key.tab
                || !self.still_bound(target)
            {
                self.realtime.pending = None;
            }
        }
        let Some(session) = &self.realtime.running else {
            return;
        };
        if !self.still_bound(&session.owner) {
            self.realtime.close();
            return;
        }
        let error = match session.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Some(FAILURE),
            Ok(result) => result.err(),
        };
        self.realtime.close();
        if let Some(reason) = error {
            self.notice = Some((reason.into(), true));
        }
    }

    pub(crate) fn pending_invitation(&self) -> Option<&Zeroizing<String>> {
        let invitation = self.realtime.invitation.as_ref()?;
        (self.browser.active_tab == invitation.owner.key.tab && self.still_bound(&invitation.owner))
            .then_some(&invitation.link)
    }

    fn approved_launch(
        &self,
        confirmed: Option<&Target>,
    ) -> Result<Option<(Target, Zeroizing<String>)>, &'static str> {
        let current = self.multimedia_target()?;
        let link = if let Some(previous) = confirmed {
            if previous.key != current.key
                || !self.still_bound(previous)
                || previous.policy != current.policy
            {
                return Err(HTTPS);
            }
            self.pending_invitation().unwrap_or(&current.url).clone()
        } else if public_form(&current.url) {
            if current.policy.consent().is_some() {
                return Ok(None);
            }
            current.url.clone()
        } else {
            return Err(HTTPS);
        };
        if site(&link).as_deref() != Some(&current.origin) {
            return Err(HTTPS);
        }
        Ok(Some((current, link)))
    }

    fn open_multimedia(&mut self, ctx: &egui::Context, confirmed: Option<Target>) {
        if self.realtime.running.is_some() {
            return;
        }
        let outcome = match self.approved_launch(confirmed.as_ref()) {
            Ok(Some((owner, url))) => launch(owner, url, ctx.clone()),
            Ok(None) => return,
            Err(reason) => Err(reason),
        };
        match outcome {
            Ok(session) => {
                self.realtime.invitation = None;
                self.realtime.running = Some(session);
            }
            Err(reason) => self.notice = Some((reason.into(), true)),
        }
    }

    pub(super) fn realtime_menu(&mut self, ui: &mut egui::Ui) {
        if let Some(session) = &self.realtime.running {
            ui.label(&session.owner.origin);
            if widgets::navigation_item(ui, Icon::Shield, tr("Gérer les autorisations"), false)
                .clicked()
            {
                let _ = session.show_permissions.try_send(());
                self.close_panel(ui.ctx());
            } else if widgets::navigation_item(
                ui,
                Icon::Stop,
                tr("Fermer la fenêtre multimédia"),
                false,
            )
            .clicked()
            {
                self.realtime.close();
            }
        } else if let Some(target) = &self.realtime.pending {
            ui.strong(&target.origin);
            if self.pending_invitation().is_some() {
                ui.strong(tr("Le lien contient votre invitation privée GenSpeak."));
            }
            ui.label(tr("Ouvrir cette page et son lien complet dans une fenêtre Qt WebEngine temporaire ? Elle utilise une connexion directe et ses propres cookies. Chaque accès aux appareils demande votre accord."));
            let consent = target.policy.consent();
            if let Some(details) = &consent {
                theme::description(ui, details);
            }
            ui.horizontal(|ui| {
                if widgets::secondary(ui, tr("Annuler")).clicked() {
                    self.realtime.pending = None;
                } else if widgets::primary(
                    ui,
                    if consent.is_some() {
                        tr("Autoriser la session")
                    } else {
                        tr("Ouvrir")
                    },
                )
                .clicked()
                {
                    let ctx = ui.ctx();
                    if let Some(target) = self.realtime.pending.take() {
                        self.open_multimedia(ctx, Some(target));
                    }
                    self.close_panel(ctx);
                }
            });
        } else if widgets::navigation_item(ui, Icon::Globe, tr("Appels et multimédia…"), false)
            .clicked()
        {
            match self.multimedia_target() {
                Ok(target) => self.realtime.pending = Some(target),
                Err(reason) => self.notice = Some((reason.into(), true)),
            }
        }
    }
}

fn companion(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    // Installed package or repository build. Never search the caller's
    // working directory or a user-controlled PATH for a Python entry point.
    match dir.file_name()?.to_str()? {
        "genez-explorer" => Some(dir.join("webengine/main.py")),
        _ if dir.parent()?.ends_with("versions") => Some(dir.join("webengine/main.py")),
        "debug" | "release" | "browser" if dir.parent()?.ends_with("target") => Some(
            dir.parent()?
                .parent()?
                .join("apps/genez-desktop/webengine/main.py"),
        ),
        _ => None,
    }
}

fn command(script: &Path, language: crate::i18n::Language) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.args(["-I", "-B"])
        .arg(script)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GENEZ_UI_LANGUAGE", language.code());
    for name in [
        "HOME",
        "USER",
        "LANG",
        "LANGUAGE",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "XDG_RUNTIME_DIR",
        "XDG_SESSION_TYPE",
        "XDG_CURRENT_DESKTOP",
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "PULSE_SERVER",
        "PIPEWIRE_REMOTE",
    ] {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd
}

fn launch(
    owner: Target,
    url: Zeroizing<String>,
    ctx: egui::Context,
) -> Result<Running, &'static str> {
    let script = env::current_exe()
        .ok()
        .and_then(|exe| companion(&exe))
        .filter(|file| file.is_file())
        .ok_or(UNAVAILABLE)?;
    let (show_permissions, controls) = mpsc::sync_channel(1);
    let (finished, result) = mpsc::channel();
    let frame = owner.policy.launch_frame(&url)?;
    let language = crate::theme::language(&ctx);
    thread::Builder::new()
        .name("genez-media".into())
        .spawn(move || {
            let outcome = supervise(command(&script, language), frame, controls);
            let _ = finished.send(outcome);
            ctx.request_repaint();
        })
        .map_err(|_| UNAVAILABLE)?;
    Ok(Running {
        owner,
        show_permissions,
        result,
    })
}

fn supervise(
    mut cmd: Command,
    frame: Zeroizing<Vec<u8>>,
    controls: Receiver<()>,
) -> Result<(), &'static str> {
    let mut child = cmd.spawn().map_err(|_| UNAVAILABLE)?;
    let result = run(&mut child, frame, controls);
    // Shutdown is off the UI thread, bounded even when Qt is unresponsive.
    child.stdin.take();
    for _ in 0..20 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return result;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn run(
    child: &mut Child,
    frame: Zeroizing<Vec<u8>>,
    controls: Receiver<()>,
) -> Result<(), &'static str> {
    let mut reveal = match controls.try_recv() {
        Ok(()) => true,
        Err(mpsc::TryRecvError::Empty) => false,
        Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
    };
    let pipe = child.stdin.as_mut().ok_or(UNAVAILABLE)?;
    pipe.write_all(&frame).map_err(|_| UNAVAILABLE)?;
    drop(frame);
    // A stalled window must not prevent the supervisor from seeing EOF.
    #[cfg(unix)]
    {
        use nix::fcntl::{fcntl, FcntlArg, OFlag};
        use std::os::fd::AsRawFd;
        fcntl(pipe.as_raw_fd(), FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| FAILURE)?;
    }
    loop {
        if let Some(status) = child.try_wait().map_err(|_| FAILURE)? {
            return match status.code() {
                Some(0) => Ok(()),
                Some(3) => Err(UNAVAILABLE),
                _ => Err(FAILURE),
            };
        }
        if reveal {
            let pipe = child.stdin.as_mut().ok_or(FAILURE)?;
            // Identical requests coalesce. A full pipe already has a request.
            if let Err(error) = pipe.write_all(SHOW_PERMISSIONS) {
                if error.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(FAILURE);
                }
            }
        }
        reveal = match controls.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_domain::security::{CookiePolicy, SecurityProfile, SecuritySettings, StoragePolicy};

    #[test]
    fn only_canonical_committed_https_addresses_are_handed_off() {
        assert_eq!(
            site("https://example.test:8443/path?q=1#key").as_deref(),
            Some("https://example.test:8443")
        );
        for bad in [
            "https://genez.local/welcome",
            "http://example.test/",
            "file:///tmp/test",
            "https://a@b.test/",
            "https://@b.test/",
            "https://a.test:0/",
            "https://example.test/\nhttps://b.test/",
            "https://b.test\\@a.test/",
            "https://a.test/a b",
            "data:text/html,hi",
        ] {
            assert!(site(bad).is_none());
        }
        assert!(site(&format!("https://example.test/{}", "a".repeat(8192))).is_none());
    }

    #[test]
    fn the_companion_cannot_relax_existing_protections_automatically() {
        assert!(
            CallPolicy::from_settings(&SecuritySettings::default(), true)
                .unwrap()
                .consent()
                .is_none()
        );
        for profile in [
            SecurityProfile::Balanced,
            SecurityProfile::Strict,
            SecurityProfile::LockedDown,
        ] {
            assert!(
                CallPolicy::from_settings(&SecuritySettings::for_profile(profile), true).is_err()
            );
        }
        for change in [
            (|s: &mut SecuritySettings| s.cookies = CookiePolicy::RejectAll)
                as fn(&mut SecuritySettings),
            |s| s.cookies = CookiePolicy::SessionFirstParty,
            |s| s.storage = StoragePolicy::RejectAll,
            |s| s.javascript = false,
            |s| s.send_gpc = true,
            |s| s.send_dnt = true,
            |s| s.identity.hardware_concurrency = Some(2),
            |s| s.identity.platform = "Custom".into(),
        ] {
            let mut settings = SecuritySettings::default();
            change(&mut settings);
            let policy = CallPolicy::from_settings(&settings, true).unwrap();
            assert!(policy.consent().is_some());
            assert!(!policy.matches(&SecuritySettings::default()));
            if !settings.send_dnt && !settings.send_gpc {
                assert!(CallPolicy::from_settings(&settings, false).is_err());
            }
        }
    }

    #[test]
    fn a_saved_identity_does_not_depend_on_the_desktop_locale_or_release() {
        let mut settings = SecuritySettings {
            user_agent: "Genez/0.8 Custom".into(),
            ..Default::default()
        };
        settings.identity.languages = vec!["fr-CA".into(), "fr".into(), "en".into()];
        let policy = CallPolicy::from_settings(&settings, true).unwrap();
        assert!(policy.consent().is_none());
        let url = "https://example.test/room#invitation";
        let bytes = policy.launch_frame(url).unwrap();
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(bytes.last(), Some(&b'\n'));
        let packet: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            packet,
            serde_json::json!([url,{"version":1,"languages":["fr-CA","fr","en"],
            "user_agent":"Genez/0.8 Custom","dnt":false,"gpc":false}])
        );
        settings.user_agent.push_str("\r\nX-Invalid: 1");
        assert!(CallPolicy::from_settings(&settings, true).is_err());
    }

    #[test]
    fn launcher_is_isolated_and_does_not_take_a_url_argument() {
        let path = companion(Path::new("/usr/lib/genez-explorer/genez")).unwrap();
        assert_eq!(path, Path::new("/usr/lib/genez-explorer/webengine/main.py"));
        assert!(companion(Path::new("/tmp/genez")).is_none());
        let cmd = command(&path, crate::i18n::Language::English);
        assert!(cmd
            .get_envs()
            .any(|(name, value)| name == "GENEZ_UI_LANGUAGE"
                && value == Some(std::ffi::OsStr::new("en"))));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["-I", "-B", path.to_str().unwrap()]
        );
        assert!(cmd
            .get_envs()
            .all(|(name, _)| !name.to_string_lossy().starts_with("QT")));
    }
}
