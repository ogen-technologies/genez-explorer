//! Real launcher drawing and hit-testing, without a profile store or workers.
use crate::{branding::Branding, profiles_ui::ProfileManager, theme};
use eframe::egui;
use genez_application::profiles::{BrowserProfile, ProfileCatalog, ProfileId};

// Native default/minimum plus the previous short and wide layouts. The older
// sizes remain useful direct-render regressions even when below a native minimum.
const LAUNCHER_TEST_SIZES: [[u32; 2]; 4] = [[340, 560], [363, 684], [480, 520], [660, 760]];

pub(crate) fn catalog() -> ProfileCatalog {
    let id = ProfileId::parse("0123456789abcdef0123456789abcdef").unwrap();
    let mut profile = BrowserProfile::new(id, "Profil principal").unwrap();
    profile.settings.identity.languages = vec!["fr-FR".into(), "en-US".into()];
    profile.settings.identity.hardware_concurrency = Some(4);
    ProfileCatalog::new(profile).unwrap()
}

pub(crate) fn painted_text_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
    fn find(shape: &egui::Shape, label: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(shape.visual_bounding_rect())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| {
            let rect = find(&clipped.shape, label)?;
            assert!(
                clipped.clip_rect.expand(0.5).contains_rect(rect),
                "Control {label:?} is clipped: text={rect:?}, clip={:?}",
                clipped.clip_rect
            );
            Some(rect)
        })
        .unwrap_or_else(|| panic!("Missing painted control {label:?}"))
}

pub(crate) fn button_surface_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
    fn collect(shape: &egui::Shape, label: egui::Rect, target: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect)
                if rect.fill.a() > 0
                    && rect.rect.height() <= 80.0
                    && rect.rect.contains_rect(label) =>
            {
                target.push(rect.rect);
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, label, target);
                }
            }
            _ => {}
        }
    }
    let label_rect = painted_text_rect(output, label);
    let mut candidates = Vec::new();
    for clipped in &output.shapes {
        collect(&clipped.shape, label_rect, &mut candidates);
    }
    candidates
        .into_iter()
        .min_by(|left, right| left.area().total_cmp(&right.area()))
        .unwrap_or_else(|| panic!("Missing painted button surface for {label:?}"))
}

pub(crate) fn clicked(output: &egui::FullOutput, label: &str) -> bool {
    output.platform_output.events.iter().any(|event| {
        matches!(event, egui::output::OutputEvent::Clicked(info)
            if info.enabled && info.label.as_deref() == Some(label))
    })
}

struct Launcher {
    ctx: egui::Context,
    branding: Branding,
    manager: ProfileManager,
    time: f64,
    size: [u32; 2],
    window_chrome: crate::window_chrome::WindowChrome,
    status: crate::protection_ui::NavigationStatus,
    viewport: egui::ViewportInfo,
    preview: crate::preview::PreviewRenderer,
}

impl Launcher {
    fn new(size: [u32; 2]) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let branding = Branding::default();
        let mut manager = ProfileManager::default();
        manager.set_catalog(catalog());
        Self {
            ctx,
            branding,
            manager,
            time: 0.0,
            size,
            window_chrome: crate::window_chrome::WindowChrome::default(),
            status: Default::default(),
            viewport: egui::ViewportInfo::default(),
            preview: crate::preview::PreviewRenderer::default(),
        }
    }

    fn draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.draw_to(events, None)
    }

    fn draw_to(
        &mut self,
        events: Vec<egui::Event>,
        path: Option<&std::path::Path>,
    ) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(self.size[0] as f32, self.size[1] as f32),
                )),
                time: Some(self.time),
                focused: self.viewport.focused.unwrap_or(true),
                viewports: [(egui::ViewportId::ROOT, self.viewport.clone())]
                    .into_iter()
                    .collect(),
                events,
                ..Default::default()
            },
            |ctx| {
                crate::startup::show_launcher(
                    ctx,
                    &self.branding,
                    &mut self.manager,
                    true,
                    &mut self.window_chrome,
                    &mut self.status,
                )
            },
        );
        self.preview
            .write(&self.ctx, output.clone(), self.size, path)
            .unwrap();
        output
    }

    fn settle(&mut self) -> egui::FullOutput {
        for _ in 0..3 {
            self.draw(Vec::new());
        }
        self.draw(Vec::new())
    }

    fn click(&mut self, point: egui::Pos2) -> egui::FullOutput {
        let mut output = None;
        for pressed in [true, false] {
            output = Some(self.draw(vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]));
        }
        output.unwrap()
    }

    fn click_label(&mut self, label: &str) -> egui::FullOutput {
        let output = self.settle();
        self.click(painted_text_rect(&output, label).center())
    }

    fn scroll_to_label(&mut self, label: &str) {
        for _ in 0..16 {
            let output = self.settle();
            let visible = output.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => shape
                    .clip_rect
                    .contains_rect(shape.shape.visual_bounding_rect()),
                _ => false,
            });
            if visible {
                return;
            }
            self.draw(vec![
                egui::Event::PointerMoved(egui::pos2(
                    self.size[0] as f32 * 0.5,
                    self.size[1] as f32 * 0.5,
                )),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -64.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            // Advance the real wheel smoothing instead of changing scroll state.
            for _ in 0..12 {
                self.draw(Vec::new());
            }
        }
        panic!("The real scroll surface never exposed {label:?}");
    }

    fn click_id(&mut self, id: egui::Id) -> egui::FullOutput {
        self.settle();
        let response = self
            .ctx
            .read_response(id)
            .expect("The real control must exist");
        assert!(response.enabled());
        assert!(self.ctx.screen_rect().contains_rect(response.interact_rect));
        self.click(response.interact_rect.center())
    }

    fn replace_text(&mut self, id: &str, value: &str) {
        self.click_id(egui::Id::new(id));
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        self.draw(vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            },
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers,
            },
            egui::Event::Text(value.into()),
        ]);
    }

    fn activate_with_keyboard(&mut self, id: egui::Id, key: egui::Key) {
        self.settle();
        for _ in 0..32 {
            if self.ctx.memory(|memory| memory.focused()) == Some(id) {
                break;
            }
            self.draw(key_events(egui::Key::Tab));
        }
        assert_eq!(
            self.ctx.memory(|memory| memory.focused()),
            Some(id),
            "The control must participate in real keyboard focus traversal"
        );
        self.draw(key_events(key));
    }
}

fn key_events(key: egui::Key) -> Vec<egui::Event> {
    [true, false]
        .into_iter()
        .map(|pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        })
        .collect()
}

#[test]
fn launcher_footer_stays_visible_and_clickable_at_all_startup_sizes() {
    for size in LAUNCHER_TEST_SIZES {
        for label in ["Enregistrer", "Démarrer"] {
            let mut launcher = Launcher::new(size);
            if label == "Enregistrer" {
                launcher.click_label("Paramètres du profil");
            }
            let output = launcher.settle();
            let target = button_surface_rect(&output, label);
            assert!(
                target.height() >= 51.5,
                "The primary action must keep its full target: {size:?}: {label}: {target:?}"
            );
            assert!(launcher.ctx.screen_rect().shrink(8.0).contains_rect(target));
            assert!(clicked(&launcher.click(target.center()), label));
            match launcher
                .manager
                .action
                .take()
                .expect("A real action must be queued")
            {
                crate::profile_service::Command::Save {
                    profile,
                    default,
                    launch,
                } => {
                    assert_eq!(profile, catalog().profiles[0]);
                    assert!(default);
                    assert_eq!(launch, label == "Démarrer");
                }
                _ => panic!("Saving settings and opening the browser must remain distinct"),
            }
        }
    }
}

#[test]
fn launcher_footer_does_not_overlap_or_leave_the_window_with_long_profile_names() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::new(size);
        let mut catalog = catalog();
        catalog.profiles[0].name =
            "Profil de navigation personnel avec des informations détaillées".into();
        catalog.validate().unwrap();
        launcher.manager.set_catalog(catalog);
        let output = launcher.settle();
        let targets = ["Créer un profil", "Paramètres du profil", "Démarrer"]
            .map(|label| button_surface_rect(&output, label));
        for (index, target) in targets.iter().enumerate() {
            assert!(launcher
                .ctx
                .screen_rect()
                .shrink(8.0)
                .contains_rect(*target));
            for other in &targets[index + 1..] {
                assert!(
                    !target.intersects(*other),
                    "Footer actions overlap: {size:?}: {target:?}, {other:?}"
                );
            }
        }
    }
}

/// Exercise the real busy transitions; assigning `busy` alone would miss a
/// spinner accidentally retained inside the Create or Unlock scroll area.
#[derive(Clone, Copy)]
enum PendingLauncherAction {
    Start,
    Create,
    Unlock,
}

impl PendingLauncherAction {
    const ALL: [Self; 3] = [Self::Start, Self::Create, Self::Unlock];

    fn status(self) -> &'static str {
        match self {
            Self::Start => "Ouverture du profil…",
            Self::Create => "Création du profil…",
            Self::Unlock => "Déverrouillage du profil…",
        }
    }

    fn capture_name(self) -> &'static str {
        match self {
            Self::Start => "opening",
            Self::Create => "creating",
            Self::Unlock => "unlocking",
        }
    }

    fn submit(self, size: [u32; 2]) -> Launcher {
        let mut launcher = match self {
            Self::Unlock => Launcher::locked(size),
            _ => Launcher::new(size),
        };
        match self {
            Self::Start => {
                launcher.click_label("Démarrer");
                assert!(matches!(
                    launcher.manager.action.take(),
                    Some(crate::profile_service::Command::Save { launch: true, .. })
                ));
            }
            Self::Create => {
                launcher.click_label("Créer un profil");
                launcher.replace_text("profile_launcher_new_name", "Nouveau profil");
                launcher.click_label("Créer");
                match launcher.manager.action.take() {
                    Some(crate::profile_service::Command::Create(name)) => {
                        assert_eq!(name, "Nouveau profil");
                    }
                    _ => panic!("The Create footer must queue only the explicit creation"),
                }
            }
            Self::Unlock => {
                let output = launcher.settle();
                let bounds = assert_whole_pattern_visible(&launcher.ctx, &output);
                let [first, across, last] = [0, 3, 15].map(|node| pattern_node(bounds, node));
                for events in [
                    vec![egui::Event::PointerMoved(first), pointer(first, true)],
                    vec![egui::Event::PointerMoved(across)],
                    vec![egui::Event::PointerMoved(last)],
                    vec![pointer(last, false)],
                ] {
                    launcher.draw(events);
                }
                match launcher.manager.action.take() {
                    Some(crate::profile_service::Command::Unlock { id, secret }) => {
                        assert_eq!(id, catalog().default_profile);
                        assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
                    }
                    _ => panic!("The authenticated gesture must queue only Unlock"),
                }
            }
        }
        assert!(launcher.manager.busy);
        launcher
    }
}

fn assert_centered_launcher_loader(launcher: &Launcher, output: &egui::FullOutput, label: &str) {
    let body = launcher
        .ctx
        .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("profile_launcher_body")))
        .expect("The launcher must publish the actual reserved body");
    let status = painted_text_rect(output, label);
    assert!(body.contains_rect(status));
    assert!((status.center().x - body.center().x).abs() <= 1.0);
    let statuses = output
        .shapes
        .iter()
        .filter(|shape| {
            matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text == label)
        })
        .count();
    assert_eq!(statuses, 1, "A pending action must have one visible status");
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Text(text) if text.galley.job.text == label
            && text.opacity_factor >= 0.99
            && text.override_text_color.is_none_or(|color| color == theme::colors(&launcher.ctx).muted))),
        "The status must remain fully visible while profile controls are disabled");

    // Measure the real painted arc, rather than accepting an invisible
    // progress widget or a second loader left inside the previous form.
    let spinner_size = 28.0;
    let gap = 12.0;
    let group_height = spinner_size + gap + status.height();
    let group_top = body.center().y - group_height * 0.5;
    assert!(
        (status.top() - (group_top + spinner_size + gap)).abs() <= 3.0,
        "The loader/status group must be vertically centered: size={:?}, body={body:?}, status={status:?}",
        launcher.size
    );
    let spinner = egui::Rect::from_center_size(
        egui::pos2(body.center().x, group_top + spinner_size * 0.5),
        egui::Vec2::splat(spinner_size),
    );
    let arcs = output
        .shapes
        .iter()
        .filter(|shape| match &shape.shape {
            egui::Shape::Path(path) if !path.closed && path.points.len() == 20 => {
                assert!(shape
                    .clip_rect
                    .contains_rect(shape.shape.visual_bounding_rect()));
                assert!(path
                    .points
                    .iter()
                    .all(|point| spinner.expand(2.0).contains(*point)));
                true
            }
            _ => false,
        })
        .count();
    assert_eq!(
        arcs, 1,
        "A single real spinner must remain inside the centered group"
    );
    for id in ["genez_minimize", "genez_maximize", "genez_close"] {
        let response = launcher.ctx.read_response(egui::Id::new(id)).unwrap();
        assert!(
            response.enabled(),
            "Native controls must remain usable while {label}"
        );
        assert!(launcher.ctx.screen_rect().contains_rect(response.rect));
    }
}

#[test]
fn launcher_pending_start_create_and_unlock_share_one_centered_visible_loader() {
    for size in LAUNCHER_TEST_SIZES {
        for operation in PendingLauncherAction::ALL {
            let mut launcher = operation.submit(size);
            let output = launcher.settle();
            assert_centered_launcher_loader(&launcher, &output, operation.status());
            for label in [
                "Profil principal",
                "Nom du profil",
                "Saisie au clavier",
                "0/6 points sélectionnés",
                "Schéma prêt à valider.",
            ] {
                assert!(
                    !has_painted_label(&output, label),
                    "A submitted profile form must be replaced by the loader: {label}"
                );
            }
            for id in ["profile_launcher_new_name", "profile_launcher_back"] {
                assert!(launcher
                    .ctx
                    .read_response(egui::Id::new(id))
                    .is_none_or(|response| !response.enabled()));
            }
            assert!(launcher.manager.action.is_none());
        }
    }
}

#[test]
fn launcher_opening_replaces_profiles_with_one_centered_loader_and_keeps_actions_disabled() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = PendingLauncherAction::Start.submit(size);
        let output = launcher.settle();
        assert_centered_launcher_loader(&launcher, &output, PendingLauncherAction::Start.status());
        assert!(!has_painted_label(&output, "Profil principal"));
        for label in ["Créer un profil", "Paramètres du profil", "Démarrer"] {
            let button = button_surface_rect(&output, label);
            assert!(launcher.ctx.screen_rect().shrink(8.0).contains_rect(button));
            assert!(!clicked(&launcher.click(button.center()), label));
            assert!(launcher.manager.action.is_none());
        }
    }
}

#[test]
fn selected_profile_identity_survives_the_startup_editor_without_ui_changes() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::new(size);
        let catalog = catalog();
        launcher.manager.active = Some(catalog.default_profile.clone());
        let expected = launcher.manager.active_profile().unwrap().clone();
        launcher.click_label("Paramètres du profil");
        launcher.settle();
        assert_eq!(launcher.manager.active_profile(), Some(&expected));
    }
}

fn two_profiles(locked: bool) -> ProfileCatalog {
    let mut catalog = catalog();
    let mut second = BrowserProfile::new(
        ProfileId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
        "Autre espace",
    )
    .unwrap();
    second.locked = locked;
    if locked {
        second.protection = genez_application::profiles::ProfileProtection::Pattern;
    }
    catalog.profiles.push(second);
    catalog
}

/// The removable default is already authenticated, even though its on-disk
/// protection uses a pattern. No store, key or worker is needed by UI tests.
fn three_profiles_for_deletion() -> ProfileCatalog {
    let mut catalog = two_profiles(false);
    catalog.profiles[1].name = "Espace protégé".into();
    catalog.profiles[1].protection = genez_application::profiles::ProfileProtection::Pattern;
    catalog.default_profile = catalog.profiles[1].id.clone();
    catalog.profiles.push(
        BrowserProfile::new(
            ProfileId::parse("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap(),
            "Espace secondaire",
        )
        .unwrap(),
    );
    catalog.validate().unwrap();
    catalog
}

fn deletion_confirmation(size: [u32; 2], edit_draft: bool) -> (Launcher, BrowserProfile) {
    let mut launcher = Launcher::new(size);
    let catalog = three_profiles_for_deletion();
    let selected = catalog.profiles[1].clone();
    launcher.manager.set_catalog(catalog);
    launcher.click_id(egui::Id::new((
        "profile_launcher_select",
        selected.id.as_str(),
    )));
    launcher.click_label("Paramètres du profil");
    if edit_draft {
        launcher.replace_text("profile_name", "Nom modifié sans enregistrement");
        launcher.click_label("Mémoriser et restaurer mes onglets");
    }
    launcher.scroll_to_label("Supprimer ce profil…");
    let output = launcher.settle();
    let target = button_surface_rect(&output, "Supprimer ce profil…");
    assert!(target.height() >= 43.5);
    launcher.click(target.center());
    (launcher, selected)
}

fn assert_deletion_confirmation(launcher: &Launcher, output: &egui::FullOutput, name: &str) {
    for label in [
        "Supprimer ce profil ?",
        "Cette action est définitive.",
        name,
        "Les informations de ce profil, ses réglages et ses onglets mémorisés seront supprimés de cet appareil.",
        "Profil par défaut après suppression : Profil principal.",
    ] {
        painted_text_rect(output, label);
    }
    assert!(!has_painted_label(output, "Nom du profil"));
    assert!(!has_painted_label(
        output,
        "Nom modifié sans enregistrement"
    ));
    assert!(!has_painted_label(output, "Enregistrer"));
    let cancel = button_surface_rect(output, "Annuler");
    let delete = button_surface_rect(output, "Supprimer définitivement");
    assert!(cancel.height() >= 43.5 && delete.height() >= 51.5);
    assert!(!cancel.intersects(delete));
    for target in [cancel, delete] {
        assert!(launcher.ctx.screen_rect().shrink(8.0).contains_rect(target));
    }
    assert_eq!(
        launcher.ctx.memory(|memory| memory.focused()),
        Some(egui::Id::new("profile_delete_cancel")),
        "Opening an irreversible operation must initially focus its safe action"
    );
    assert!(launcher.manager.action.is_none());
}

#[test]
fn launcher_delete_confirmation_is_inline_safe_and_cancel_preserves_the_current_draft() {
    for size in LAUNCHER_TEST_SIZES {
        for cancel in ["Annuler", "Retour", "Échap"] {
            let (mut launcher, selected) = deletion_confirmation(size, true);
            let output = launcher.settle();
            assert_deletion_confirmation(&launcher, &output, &selected.name);
            match cancel {
                "Annuler" => {
                    launcher.click_label("Annuler");
                }
                "Retour" => {
                    launcher.click_id(egui::Id::new("profile_launcher_back"));
                }
                _ => {
                    launcher.draw(key_events(egui::Key::Escape));
                }
            }
            let output = launcher.settle();
            assert!(!has_painted_label(&output, "Supprimer ce profil ?"));
            assert!(launcher.manager.action.is_none());
            launcher.click_label("Enregistrer");
            match launcher.manager.action.take() {
                Some(crate::profile_service::Command::Save {
                    profile, launch, ..
                }) => {
                    assert_eq!(profile.id, selected.id);
                    assert_eq!(profile.name, "Nom modifié sans enregistrement");
                    assert!(!profile.restore_tabs);
                    assert!(!launch);
                }
                _ => panic!("Cancelling deletion must leave the edited profile available to save"),
            }
        }
    }
}

#[test]
fn launcher_delete_uses_the_registered_id_then_selects_the_outcome_default_and_warning() {
    for size in LAUNCHER_TEST_SIZES {
        for warning in [
            None,
            Some("Les données résiduelles de ce profil n’ont pas pu être effacées."),
        ] {
            let (mut launcher, selected) = deletion_confirmation(size, true);
            let output = launcher.settle();
            assert_deletion_confirmation(&launcher, &output, &selected.name);
            launcher.click_label("Supprimer définitivement");
            match launcher.manager.action.take() {
                Some(crate::profile_service::Command::Delete { id }) => assert_eq!(id, selected.id),
                _ => panic!("Only the explicit destructive footer may queue Delete by opaque id"),
            }
            assert!(launcher.manager.busy);
            let mut outcome = three_profiles_for_deletion();
            outcome.profiles.retain(|profile| profile.id != selected.id);
            outcome.default_profile = outcome.profiles[0].id.clone();
            outcome.validate().unwrap();
            launcher.manager.profile_deleted(
                selected.id.clone(),
                genez_application::profiles::ProfileDeletion {
                    catalog: outcome.clone(),
                    warning: warning.map(str::to_owned),
                },
            );
            assert!(!launcher.manager.busy);
            assert!(launcher.manager.launcher_is_selecting());
            assert_eq!(launcher.manager.catalog.as_ref(), Some(&outcome));
            let output = launcher.settle();
            painted_text_rect(&output, warning.unwrap_or("Profil supprimé."));
            assert!(!has_painted_label(&output, &selected.name));
            launcher.click_label("Démarrer");
            match launcher.manager.action.take() {
                Some(crate::profile_service::Command::Save {
                    profile,
                    launch: true,
                    ..
                }) => {
                    assert_eq!(profile.id, outcome.default_profile);
                    assert_ne!(profile.id, selected.id);
                }
                _ => panic!("The deleted profile must never remain the launch target"),
            }
        }
    }
}

#[test]
fn launcher_delete_revalidates_locked_active_and_last_profile_before_submission() {
    for size in LAUNCHER_TEST_SIZES {
        for reason in [
            "Déverrouillez ce profil avant de le supprimer.",
            "Le profil en cours d’utilisation ne peut pas être supprimé.",
            "Le dernier profil ne peut pas être supprimé.",
        ] {
            let (mut launcher, selected) = deletion_confirmation(size, false);
            // A confirmation opened on an earlier frame cannot authorize an
            // operation after the profile catalogue or running profile changes.
            if reason.starts_with("Déverrouillez") {
                launcher
                    .manager
                    .catalog
                    .as_mut()
                    .unwrap()
                    .profiles
                    .iter_mut()
                    .find(|profile| profile.id == selected.id)
                    .unwrap()
                    .locked = true;
            } else if reason.starts_with("Le profil en cours") {
                launcher.manager.active = Some(selected.id.clone());
            } else {
                let catalog = launcher.manager.catalog.as_mut().unwrap();
                catalog.profiles.retain(|profile| profile.id == selected.id);
                catalog.default_profile = selected.id.clone();
                catalog.validate().unwrap();
            }
            let output = launcher.settle();
            painted_text_rect(&output, reason);
            let target = button_surface_rect(&output, "Supprimer définitivement");
            assert!(!clicked(
                &launcher.click(target.center()),
                "Supprimer définitivement"
            ));
            assert!(launcher.manager.action.is_none());
            assert!(!launcher.manager.busy);
            launcher.click_label("Annuler");
            assert!(!has_painted_label(
                &launcher.settle(),
                "Supprimer ce profil ?"
            ));
        }
    }
}

fn profile_rows_catalog() -> ProfileCatalog {
    let mut catalog = two_profiles(true);
    catalog.profiles[0].name = "Personne".into();
    catalog.profiles[1].name =
        "Profil protégé pour les recherches et les projets professionnels".into();
    catalog.default_profile = catalog.profiles[1].id.clone();
    catalog.validate().unwrap();
    catalog
}

#[test]
fn launcher_profile_text_stays_centered_and_elided_between_its_icon_tracks() {
    for size in LAUNCHER_TEST_SIZES {
        for scale in [1.0, 1.25, 2.0] {
            let mut launcher = Launcher::new(size);
            launcher.viewport.native_pixels_per_point = Some(scale);
            let catalog = profile_rows_catalog();
            launcher.manager.set_catalog(catalog.clone());
            for selected in &catalog.profiles {
                let detail = if selected.locked {
                    "Verrouillé · Par défaut"
                } else {
                    "Prêt à ouvrir"
                };
                // The compact launcher deliberately scrolls its profile list;
                // expose the whole text block through actual wheel events.
                launcher.scroll_to_label(&selected.name);
                launcher.scroll_to_label(detail);
                let exposed = launcher.settle();
                painted_text_rect(&exposed, detail);
                let id = egui::Id::new(("profile_launcher_select", selected.id.as_str()));
                let before_click = launcher.ctx.read_response(id).unwrap().rect;
                // Pointer movement and button-down may arrive in one native
                // frame. Their combined delta must not pan the profile list.
                let selected_output = launcher.click_id(id);
                assert!(clicked(
                    &selected_output,
                    &format!("{}, {detail}", selected.name)
                ));
                let output = launcher.settle();
                let row = launcher.ctx.read_response(id).unwrap().rect;
                assert_eq!(
                    row, before_click,
                    "Selecting a profile must preserve its scroll position"
                );
                assert!(row.height() >= 64.0);
                assert!(launcher.ctx.screen_rect().contains_rect(row));
                let text = |label: &str| {
                    output
                        .shapes
                        .iter()
                        .find_map(|clipped| match &clipped.shape {
                            egui::Shape::Text(text) if text.galley.job.text == label => {
                                assert_eq!(text.galley.rows.len(), 1);
                                let visual = clipped.shape.visual_bounding_rect();
                                assert!(clipped.clip_rect.contains_rect(visual),
                                    "Profile text is clipped: size={size:?}, scale={scale}, label={label:?}, row={row:?}, visual={visual:?}, clip={:?}", clipped.clip_rect);
                                assert!(row.shrink2(egui::vec2(40.0, 8.0)).contains_rect(visual));
                                Some((
                                    text.galley.rect.translate(text.pos.to_vec2()),
                                    text.galley.elided,
                                ))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("Missing profile text {label:?}"))
                };
                let (name, elided) = text(&selected.name);
                let (detail, _) = text(detail);
                assert!((name.left() - detail.left()).abs() < 0.5);
                assert!(detail.top() - name.bottom() >= 2.0);
                assert!((name.union(detail).center().y - row.center().y).abs() < 0.5);
                if size[0] <= 480 && selected.locked {
                    assert!(elided, "Long names must reserve the trailing check track");
                }
            }
        }
    }
}

#[test]
fn launcher_creation_is_cancelable_and_a_created_profile_requires_explicit_launch() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::new(size);
        launcher.click_label("Créer un profil");
        launcher.replace_text("profile_launcher_new_name", "Brouillon abandonné");
        launcher.click_id(egui::Id::new("profile_launcher_back"));
        assert!(launcher.manager.launcher_is_selecting());
        assert!(launcher.manager.action.is_none());
        launcher.click_label("Créer un profil");
        launcher.click_label("Créer");
        assert!(
            launcher.manager.action.is_none(),
            "Back must discard the previous name"
        );
        assert!(has_painted_label(
            &launcher.settle(),
            "Saisissez un nom de profil."
        ));
        launcher.replace_text("profile_launcher_new_name", "Autre espace");
        launcher.click_label("Créer");
        match launcher.manager.action.take().unwrap() {
            crate::profile_service::Command::Create(name) => assert_eq!(name, "Autre espace"),
            _ => panic!("Creation must neither launch nor modify the selected profile"),
        }
        let result = two_profiles(false);
        let created = result.profiles[1].clone();
        launcher.manager.set_catalog(result);
        assert!(launcher.manager.launcher_is_selecting());
        assert!(launcher.manager.action.is_none());
        launcher.click_label("Démarrer");
        match launcher.manager.action.take().unwrap() {
            crate::profile_service::Command::Save {
                profile,
                default,
                launch,
            } => {
                assert_eq!(profile, created);
                assert!(!default, "Creation must preserve the previous default");
                assert!(launch);
            }
            _ => panic!("Opening a newly created profile requires its own action"),
        }
    }
}

#[test]
fn launcher_settings_back_discards_edits_and_save_preserves_the_selected_identity() {
    for size in LAUNCHER_TEST_SIZES {
        for save in [false, true] {
            let mut launcher = Launcher::new(size);
            let catalog = two_profiles(false);
            let expected = catalog.profiles[1].clone();
            launcher.manager.set_catalog(catalog.clone());
            launcher.click_id(egui::Id::new((
                "profile_launcher_select",
                expected.id.as_str(),
            )));
            launcher.click_label("Paramètres du profil");
            launcher.replace_text("profile_name", "Nom modifié");
            launcher.click_label("Choisir ce profil au démarrage");
            launcher.click_label("Mémoriser et restaurer mes onglets");
            if save {
                launcher.click_label("Enregistrer");
            } else {
                launcher.click_id(egui::Id::new("profile_launcher_back"));
                assert!(launcher.manager.action.is_none());
                assert_eq!(launcher.manager.catalog.as_ref(), Some(&catalog));
                launcher.click_label("Démarrer");
            }
            match launcher
                .manager
                .action
                .take()
                .expect("The explicit footer action must be queued")
            {
                crate::profile_service::Command::Save {
                    profile,
                    default,
                    launch,
                } => {
                    let mut expected = expected;
                    if save {
                        expected.name = "Nom modifié".into();
                        expected.restore_tabs = false;
                    }
                    assert_eq!(profile, expected, "Only explicitly saved fields may change");
                    assert_eq!(default, save);
                    assert_eq!(launch, !save);
                }
                _ => panic!("Settings must only queue Save"),
            }
        }
    }
}

fn pointer(point: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn locked_catalog() -> ProfileCatalog {
    let mut catalog = catalog();
    catalog.profiles[0].locked = true;
    catalog.profiles[0].protection = genez_application::profiles::ProfileProtection::Pattern;
    catalog.profiles[0].name = "Profil protégé".into();
    catalog
}

fn pattern_geometry(
    ctx: &egui::Context,
    output: &egui::FullOutput,
    salt: &str,
) -> (egui::Rect, egui::Rect) {
    fn contains_grid(shape: &egui::Shape, bounds: egui::Rect) -> bool {
        match shape {
            egui::Shape::Rect(shape) => shape.rect == bounds,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains_grid(shape, bounds)),
            _ => false,
        }
    }
    let bounds = ctx
        .data(|data| data.get_temp::<egui::Rect>(egui::Id::new(("pattern_bounds", salt))))
        .expect("The actual pattern pad must publish its bounds");
    let clip = output
        .shapes
        .iter()
        .find(|shape| contains_grid(&shape.shape, bounds))
        .expect("The actual pad background must be painted with its clip rectangle")
        .clip_rect;
    (bounds, clip)
}

fn pattern_node(bounds: egui::Rect, index: usize) -> egui::Pos2 {
    let step = (bounds.width() - 44.0) / 3.0;
    bounds.min
        + egui::vec2(
            22.0 + (index % 4) as f32 * step,
            22.0 + (index / 4) as f32 * step,
        )
}

fn assert_whole_pattern_visible(ctx: &egui::Context, output: &egui::FullOutput) -> egui::Rect {
    assert_whole_pattern_with_status(ctx, output, "0/6 points sélectionnés")
}

fn assert_whole_pattern_with_status(
    ctx: &egui::Context,
    output: &egui::FullOutput,
    status: &str,
) -> egui::Rect {
    assert_whole_pattern_for(ctx, output, "profile_unlock", status)
}

fn assert_whole_pattern_for(
    ctx: &egui::Context,
    output: &egui::FullOutput,
    salt: &str,
    status: &str,
) -> egui::Rect {
    fn paints_center(shape: &egui::Shape, center: egui::Pos2) -> bool {
        match shape {
            egui::Shape::Circle(circle) => circle.center == center && circle.radius == 8.0,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| paints_center(shape, center)),
            _ => false,
        }
    }
    let (bounds, clip) = pattern_geometry(ctx, output, salt);
    assert!(bounds.width() >= 176.0 - 0.001 && bounds.width() <= 256.0 + 0.001);
    assert!((bounds.width() - bounds.height()).abs() < 0.001);
    assert!(
        clip.contains_rect(bounds),
        "The complete grid must fit in its actual scroll clip: grid={bounds:?}, clip={clip:?}"
    );
    for index in 0..16 {
        let center = pattern_node(bounds, index);
        let target = egui::Rect::from_center_size(center, egui::vec2(44.0, 44.0));
        assert!(
            clip.contains_rect(target),
            "All sixteen 44-point targets must be visible: index={index}, target={target:?}, clip={clip:?}"
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| shape.clip_rect.contains_rect(target)
                    && paints_center(&shape.shape, center)),
            "Node {index} must actually be painted inside the measured clip"
        );
    }
    // This checks glyph bounds against their own paint clip, including the
    // complete descenders; a text shape existing offscreen is insufficient.
    assert!(
        has_painted_label(output, status),
        "Missing pattern status {status:?}: salt={salt}, grid={bounds:?}, clip={clip:?}"
    );
    let status = painted_text_rect(output, status);
    assert!(
        (status.center().x - bounds.center().x).abs() <= 1.0,
        "The status must share the grid's horizontal center: status={status:?}, grid={bounds:?}"
    );
    bounds
}

fn assert_launcher_pattern_centered(launcher: &Launcher, grid: egui::Rect) {
    let (body, group) = launcher.ctx.data(|data| {
        (
            data.get_temp::<egui::Rect>(egui::Id::new("profile_launcher_body"))
                .expect("The launcher must publish the real body"),
            data.get_temp::<egui::Rect>(egui::Id::new("profile_launcher_pattern_group"))
                .expect("The launcher must publish its measured pattern group"),
        )
    });
    assert!(
        body.expand(1.0).contains_rect(group) && group.expand(1.0).contains_rect(grid),
        "The complete pattern journey must fit in its reserved body: size={:?}, body={body:?}, group={group:?}, grid={grid:?}",
        launcher.size
    );
    assert!(
        (group.center().y - body.center().y).abs() <= 2.0,
        "Pattern, status and keyboard help must be vertically centered as one stable group: body={body:?}, group={group:?}"
    );
    assert!(
        (grid.center().x - body.center().x).abs() <= 2.0,
        "The pattern must share the body's horizontal center: body={body:?}, grid={grid:?}"
    );
}

fn assert_complete_status_raster(path: &std::path::Path, text: egui::Rect) {
    let image = image::open(path).unwrap().into_rgba8();
    let mut lower_glyph_pixels = 0;
    for y in
        text.center().y.floor().max(0.0) as u32..(text.bottom().ceil() as u32).min(image.height())
    {
        for x in
            text.left().floor().max(0.0) as u32..(text.right().ceil() as u32).min(image.width())
        {
            let pixel = image.get_pixel(x, y).0;
            lower_glyph_pixels +=
                usize::from(u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]) > 300);
        }
    }
    assert!(
        lower_glyph_pixels >= 4,
        "The lower half of the status glyphs must actually appear in {}: {text:?}",
        path.display()
    );
}

impl Launcher {
    fn locked(size: [u32; 2]) -> Self {
        let mut launcher = Self::new(size);
        launcher.manager.set_catalog(locked_catalog());
        launcher.click_label("Déverrouiller");
        assert!(launcher.manager.action.is_none());
        launcher
    }

    fn tap_pattern(&mut self, bounds: egui::Rect, nodes: &[u8]) {
        for &index in nodes {
            self.click(pattern_node(bounds, usize::from(index)));
            assert!(
                self.manager.action.is_none(),
                "Tap entry must remain editable"
            );
        }
    }
}

#[test]
fn unlock_pattern_visibility_is_reversible_and_never_submits_the_draft() {
    use crate::branding::tests::{capture_dir, palettes};
    let captures = capture_dir("GENEZ_PATTERN_CAPTURE_DIR");
    let visibility = egui::Id::new("profile_trace_visibility");
    for (name, palette, _) in palettes() {
        let mut launcher = Launcher::locked([363, 684]);
        theme::set_colors(&launcher.ctx, palette).unwrap();
        let initial = launcher.settle();
        let bounds = assert_whole_pattern_visible(&launcher.ctx, &initial);
        let title = painted_text_rect(&initial, "Profil protégé");
        assert!((title.center().x - bounds.center().x).abs() <= 1.0);
        let path = |state: &str| {
            captures
                .as_ref()
                .map(|dir| dir.join(format!("{state}-{name}.png")))
        };
        let node = |i| pattern_node(bounds, i);
        let routes = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter(|shape| {
                    matches!(
                        &shape.shape, egui::Shape::LineSegment {points, ..}
                            if points.iter().all(|pos| bounds.contains(*pos))
                    )
                })
                .count()
        };
        let order = [0, 5, 2, 7, 11, 14];
        launcher.draw(vec![
            egui::Event::PointerMoved(node(0)),
            pointer(node(0), true),
        ]);
        for index in [5, 2, 7] {
            launcher.draw(vec![egui::Event::PointerMoved(node(index))]);
        }
        let midway = node(7).lerp(node(11), 0.53);
        let drawing = launcher.draw_to(
            vec![egui::Event::PointerMoved(midway)],
            path("drawing").as_deref(),
        );
        assert_whole_pattern_with_status(&launcher.ctx, &drawing, "4/6 points sélectionnés");
        assert!(routes(&drawing) > 0);
        let short = launcher.draw(vec![pointer(node(11), false)]);
        assert_whole_pattern_with_status(&launcher.ctx, &short, "5/6 points sélectionnés");
        assert!(launcher.manager.action.is_none());
        launcher.tap_pattern(bounds, &order);
        launcher.settle();
        let ready = launcher.draw_to(
            vec![egui::Event::PointerMoved(bounds.min)],
            path("ready").as_deref(),
        );
        assert_whole_pattern_with_status(&launcher.ctx, &ready, "Schéma prêt à valider.");
        assert!(routes(&ready) > 0);
        launcher.click_id(visibility);
        let hidden = launcher.draw_to(
            vec![egui::Event::PointerMoved(bounds.min)],
            path("hidden").as_deref(),
        );
        assert_whole_pattern_with_status(&launcher.ctx, &hidden, "Schéma prêt · 6 points");
        assert_eq!(routes(&hidden), 0);
        launcher.activate_with_keyboard(visibility, egui::Key::Space);
        assert!(routes(&launcher.settle()) > 0);
        launcher.click_id(visibility);
        assert!(launcher.manager.action.is_none());
        launcher.click_label("Déverrouiller");
        match launcher.manager.action.take() {
            Some(crate::profile_service::Command::Unlock { secret, .. }) => {
                assert_eq!(secret.as_bytes(), &order)
            }
            _ => panic!("Only explicit validation should submit the original sequence"),
        }
    }
}

#[test]
fn launcher_submits_a_complete_drag_once_on_release() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::locked(size);
        let output = launcher.settle();
        let bounds = assert_whole_pattern_visible(&launcher.ctx, &output);
        assert_launcher_pattern_centered(&launcher, bounds);
        painted_text_rect(&output, "Glissez ou cliquez · 6 à 16 points");
        assert!(
            (bounds.center().x - launcher.ctx.screen_rect().center().x).abs() <= 4.0,
            "The unlock grid must be centered in the native window: size={size:?}, grid={bounds:?}"
        );
        for (label, minimum) in [("Effacer", 44.0), ("Déverrouiller", 52.0)] {
            let target = button_surface_rect(&output, label);
            assert!(target.height() >= minimum - 0.5);
            assert!(launcher.ctx.screen_rect().shrink(8.0).contains_rect(target));
        }
        let first = pattern_node(bounds, 0);
        let across = pattern_node(bounds, 3);
        let last = pattern_node(bounds, 15);
        launcher.draw(vec![egui::Event::PointerMoved(first), pointer(first, true)]);
        launcher.draw(vec![egui::Event::PointerMoved(across)]);
        let drawing = launcher.draw(vec![egui::Event::PointerMoved(last)]);
        assert_whole_pattern_with_status(
            &launcher.ctx,
            &drawing,
            "Relâchez pour valider · 7 points",
        );
        assert!(launcher.manager.action.is_none(), "Still drawing");
        let output = launcher.draw(vec![pointer(last, false)]);
        assert_eq!(
            pattern_geometry(&launcher.ctx, &output, "profile_unlock").0,
            bounds,
            "The pad must not move during an in-progress physical gesture"
        );
        assert_whole_pattern_with_status(&launcher.ctx, &output, "Déverrouillage du profil…");
        assert_launcher_pattern_centered(&launcher, bounds);
        match launcher
            .manager
            .action
            .take()
            .expect("A valid physical gesture must unlock")
        {
            crate::profile_service::Command::Unlock { id, secret } => {
                assert_eq!(id, catalog().default_profile);
                assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
            }
            _ => panic!("The protected profile must only enqueue Unlock"),
        }
        assert!(launcher.manager.busy);
        let pending = launcher.draw(vec![pointer(last, false)]);
        assert!(has_painted_label(&pending, "Déverrouillage du profil…"));
        assert!(launcher.manager.action.is_none());
    }
}

#[test]
fn launcher_includes_the_release_segment_of_a_hidden_touch_gesture() {
    let mut launcher = Launcher::new([340, 560]);
    let catalog = two_profiles(true);
    let selected = catalog.profiles[1].id.clone();
    launcher.manager.set_catalog(catalog);
    launcher.click_id(egui::Id::new((
        "profile_launcher_select",
        selected.as_str(),
    )));
    launcher.click_label("Déverrouiller");
    launcher.click_id(egui::Id::new("profile_trace_visibility"));
    let output = launcher.settle();
    let bounds = assert_whole_pattern_visible(&launcher.ctx, &output);
    let [first, across, end] = [0, 3, 11].map(|i| pattern_node(bounds, i));
    let touch = |pos, phase| egui::Event::Touch {
        device_id: egui::TouchDeviceId(1),
        id: egui::TouchId(1),
        phase,
        pos,
        force: None,
    };
    // A fast stroke can arrive in one frame. Only the lift reaches six points.
    launcher.draw(vec![
        touch(first, egui::TouchPhase::Start),
        egui::Event::PointerMoved(first),
        pointer(first, true),
        touch(across, egui::TouchPhase::Move),
        egui::Event::PointerMoved(across),
        touch(end, egui::TouchPhase::End),
        pointer(end, false),
        egui::Event::PointerGone,
    ]);
    match launcher.manager.action.take() {
        Some(crate::profile_service::Command::Unlock { id, secret }) => {
            assert_eq!(id, selected);
            assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11]);
        }
        _ => panic!("A completed touch must submit the entire pattern"),
    }

    // A rejected attempt must neither retain the trace nor replay a late release.
    launcher.manager.busy = false;
    launcher.manager.error = Some("Schéma incorrect. Réessayez.".into());
    launcher.draw(vec![pointer(end, false)]);
    let retry = launcher.settle();
    assert_whole_pattern_visible(&launcher.ctx, &retry);
    assert!(launcher.manager.action.is_none());
}

#[test]
fn launcher_never_submits_an_interrupted_or_outside_drag() {
    use egui::Event::{PointerGone, PointerMoved, WindowFocused};
    let mut launcher = Launcher::locked([363, 684]);
    let output = launcher.settle();
    let bounds = assert_whole_pattern_visible(&launcher.ctx, &output);
    let [first, across, last] = [0, 3, 15].map(|i| pattern_node(bounds, i));
    let outside = bounds.left_center() - egui::vec2(4.0, 0.0);
    for mut events in [
        vec![pointer(outside, false)],
        vec![PointerMoved(outside), PointerMoved(last)],
        vec![PointerGone],
        vec![WindowFocused(false)],
        key_events(egui::Key::Escape),
        vec![egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase: egui::TouchPhase::Cancel,
            pos: last,
            force: None,
        }],
    ] {
        let drawing = launcher.draw(vec![
            pointer(first, true),
            PointerMoved(across),
            PointerMoved(last),
        ]);
        assert!(has_painted_label(
            &drawing,
            "Relâchez pour valider · 7 points"
        ));
        events.push(pointer(last, false));
        launcher.draw(events);
        assert!(!launcher.manager.busy);
        assert!(launcher.manager.action.is_none());
    }
}

#[test]
fn narrow_launcher_keyboard_help_opens_and_closes_without_hiding_the_pattern_or_actions() {
    const HELP: &str = "Tab et Maj+Tab pour naviguer, Entrée ou Espace pour ajouter, Retour arrière pour corriger. Les points traversés sont inclus.";
    for size in [
        [340, 560],
        [340, 640],
        [340, 674],
        [363, 684],
        [560, 560],
        [660, 760],
    ] {
        let mut launcher = Launcher::locked(size);
        launcher.click_label("Saisie au clavier");
        for _ in 0..24 {
            let output = launcher.draw(Vec::new());
            assert_whole_pattern_visible(&launcher.ctx, &output);
            for label in ["Effacer", "Déverrouiller"] {
                let button = button_surface_rect(&output, label);
                assert!(launcher.ctx.screen_rect().shrink(8.0).contains_rect(button));
            }
        }
        let open = launcher.settle();
        let bounds = assert_whole_pattern_visible(&launcher.ctx, &open);
        assert_launcher_pattern_centered(&launcher, bounds);
        let instructions = painted_text_rect(&open, HELP);
        let body = launcher
            .ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("profile_launcher_body")))
            .unwrap();
        assert!(
            body.expand(1.0).contains_rect(instructions),
            "The complete keyboard instructions must fit at the native minimum: size={size:?}, instructions={instructions:?}, body={body:?}"
        );

        // The expanded explanation must not cover the targets or erase action.
        launcher.tap_pattern(bounds, &[0, 3, 15]);
        let ready = launcher.settle();
        assert_whole_pattern_with_status(&launcher.ctx, &ready, "Schéma prêt à valider.");
        assert!(clicked(&launcher.click_label("Effacer"), "Effacer"));
        let erased = launcher.settle();
        assert_whole_pattern_visible(&launcher.ctx, &erased);
        assert!(launcher.manager.action.is_none());

        launcher.click_label("Saisie au clavier");
        for _ in 0..24 {
            let output = launcher.draw(Vec::new());
            assert_whole_pattern_visible(&launcher.ctx, &output);
            for label in ["Effacer", "Déverrouiller"] {
                let button = button_surface_rect(&output, label);
                assert!(launcher.ctx.screen_rect().shrink(8.0).contains_rect(button));
            }
        }
        let closed = launcher.settle();
        assert!(!has_painted_label(&closed, HELP));
        let bounds = assert_whole_pattern_visible(&launcher.ctx, &closed);
        assert_launcher_pattern_centered(&launcher, bounds);
        let first = pattern_node(bounds, 0);
        let across = pattern_node(bounds, 3);
        let last = pattern_node(bounds, 15);
        launcher.draw(vec![egui::Event::PointerMoved(first), pointer(first, true)]);
        launcher.draw(vec![egui::Event::PointerMoved(across)]);
        launcher.draw(vec![egui::Event::PointerMoved(last)]);
        launcher.draw(vec![pointer(last, false)]);
        match launcher.manager.action.take() {
            Some(crate::profile_service::Command::Unlock { secret, .. }) => {
                assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
            }
            _ => panic!("Closing keyboard help must leave the native unlock action usable"),
        }
    }
}

#[test]
fn export_actual_launcher_only_when_requested() {
    let Some(directory) = std::env::var_os("GENEZ_PROFILES_CAPTURE_DIR") else {
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    for size in LAUNCHER_TEST_SIZES {
        let mut profiles = Launcher::new(size);
        let catalog = profile_rows_catalog();
        let selected = catalog.profiles[1].id.clone();
        let name = catalog.profiles[1].name.clone();
        profiles.manager.set_catalog(catalog);
        profiles.scroll_to_label(&name);
        profiles.scroll_to_label("Verrouillé · Par défaut");
        profiles.click_id(egui::Id::new((
            "profile_launcher_select",
            selected.as_str(),
        )));
        profiles.settle();
        let path = directory.join(format!("launcher-profiles-{}x{}.png", size[0], size[1]));
        let output = profiles.draw_to(Vec::new(), Some(&path));
        painted_text_rect(&output, &name);
        painted_text_rect(&output, "Verrouillé · Par défaut");
        if size[0] == 660 {
            painted_text_rect(&output, "Personne");
            painted_text_rect(&output, "Prêt à ouvrir");
        }
        let mut launching = Launcher::new(size);
        launching.click_label("Démarrer");
        launching.settle();
        let path = directory.join(format!("launcher-opening-{}x{}.png", size[0], size[1]));
        launching.draw_to(Vec::new(), Some(&path));
        for operation in [PendingLauncherAction::Create, PendingLauncherAction::Unlock] {
            let mut pending = operation.submit(size);
            pending.settle();
            let path = directory.join(format!(
                "launcher-{}-{}x{}.png",
                operation.capture_name(),
                size[0],
                size[1]
            ));
            let output = pending.draw_to(Vec::new(), Some(&path));
            assert_centered_launcher_loader(&pending, &output, operation.status());
        }
        let (mut deleting, selected) = deletion_confirmation(size, true);
        deleting.settle();
        let path = directory.join(format!("launcher-delete-{}x{}.png", size[0], size[1]));
        let output = deleting.draw_to(Vec::new(), Some(&path));
        assert_deletion_confirmation(&deleting, &output, &selected.name);
        for locked in [false, true] {
            let mut launcher = if locked {
                Launcher::locked(size)
            } else {
                Launcher::new(size)
            };
            let prefix = if locked {
                "launcher-locked"
            } else {
                "launcher"
            };
            let path = directory.join(format!("{prefix}-{}x{}.png", size[0], size[1]));
            // Feed every texture delta from the first frame, including the
            // logo and font atlas. An initial PNG is the actual initial UI.
            for index in 0..4 {
                let output = launcher.draw_to(Vec::new(), (index == 3).then_some(path.as_path()));
                if locked && index == 3 {
                    assert_whole_pattern_visible(&launcher.ctx, &output);
                }
            }
            let image = image::open(&path).unwrap();
            assert_eq!([image.width(), image.height()], size);
            if locked {
                let initial = launcher.draw(Vec::new());
                let bounds = assert_whole_pattern_visible(&launcher.ctx, &initial);
                let status_rect = painted_text_rect(&initial, "0/6 points sélectionnés");
                assert_complete_status_raster(&path, status_rect);
                launcher.tap_pattern(bounds, &[0, 3, 15]);
                let path =
                    directory.join(format!("launcher-locked-{}x{}-ready.png", size[0], size[1]));
                let output = launcher.draw_to(Vec::new(), Some(&path));
                assert_whole_pattern_with_status(&launcher.ctx, &output, "Schéma prêt à valider.");
                let status_rect = painted_text_rect(&output, "Schéma prêt à valider.");
                assert_complete_status_raster(&path, status_rect);
                let image = image::open(path).unwrap();
                assert_eq!([image.width(), image.height()], size);
            }
        }
        for (label, prefix) in [
            ("Créer un profil", "launcher-create"),
            ("Paramètres du profil", "launcher-settings"),
        ] {
            let mut launcher = Launcher::new(size);
            launcher.click_label(label);
            launcher.settle();
            let path = directory.join(format!("{prefix}-{}x{}.png", size[0], size[1]));
            launcher.draw_to(Vec::new(), Some(&path));
        }
    }
}

fn has_painted_label(output: &egui::FullOutput, label: &str) -> bool {
    fn contains(shape: &egui::Shape, label: &str) -> bool {
        match shape {
            egui::Shape::Text(text) => text.galley.job.text == label,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains(shape, label)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|shape| contains(&shape.shape, label))
}

#[test]
fn locked_profile_selection_and_back_use_real_keyboard_focus_and_erase_the_trace() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::new(size);
        let catalog = two_profiles(true);
        let locked = catalog.profiles[1].clone();
        launcher.manager.set_catalog(catalog);
        launcher.activate_with_keyboard(
            egui::Id::new(("profile_launcher_select", locked.id.as_str())),
            egui::Key::Space,
        );
        let selection = launcher.settle();
        assert!(launcher.manager.launcher_is_selecting());
        assert!(!has_painted_label(&selection, "Effacer"));
        assert!(!has_painted_label(&selection, "Démarrer"));
        assert!(launcher.manager.action.is_none());
        launcher.click_label("Paramètres du profil");
        assert!(
            launcher.manager.launcher_is_selecting(),
            "Locked settings must stay disabled"
        );
        launcher.click_label("Déverrouiller");
        assert!(
            launcher.manager.action.is_none(),
            "Opening the grid must not submit Unlock"
        );
        let output = launcher.settle();
        painted_text_rect(&output, &locked.name);
        let bounds = assert_whole_pattern_visible(&launcher.ctx, &output);
        launcher.tap_pattern(bounds, &[0, 3, 15]);
        let ready = launcher.settle();
        assert_whole_pattern_with_status(&launcher.ctx, &ready, "Schéma prêt à valider.");
        launcher.activate_with_keyboard(egui::Id::new("profile_launcher_back"), egui::Key::Enter);
        assert!(launcher.manager.launcher_is_selecting());
        assert!(launcher.manager.action.is_none());
        launcher.click_label("Déverrouiller");
        let reopened = launcher.settle();
        assert_whole_pattern_visible(&launcher.ctx, &reopened);
        assert!(!has_painted_label(&reopened, "Schéma prêt à valider."));
        launcher.click_label("Déverrouiller");
        assert!(
            launcher.manager.action.is_none(),
            "An erased secret must never be submitted"
        );
    }
}

struct PatternProfileUi {
    ctx: egui::Context,
    manager: ProfileManager,
    time: f64,
    size: [u32; 2],
    preview: crate::preview::PreviewRenderer,
}
impl PatternProfileUi {
    fn new(locked: bool) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::set_reduced_motion(&ctx, true);
        let mut catalog = catalog();
        catalog.profiles[0].locked = locked;
        if locked {
            catalog.profiles[0].protection =
                genez_application::profiles::ProfileProtection::Pattern;
            catalog.profiles[0].name = "Profil protégé".into();
        }
        let mut manager = ProfileManager::default();
        manager.set_catalog(catalog);
        Self {
            ctx,
            manager,
            time: 0.0,
            size: [320, 1400],
            preview: crate::preview::PreviewRenderer::default(),
        }
    }
    fn draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.draw_to(events, None)
    }
    fn draw_to(
        &mut self,
        events: Vec<egui::Event>,
        path: Option<&std::path::Path>,
    ) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(self.size[0] as f32, self.size[1] as f32),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| self.manager.show(ui, true));
            },
        );
        self.preview
            .write(&self.ctx, output.clone(), self.size, path)
            .unwrap();
        output
    }
    fn settle(&mut self) -> egui::FullOutput {
        for _ in 0..3 {
            self.draw(vec![]);
        }
        self.draw(vec![])
    }
    fn click_label(&mut self, label: &str) {
        let output = self.settle();
        let point = painted_text_rect(&output, label).center();
        self.draw(vec![egui::Event::PointerMoved(point), pointer(point, true)]);
        self.draw(vec![
            egui::Event::PointerMoved(point),
            pointer(point, false),
        ]);
    }
    fn replace_text(&mut self, id: &str, value: &str) {
        self.settle();
        let point = self
            .ctx
            .read_response(egui::Id::new(id))
            .unwrap()
            .rect
            .center();
        self.draw(vec![egui::Event::PointerMoved(point), pointer(point, true)]);
        self.draw(vec![pointer(point, false)]);
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let mut events = key_events(egui::Key::A);
        for event in &mut events {
            if let egui::Event::Key {
                modifiers: event_modifiers,
                ..
            } = event
            {
                *event_modifiers = modifiers;
            }
        }
        events.push(egui::Event::Text(value.into()));
        self.draw(events);
    }
    fn trace(&mut self, salt: &str, nodes: [usize; 3]) {
        self.settle();
        let rect = self
            .ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new(("pattern_bounds", salt))))
            .unwrap();
        assert_eq!(
            rect.width(),
            256.0,
            "Pattern remains bounded in a 320-point module"
        );
        let center = |index: usize| {
            rect.min
                + egui::vec2(
                    22.0 + (index % 4) as f32 * (rect.width() - 44.0) / 3.0,
                    22.0 + (index / 4) as f32 * (rect.height() - 44.0) / 3.0,
                )
        };
        let first = center(nodes[0]);
        let last = center(nodes[2]);
        self.draw(vec![
            egui::Event::PointerMoved(first),
            pointer(first, true),
            egui::Event::PointerMoved(center(nodes[1])),
            egui::Event::PointerMoved(last),
            pointer(last, false),
        ]);
    }
    fn begin_protection(&mut self) {
        self.click_label("Chiffrement XGEN v7");
        self.click_label("Configurer un schéma");
    }
}

#[test]
fn embedded_profile_deletion_cancels_in_place_preserves_draft_and_confirms_stable_id() {
    for size in [[320, 520], [540, 620]] {
        let mut ui = PatternProfileUi::new(false);
        let catalog = three_profiles_for_deletion();
        let selected = catalog.profiles[1].clone();
        ui.manager.set_catalog(catalog);
        ui.replace_text("profile_name", "Nom édité");
        ui.click_label("Supprimer ce profil…");
        ui.size = size;
        let output = ui.settle();
        for label in [
            "Supprimer ce profil ?",
            "Cette action est définitive.",
            &selected.name,
        ] {
            painted_text_rect(&output, label);
        }
        assert!(!has_painted_label(&output, "Nom du profil"));
        assert!(!has_painted_label(&output, "Nom édité"));
        assert_eq!(
            ui.ctx.memory(|memory| memory.focused()),
            Some(egui::Id::new("profile_delete_cancel"))
        );
        for (label, height) in [("Annuler", 44.0), ("Supprimer définitivement", 52.0)] {
            let target = button_surface_rect(&output, label);
            assert!(target.height() >= height - 0.5);
            assert!(
                ui.ctx.screen_rect().contains_rect(target),
                "Integrated panel {size:?}: {label}"
            );
        }
        assert!(ui.manager.action.is_none());
        if let Some(directory) = std::env::var_os("GENEZ_PROFILES_CAPTURE_DIR") {
            let path = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&path).unwrap();
            ui.draw_to(
                Vec::new(),
                Some(&path.join(format!("profile-panel-delete-{}x{}.png", size[0], size[1]))),
            );
        }
        ui.click_label("Annuler");
        assert!(ui.manager.action.is_none());
        // Restore the complete editor fixture to inspect the actual editable
        // value, rather than infer preservation from an unchanged catalogue.
        ui.size = [320, 1400];
        let restored = ui.settle();
        painted_text_rect(&restored, "Nom édité");
        assert!(!has_painted_label(&restored, "Supprimer ce profil ?"));
        ui.click_label("Supprimer ce profil…");
        ui.size = size;
        let confirmation = ui.settle();
        painted_text_rect(&confirmation, &selected.name);
        ui.click_label("Supprimer définitivement");
        match ui.manager.action.take() {
            Some(crate::profile_service::Command::Delete { id }) => assert_eq!(id, selected.id),
            _ => panic!(
                "The integrated confirmation must delete the registered id without saving its draft"
            ),
        }
        assert!(ui.manager.busy);
    }
}

#[test]
fn real_visible_trace_unlocks_by_canonical_indices_without_launching() {
    let mut ui = PatternProfileUi::new(true);
    ui.trace("profile_unlock", [0, 3, 15]);
    ui.click_label("Déverrouiller");
    match ui.manager.action.take().expect("Unlock must be queued") {
        crate::profile_service::Command::Unlock { id, secret } => {
            assert_eq!(id, catalog().default_profile);
            assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
        }
        _ => panic!("A locked profile may only enqueue Unlock"),
    }
    assert!(ui.manager.busy);
}

#[test]
fn profile_panel_can_conceal_before_entry_without_changing_the_pattern() {
    for width in [192, 320] {
        let mut panel = PatternProfileUi::new(true);
        panel.size = [width, 640];
        let initial = panel.settle();
        let bounds = assert_whole_pattern_visible(&panel.ctx, &initial);
        let eye = panel
            .ctx
            .read_response(egui::Id::new("profile_trace_visibility"))
            .unwrap();
        assert!(panel.ctx.screen_rect().contains_rect(eye.rect));
        assert!(eye.interact_rect.width() >= 44.0 && eye.interact_rect.height() >= 44.0);
        let center = eye.rect.center();
        panel.draw(vec![
            egui::Event::PointerMoved(center),
            pointer(center, true),
        ]);
        panel.draw(vec![pointer(center, false)]);
        let order = [0, 3, 15];
        for index in order {
            let pos = pattern_node(bounds, index);
            panel.draw(vec![egui::Event::PointerMoved(pos), pointer(pos, true)]);
            panel.draw(vec![pointer(pos, false)]);
        }
        let hidden = panel.settle();
        assert_whole_pattern_with_status(&panel.ctx, &hidden, "Schéma prêt · 7 points");
        assert!(panel.manager.action.is_none());
        panel.click_label("Déverrouiller");
        match panel.manager.action.take() {
            Some(crate::profile_service::Command::Unlock { secret, .. }) => {
                assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15])
            }
            _ => panic!("The panel should submit a concealed pattern on explicit validation"),
        }
    }
}

#[test]
fn compact_unlock_uses_the_selected_profiles_authenticated_input_version() {
    use genez_application::profiles::ProfilePatternInput;
    for mode in [
        ProfilePatternInput::LegacyPixels,
        ProfilePatternInput::NormalizedGrid,
    ] {
        let mut ui = PatternProfileUi::new(true);
        let mut profile_catalog = locked_catalog();
        profile_catalog.profiles[0].pattern_input = mode;
        ui.manager.set_catalog(profile_catalog);
        ui.size = [192, 1400];
        let initial = ui.settle();
        let (bounds, clip) = pattern_geometry(&ui.ctx, &initial, "profile_unlock");
        assert_eq!(bounds.width(), 176.0);
        assert!(clip.contains_rect(bounds));
        let first = pattern_node(bounds, 0);
        let middle = pattern_node(bounds, 7);
        let last = pattern_node(bounds, 15);
        ui.draw(vec![egui::Event::PointerMoved(first), pointer(first, true)]);
        ui.draw(vec![egui::Event::PointerMoved(middle)]);
        ui.draw(vec![egui::Event::PointerMoved(last)]);
        let released = ui.draw(vec![pointer(last, false)]);
        if mode == ProfilePatternInput::LegacyPixels {
            assert!(has_painted_label(&released, "Schéma prêt à valider."));
            ui.click_label("Déverrouiller");
            match ui
                .manager
                .action
                .take()
                .expect("The historical gesture must remain accepted")
            {
                crate::profile_service::Command::Unlock { secret, .. } => {
                    assert_eq!(secret.as_bytes(), &[0, 1, 6, 7, 11, 15]);
                }
                _ => panic!("Historical entry must only queue Unlock"),
            }
        } else {
            assert!(has_painted_label(&released, "4/6 points sélectionnés"));
            ui.click_label("Déverrouiller");
            assert!(
                ui.manager.action.is_none(),
                "Normalized entry must not retry historical recognition"
            );
        }
    }
}

#[test]
fn real_double_entry_protects_the_current_draft_and_keeps_default_identity() {
    let mut ui = PatternProfileUi::new(false);
    let mut previous = catalog();
    previous.profiles[0].pattern_input =
        genez_application::profiles::ProfilePatternInput::LegacyPixels;
    ui.manager.set_catalog(previous);
    ui.begin_protection();
    ui.trace("profile_protection", [0, 3, 15]);
    ui.click_label("Continuer");
    assert!(
        ui.manager.action.is_none(),
        "First entry must not modify protection"
    );
    ui.trace("profile_protection", [0, 3, 15]);
    ui.click_label("Confirmer le schéma");
    match ui
        .manager
        .action
        .take()
        .expect("Protection must be queued after confirmation")
    {
        crate::profile_service::Command::Protect {
            profile,
            default,
            secret,
        } => {
            assert!(default);
            assert_eq!(
                profile.protection,
                genez_application::profiles::ProfileProtection::Pattern
            );
            assert_eq!(profile.settings, catalog().profiles[0].settings);
            assert_eq!(
                profile.pattern_input,
                genez_application::profiles::ProfilePatternInput::NormalizedGrid
            );
            assert_eq!(secret.unwrap().as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
        }
        _ => panic!("Confirmation must save through Protect, without launching"),
    }
}

#[test]
fn launcher_pattern_settings_reaches_both_entries_and_cancels_or_submits_explicitly() {
    let directory = std::env::var_os("GENEZ_PROFILES_CAPTURE_DIR").map(std::path::PathBuf::from);
    if let Some(directory) = &directory {
        std::fs::create_dir_all(directory).unwrap();
    }
    for size in LAUNCHER_TEST_SIZES {
        for submit in [false, true] {
            let mut launcher = Launcher::new(size);
            launcher.click_label("Paramètres du profil");
            launcher.scroll_to_label("Chiffrement XGEN v7");
            launcher.click_label("Chiffrement XGEN v7");
            launcher.scroll_to_label("Configurer un schéma");
            launcher.click_label("Configurer un schéma");
            for (step, title, primary) in [
                ("creation", "Choisissez votre schéma", "Continuer"),
                (
                    "confirmation",
                    "Confirmez votre schéma",
                    "Confirmer le schéma",
                ),
            ] {
                let initial = launcher.settle();
                painted_text_rect(&initial, title);
                assert!(!has_painted_label(&initial, "Enregistrer"));
                let bounds = assert_whole_pattern_for(
                    &launcher.ctx,
                    &initial,
                    "profile_protection",
                    "0/6 points sélectionnés",
                );
                assert_launcher_pattern_centered(&launcher, bounds);
                for (label, minimum) in [
                    ("Effacer le tracé", 44.0),
                    ("Annuler le schéma", 44.0),
                    (primary, 52.0),
                ] {
                    let target = button_surface_rect(&initial, label);
                    assert!(target.height() >= minimum - 0.5);
                    assert!(
                        launcher.ctx.screen_rect().shrink(8.0).contains_rect(target),
                        "The real launcher must keep {label:?} reachable at {size:?}: {target:?}"
                    );
                }
                launcher.click_label(primary);
                assert!(
                    launcher.manager.action.is_none(),
                    "An incomplete entry must not submit protection"
                );
                let first = pattern_node(bounds, 0);
                let across = pattern_node(bounds, 3);
                let last = pattern_node(bounds, 15);
                launcher.draw(vec![egui::Event::PointerMoved(first), pointer(first, true)]);
                launcher.draw(vec![egui::Event::PointerMoved(across)]);
                launcher.draw(vec![egui::Event::PointerMoved(last)]);
                let ready = launcher.draw(vec![pointer(last, false)]);
                assert_eq!(
                    pattern_geometry(&launcher.ctx, &ready, "profile_protection").0,
                    bounds,
                    "The gesture must not move between physical input frames"
                );
                assert_whole_pattern_for(
                    &launcher.ctx,
                    &ready,
                    "profile_protection",
                    "Schéma prêt à valider.",
                );
                assert_launcher_pattern_centered(&launcher, bounds);
                if !submit {
                    let path = directory.as_ref().map(|directory| {
                        directory.join(format!(
                            "launcher-pattern-{step}-{}x{}.png",
                            size[0], size[1]
                        ))
                    });
                    launcher.draw_to(Vec::new(), path.as_deref());
                }
                if step == "creation" {
                    launcher.click_label(primary);
                    assert!(
                        launcher.manager.action.is_none(),
                        "Only the second entry may modify protection"
                    );
                }
            }
            if submit {
                launcher.click_label("Confirmer le schéma");
                match launcher
                    .manager
                    .action
                    .take()
                    .expect("The second real entry must submit Protect")
                {
                    crate::profile_service::Command::Protect {
                        profile,
                        default,
                        secret,
                    } => {
                        assert_eq!(profile.id, catalog().default_profile);
                        assert_eq!(profile.settings, catalog().profiles[0].settings);
                        assert_eq!(
                            profile.protection,
                            genez_application::profiles::ProfileProtection::Pattern
                        );
                        assert!(default);
                        assert_eq!(secret.unwrap().as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
                    }
                    _ => panic!("Confirmation must not launch or perform an ordinary Save"),
                }
                assert!(launcher.manager.busy);
                assert!(
                    !launcher.manager.has_sensitive_visual_input(),
                    "Queued protection must clear both visible entries"
                );
            } else {
                launcher.click_label("Annuler le schéma");
                assert!(launcher.manager.action.is_none());
                assert!(
                    !launcher.manager.has_sensitive_visual_input(),
                    "Cancellation must clear both the first entry and the confirmation trace"
                );
                launcher.scroll_to_label("Configurer un schéma");
                launcher.click_label("Configurer un schéma");
                let restarted = launcher.settle();
                painted_text_rect(&restarted, "Choisissez votre schéma");
                assert_whole_pattern_for(
                    &launcher.ctx,
                    &restarted,
                    "profile_protection",
                    "0/6 points sélectionnés",
                );
                launcher.click_label("Continuer");
                assert!(
                    launcher.manager.action.is_none(),
                    "Reopening must not retain a ready confirmation"
                );
            }
        }
    }
}

#[test]
fn visible_pattern_setup_exposes_two_steps_and_keeps_compact_actions_reachable() {
    let directory = std::env::var_os("GENEZ_PROFILES_CAPTURE_DIR").map(std::path::PathBuf::from);
    if let Some(directory) = &directory {
        std::fs::create_dir_all(directory).unwrap();
    }
    for size in LAUNCHER_TEST_SIZES {
        let mut ui = PatternProfileUi::new(false);
        ui.begin_protection();
        // Resize the actual editor while it is open; no internal scroll state
        // or pattern points are injected by this fixture.
        ui.size = size;
        let initial = ui.settle();
        assert!(has_painted_label(&initial, "Étape 1 sur 2 · Création"));
        assert!(!has_painted_label(&initial, "Sécurité et identité"));
        assert!(!has_painted_label(&initial, "Enregistrer et relancer"));
        assert!(ui.manager.has_sensitive_visual_input());
        for (label, minimum) in [
            ("Effacer le tracé", 44.0),
            ("Annuler le schéma", 44.0),
            ("Continuer", 52.0),
        ] {
            let target = button_surface_rect(&initial, label);
            assert!(target.height() >= minimum - 0.5);
            assert!(
                ui.ctx.screen_rect().shrink(4.0).contains_rect(target),
                "Compact action {label:?}: {target:?}"
            );
        }
        ui.click_label("Continuer");
        assert!(
            ui.manager.action.is_none(),
            "An incomplete first entry cannot submit"
        );

        let settled = ui.settle();
        let (bounds, clip) = pattern_geometry(&ui.ctx, &settled, "profile_protection");
        assert!(
            clip.contains_rect(bounds),
            "The complete gesture must fit at {size:?}: {bounds:?} in {clip:?}"
        );
        let first = pattern_node(bounds, 0);
        let across = pattern_node(bounds, 3);
        let last = pattern_node(bounds, 15);
        ui.draw(vec![egui::Event::PointerMoved(first), pointer(first, true)]);
        let drawing_path = directory.as_ref().map(|directory| {
            directory.join(format!("pattern-setup-drawing-{}x{}.png", size[0], size[1]))
        });
        let drawing = ui.draw_to(
            vec![egui::Event::PointerMoved(across)],
            drawing_path.as_deref(),
        );
        assert!(has_painted_label(&drawing, "4/6 points sélectionnés"));
        assert!(ui.manager.action.is_none());
        ui.draw(vec![egui::Event::PointerMoved(last)]);
        let ready_path = directory.as_ref().map(|directory| {
            directory.join(format!("pattern-setup-ready-{}x{}.png", size[0], size[1]))
        });
        let ready = ui.draw_to(vec![pointer(last, false)], ready_path.as_deref());
        assert!(has_painted_label(&ready, "Schéma prêt à valider."));
        let ready_status = painted_text_rect(&ready, "Schéma prêt à valider.");
        let drawing_status = painted_text_rect(&drawing, "4/6 points sélectionnés");
        if let Some(path) = &ready_path {
            assert_complete_status_raster(path, ready_status);
        }
        if let Some(path) = &drawing_path {
            assert_complete_status_raster(path, drawing_status);
        }
        assert_eq!(
            pattern_geometry(&ui.ctx, &ready, "profile_protection").0,
            bounds,
            "The selected-count status must not move the physical gesture"
        );
        ui.click_label("Continuer");
        let confirmation_path = directory.as_ref().map(|directory| {
            directory.join(format!(
                "pattern-setup-confirmation-{}x{}.png",
                size[0], size[1]
            ))
        });
        let confirmation = ui.draw_to(Vec::new(), confirmation_path.as_deref());
        assert!(has_painted_label(
            &confirmation,
            "Étape 2 sur 2 · Confirmation"
        ));
        assert!(has_painted_label(&confirmation, "0/6 points sélectionnés"));
        assert!(
            ui.manager.action.is_none(),
            "Only confirmation may enqueue Protect"
        );
        ui.click_label("Annuler le schéma");
        let cancelled = ui.settle();
        assert!(!ui.manager.has_sensitive_visual_input());
        assert!(!has_painted_label(
            &cancelled,
            "Étape 2 sur 2 · Confirmation"
        ));
        assert!(ui.manager.action.is_none());
    }
}

#[test]
fn submitted_visible_unlock_is_erased_while_the_real_worker_is_pending() {
    let mut ui = PatternProfileUi::new(true);
    ui.trace("profile_unlock", [0, 3, 15]);
    let before = ui.settle();
    assert!(has_painted_label(&before, "Schéma prêt à valider."));
    ui.click_label("Déverrouiller");
    let pending = ui.settle();
    assert!(ui.manager.busy);
    assert!(has_painted_label(&pending, "Déverrouillage du profil…"));
    assert!(has_painted_label(&pending, "0/6 points sélectionnés"));
    assert!(!has_painted_label(&pending, "Schéma prêt à valider."));
    match ui
        .manager
        .action
        .take()
        .expect("The worker owns the submitted secret")
    {
        crate::profile_service::Command::Unlock { secret, .. } => {
            assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
        }
        _ => panic!("Unlock must not save or launch the profile"),
    }
    // A failed worker result restores editable input, with no previous trace.
    ui.manager.busy = false;
    ui.manager.error = Some("Schéma incorrect. Réessayez.".into());
    let failed = ui.settle();
    assert!(has_painted_label(&failed, "Schéma incorrect. Réessayez."));
    assert!(!has_painted_label(&failed, "Schéma prêt à valider."));
    assert!(ui.manager.action.is_none());
}

#[test]
fn mismatched_confirmation_and_module_close_never_enqueue_protection() {
    let mut ui = PatternProfileUi::new(false);
    ui.begin_protection();
    ui.trace("profile_protection", [0, 3, 15]);
    ui.click_label("Continuer");
    ui.trace("profile_protection", [12, 15, 3]);
    ui.click_label("Confirmer le schéma");
    assert!(ui.manager.action.is_none());
    assert!(has_painted_label(
        &ui.settle(),
        "Les deux schémas diffèrent. Recommencez la première saisie."
    ));
    ui.manager.clear_sensitive_input();
    let output = ui.settle();
    assert!(has_painted_label(&output, "Configurer un schéma"));
    assert!(!has_painted_label(&output, "Confirmez votre schéma"));
    assert!(!has_painted_label(&output, "Schéma prêt à valider."));
    assert!(ui.manager.action.is_none());
}

#[test]
fn creating_an_isolated_profile_from_a_locked_selection_never_unlocks_it() {
    let mut ui = PatternProfileUi::new(true);
    ui.click_label("Créer un profil");
    ui.click_label("Nom du nouveau profil");
    ui.draw(vec![egui::Event::Text("Profil distinct".into())]);
    ui.click_label("Créer");
    match ui
        .manager
        .action
        .take()
        .expect("Creation must remain available")
    {
        crate::profile_service::Command::Create(name) => assert_eq!(name, "Profil distinct"),
        _ => panic!(
            "Creating an independent profile must not save, unlock or launch the protected one"
        ),
    }
    let protected = &ui.manager.catalog.as_ref().unwrap().profiles[0];
    assert!(protected.locked);
    assert_eq!(
        protected.protection,
        genez_application::profiles::ProfileProtection::Pattern
    );
    let output = ui.settle();
    for label in [
        "Nom du profil",
        "Enregistrer",
        "Lancer Genez",
        "Sécurité et identité",
    ] {
        assert!(!has_painted_label(&output, label));
    }
}

#[path = "profiles_startup_tests.rs"]
mod startup_tests;

#[test]
fn reset_enrollment_requires_primary_then_two_matching_traces() {
    let mut ui = PatternProfileUi::new(false);
    let mut profiles = catalog();
    profiles.profiles[0].protection = genez_application::profiles::ProfileProtection::Pattern;
    let id = profiles.profiles[0].id.clone();
    ui.manager.set_catalog(profiles);
    ui.click_label("Chiffrement XGEN v7");
    ui.click_label("Configurer l’effacement global");
    ui.trace("profile_protection", [0, 3, 15]);
    ui.click_label("Continuer");
    assert!(ui.manager.action.is_none());
    ui.trace("profile_protection", [0, 12, 15]);
    ui.click_label("Continuer");
    assert!(ui.manager.action.is_none());
    ui.trace("profile_protection", [0, 12, 15]);
    ui.click_label("Confirmer le schéma");
    let Some(crate::profile_service::Command::ConfigureReset {
        proofs,
        pattern: Some(reset),
    }) = ui.manager.action.take()
    else {
        panic!("missing reset command");
    };
    assert_eq!(proofs.len(), 1);
    assert_eq!(proofs[0].0, id);
    assert_eq!(proofs[0].1.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
    assert_eq!(reset.as_bytes(), &[0, 4, 8, 12, 13, 14, 15]);
}

#[test]
fn masked_phrase_enrollment_rejects_mismatches_and_only_submits_matching_entries() {
    use genez_application::profiles::ProfileProtection;
    const PHRASE: &str = "Rosée sur les rochers 16";
    let mut ui = PatternProfileUi::new(false);
    ui.click_label("Chiffrement XGEN v7");
    ui.click_label("Choisir une phrase secrète");
    ui.replace_text("profile_protection_phrase", "court");
    ui.click_label("Continuer");
    assert!(ui.manager.action.is_none());
    ui.replace_text("profile_protection_phrase", PHRASE);
    assert!(!has_painted_label(&ui.settle(), PHRASE));
    ui.click_label("Continuer");
    assert!(ui.manager.has_pending_secret());
    ui.replace_text("profile_protection_phrase", "Rosée sur les rochers 17");
    ui.click_label("Confirmer la phrase");
    let retry = ui.settle();
    assert!(has_painted_label(
        &retry,
        "Les phrases diffèrent. Recommencez la première saisie."
    ));
    assert!(ui.manager.action.is_none());
    for label in ["Continuer", "Confirmer la phrase"] {
        ui.replace_text("profile_protection_phrase", PHRASE);
        ui.click_label(label);
    }
    let Some(crate::profile_service::Command::Protect {
        profile,
        secret: Some(secret),
        ..
    }) = ui.manager.action.take()
    else {
        panic!("missing phrase confirmation");
    };
    assert_eq!(profile.protection, ProfileProtection::Passphrase);
    assert_eq!(secret.protection(), profile.protection);
    assert!(secret.as_bytes() == PHRASE.as_bytes());
}

#[test]
fn launcher_unlocks_with_a_masked_phrase_and_discards_cancelled_input() {
    use genez_application::profiles::ProfileProtection;
    const PHRASE: &str = "rivière fraîche au matin 3";
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::new(size);
        let mut profiles = locked_catalog();
        profiles.profiles[0].protection = ProfileProtection::Passphrase;
        launcher.manager.set_catalog(profiles);
        launcher.click_label("Déverrouiller");
        launcher.settle();
        assert!(!launcher.manager.has_pending_secret());
        let typed = launcher.draw(vec![egui::Event::Text(PHRASE.into())]);
        assert!(launcher.manager.has_pending_secret());
        assert!(!has_painted_label(&typed, PHRASE));
        painted_text_rect(&typed, "Phrase secrète");
        assert!(launcher.manager.has_sensitive_visual_input());
        launcher.draw(key_events(egui::Key::Escape));
        assert!(!launcher.manager.has_pending_secret());
        assert!(launcher.manager.launcher_is_selecting());
        launcher.click_label("Déverrouiller");
        launcher.settle();
        launcher.draw(key_events(egui::Key::Enter));
        assert!(launcher.manager.action.is_none());
        launcher.click_id(egui::Id::new("profile_unlock_phrase"));
        launcher.draw(vec![egui::Event::Paste(PHRASE.into())]);
        launcher.click_label("Déverrouiller");
        let Some(crate::profile_service::Command::Unlock { secret, .. }) =
            launcher.manager.action.take()
        else {
            panic!("missing unlock after paste at {size:?}");
        };
        assert_eq!(secret.protection(), ProfileProtection::Passphrase);
        assert!(secret.as_bytes() == PHRASE.as_bytes());
    }
}

#[test]
fn mixed_reset_enrollment_uses_the_selected_credential_for_every_proof() {
    use genez_application::profiles::ProfileProtection;
    let mut ui = PatternProfileUi::new(false);
    let mut profiles = two_profiles(false);
    profiles.profiles[0].protection = ProfileProtection::Pattern;
    profiles.profiles[1].protection = ProfileProtection::Passphrase;
    profiles.default_profile = profiles.profiles[0].id.clone();
    // Load both profiles at startup. Adding a profile to an existing catalog
    // selects the newly created profile instead of the default.
    ui.manager = ProfileManager::default();
    ui.manager.set_catalog(profiles);
    ui.click_label("Chiffrement XGEN v7");
    ui.click_label("Configurer l’effacement global");
    ui.trace("profile_protection", [0, 3, 15]);
    ui.click_label("Continuer");
    assert!(ui.manager.has_pending_secret());
    ui.replace_text("profile_protection_phrase", "vent sur une dune claire");
    ui.click_label("Continuer");
    for label in ["Continuer", "Confirmer le schéma"] {
        ui.trace("profile_protection", [0, 12, 15]);
        ui.click_label(label);
    }
    let Some(crate::profile_service::Command::ConfigureReset {
        proofs,
        pattern: Some(trigger),
    }) = ui.manager.action.take()
    else {
        panic!("missing authenticated reset configuration");
    };
    assert_eq!(proofs.len(), 2);
    assert_eq!(proofs[0].1.protection(), ProfileProtection::Pattern);
    assert_eq!(proofs[1].1.protection(), ProfileProtection::Passphrase);
    assert_eq!(trigger.protection(), ProfileProtection::Pattern);
}

#[test]
fn launcher_language_preserves_profile_name_and_english_controls() {
    let mut launcher = Launcher::new([340, 560]);
    theme::set_language(&launcher.ctx, crate::i18n::Language::English);
    launcher.draw(vec![]);
    let dir = crate::branding::tests::capture_dir("GENEZ_LANGUAGE_CAPTURE_DIR");
    let output = launcher.draw_to(vec![], dir.map(|d| d.join("launcher-en.png")).as_deref());
    for label in ["Welcome", "Profil principal", "Start", "Profile settings"] {
        painted_text_rect(&output, label);
    }
}
