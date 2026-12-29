//! Exercise the real egui shell without starting a web process or making HTTP
//! requests. Optional exports use externally supplied Servo frames verbatim.
#[path = "shortcut_tests.rs"]
mod shortcut_tests;
#[path = "tab_tests.rs"]
mod tab_tests;

use super::{GenezApp, Panel, View};
use eframe::egui::{self, Key};
use genez_application::{
    Browser, FetchRequest, FetchResponse, NetworkPort, PageEvent, PageFrame, PageInput, PageOpen,
    PagePort, PointerAction, ScriptPort, SessionKey,
};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, Mutex},
};

const SIZES: [[u32; 2]; 4] = [[1024, 768], [1366, 768], [1519, 902], [1920, 1080]];
const SCALES: [f32; 3] = [1.0, 1.25, 2.0];
const PAGE_TOP: u32 = (crate::shell::TABS_HEIGHT + crate::shell::TOOLBAR_HEIGHT) as u32;
const RAIL_WIDTH: u32 = 56;
const FIXTURE_URL: &str = "https://example.test/page?private=not-a-security-claim";

#[path = "live_browser_tests.rs"]
mod live_browser_tests;

struct NoNetwork;

impl NetworkPort for NoNetwork {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
        Err("Minimal UI tests must not make network requests".into())
    }
}

struct NoScripts;

impl ScriptPort for NoScripts {
    fn execute(
        &self,
        _: &genez_script::ScriptInput,
        _: &AtomicBool,
    ) -> Result<genez_script::ScriptOutput, String> {
        Err("Minimal UI tests must not interpret web scripts".into())
    }
}

#[derive(Default)]
struct PageRecorder(Mutex<Vec<PageInput>>, Mutex<Vec<PageEvent>>);

impl PageRecorder {
    fn take(&self) -> Vec<PageInput> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl PagePort for PageRecorder {
    fn open(&self, _: PageOpen) -> Result<(), String> {
        Ok(())
    }

    fn input(&self, _: SessionKey, input: PageInput) -> Result<(), String> {
        self.0.lock().unwrap().push(input);
        Ok(())
    }

    fn close(&self, _: SessionKey) {}

    fn poll(&self) -> Vec<PageEvent> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }

    fn supports_wakeups(&self) -> bool {
        true
    }
}

fn page_size(size: [u32; 2]) -> [u32; 2] {
    [size[0] - RAIL_WIDTH, size[1] - PAGE_TOP]
}

fn fixture_app(
    ctx: &egui::Context,
    size: [u32; 2],
    supplied_frame: Option<Arc<PageFrame>>,
) -> (GenezApp, Arc<PageRecorder>) {
    let recorder = Arc::new(PageRecorder::default());
    let mut browser = Browser::with_page_runtime(
        Arc::new(NoNetwork),
        Arc::new(genez_engine::BrowserEngine::new()),
        Arc::new(NoScripts),
        recorder.clone(),
    )
    .unwrap();
    let [width, height] = page_size(size);
    let tab = &mut browser.tabs[0];
    tab.address = FIXTURE_URL.into();
    tab.title = "Local UI fixture".into();
    tab.live_page = true;
    tab.frame = Some(supplied_frame.unwrap_or_else(|| {
        Arc::new(PageFrame {
            width,
            height,
            rgba: [242, 243, 244, 255].repeat(width as usize * height as usize),
            revision: 1,
            damage: None,
        })
    }));
    let mut app = GenezApp::from_context(ctx, browser);
    app.sync_address();
    (app, recorder)
}

fn frame(
    app: &mut GenezApp,
    ctx: &egui::Context,
    size: [u32; 2],
    scale: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    frame_with_viewport(
        app,
        ctx,
        size,
        events,
        egui::ViewportInfo {
            native_pixels_per_point: Some(scale),
            ..Default::default()
        },
    )
}

fn frame_with_viewport(
    app: &mut GenezApp,
    ctx: &egui::Context,
    size: [u32; 2],
    events: Vec<egui::Event>,
    viewport: egui::ViewportInfo,
) -> egui::FullOutput {
    let modifiers = events
        .iter()
        .rev()
        .find_map(|event| match event {
            egui::Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        })
        .unwrap_or_default();
    let mut events = Some(events);
    let mut output: Option<egui::FullOutput> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let current = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0] as f32, size[1] as f32),
                )),
                focused: viewport.focused.unwrap_or(true),
                modifiers,
                // Repaints only consume the real worker completion. Never
                // replay a press, release, key or native resize serial.
                events: events.take().unwrap_or_default(),
                viewports: [(egui::ViewportId::ROOT, viewport.clone())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            |ctx| app.render(ctx),
        );
        if let Some(output) = &mut output {
            output.append(current);
        } else {
            output = Some(current);
        }
        if !app.live_renderer.has_pending_upload() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "The real CPU preparation worker must publish the fixture before shell pixel/input assertions"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    output.unwrap()
}

fn settle(app: &mut GenezApp, ctx: &egui::Context, size: [u32; 2], scale: f32) -> egui::FullOutput {
    for _ in 0..2 {
        let _ = frame(app, ctx, size, scale, Vec::new());
    }
    frame(app, ctx, size, scale, Vec::new())
}

fn click(app: &mut GenezApp, ctx: &egui::Context, size: [u32; 2], scale: f32, point: egui::Pos2) {
    for pressed in [true, false] {
        let _ = frame(
            app,
            ctx,
            size,
            scale,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

fn click_id(app: &mut GenezApp, ctx: &egui::Context, size: [u32; 2], scale: f32, id: &str) {
    let point = ctx
        .read_response(egui::Id::new(id))
        .unwrap_or_else(|| panic!("Missing control {id}"))
        .rect
        .center();
    click(app, ctx, size, scale, point);
}

fn key(
    app: &mut GenezApp,
    ctx: &egui::Context,
    size: [u32; 2],
    scale: f32,
    key: Key,
    modifiers: egui::Modifiers,
) -> egui::FullOutput {
    let output = frame(
        app,
        ctx,
        size,
        scale,
        vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }],
    );
    let _ = frame(
        app,
        ctx,
        size,
        scale,
        vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers,
        }],
    );
    output
}

fn page_rect(output: &egui::FullOutput) -> egui::Rect {
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Mesh(mesh) if mesh.vertices.len() == 4 => {
                let mut rect = egui::Rect::NOTHING;
                for vertex in &mesh.vertices {
                    rect.extend_with(vertex.pos);
                }
                // Until the compositor publishes a resized frame, the previous
                // texture is presented at 1:1 and clipped to the page viewport.
                Some(rect.intersect(clipped.clip_rect))
            }
            _ => None,
        })
        .max_by(|left, right| left.area().total_cmp(&right.area()))
        .expect("The native page image must be painted by the real LiveRenderer")
}

fn tool_rect(ctx: &egui::Context) -> egui::Rect {
    ctx.data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_tool_bounds")))
        .expect("The native tool publishes its stable layout bounds")
}

fn tool_paint_rect(ctx: &egui::Context) -> egui::Rect {
    ctx.data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_tool_paint_bounds")))
        .expect("The floating panel publishes its actual painted footprint, including shadow")
}

fn assert_same_rect(actual: egui::Rect, expected: egui::Rect, tolerance: f32) {
    assert!(
        actual.min.distance(expected.min) <= tolerance
            && actual.max.distance(expected.max) <= tolerance,
        "actual={actual:?}, expected={expected:?}, tolerance={tolerance}"
    );
}

fn rendered_text(output: &egui::FullOutput) -> String {
    fn append(shape: &egui::Shape, target: &mut String) {
        match shape {
            egui::Shape::Text(text) => {
                target.push_str(&text.galley.job.text);
                target.push('\n');
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    append(shape, target);
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        append(&clipped.shape, &mut text);
    }
    text
}

#[test]
fn root_scrollbar_preserves_the_page_in_all_three_tab_layouts() {
    use genez_application::TabPlacement;
    let size = SIZES[0];
    for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        app.tab_ui.layout.placement = placement;
        let mut preview = crate::preview::PreviewRenderer::default();
        let before = frame(&mut app, &ctx, size, 1., vec![]);
        preview.write(&ctx, before, size, None).unwrap();
        let (width, height) = recorder
            .take()
            .into_iter()
            .find_map(|input| match input {
                PageInput::Resize { width, height } => Some((width, height)),
                _ => None,
            })
            .unwrap();
        let mut rgba = [255; 4].repeat((width * height) as usize);
        let (pixels, _) = rgba.as_chunks_mut::<4>();
        pixels[(width * height / 2) as usize..].fill([21, 27, 34, 255]);
        app.browser.tabs[0].frame = Some(Arc::new(PageFrame {
            width,
            height,
            rgba,
            revision: 2,
            damage: None,
        }));
        let without = frame(&mut app, &ctx, size, 1., vec![]);
        let page = page_rect(&without);
        preview.write(&ctx, without, size, None).unwrap();
        app.browser.tabs[0].root_scroll = Some(genez_domain::interaction::RootScroll {
            position: 0.5,
            visible: 0.25,
        });
        let with = frame(&mut app, &ctx, size, 1., vec![]);
        assert_eq!(page_rect(&with), page);
        let thumb = with
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if r.rect.width() == 6. && r.rect.height() > 32. => {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("visible thumb");
        assert!(page.contains_rect(thumb) && page.right() - thumb.center().x <= 16.);
        let capture = std::env::var_os("GENEZ_SCROLLBAR_PREVIEW_DIR")
            .map(|dir| PathBuf::from(dir).join(format!("{placement:?}.png").to_ascii_lowercase()));
        preview.write(&ctx, with, size, capture.as_deref()).unwrap();
        let track = egui::pos2(thumb.center().x, page.bottom() - 44.);
        click(&mut app, &ctx, size, 1., track);
        assert!(matches!(
            recorder.take().as_slice(),
            [PageInput::SeekRoot { position: 1. }]
        ));
    }
}

#[test]
fn minimal_shell_keeps_the_full_page_viewport_at_required_sizes_and_hidpi() {
    assert_eq!(crate::shell::TABS_HEIGHT, 34.0);
    assert_eq!(crate::shell::TOOLBAR_HEIGHT, 32.0);
    assert_eq!(crate::shell::RAIL_WIDTH, 56.0);
    for size in SIZES {
        for scale in SCALES {
            let ctx = egui::Context::default();
            let (mut app, recorder) = fixture_app(&ctx, size, None);
            let output = settle(&mut app, &ctx, size, scale);
            assert!(app.panel.is_none(), "No tool opens on ordinary navigation");
            let expected = egui::Rect::from_min_max(
                egui::pos2(RAIL_WIDTH as f32, PAGE_TOP as f32),
                egui::pos2(size[0] as f32, size[1] as f32),
            );
            assert_same_rect(page_rect(&output), expected, 1.0 / scale);
            let [width, height] = page_size(size);
            assert!(recorder.take().iter().any(|input| matches!(
                input,
                PageInput::Resize { width: w, height: h } if *w == width && *h == height
            )));
            let surface = ctx
                .read_response(egui::Id::new("address_surface"))
                .expect("Address surface")
                .rect;
            assert!((surface.height() - 27.6).abs() < 0.01);
            for id in [
                "genez_back",
                "genez_forward",
                "genez_reload",
                "address_lock",
                "address_favorite",
                "genez_downloads",
                "address_security",
                "genez_menu",
            ] {
                let rect = ctx
                    .read_response(egui::Id::new(id))
                    .unwrap_or_else(|| panic!("Missing toolbar control {id}"))
                    .rect;
                assert!((rect.center().y - surface.center().y).abs() <= 1.0 / scale);
                assert!(rect.left() >= 0.0 && rect.right() <= size[0] as f32);
                assert!(
                    (rect.width() - 27.6).abs() < 0.01 && (rect.height() - 27.6).abs() < 0.01,
                    "Unexpected toolbar target {id}: {rect:?}"
                );
            }
        }
    }
}

fn commit_document(app: &mut GenezApp, recorder: &PageRecorder, url: &str) {
    let key = app.browser.current_session_key().unwrap();
    recorder.1.lock().unwrap().extend([
        PageEvent::DocumentStarted { key },
        PageEvent::LocationCommitted {
            key,
            url: url.into(),
        },
        PageEvent::Load {
            key,
            complete: true,
        },
    ]);
    app.browser.poll();
}

#[test]
fn genspeak_home_is_bound_to_a_single_explicit_public_navigation() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, SIZES[0], None);
    let root = "https://genspeak.ogen-technologies.com/";
    let form = "https://genspeak.ogen-technologies.com/canal";
    app.navigate("genspeak.ogen-technologies.com");
    assert!(app.shows_genspeak());
    assert!(!app.take_genspeak_home());
    commit_document(&mut app, &recorder, form);
    assert!(app.take_genspeak_home());
    assert!(!app.take_genspeak_home());

    // History and page-initiated transitions can show the native button only.
    app.browser.navigate(root).unwrap();
    commit_document(&mut app, &recorder, root);
    assert!(app.shows_genspeak());
    assert!(!app.take_genspeak_home());
    app.navigate(root);
    commit_document(
        &mut app,
        &recorder,
        "https://genspeak.ogen-technologies.com.evil.test/",
    );
    assert!(!app.take_genspeak_home());
    assert!(!app.shows_genspeak());
    app.navigate(root);
    commit_document(&mut app, &recorder, &format!("{form}#invite"));
    assert!(!app.take_genspeak_home());
    app.navigate(root);
    app.browser.stop();
    assert!(!app.take_genspeak_home());
    app.navigate(root);
    app.new_tab();
    assert!(!app.take_genspeak_home());
}

#[test]
#[cfg(not(feature = "production"))]
fn genspeak_invitation_requires_a_native_click_and_respects_the_route() {
    let ctx = egui::Context::default();
    let size = SIZES[0];
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    let invitation = "https://genspeak.ogen-technologies.com/canal?room=demo#invite";
    app.navigate(invitation);
    assert_eq!(app.address, "https://genspeak.ogen-technologies.com/");
    assert_eq!(app.browser.active().unwrap().address, app.address);
    commit_document(
        &mut app,
        &recorder,
        "https://genspeak.ogen-technologies.com/canal",
    );
    assert!(!app.take_genspeak_home());
    let output = settle(&mut app, &ctx, size, 1.);
    assert!(rendered_text(&output).contains("Ouvrir GenSpeak"));
    assert!(rendered_text(&output).contains("invitation privée"));
    assert!(!rendered_text(&output).contains("#invite"));
    assert_eq!(app.pending_invitation().unwrap().as_str(), invitation);
    let browse = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Consulter sans appels" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap();
    recorder.take();
    click(&mut app, &ctx, size, 1., browse);
    assert!(!app.shows_genspeak());
    assert!(app.pending_invitation().is_none());
    assert!(!recorder
        .take()
        .iter()
        .any(|e| matches!(e, PageInput::Mouse { .. })));
    commit_document(
        &mut app,
        &recorder,
        "https://genspeak.ogen-technologies.com/canal",
    );
    assert!(app.shows_genspeak());
    assert!(!rendered_text(&settle(&mut app, &ctx, size, 1.)).contains("invitation privée"));
    app.browser.network.default_route = Some("unavailable".into());
    let text = rendered_text(&settle(&mut app, &ctx, size, 1.));
    assert!(!text.contains("Ouvrir GenSpeak"));
    assert!(text.contains("connexion directe"));
}

#[test]
#[cfg(not(feature = "production"))]
fn genspeak_explains_standard_preferences_and_never_approves_them_silently() {
    use genez_domain::security::{CookiePolicy, SecurityProfile, StoragePolicy};
    let ctx = egui::Context::default();
    let size = SIZES[0];
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    let form = "https://genspeak.ogen-technologies.com/canal";
    let settings = &mut app.browser.settings;
    settings.identity.languages = vec!["fr-CA".into(), "fr".into()];
    settings.user_agent = "Older profile".into();
    settings.cookies = CookiePolicy::RejectAll;
    settings.storage = StoragePolicy::RejectAll;
    settings.identity.hardware_concurrency = Some(2);
    settings.send_gpc = true;
    settings.javascript = false;
    assert_eq!(settings.profile, SecurityProfile::Standard);
    app.navigate(form);
    commit_document(&mut app, &recorder, form);
    let text = rendered_text(&settle(&mut app, &ctx, size, 1.));
    assert!(app.notice.is_none());
    for label in [
        "Autoriser cette session",
        "JavaScript",
        "cookies temporaires",
        "stockage Web temporaire",
        "processeurs",
        "Sec-GPC",
    ] {
        assert!(text.contains(label), "{label}");
    }
    assert!(!text.contains("nécessitent le profil Standard"));
    assert_eq!(app.browser.settings.storage, StoragePolicy::RejectAll);
    assert!(!app.browser.settings.javascript);

    // Neither the explicit consent action nor automatic launch may override
    // site restrictions, a non-direct route or a stronger global profile.
    let origin = "https://genspeak.ogen-technologies.com";
    app.site_rules.insert(
        origin.into(),
        crate::web_tools::SiteRules {
            block_auth: true,
            ..Default::default()
        },
    );
    let text = rendered_text(&settle(&mut app, &ctx, size, 1.));
    assert!(!text.contains("Autoriser cette session"));
    assert!(text.contains("Restrictions du site"));
    app.site_rules.clear();
    app.browser.network.default_route = Some("unavailable".into());
    let text = rendered_text(&settle(&mut app, &ctx, size, 1.));
    assert!(text.contains("route de cet onglet est indisponible"));
    assert!(!text.contains("Autoriser cette session"));
    app.browser.network.default_route = None;
    app.browser.settings.profile = SecurityProfile::Strict;
    let text = rendered_text(&settle(&mut app, &ctx, size, 1.));
    assert!(text.contains("profil Standard"));
    assert!(!text.contains("Autoriser cette session"));
}

#[test]
#[cfg(not(feature = "production"))]
fn media_confirmation_belongs_to_the_committed_document_and_direct_route() {
    let ctx = egui::Context::default();
    let size = SIZES[0];
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.browser.navigate(FIXTURE_URL).unwrap();
    let key = app.browser.current_session_key().unwrap();
    recorder.1.lock().unwrap().extend([
        PageEvent::LocationCommitted {
            key,
            url: FIXTURE_URL.into(),
        },
        PageEvent::Load {
            key,
            complete: true,
        },
    ]);
    settle(&mut app, &ctx, size, 1.);
    app.address = "https://draft.test/".into();
    click_id(&mut app, &ctx, size, 1., "genez_menu");
    let choose_calls = |app: &mut GenezApp| {
        let output = settle(app, &ctx, size, 1.);
        let point = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Appels et multimédia…" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Multimedia command in the native menu");
        click(app, &ctx, size, 1., point);
        rendered_text(&settle(app, &ctx, size, 1.))
    };
    let confirmation = choose_calls(&mut app);
    assert!(confirmation.contains("https://example.test\n"));
    assert!(confirmation.contains("Qt WebEngine"));
    app.browser.settings.identity.languages = vec!["fr-CA".into(), "en-GB".into()];
    assert!(!rendered_text(&settle(&mut app, &ctx, size, 1.)).contains("Qt WebEngine"));
    assert!(choose_calls(&mut app).contains("Qt WebEngine"));
    // Same renderer and URL, new document. Never reuse the previous approval.
    recorder.1.lock().unwrap().extend([
        PageEvent::DocumentStarted { key },
        PageEvent::LocationCommitted {
            key,
            url: FIXTURE_URL.into(),
        },
        PageEvent::Load {
            key,
            complete: true,
        },
    ]);
    assert!(!rendered_text(&settle(&mut app, &ctx, size, 1.)).contains("Qt WebEngine"));
    app.browser.network.default_route = Some("unavailable".into());
    assert!(!choose_calls(&mut app).contains("Qt WebEngine"));
}

#[test]
fn address_restriction_explains_the_active_policy_without_modifying_it() {
    use genez_domain::security::{SecurityProfile, SecuritySettings};
    let size = [1024, 768];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    let settings = SecuritySettings::for_servo(SecurityProfile::Balanced);
    app.browser.settings = settings.clone();
    app.security = crate::security_view::SecurityEditor::new(&settings);
    app.browser.tabs[0].zoom = 125;
    let page = settle(&mut app, &ctx, size, 1.25);
    let id = egui::Id::new("address_restriction");
    let badge = ctx.read_response(id).unwrap().rect;
    assert!(rendered_text(&page).contains("Lecture filtrée"));
    assert!(
        ctx.read_response(egui::Id::new("address_display"))
            .unwrap()
            .rect
            .right()
            < badge.left()
    );
    assert!(
        ctx.read_response(egui::Id::new("address_zoom"))
            .unwrap()
            .rect
            .left()
            > badge.right()
    );
    recorder.take();
    for keyboard in [false, true] {
        if keyboard {
            ctx.memory_mut(|memory| memory.request_focus(id));
            key(
                &mut app,
                &ctx,
                size,
                1.25,
                Key::Enter,
                egui::Modifiers::NONE,
            );
        } else {
            click_id(&mut app, &ctx, size, 1.25, "address_restriction");
        }
        assert!(app.panel == Some(Panel::Protection));
        let panel = settle(&mut app, &ctx, size, 1.25);
        assert_same_rect(page_rect(&panel), page_rect(&page), 0.1);
        assert!(rendered_text(&panel).contains("Ancien mode Équilibré"));
        key(
            &mut app,
            &ctx,
            size,
            1.25,
            Key::Escape,
            egui::Modifiers::NONE,
        );
        settle(&mut app, &ctx, size, 1.25);
        assert!(app.panel.is_none());
        assert_eq!(app.browser.settings, settings);
        assert_eq!(app.security.draft().unwrap(), settings);
    }
    assert!(!recorder.take().iter().any(|i| matches!(
        i,
        PageInput::Resize { .. }
            | PageInput::Pointer {
                action: PointerAction::Down,
                ..
            }
            | PageInput::Evaluate { .. }
    )));
}

#[test]
fn narrow_address_keeps_the_applied_mode_visible_from_the_shield() {
    use genez_domain::security::{SecurityProfile, SecuritySettings};
    let size = [610, 720];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    app.browser.settings = SecuritySettings::for_servo(SecurityProfile::Balanced);
    // The editor still holds a different draft.
    assert_eq!(app.security.settings.profile, SecurityProfile::Standard);
    let page = settle(&mut app, &ctx, size, 1.);
    assert!(!rendered_text(&page).contains("Lecture filtrée"));
    click_id(&mut app, &ctx, size, 1., "address_security");
    let popover = rendered_text(&settle(&mut app, &ctx, size, 1.));
    assert!(popover.contains("Profil de protection · Lecture filtrée"));
    assert!(popover.contains("formulaires POST"));
    assert!(app.panel == Some(Panel::Security));
}

#[test]
fn minimal_menu_and_security_are_overlays_without_resizing_or_replacing_page_pixels() {
    for (size, scale) in SIZES
        .into_iter()
        .flat_map(|size| SCALES.map(move |scale| (size, scale)))
    {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        let output = settle(&mut app, &ctx, size, scale);
        let original_rect = page_rect(&output);
        let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
        let original_uploads = app.live_renderer.upload_count();
        recorder.take();
        click_id(&mut app, &ctx, size, scale, "genez_menu");
        assert!(matches!(app.panel, Some(Panel::Menu)));
        let drawer = settle(&mut app, &ctx, size, scale);
        assert!((tool_rect(&ctx).width() - 352.0).abs() <= 1.0 / scale);
        assert_same_rect(page_rect(&drawer), original_rect, 0.1);
        key(
            &mut app,
            &ctx,
            size,
            scale,
            Key::Escape,
            egui::Modifiers::NONE,
        );
        assert!(app.panel.is_none());
        click_id(&mut app, &ctx, size, scale, "address_security");
        assert!(matches!(app.panel, Some(Panel::Security)));
        let security = settle(&mut app, &ctx, size, scale);
        assert!((tool_rect(&ctx).width() - 352.0).abs() <= 1.0 / scale);
        assert_same_rect(page_rect(&security), original_rect, 0.1);
        assert!(Arc::ptr_eq(
            &original_frame,
            app.browser.active().unwrap().frame.as_ref().unwrap()
        ));
        assert_eq!(app.live_renderer.upload_count(), original_uploads);
        assert!(!recorder
            .take()
            .iter()
            .any(|input| matches!(input, PageInput::Resize { .. } | PageInput::Evaluate { .. })));
        let text = rendered_text(&security).to_lowercase();
        assert!(text.contains("example.test"));
        assert!(
            text.contains("non évalué"),
            "Unknown TLS must be explicit: {text}"
        );
        for false_claim in [
            "certificat valide",
            "connexion sécurisée",
            "navigation sécurisée",
        ] {
            assert!(
                !text.contains(false_claim),
                "Unmeasured security claim: {false_claim}"
            );
        }
        click_id(&mut app, &ctx, size, scale, "rail_favorites");
        let module = settle(&mut app, &ctx, size, scale);
        assert!(app.panel == Some(Panel::Favorites));
        assert_left_module(&ctx, &module, original_rect, "Favoris");
        assert!((tool_rect(&ctx).width() - 384.0).abs() <= 1.0 / scale);
        assert!(Arc::ptr_eq(
            &original_frame,
            app.browser.active().unwrap().frame.as_ref().unwrap()
        ));
        assert_eq!(app.live_renderer.upload_count(), original_uploads);
        assert!(!recorder
            .take()
            .iter()
            .any(|input| matches!(input, PageInput::Resize { .. })));
    }
}

#[test]
fn dismissing_tools_with_escape_or_outside_click_does_not_click_or_type_into_the_page() {
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    // First establish that the same real input path can deliver a page click.
    click(&mut app, &ctx, size, 1.0, egui::pos2(700.0, 400.0));
    assert!(recorder.take().iter().any(|input| matches!(
        input,
        PageInput::Pointer {
            action: PointerAction::Down,
            ..
        }
    )));
    for close_with_escape in [true, false] {
        click_id(&mut app, &ctx, size, 1.0, "address_security");
        settle(&mut app, &ctx, size, 1.0);
        recorder.take();
        if close_with_escape {
            key(
                &mut app,
                &ctx,
                size,
                1.0,
                Key::Escape,
                egui::Modifiers::NONE,
            );
        } else {
            click(&mut app, &ctx, size, 1.0, egui::pos2(700.0, 400.0));
        }
        assert!(app.panel.is_none());
        assert!(!recorder.take().iter().any(|input| matches!(
            input,
            PageInput::Pointer {
                action: PointerAction::Down,
                ..
            } | PageInput::Key { .. }
                | PageInput::Text { .. }
                | PageInput::Wheel { .. }
        )));
    }
}

#[test]
fn local_mode_diagnostic_fits_the_address_bar_and_preserves_every_tab_layout() {
    use crate::{profiles_ui_tests::painted_text_rect, protection_ui::TRIGGER};
    use genez_application::TabPlacement;
    use genez_infrastructure::worker_launcher::Protection;

    let size = [900, 620];
    for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        crate::theme::set_reduced_motion(&ctx, true);
        app.tab_ui.layout.placement = placement;
        let addr = || {
            ctx.read_response(egui::Id::new("address_surface"))
                .unwrap()
                .rect
        };
        let normal = settle(&mut app, &ctx, size, 1.);
        let page = page_rect(&normal);
        let full = addr();
        assert!(ctx.read_response(egui::Id::new(TRIGGER)).is_none());
        app.navigation_status.update(Protection::Failed, true);
        let suspended = settle(&mut app, &ctx, size, 1.);
        let badge = ctx.read_response(egui::Id::new(TRIGGER)).unwrap().rect;
        assert!(badge.contains_rect(painted_text_rect(&suspended, "Mode local")));
        assert!(addr().right() < badge.left() && badge.right() <= full.right());
        assert_eq!(addr().center().y, badge.center().y);
        assert_same_rect(page, page_rect(&suspended), 1.);
        recorder.take();
        click_id(&mut app, &ctx, size, 1., TRIGGER);
        let detail = settle(&mut app, &ctx, size, 1.);
        assert!(app.panel == Some(Panel::Diagnostic));
        let panel = tool_rect(&ctx);
        assert!(page.expand(1.).contains_rect(panel), "{page:?} {panel:?}");
        for label in ["Navigation suspendue", "Réessayer", "Mon profil"] {
            assert!(panel.contains_rect(painted_text_rect(&detail, label)));
        }
        let retry = painted_text_rect(&detail, "Réessayer").center();
        click(&mut app, &ctx, size, 1., retry);
        assert!(app.navigation_status.take_retry());
        app.navigation_status.update(Protection::Checking, true);
        let checking = settle(&mut app, &ctx, size, 1.);
        painted_text_rect(&checking, "Vérification…");
        let profile = painted_text_rect(&checking, "Mon profil").center();
        click(&mut app, &ctx, size, 1., profile);
        settle(&mut app, &ctx, size, 1.);
        assert!(app.panel == Some(Panel::Profiles));
        key(&mut app, &ctx, size, 1., Key::Escape, egui::Modifiers::NONE);
        app.navigation_status.update(Protection::Active, false);
        let restored = settle(&mut app, &ctx, size, 1.);
        assert!(!has_page_activation(&recorder.take()));
        assert!(ctx.read_response(egui::Id::new(TRIGGER)).is_none());
        assert_same_rect(page, page_rect(&restored), 1.);
        assert_same_rect(addr(), full, 1.);
    }
}

#[test]
fn desktop_shortcuts_open_real_tools_toggle_bookmarks_and_request_fullscreen() {
    let size = [1366, 768];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    recorder.take();
    let command = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    key(&mut app, &ctx, size, 1.0, Key::H, command);
    assert!(matches!(app.panel, Some(Panel::History)));
    key(
        &mut app,
        &ctx,
        size,
        1.0,
        Key::Escape,
        egui::Modifiers::NONE,
    );
    key(&mut app, &ctx, size, 1.0, Key::J, command);
    assert!(matches!(app.panel, Some(Panel::Downloads)));
    key(
        &mut app,
        &ctx,
        size,
        1.0,
        Key::Escape,
        egui::Modifiers::NONE,
    );
    let before = app.favorites.len();
    key(&mut app, &ctx, size, 1.0, Key::D, command);
    assert_eq!(app.favorites.len(), before + 1);
    assert!(app
        .favorites
        .iter()
        .any(|favorite| favorite.url == FIXTURE_URL));
    key(&mut app, &ctx, size, 1.0, Key::D, command);
    assert_eq!(app.favorites.len(), before);
    key(
        &mut app,
        &ctx,
        size,
        1.0,
        Key::B,
        egui::Modifiers {
            shift: true,
            ..command
        },
    );
    assert!(
        app.panel == Some(Panel::Downloads),
        "The module toggle reopens the last module"
    );
    assert!(
        ctx.data(|data| data.get_temp::<bool>(egui::Id::new("minimal_module_active")))
            == Some(true)
    );
    key(
        &mut app,
        &ctx,
        size,
        1.0,
        Key::Escape,
        egui::Modifiers::NONE,
    );
    let fullscreen = key(&mut app, &ctx, size, 1.0, Key::F11, egui::Modifiers::NONE);
    assert!(fullscreen.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .any(|command| matches!(command, egui::ViewportCommand::Fullscreen(true))));
    assert!(!recorder
        .take()
        .iter()
        .any(|input| matches!(input, PageInput::Key { .. } | PageInput::Text { .. })));
}

#[test]
fn loading_keeps_toolbar_hit_rectangles_in_place() {
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    let ids = [
        "genez_reload",
        "address_surface",
        "address_favorite",
        "address_security",
    ];
    let before: Vec<_> = ids
        .iter()
        .map(|id| ctx.read_response(egui::Id::new(*id)).unwrap().rect)
        .collect();
    app.browser.tabs[0].loading = true;
    settle(&mut app, &ctx, size, 1.0);
    for (id, expected) in ids.into_iter().zip(before) {
        assert_same_rect(
            ctx.read_response(egui::Id::new(id)).unwrap().rect,
            expected,
            0.1,
        );
    }
}

#[test]
fn overflowing_tabs_reveal_the_active_tab_and_keep_new_tab_accessible_at_the_limit() {
    let size = [1024, 768];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    while app.browser.tabs.len() < genez_application::MAX_TABS {
        app.new_tab();
    }
    settle(&mut app, &ctx, size, 1.0);
    let plus = ctx.read_response(egui::Id::new("genez_new_tab")).unwrap();
    assert_same_rect(plus.rect, plus.interact_rect, 0.1);
    assert!(plus.rect.left() > 56.0 && plus.rect.right() < size[0] as f32);
    let fixed_plus = plus.rect;
    click_id(&mut app, &ctx, size, 1.0, "genez_new_tab");
    assert_eq!(app.browser.tabs.len(), genez_application::MAX_TABS);
    let _ = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![
            egui::Event::PointerMoved(egui::pos2(400.0, 24.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(900.0, 0.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    settle(&mut app, &ctx, size, 1.0);
    for reverse in [false, true, false, false, false] {
        key(
            &mut app,
            &ctx,
            size,
            1.0,
            Key::Tab,
            egui::Modifiers {
                ctrl: true,
                shift: reverse,
                ..Default::default()
            },
        );
        settle(&mut app, &ctx, size, 1.0);
        let active = ctx
            .read_response(egui::Id::new(("browser_tab", app.browser.active_tab)))
            .unwrap();
        assert_same_rect(active.interact_rect, active.rect, 1.0);
        assert!(active.rect.left() >= 56.0 && active.rect.right() <= fixed_plus.left());
        assert_same_rect(
            ctx.read_response(egui::Id::new("genez_new_tab"))
                .unwrap()
                .rect,
            fixed_plus,
            0.1,
        );
    }
}

#[test]
fn the_fixed_icon_rail_toggles_one_left_module_and_keeps_lower_actions_reachable() {
    let size = [1024, 620];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    let initial = settle(&mut app, &ctx, size, 1.0);
    let original_page = page_rect(&initial);
    let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
    let original_uploads = app.live_renderer.upload_count();
    for id in ["rail_toggle", "rail_home"] {
        let response = ctx.read_response(egui::Id::new(id)).unwrap();
        assert!(response.rect.width() >= 44.0 && response.rect.height() >= 44.0);
        assert_same_rect(response.interact_rect, response.rect, 0.1);
    }
    recorder.take();
    click_id(&mut app, &ctx, size, 1.0, "rail_toggle");
    let output = settle(&mut app, &ctx, size, 1.0);
    assert!(app.panel == Some(Panel::Favorites));
    assert_left_module(&ctx, &output, original_page, "Favoris");
    let favorites_bounds = tool_rect(&ctx);

    click_id(&mut app, &ctx, size, 1.0, "rail_history");
    let output = settle(&mut app, &ctx, size, 1.0);
    assert!(app.panel == Some(Panel::History));
    assert_left_module(&ctx, &output, original_page, "Historique");
    assert_same_rect(tool_rect(&ctx), favorites_bounds, 0.1);
    assert!(rendered_text(&output).contains("Historique"));
    assert!(!has_page_activation(&recorder.take()));
    assert!(Arc::ptr_eq(
        &original_frame,
        app.browser.active().unwrap().frame.as_ref().unwrap()
    ));
    assert_eq!(app.live_renderer.upload_count(), original_uploads);

    click_id(&mut app, &ctx, size, 1.0, "rail_history");
    let output = settle(&mut app, &ctx, size, 1.0);
    assert!(app.panel.is_none(), "Clicking the active module closes it");
    assert_same_rect(page_rect(&output), original_page, 0.1);
    assert!(
        !recorder
            .take()
            .iter()
            .any(|input| matches!(input, PageInput::Resize { .. })),
        "Opening, replacing and closing a module must not resize the site"
    );

    let rail = ctx
        .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_rail_bounds")))
        .unwrap();
    assert!((rail.width() - RAIL_WIDTH as f32).abs() < 0.1);
    let mut reached = false;
    for _ in 0..28 {
        key(&mut app, &ctx, size, 1.0, Key::Tab, egui::Modifiers::NONE);
        settle(&mut app, &ctx, size, 1.0);
        if ctx.memory(|memory| memory.has_focus(egui::Id::new("rail_profiles"))) {
            let response = ctx.read_response(egui::Id::new("rail_profiles")).unwrap();
            assert!(rail.contains(response.rect.center()));
            assert!(response.rect.height() >= 44.0 && response.rect.width() >= 44.0);
            assert_same_rect(response.interact_rect, response.rect, 0.1);
            reached = true;
            break;
        }
    }
    assert!(
        reached,
        "Profiles remain keyboard accessible in a short window"
    );
    key(&mut app, &ctx, size, 1.0, Key::Enter, egui::Modifiers::NONE);
    let output = settle(&mut app, &ctx, size, 1.0);
    assert!(app.panel == Some(Panel::Profiles));
    assert_left_module(&ctx, &output, original_page, "Profils");
}

fn assert_left_module(
    ctx: &egui::Context,
    output: &egui::FullOutput,
    original_page: egui::Rect,
    module: &str,
) {
    let bounds = ctx
        .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_module_bounds")))
        .expect("The real active module exposes its bounds");
    assert!(
        ctx.data(|data| data.get_temp::<bool>(egui::Id::new("minimal_module_active")))
            == Some(true)
    );
    assert!(
        (bounds.left() - original_page.left()).abs() < 0.1
            && (bounds.top() - original_page.top()).abs() < 0.1
            && (bounds.bottom() - original_page.bottom()).abs() < 0.1,
        "The module must join the rail without a gap or detached outer margins: {bounds:?}"
    );
    assert!(
        bounds.width() <= 384.1,
        "Module {module} exceeds its width: bounds={bounds:?}; painted text={}",
        rendered_text(output)
    );
    assert!(
        original_page.contains_rect(bounds),
        "A module stays within the page viewport: {bounds:?}"
    );
    assert_same_rect(tool_rect(ctx), bounds, 0.1);
    assert_same_rect(page_rect(output), original_page, 0.1);
    let rail = ctx
        .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_rail_bounds")))
        .unwrap();
    assert!((rail.width() - RAIL_WIDTH as f32).abs() < 0.1);
    let surface = navigation_rect(ctx);
    assert_eq!(surface.left(), rail.left());
    assert_eq!(surface.top(), rail.top());
    assert_eq!(surface.bottom(), rail.bottom());
    assert!(surface.right() >= rail.right() && surface.right() <= bounds.right() + 0.1);
}

fn navigation_rect(ctx: &egui::Context) -> egui::Rect {
    ctx.data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_navigation_visible_bounds")))
        .expect("The actual continuous navigation surface exposes its visible bounds")
}

#[test]
fn every_rail_module_preserves_tabs_the_active_site_and_its_frame() {
    let size = [1366, 768];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    let active = app.browser.active_tab;
    let second = app.browser.new_tab();
    let second_tab = app
        .browser
        .tabs
        .iter_mut()
        .find(|tab| tab.id == second)
        .unwrap();
    second_tab.address = "https://second.example.test/kept".into();
    second_tab.title = "Preserved second tab".into();
    app.browser.select_tab(active);
    let initial = settle(&mut app, &ctx, size, 1.0);
    let original_page = page_rect(&initial);
    let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
    let original_uploads = app.live_renderer.upload_count();
    recorder.take();
    for (trigger, panel, title) in [
        ("rail_wallet", Panel::Wallet, "Portefeuille"),
        ("rail_keyring", Panel::Keyring, "Porte-clef"),
        ("rail_cloud", Panel::Cloud, "Cloud"),
        ("rail_favorites", Panel::Favorites, "Favoris"),
        ("rail_history", Panel::History, "Historique"),
        ("rail_downloads", Panel::Downloads, "Téléchargements"),
        ("rail_extensions", Panel::Extensions, "Extensions"),
        (
            "rail_security",
            Panel::Protection,
            "Sécurité et confidentialité",
        ),
        ("rail_analysis", Panel::Analysis, "Analyse de navigation"),
        ("rail_profiles", Panel::Profiles, "Profils et paramètres"),
    ] {
        click_id(&mut app, &ctx, size, 1.0, trigger);
        let output = settle(&mut app, &ctx, size, 1.0);
        assert!(
            app.panel == Some(panel),
            "The rail action must open its module: {trigger}"
        );
        assert!(
            app.view == View::Browser,
            "Modules overlay the website: {trigger}"
        );
        assert_left_module(&ctx, &output, original_page, title);
        assert!(rendered_text(&output).contains(title));
        assert_eq!(app.browser.active_tab, active);
        assert_eq!(app.browser.tabs.len(), 2);
        assert_eq!(app.browser.active().unwrap().address, FIXTURE_URL);
        let kept = app
            .browser
            .tabs
            .iter()
            .find(|tab| tab.id == second)
            .unwrap();
        assert_eq!(kept.address, "https://second.example.test/kept");
        assert_eq!(kept.title, "Preserved second tab");
        assert!(Arc::ptr_eq(
            &original_frame,
            app.browser.active().unwrap().frame.as_ref().unwrap()
        ));
        assert_eq!(app.live_renderer.upload_count(), original_uploads);
        let inputs = recorder.take();
        assert!(
            !has_page_activation(&inputs),
            "Module interactions must stay out of the page: {inputs:?}"
        );
        assert!(!inputs
            .iter()
            .any(|input| matches!(input, PageInput::Resize { .. } | PageInput::Evaluate { .. })));
    }
    key(
        &mut app,
        &ctx,
        size,
        1.0,
        Key::Tab,
        egui::Modifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    assert!(
        app.panel.is_none(),
        "Changing the active tab closes its module"
    );
    assert_eq!(app.browser.active_tab, second);
    assert_eq!(app.browser.tabs.len(), 2);
    assert!(Arc::ptr_eq(
        &original_frame,
        app.browser
            .tabs
            .iter()
            .find(|tab| tab.id == active)
            .unwrap()
            .frame
            .as_ref()
            .unwrap()
    ));
}

#[test]
fn the_navigation_surface_expands_reversibly_without_resizing_or_reflowing_the_site() {
    let size = [1366, 768];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    crate::theme::set_reduced_motion(&ctx, false);
    crate::theme::set_performance_mode(&ctx, false);
    let initial = settle(&mut app, &ctx, size, 1.0);
    let page = page_rect(&initial);
    let source = app.browser.active().unwrap().frame.clone().unwrap();
    let uploads = app.live_renderer.upload_count();
    assert_eq!(navigation_rect(&ctx).width(), 56.0);
    recorder.take();
    app.toggle_panel(&ctx, Panel::Favorites);
    for _ in 0..3 {
        frame(&mut app, &ctx, size, 1.0, Vec::new());
    }
    let opening = navigation_rect(&ctx).width();
    assert!(
        opening > 56.0 && opening < 440.0,
        "The rail must visibly expand: {opening}"
    );
    app.close_panel(&ctx);
    frame(&mut app, &ctx, size, 1.0, Vec::new());
    let outgoing = navigation_rect(&ctx).width();
    for _ in 0..3 {
        frame(&mut app, &ctx, size, 1.0, Vec::new());
    }
    let closing = navigation_rect(&ctx).width();
    assert!(
        closing > 56.0 && closing < outgoing,
        "The same surface must retract smoothly: {closing} vs {outgoing}"
    );
    app.toggle_panel(&ctx, Panel::Keyring);
    frame(&mut app, &ctx, size, 1.0, Vec::new());
    let reversed = navigation_rect(&ctx).width();
    assert!(
        reversed > 56.0 && reversed < 440.0,
        "Reopening must keep the current width: {reversed}"
    );
    for _ in 0..30 {
        frame(&mut app, &ctx, size, 1.0, Vec::new());
    }
    assert!((navigation_rect(&ctx).width() - 440.0).abs() < 0.1);
    app.toggle_panel(&ctx, Panel::History);
    let switched = frame(&mut app, &ctx, size, 1.0, Vec::new());
    assert!(
        (navigation_rect(&ctx).width() - 440.0).abs() < 0.1,
        "Switching content does not collapse the rail"
    );
    assert_left_module(&ctx, &switched, page, "Historique");
    assert!(rendered_text(&switched).contains("Historique"));
    assert!(Arc::ptr_eq(
        &source,
        app.browser.active().unwrap().frame.as_ref().unwrap()
    ));
    assert_eq!(app.live_renderer.upload_count(), uploads);
    assert!(!recorder
        .take()
        .iter()
        .any(|input| matches!(input, PageInput::Resize { .. } | PageInput::Evaluate { .. })));
}

#[test]
fn menu_and_toolbar_commands_share_the_same_left_modules_as_the_rail() {
    let size = [1366, 768];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    let initial = settle(&mut app, &ctx, size, 1.0);
    let original_page = page_rect(&initial);
    recorder.take();
    for (label, panel) in [
        ("Favoris", Panel::Favorites),
        ("Historique", Panel::History),
        ("Téléchargements", Panel::Downloads),
    ] {
        click_id(&mut app, &ctx, size, 1.0, "genez_menu");
        let menu = settle(&mut app, &ctx, size, 1.0);
        assert!(app.panel == Some(Panel::Menu));
        assert!(tool_rect(&ctx).left() > original_page.center().x);
        let label_rect = crate::profiles_ui_tests::painted_text_rect(&menu, label);
        click(&mut app, &ctx, size, 1.0, label_rect.center());
        let output = settle(&mut app, &ctx, size, 1.0);
        assert!(app.panel == Some(panel));
        assert_left_module(&ctx, &output, original_page, label);
        key(
            &mut app,
            &ctx,
            size,
            1.0,
            Key::Escape,
            egui::Modifiers::NONE,
        );
    }
    click_id(&mut app, &ctx, size, 1.0, "genez_downloads");
    let output = settle(&mut app, &ctx, size, 1.0);
    assert!(app.panel == Some(Panel::Downloads));
    assert_left_module(&ctx, &output, original_page, "Téléchargements");
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn home_brand_matches_both_palettes_without_marking_website_tabs() {
    use crate::branding::tests::{capture_dir, painted_marks, palettes};
    let size = [1024, 768];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    app.open_home_tab();
    assert_eq!(app.browser.tabs.len(), 2);
    let mut preview = crate::preview::PreviewRenderer::default();
    let captures = capture_dir("GENEZ_MINIMAL_CAPTURE_DIR");
    for (name, palette, ink) in palettes() {
        crate::theme::set_colors(&ctx, palette).unwrap();
        let path = captures
            .as_ref()
            .map(|dir| dir.join(format!("home-{name}.png")));
        for tick in 0..3 {
            let output = frame(&mut app, &ctx, size, 1.0, Vec::new());
            if tick == 2 {
                let mut marks = painted_marks(&output, ink);
                marks.sort_by(|a, b| a.width().total_cmp(&b.width()));
                assert_eq!(
                    marks.len(),
                    4,
                    "Only the home tab, button and stacked artwork show the brand"
                );
                assert_eq!(marks[0].width(), 14.0);
                assert_eq!(marks[1].width(), 22.0);
                let center = (size[0] + RAIL_WIDTH) as f32 * 0.5;
                crate::branding::tests::assert_stacked(&marks[2..], center, 1.0);
                let home = ctx
                    .read_response(egui::Id::new(("browser_tab", app.browser.active_tab)))
                    .unwrap();
                assert!(home.rect.contains_rect(marks[0]));
            }
            if path.is_some() {
                preview
                    .write(&ctx, output, size, path.as_deref().filter(|_| tick == 2))
                    .unwrap();
            }
        }
    }
}

#[test]
fn home_brand_stays_centered_above_the_caption_and_keeps_actions_in_view() {
    use crate::branding::tests::{assert_stacked, painted_marks};
    use crate::profiles_ui_tests::painted_text_rect;
    for size in [[900, 620], [1024, 768], [1519, 902]] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, size, None);
        app.open_home_tab();
        for scale in SCALES {
            let output = settle(&mut app, &ctx, size, scale);
            let marks: Vec<_> = painted_marks(&output, egui::Color32::WHITE)
                .into_iter()
                .filter(|rect| rect.top() >= PAGE_TOP as f32)
                .collect();
            let center = (size[0] + RAIL_WIDTH) as f32 * 0.5;
            assert_stacked(&marks, center, scale);
            let caption = painted_text_rect(&output, crate::home_view::SLOGAN);
            assert!(marks[1].bottom() < caption.top());
            let last = painted_text_rect(&output, "Confidentialité");
            assert!(last.bottom() < size[1] as f32, "{last:?} in {size:?}");
        }
    }
}

#[test]
fn home_long_addresses_and_titles_stay_inside_their_controls() {
    let size = [900, 620];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.open_home_tab();
    app.favorites = (0..8)
        .map(|index| super::HomeFavorite {
            title: "Très long titre ".repeat(15),
            url: format!("https://{}example.test/{index}", "sous-domaine.".repeat(14)),
            tags: vec![],
            favicon: None,
        })
        .collect();
    app.favorite_revision += 1;
    recorder.take();
    let editor = egui::Id::new("home_search_input");
    let tile = egui::Id::new(("home_favorite", 0usize));
    for scale in SCALES {
        app.home.clear_query();
        let initial = settle(&mut app, &ctx, size, scale);
        let card = ctx.read_response(tile).unwrap().rect;
        let mut elided = 0;
        for shape in &initial.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                if card.contains(t.pos) && t.galley.elided {
                    assert!(card.contains_rect(shape.clip_rect));
                    elided += 1;
                }
            }
        }
        assert_eq!(elided, 2);
        let field = ctx.read_response(editor).unwrap().rect;
        click(
            &mut app,
            &ctx,
            size,
            scale,
            field.left_center() - egui::vec2(20., 0.),
        );
        assert!(ctx.memory(|m| m.has_focus(editor)));
        let query = format!("https://example.test/{}", "très-long/".repeat(180));
        let paste = frame(
            &mut app,
            &ctx,
            size,
            scale,
            vec![egui::Event::Paste(query.clone())],
        );
        let clear = ctx
            .read_response(egui::Id::new("home_search_clear"))
            .unwrap()
            .rect;
        assert!(field.right() <= clear.left());
        let text = paste
            .shapes
            .iter()
            .find(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == query))
            .unwrap();
        assert!(text.clip_rect.right() <= clear.left());
        assert_eq!(app.home.query, query);
        assert!(app.browser.active().unwrap().address.is_empty());
    }
}

#[test]
fn home_brand_follows_the_button_fill_in_a_mixed_palette() {
    let size = [1024, 768];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    app.open_home_tab();
    crate::theme::set_colors(
        &ctx,
        crate::theme::Palette {
            hover: egui::Color32::WHITE,
            pressed: egui::Color32::BLACK,
            ..Default::default()
        },
    )
    .unwrap();
    crate::theme::set_reduced_motion(&ctx, true);
    let idle = settle(&mut app, &ctx, size, 1.0);
    let rect = ctx.read_response(egui::Id::new("genez_home")).unwrap().rect;
    let ink = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Mesh(mesh)
                    if mesh.texture_id != egui::TextureId::default()
                        && rect.contains_rect(mesh.calc_bounds()) =>
                {
                    Some(mesh.vertices[0].color)
                }
                _ => None,
            })
            .expect("Home button symbol")
    };
    assert_eq!(ink(&idle), egui::Color32::WHITE);
    let hover = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![egui::Event::PointerMoved(rect.center())],
    );
    assert_eq!(ink(&hover), egui::Color32::BLACK);
    let press = pointer_button(rect.center(), egui::PointerButton::Primary, true);
    let pressed = frame(&mut app, &ctx, size, 1.0, vec![press]);
    assert_eq!(ink(&pressed), egui::Color32::WHITE);
}

#[test]
fn home_and_logo_select_a_unique_home_tab_without_replacing_a_website() {
    let size = [1024, 768];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    let website = app.browser.active_tab;
    click_id(&mut app, &ctx, size, 1.0, "genez_home");
    settle(&mut app, &ctx, size, 1.0);
    assert_eq!(app.browser.tabs.len(), 2);
    assert_eq!(app.view as u8, View::Home as u8);
    let home = app.browser.active_tab;
    app.browser.select_tab(website);
    app.view = View::Browser;
    settle(&mut app, &ctx, size, 1.0);
    click_id(&mut app, &ctx, size, 1.0, "rail_home");
    assert_eq!(app.browser.active_tab, home);
    assert_eq!(app.browser.tabs.len(), 2);
    assert_eq!(
        app.browser
            .tabs
            .iter()
            .find(|tab| tab.id == website)
            .unwrap()
            .address,
        FIXTURE_URL
    );
    assert!(app.panel.is_none());
}

#[test]
fn home_commands_open_the_shared_modules_without_replacing_home_or_a_website() {
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    let website = app.browser.active_tab;
    let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
    app.open_home_tab();
    let home = app.browser.active_tab;
    recorder.take();
    for (label, panel) in [
        ("Tout afficher", Panel::Favorites),
        ("Ajouter un favori", Panel::Favorites),
        ("Téléchargements", Panel::Downloads),
        ("Historique", Panel::History),
        ("Confidentialité", Panel::Protection),
    ] {
        let output = settle(&mut app, &ctx, size, 1.0);
        let button = crate::profiles_ui_tests::painted_text_rect(&output, label);
        click(&mut app, &ctx, size, 1.0, button.center());
        settle(&mut app, &ctx, size, 1.0);
        assert!(
            app.panel == Some(panel),
            "The Home action must use the shared module: {label}"
        );
        assert!(app.view == View::Home);
        assert_eq!(app.browser.active_tab, home);
        assert_eq!(app.browser.tabs.len(), 2);
        let kept = app
            .browser
            .tabs
            .iter()
            .find(|tab| tab.id == website)
            .unwrap();
        assert_eq!(kept.address, FIXTURE_URL);
        assert!(Arc::ptr_eq(&original_frame, kept.frame.as_ref().unwrap()));
        assert!(
            ctx.data(|data| data.get_temp::<bool>(egui::Id::new("minimal_module_active")))
                == Some(true)
        );
        key(
            &mut app,
            &ctx,
            size,
            1.0,
            Key::Escape,
            egui::Modifiers::NONE,
        );
        assert!(app.panel.is_none());
    }
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn integrated_profile_footer_is_visible_and_receives_clicks_in_a_short_browser_window() {
    let size = [1024, 620];
    for label in ["Enregistrer", "Enregistrer et relancer"] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        crate::theme::set_reduced_motion(&ctx, true);
        let catalog = crate::profiles_ui_tests::catalog();
        let mut profiles = crate::profiles_ui::ProfileManager::default();
        profiles.active = Some(catalog.default_profile.clone());
        profiles.set_catalog(catalog);
        app.profiles = Some(profiles);
        app.toggle_panel(&ctx, Panel::Profiles);
        let settings = settle(&mut app, &ctx, size, 1.0);
        let profiles_tab = crate::profiles_ui_tests::painted_text_rect(&settings, "Profils");
        click(&mut app, &ctx, size, 1.0, profiles_tab.center());
        let output = settle(&mut app, &ctx, size, 1.0);
        let rect = crate::profiles_ui_tests::painted_text_rect(&output, label);
        let target = crate::profiles_ui_tests::button_surface_rect(&output, label);
        let minimum_height = if label == "Enregistrer et relancer" {
            52.0
        } else {
            44.0
        };
        assert!(target.height() >= minimum_height - 0.5);
        assert!(
            tool_rect(&ctx).contains_rect(target),
            "Integrated profile footer is outside the window: {label}: {rect:?}"
        );
        let mut clicked = None;
        for pressed in [true, false] {
            clicked = Some(frame(
                &mut app,
                &ctx,
                size,
                1.0,
                vec![
                    egui::Event::PointerMoved(rect.center()),
                    pointer_button(rect.center(), egui::PointerButton::Primary, pressed),
                ],
            ));
        }
        assert!(crate::profiles_ui_tests::clicked(&clicked.unwrap(), label));
        assert!(
            !has_page_press(&recorder.take()),
            "Profile controls must not click the website"
        );
    }
}

fn locked_profile_shell(ctx: &egui::Context, size: [u32; 2]) -> (GenezApp, Arc<PageRecorder>) {
    let (mut app, recorder) = fixture_app(ctx, size, None);
    let mut catalog = crate::profiles_ui_tests::catalog();
    catalog.profiles[0].locked = true;
    catalog.profiles[0].protection = genez_application::profiles::ProfileProtection::Pattern;
    let mut profiles = crate::profiles_ui::ProfileManager::default();
    profiles.set_catalog(catalog);
    app.profiles = Some(profiles);
    app.settings_display = false;
    crate::theme::set_reduced_motion(ctx, true);
    app.toggle_panel(ctx, Panel::Profiles);
    settle(&mut app, ctx, size, 1.0);
    // Keep the panel fully revealed, then exercise its ordinary snapshot path.
    crate::theme::set_reduced_motion(ctx, false);
    assert!(crate::theme::motion_time(ctx) > 0.0);
    settle(&mut app, ctx, size, 1.0);
    recorder.take();
    (app, recorder)
}

fn pattern_links_inside(output: &egui::FullOutput, bounds: egui::Rect) -> usize {
    fn count(shape: &egui::Shape, bounds: egui::Rect) -> usize {
        match shape {
            egui::Shape::LineSegment { points, .. } => {
                usize::from(points.iter().all(|point| bounds.contains(*point)))
            }
            egui::Shape::Path(path) => usize::from(
                path.points.len() >= 2 && path.points.iter().all(|point| bounds.contains(*point)),
            ),
            egui::Shape::Vec(shapes) => shapes.iter().map(|shape| count(shape, bounds)).sum(),
            _ => 0,
        }
    }
    output
        .shapes
        .iter()
        .map(|shape| count(&shape.shape, bounds))
        .sum()
}

fn draw_visible_profile_pattern(
    app: &mut GenezApp,
    ctx: &egui::Context,
    size: [u32; 2],
) -> (egui::Rect, egui::FullOutput) {
    let geometry = |output: &egui::FullOutput| {
        let bounds = ctx
            .data(|data| {
                data.get_temp::<egui::Rect>(egui::Id::new(("pattern_bounds", "profile_unlock")))
            })
            .expect("The actual profile pad must publish its layout bounds");
        let clip = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.rect == bounds => Some(shape.clip_rect),
                _ => None,
            })
            .expect("The actual pad background must be painted");
        (bounds, clip)
    };
    let mut layout = settle(app, ctx, size, 1.0);
    let (bounds, clip) = geometry(&layout);
    if !clip.contains_rect(bounds) {
        frame(
            app,
            ctx,
            size,
            1.0,
            vec![
                egui::Event::PointerMoved(bounds.intersect(clip).center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -1200.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        // Consume real wheel smoothing; do not mutate private scroll state.
        for _ in 0..60 {
            layout = frame(app, ctx, size, 1.0, Vec::new());
        }
    }
    let (bounds, clip) = geometry(&layout);
    assert!(
        clip.contains_rect(bounds),
        "The entire input grid must be visible"
    );
    let center = |index: usize| {
        bounds.min
            + egui::vec2(
                22.0 + (index % 4) as f32 * (bounds.width() - 44.0) / 3.0,
                22.0 + (index / 4) as f32 * (bounds.height() - 44.0) / 3.0,
            )
    };
    assert!(tool_rect(ctx).contains_rect(bounds));
    frame(
        app,
        ctx,
        size,
        1.0,
        vec![
            egui::Event::PointerMoved(center(0)),
            pointer_button(center(0), egui::PointerButton::Primary, true),
        ],
    );
    for index in [3, 15] {
        frame(
            app,
            ctx,
            size,
            1.0,
            vec![egui::Event::PointerMoved(center(index))],
        );
    }
    let output = frame(
        app,
        ctx,
        size,
        1.0,
        vec![pointer_button(
            center(15),
            egui::PointerButton::Primary,
            false,
        )],
    );
    assert!(
        pattern_links_inside(&output, bounds) >= 2,
        "The user's completed trace must remain visible in the active profile view"
    );
    assert!(rendered_text(&output).contains("Schéma prêt à valider."));
    assert!(!crate::shell::panel_snapshot_is_retained(ctx));
    (bounds, output)
}

#[test]
fn switching_profile_display_tabs_discards_the_visible_pattern_and_its_snapshot() {
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, recorder) = locked_profile_shell(&ctx, size);
    let (_, drawn) = draw_visible_profile_pattern(&mut app, &ctx, size);
    let display = crate::profiles_ui_tests::painted_text_rect(&drawn, "Affichage");
    click(&mut app, &ctx, size, 1.0, display.center());
    assert!(app.settings_display);
    let displayed = settle(&mut app, &ctx, size, 1.0);
    let profiles = crate::profiles_ui_tests::painted_text_rect(&displayed, "Profils");
    click(&mut app, &ctx, size, 1.0, profiles.center());
    assert!(!app.settings_display);
    let returned = settle(&mut app, &ctx, size, 1.0);
    let bounds = ctx
        .data(|data| {
            data.get_temp::<egui::Rect>(egui::Id::new(("pattern_bounds", "profile_unlock")))
        })
        .unwrap();
    assert_eq!(pattern_links_inside(&returned, bounds), 0);
    assert!(rendered_text(&returned).contains("0/6 points sélectionnés"));
    assert!(!crate::shell::panel_snapshot_is_retained(&ctx));
    let unlock = crate::profiles_ui_tests::painted_text_rect(&returned, "Déverrouiller");
    click(&mut app, &ctx, size, 1.0, unlock.center());
    assert!(app.profiles.as_ref().unwrap().action.is_none());
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn closing_a_profile_with_a_visible_pattern_never_replays_a_secret_ghost() {
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, recorder) = locked_profile_shell(&ctx, size);
    let (bounds, _) = draw_visible_profile_pattern(&mut app, &ctx, size);
    app.close_panel(&ctx);
    assert!(app.panel.is_none());
    assert!(!crate::shell::panel_snapshot_is_retained(&ctx));
    for _ in 0..2 {
        let outgoing = frame(&mut app, &ctx, size, 1.0, Vec::new());
        assert_eq!(
            pattern_links_inside(&outgoing, bounds),
            0,
            "A closing profile must not replay a trace from a decorative snapshot"
        );
        assert!(!crate::shell::panel_snapshot_is_retained(&ctx));
    }
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn browser_owned_script_delay_keeps_the_viewport_and_owns_input_until_recovery_or_stop() {
    let size = [1024, 620];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    let viewport = page_rect(&settle(&mut app, &ctx, size, 1.0));
    let key = app.browser.active().unwrap().session_key();
    let delay = |delayed| {
        recorder
            .1
            .lock()
            .unwrap()
            .push(PageEvent::ScriptDelayed { key, delayed });
    };
    delay(true);
    let waiting = settle(&mut app, &ctx, size, 1.0);
    assert_same_rect(page_rect(&waiting), viewport, 1.0);
    click(&mut app, &ctx, size, 1.0, viewport.center());
    delay(false);
    let resumed = settle(&mut app, &ctx, size, 1.0);
    assert!(!rendered_text(&resumed).contains("Arrêter la page"));
    assert!(!has_page_activation(&recorder.take()));
    assert_eq!(app.browser.current_session_key(), Some(key));
    delay(true);
    let waiting = settle(&mut app, &ctx, size, 1.0);
    let stop = crate::profiles_ui_tests::painted_text_rect(&waiting, "Arrêter la page");
    assert!(viewport.contains_rect(stop));
    click(&mut app, &ctx, size, 1.0, stop.center());
    assert!(!app.browser.active().unwrap().live_page);
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn browser_owned_timeout_offers_retry_without_suggesting_a_security_change() {
    let size = [1024, 620];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    recorder.1.lock().unwrap().push(PageEvent::Failed {
        key: app.browser.active().unwrap().session_key(),
        cause: genez_application::PageFailure::Timeout,
        message: "Délai de test écoulé.".into(),
    });
    let output = settle(&mut app, &ctx, size, 1.0);
    crate::profiles_ui_tests::painted_text_rect(&output, "Cette page ne répond plus.");
    crate::profiles_ui_tests::painted_text_rect(&output, "Recharger la page");
    assert!(!rendered_text(&output).contains("Ouvrir la sécurité"));
}

#[test]
fn browser_owned_loading_error_and_missing_image_states_keep_their_actions_reachable() {
    let size = [1024, 620];
    for (loading, error, title, retry) in [
        (true, None, None, None),
        (
            false,
            Some("Erreur d’interface de test ; aucun accès réseau."),
            Some("Cette page n’a pas pu être ouverte."),
            Some("Réessayer"),
        ),
        (
            false,
            None,
            Some("Cette page n’a pas d’image disponible."),
            Some("Recharger la page"),
        ),
    ] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        let tab = &mut app.browser.tabs[0];
        tab.frame = None;
        tab.loading = loading;
        tab.error = error.map(str::to_owned);
        let output = settle(&mut app, &ctx, size, 1.0);
        if let Some(title) = title {
            crate::profiles_ui_tests::painted_text_rect(&output, title);
        }
        if let Some(label) = retry {
            let target = crate::profiles_ui_tests::button_surface_rect(&output, label);
            assert!(target.height() >= 51.5);
            assert!(ctx.screen_rect().shrink(8.0).contains_rect(target));
            let security =
                crate::profiles_ui_tests::button_surface_rect(&output, "Ouvrir la sécurité");
            assert!(security.height() >= 43.5);
            assert!(!target.intersects(security));
            assert!(ctx.screen_rect().shrink(8.0).contains_rect(security));
        }
        assert!(app.browser.active().unwrap().frame.is_none());
        assert!(!has_page_activation(&recorder.take()));
    }
}

#[test]
fn export_integrated_profile_view_only_when_requested() {
    let Some(directory) = std::env::var_os("GENEZ_PROFILES_CAPTURE_DIR") else {
        return;
    };
    let directory = PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    let size = [1024, 620];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    crate::theme::set_reduced_motion(&ctx, true);
    let catalog = crate::profiles_ui_tests::catalog();
    let mut profiles = crate::profiles_ui::ProfileManager::default();
    profiles.active = Some(catalog.default_profile.clone());
    profiles.set_catalog(catalog);
    app.profiles = Some(profiles);
    app.view = View::Home;
    app.toggle_panel(&ctx, Panel::Profiles);
    // PreviewRenderer must receive every texture delta from the first frame,
    // including font, logo and other textures created before the final image.
    let mut preview = crate::preview::PreviewRenderer::default();
    let mut profiles_tab = None;
    for index in 0..3 {
        let output = frame(&mut app, &ctx, size, 1.0, Vec::new());
        if index == 2 {
            profiles_tab =
                Some(crate::profiles_ui_tests::painted_text_rect(&output, "Profils").center());
        }
        preview.write(&ctx, output, size, None).unwrap();
    }
    let point = profiles_tab.unwrap();
    for pressed in [true, false] {
        let output = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![
                egui::Event::PointerMoved(point),
                pointer_button(point, egui::PointerButton::Primary, pressed),
            ],
        );
        preview.write(&ctx, output, size, None).unwrap();
    }
    let path = directory.join("profiles-integrated-1024x620.png");
    for index in 0..30 {
        let output = frame(&mut app, &ctx, size, 1.0, Vec::new());
        if index == 29 {
            assert_eq!(
                ctx.data(|data| data.get_temp::<f32>(egui::Id::new("minimal_tool_opacity"))),
                Some(1.0)
            );
            let footer =
                crate::profiles_ui_tests::painted_text_rect(&output, "Enregistrer et relancer");
            assert!(ctx.screen_rect().contains_rect(footer));
        }
        preview
            .write(&ctx, output, size, (index == 29).then_some(path.as_path()))
            .unwrap();
    }
}

#[test]
fn reopened_modules_paint_above_the_joined_glass_and_keep_real_controls_clickable() {
    struct Probe {
        ctx: egui::Context,
        app: GenezApp,
        preview: crate::preview::PreviewRenderer,
        size: [u32; 2],
    }
    impl Probe {
        fn step(&mut self, events: Vec<egui::Event>, path: Option<&Path>) -> egui::FullOutput {
            let output = frame(&mut self.app, &self.ctx, self.size, 1.0, events);
            // Keep the initial font/logo atlas and every subsequent patch.
            self.preview
                .write(&self.ctx, output.clone(), self.size, path)
                .unwrap();
            output
        }

        fn wait(&mut self) -> egui::FullOutput {
            for _ in 0..29 {
                self.step(Vec::new(), None);
            }
            self.step(Vec::new(), None)
        }

        fn click(&mut self, point: egui::Pos2) {
            for pressed in [true, false] {
                self.step(
                    vec![
                        egui::Event::PointerMoved(point),
                        pointer_button(point, egui::PointerButton::Primary, pressed),
                    ],
                    None,
                );
            }
        }

        fn click_id(&mut self, id: &str) {
            let mut response = self.ctx.read_response(egui::Id::new(id)).unwrap();
            if id == "rail_profiles" && !response.interact_rect.contains(response.rect.center()) {
                // Moving focus between module tabs may reveal a different
                // rail item. Reach Profiles through its real scroll surface.
                self.reveal_lower_rail();
                response = self.ctx.read_response(egui::Id::new(id)).unwrap();
            }
            assert!(
                response.interact_rect.contains(response.rect.center()),
                "{id} must be reachable before the real click: {response:?}"
            );
            self.click(response.rect.center());
        }

        fn reveal_lower_rail(&mut self) {
            let point = egui::pos2(28.0, self.size[1] as f32 - 24.0);
            self.step(
                vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -1600.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                None,
            );
            self.wait();
        }
    }

    fn text_above_glass(output: &egui::FullOutput, ctx: &egui::Context, label: &str) -> egui::Rect {
        fn flatten<'a>(
            shape: &'a egui::Shape,
            clip: egui::Rect,
            flat: &mut Vec<(&'a egui::Shape, egui::Rect)>,
        ) {
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    flatten(shape, clip, flat);
                }
            } else {
                flat.push((shape, clip));
            }
        }
        let module = tool_rect(ctx);
        let mut flat = Vec::new();
        for clipped in &output.shapes {
            flatten(&clipped.shape, clipped.clip_rect, &mut flat);
        }
        // Home can contain the same label behind the module. Select the exact
        // text shape clipped to this module, retaining its own paint index.
        let (text_index, text_rect) = flat
            .iter()
            .enumerate()
            .find_map(|(index, (shape, clip))| match shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    let rect = shape.visual_bounding_rect();
                    (module.expand(0.5).contains_rect(*clip)
                        && module.expand(0.5).contains_rect(rect)
                        && clip.expand(0.5).contains_rect(rect))
                    .then_some((index, rect))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing unclipped module text {label:?} in {module:?}"));
        let glass_index = flat
            .iter()
            .enumerate()
            .filter_map(|(index, (shape, clip))| match shape {
                egui::Shape::Rect(rect)
                    if rect.fill.a() >= 220
                        && rect.rect.left() <= 0.5
                        && rect.rect.width() >= 400.0
                        && rect.rect.contains_rect(text_rect)
                        && clip.contains_rect(text_rect) =>
                {
                    Some(index)
                }
                _ => None,
            })
            .max()
            .unwrap_or_else(|| {
                panic!("The navigation glass must cover module text {label:?}: {text_rect:?}")
            });
        assert!(
            glass_index < text_index,
            "Module text {label:?} is covered by navigation glass: text shape={text_index}, glass shape={glass_index}; hit-testing alone cannot detect this regression"
        );
        text_rect
    }

    struct Captures {
        directory: PathBuf,
        temporary: bool,
    }
    impl Drop for Captures {
        fn drop(&mut self) {
            if self.temporary {
                let _ = std::fs::remove_dir_all(&self.directory);
            }
        }
    }
    let requested = std::env::var_os("GENEZ_PANEL_CAPTURE_DIR").map(PathBuf::from);
    let captures = Captures {
        temporary: requested.is_none(),
        directory: requested.unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "genez-reopened-panels-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ))
        }),
    };
    std::fs::create_dir_all(&captures.directory).unwrap();

    for size in [[1519, 902], [1024, 620]] {
        for motion in [false, true] {
            for performance in [false, true] {
                let ctx = egui::Context::default();
                let (mut app, recorder) = fixture_app(&ctx, size, None);
                app.open_home_tab();
                crate::theme::set_reduced_motion(&ctx, !motion);
                crate::theme::set_performance_mode(&ctx, performance);
                let catalog = crate::profiles_ui_tests::catalog();
                let mut profiles = crate::profiles_ui::ProfileManager::default();
                profiles.active = Some(catalog.default_profile.clone());
                profiles.set_catalog(catalog);
                app.profiles = Some(profiles);
                let mut probe = Probe {
                    ctx,
                    app,
                    preview: crate::preview::PreviewRenderer::default(),
                    size,
                };
                probe.wait();
                probe.reveal_lower_rail();
                probe.click_id("rail_profiles");
                let initial = probe.wait();
                assert!(probe.app.panel == Some(Panel::Profiles));
                text_above_glass(&initial, &probe.ctx, "Couleurs de l’application");

                if motion {
                    probe.click_id("tool_panel_close");
                } else {
                    for pressed in [true, false] {
                        probe.step(
                            vec![egui::Event::Key {
                                key: Key::Escape,
                                physical_key: Some(Key::Escape),
                                pressed,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            }],
                            None,
                        );
                    }
                }
                probe.wait();
                assert!(probe.app.panel.is_none());
                assert!((navigation_rect(&probe.ctx).width() - 56.0).abs() < 0.1);
                probe.click_id("rail_profiles");
                probe.wait();
                assert!(probe.app.panel == Some(Panel::Profiles));
                assert!(probe.app.settings_display);

                let case = format!(
                    "{}x{}-motion-{}-performance-{}",
                    size[0], size[1], motion, performance
                );
                let path = captures
                    .directory
                    .join(format!("panel-reopened-{case}.png"));
                let reopened = probe.step(Vec::new(), Some(&path));
                let text_rect =
                    text_above_glass(&reopened, &probe.ctx, "Couleurs de l’application");
                let image = image::open(&path).unwrap().into_rgba8();
                let mut bright_text_pixels = 0;
                for y in text_rect.top().floor().max(0.0) as u32
                    ..(text_rect.bottom().ceil() as u32).min(size[1])
                {
                    for x in text_rect.left().floor().max(0.0) as u32
                        ..(text_rect.right().ceil() as u32).min(size[0])
                    {
                        let pixel = image.get_pixel(x, y).0;
                        bright_text_pixels += usize::from(
                            u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]) > 420,
                        );
                    }
                }
                assert!(
                    bright_text_pixels >= 8,
                    "Reopened module text is darkened: {case}"
                );

                let point =
                    crate::profiles_ui_tests::painted_text_rect(&reopened, "Profils").center();
                probe.click(point);
                let profiles = probe.wait();
                assert!(
                    !probe.app.settings_display,
                    "The actual Profils tab must respond"
                );
                text_above_glass(&profiles, &probe.ctx, "Votre profil");
                probe.click_id("rail_history");
                let history = probe.wait();
                assert!(probe.app.panel == Some(Panel::History));
                text_above_glass(&history, &probe.ctx, "Historique");
                probe.click_id("rail_profiles");
                let settings = probe.wait();
                probe.click(
                    crate::profiles_ui_tests::painted_text_rect(&settings, "Affichage").center(),
                );
                let final_output = probe.wait();
                assert!(probe.app.settings_display);
                text_above_glass(&final_output, &probe.ctx, "Couleurs de l’application");
                assert!(probe.app.view == View::Home);
                assert!(probe.app.browser.active().unwrap().frame.is_none());
                assert!(!has_page_activation(&recorder.take()));
            }
        }
    }
}

#[test]
fn dismissing_tools_releases_the_page_before_the_visual_exit_finishes() {
    let size = [1519, 902];
    for (panel, trigger, outside_click) in [
        (Panel::Menu, "genez_menu", false),
        (Panel::Menu, "genez_menu", true),
        (Panel::History, "rail_history", false),
        (Panel::History, "rail_history", true),
    ] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        app.reduced_motion = false;
        crate::theme::set_reduced_motion(&ctx, false);
        crate::theme::set_performance_mode(&ctx, false);
        settle(&mut app, &ctx, size, 1.0);
        click_id(&mut app, &ctx, size, 1.0, trigger);
        frame(&mut app, &ctx, size, 1.0, Vec::new());
        let opening = ctx
            .data(|data| data.get_temp::<f32>(egui::Id::new("minimal_tool_opacity")))
            .unwrap();
        assert!(
            opening > 0.0 && opening < 1.0,
            "The real tool must animate in"
        );
        // Simulated frames, no wall-clock sleep: allow the sheet to finish its
        // entrance before testing a separate dismissal and new user gesture.
        for _ in 0..30 {
            frame(&mut app, &ctx, size, 1.0, Vec::new());
        }
        assert_eq!(
            ctx.data(|data| data.get_temp::<f32>(egui::Id::new("minimal_tool_opacity"))),
            Some(1.0)
        );
        let ghost_point = tool_rect(&ctx).center();
        let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
        let original_uploads = app.live_renderer.upload_count();
        recorder.take();
        let outside = egui::pos2(800.0, 400.0);
        if outside_click {
            frame(
                &mut app,
                &ctx,
                size,
                1.0,
                vec![
                    egui::Event::PointerMoved(outside),
                    pointer_button(outside, egui::PointerButton::Primary, true),
                ],
            );
            assert!(app.panel.is_some());
            assert!(!has_page_activation(&recorder.take()));
        }
        let mut closing_events = if outside_click {
            vec![pointer_button(outside, egui::PointerButton::Primary, false)]
        } else {
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        closing_events.extend([
            egui::Event::Text("must not reach the website".into()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -36.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        frame(&mut app, &ctx, size, 1.0, closing_events);
        assert!(app.panel.is_none() && app.closing_panel == Some(panel));
        assert!(
            !has_page_activation(&recorder.take()),
            "The dismissal frame must not click, type, scroll or send keys to the website"
        );
        assert!(
            ctx.memory(|memory| memory.has_focus(egui::Id::new(trigger))),
            "Dismissing a tool returns focus to its real opener"
        );

        // This is the very next frame. Target the old panel itself so a stale
        // foreground hit layer cannot hide behind a successful outside click.
        frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![
                egui::Event::PointerMoved(ghost_point),
                pointer_button(ghost_point, egui::PointerButton::Primary, true),
            ],
        );
        let inputs = recorder.take();
        assert!(
            has_page_press(&inputs),
            "A new click must reach the page while the ghost is visible: {inputs:?}"
        );
        assert!(inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { focused: true })));
        let opacity = ctx
            .data(|data| data.get_temp::<f32>(egui::Id::new("minimal_tool_opacity")))
            .unwrap();
        assert!(
            opacity > 0.0 && opacity <= 1.0,
            "The test must exercise a visible outgoing ghost: {opacity}"
        );
        assert!(app.panel.is_none() && app.closing_panel.is_some());
        assert!(
            !ctx.memory(|memory| memory.has_focus(egui::Id::new("tool_panel_title"))
                || memory.has_focus(egui::Id::new("tool_panel_close")))
        );
        frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![
                pointer_button(ghost_point, egui::PointerButton::Primary, false),
                egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: Some(Key::ArrowDown),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Text("resumed".into()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -36.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let inputs = recorder.take();
        assert!(
            inputs.iter().any(|input| matches!(
                input,
                PageInput::Key { .. } | PageInput::KeyWithModifiers { .. }
            )),
            "Keyboard must return to the page: {inputs:?}"
        );
        assert!(
            inputs.iter().any(|input| matches!(input,
            PageInput::Text { text } if text == "resumed")),
            "Text must return to the page: {inputs:?}"
        );
        assert!(
            inputs
                .iter()
                .any(|input| matches!(input, PageInput::Wheel { .. })),
            "The outgoing ghost must not intercept wheel input: {inputs:?}"
        );
        let opacity = ctx
            .data(|data| data.get_temp::<f32>(egui::Id::new("minimal_tool_opacity")))
            .unwrap();
        assert!(
            opacity > 0.0 && opacity < 1.0,
            "The visible exit must progress while the page already receives input: {opacity}"
        );
        assert_eq!(app.live_renderer.upload_count(), original_uploads);
        assert!(Arc::ptr_eq(
            &original_frame,
            app.browser.active().unwrap().frame.as_ref().unwrap()
        ));
        for _ in 0..30 {
            frame(&mut app, &ctx, size, 1.0, Vec::new());
        }
        assert!(app.closing_panel.is_none());
        assert!(ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_tool_bounds")))
            .is_none());
    }
}

#[test]
fn tool_entry_announces_its_context_without_focusing_the_close_button() {
    let size = [1366, 768];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    let command = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    key(&mut app, &ctx, size, 1.0, Key::H, command);
    assert!(matches!(app.panel, Some(Panel::History)));
    let title = ctx
        .read_response(egui::Id::new("tool_panel_title"))
        .expect("Named tool context");
    assert!(
        title.has_focus(),
        "The tool must have a useful initial reading focus"
    );
    assert!(!ctx.memory(|memory| memory.has_focus(egui::Id::new("tool_panel_close"))));
    key(&mut app, &ctx, size, 1.0, Key::Tab, egui::Modifiers::NONE);
    assert!(
        ctx.memory(|memory| memory.has_focus(egui::Id::new("tool_panel_close"))),
        "The explicit close action remains reachable from the reading anchor"
    );
    key(&mut app, &ctx, size, 1.0, Key::Tab, egui::Modifiers::NONE);
    assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("history_toggle"))));
    assert!(!app.browser.settings.history_disabled);
    key(
        &mut app,
        &ctx,
        size,
        1.0,
        Key::Escape,
        egui::Modifiers::NONE,
    );
    assert!(app.panel.is_none());
    assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("rail_history"))));
}

#[test]
fn reduced_motion_and_performance_keep_tools_usable_and_identity_unchanged() {
    let size = [1366, 768];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    settle(&mut app, &ctx, size, 1.0);
    let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
    let original_identity = app.browser.settings.clone();
    for performance in [false, true, false] {
        crate::theme::set_performance_mode(&ctx, performance);
        click_id(&mut app, &ctx, size, 1.0, "address_security");
        let opened = frame(&mut app, &ctx, size, 1.0, Vec::new());
        assert!(app.panel == Some(Panel::Security));
        assert_eq!(
            ctx.data(|data| data.get_temp::<f32>(egui::Id::new("minimal_tool_opacity"))),
            Some(1.0),
            "Reduced motion must not leave an intermediate sheet"
        );
        assert!(rendered_text(&opened).contains("example.test"));
        assert_eq!(
            app.browser.settings, original_identity,
            "Presentation preferences cannot change protection or browser identity"
        );
        assert!(Arc::ptr_eq(
            &original_frame,
            app.browser.active().unwrap().frame.as_ref().unwrap()
        ));
        key(
            &mut app,
            &ctx,
            size,
            1.0,
            Key::Escape,
            egui::Modifiers::NONE,
        );
        assert!(app.panel.is_none() && app.closing_panel.is_none());
        recorder.take();
        click(&mut app, &ctx, size, 1.0, egui::pos2(700.0, 400.0));
        assert!(has_page_press(&recorder.take()));
    }
}

#[test]
fn custom_palette_is_painted_by_toolbar_and_module_selection_without_changing_the_site() {
    fn any_shape(shape: &egui::Shape, predicate: &dyn Fn(&egui::Shape) -> bool) -> bool {
        predicate(shape)
            || matches!(shape, egui::Shape::Vec(shapes) if shapes.iter().any(|shape| any_shape(shape, predicate)))
    }
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let real_frame = std::env::var_os("GENEZ_MINIMAL_PAGE_FRAME")
        .map(PathBuf::from)
        .and_then(|source| supplied_frame(&source, size));
    let (mut app, recorder) = fixture_app(&ctx, size, real_frame.clone());
    if real_frame.is_some() {
        app.browser.tabs[0].address = std::env::var("GENEZ_MINIMAL_PAGE_URL")
            .unwrap_or_else(|_| "https://genez.local/welcome".into());
        app.browser.tabs[0].title = std::env::var("GENEZ_MINIMAL_PAGE_TITLE")
            .unwrap_or_else(|_| "Laboratoire Servo".into());
        app.sync_address();
    }
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    let initial = settle(&mut app, &ctx, size, 1.0);
    let original_page = page_rect(&initial);
    let original_frame = app.browser.active().unwrap().frame.clone().unwrap();
    let original_session = app.browser.current_session_key();
    let original_settings = app.browser.settings.clone();
    let original_address = app.browser.active().unwrap().address.clone();
    let original_uploads = app.live_renderer.upload_count();
    let palette = crate::theme::Palette {
        toolbar: egui::Color32::from_rgb(28, 16, 39),
        rail_selected: egui::Color32::from_rgb(74, 51, 86),
        rail_selected_text: egui::Color32::from_rgb(255, 222, 155),
        ..Default::default()
    };
    recorder.take();
    crate::theme::set_colors(&ctx, palette).unwrap();
    for trigger in ["rail_history", "rail_profiles"] {
        click_id(&mut app, &ctx, size, 1.0, trigger);
        let output = settle(&mut app, &ctx, size, 1.0);
        let target = ctx.read_response(egui::Id::new(trigger)).unwrap().rect;
        assert!(
            output
                .shapes
                .iter()
                .any(|clipped| any_shape(&clipped.shape, &|shape| {
                    matches!(shape, egui::Shape::Rect(rect)
                if rect.fill == palette.toolbar
                    && (rect.rect.top() - crate::shell::TABS_HEIGHT).abs() < 0.1
                    && (rect.rect.height() - crate::shell::TOOLBAR_HEIGHT).abs() < 0.1
                    && (rect.rect.width() - size[0] as f32).abs() < 0.1)
                })),
            "The toolbar must paint the chosen surface color"
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|clipped| any_shape(&clipped.shape, &|shape| {
                    matches!(shape, egui::Shape::Rect(rect)
                if rect.fill == palette.rail_selected && rect.rect == target)
                })),
            "The active module must paint the chosen rail selection surface: {trigger}"
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|clipped| any_shape(&clipped.shape, &|shape| {
                    matches!(shape, egui::Shape::Circle(circle)
                if circle.stroke.color == palette.rail_selected_text
                    && target.contains_rect(shape.visual_bounding_rect()))
                })),
            "The active module icon must paint the chosen selection text color: {trigger}"
        );
        assert_left_module(&ctx, &output, original_page, trigger);
        assert_eq!(app.browser.current_session_key(), original_session);
        assert_eq!(app.browser.settings, original_settings);
        assert_eq!(app.browser.active().unwrap().address, original_address);
        assert_eq!(app.browser.tabs.len(), 1);
        assert!(app.view == View::Browser);
        assert!(Arc::ptr_eq(
            &original_frame,
            app.browser.active().unwrap().frame.as_ref().unwrap()
        ));
        assert_eq!(app.live_renderer.upload_count(), original_uploads);
        let inputs = recorder.take();
        assert!(!has_page_activation(&inputs));
        assert!(!inputs
            .iter()
            .any(|input| matches!(input, PageInput::Resize { .. } | PageInput::Evaluate { .. })));
    }

    // Uniform unit-test pixels never become an exported visited website.
    if let (Some(directory), Some(source)) =
        (std::env::var_os("GENEZ_MINIMAL_CAPTURE_DIR"), real_frame)
    {
        let directory = PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("minimal-custom-theme-1519x902.png");
        // A fresh context makes the preview own every texture delta. Reusing
        // the warmed assertion context would lose its initial texture uploads.
        let capture_ctx = egui::Context::default();
        let (mut capture_app, _) = fixture_app(&capture_ctx, size, Some(source.clone()));
        capture_app.browser.tabs[0].address = original_address.clone();
        capture_app.browser.tabs[0].title = app.browser.active().unwrap().title.clone();
        capture_app.sync_address();
        capture_app.reduced_motion = true;
        crate::theme::set_reduced_motion(&capture_ctx, true);
        crate::theme::set_colors(&capture_ctx, palette).unwrap();
        capture_app.toggle_panel(&capture_ctx, Panel::Profiles);
        let mut preview = crate::preview::PreviewRenderer::default();
        for index in 0..4 {
            let output = frame(&mut capture_app, &capture_ctx, size, 1.0, Vec::new());
            preview
                .write(
                    &capture_ctx,
                    output,
                    size,
                    (index == 3).then_some(path.as_path()),
                )
                .unwrap();
        }
        let compared =
            assert_preserved_page_pixels(&path, &source, Some(tool_paint_rect(&capture_ctx)));
        std::fs::write(
            directory.join("custom-theme-source.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "capture": "minimal-custom-theme-1519x902.png",
                "source": std::env::var_os("GENEZ_MINIMAL_PAGE_FRAME").map(PathBuf::from),
                "source_pixels_resized": false,
                "visible_site_pixels_compared": compared,
                "toolbar_rgb": [28, 16, 39],
                "rail_selected_rgb": [74, 51, 86],
                "rail_selected_text_rgb": [255, 222, 155]
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

fn has_page_activation(inputs: &[PageInput]) -> bool {
    inputs.iter().any(|input| {
        matches!(
            input,
            PageInput::Pointer {
                action: PointerAction::Down,
                ..
            } | PageInput::Mouse {
                action: PointerAction::Down,
                ..
            } | PageInput::Key { .. }
                | PageInput::KeyWithModifiers { .. }
                | PageInput::Text { .. }
                | PageInput::Wheel { .. }
        )
    })
}

fn pointer_button(point: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: point,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn resize_commands(output: &egui::FullOutput) -> Vec<egui::ResizeDirection> {
    output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .filter_map(|command| match command {
            egui::ViewportCommand::BeginResize(direction) => Some(*direction),
            _ => None,
        })
        .collect()
}

fn assert_no_drag_or_close(output: &egui::FullOutput) {
    assert!(!output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .any(|command| matches!(
            command,
            egui::ViewportCommand::StartDrag | egui::ViewportCommand::Close
        )));
}

#[test]
fn main_window_title_drag_starts_for_each_fresh_press_without_covering_tab_controls() {
    fn drag_count(output: &egui::FullOutput) -> usize {
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .filter(|command| matches!(command, egui::ViewportCommand::StartDrag))
            .count()
    }
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    let free = egui::pos2(1000.0, 24.0);
    assert_eq!(
        drag_count(&frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![egui::Event::PointerMoved(free)]
        )),
        0
    );
    for _ in 0..2 {
        let pressed = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![pointer_button(free, egui::PointerButton::Primary, true)],
        );
        assert_eq!(
            drag_count(&pressed),
            1,
            "A fresh native gesture starts immediately"
        );
        let moved = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![egui::Event::PointerMoved(free + egui::vec2(3.0, 0.0))],
        );
        assert_eq!(
            drag_count(&moved),
            0,
            "A held gesture must not restart native dragging"
        );
        let released = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![pointer_button(free, egui::PointerButton::Primary, false)],
        );
        assert_eq!(drag_count(&released), 0);
        // Separate the next independent press from the intentional double-click action.
        for _ in 0..30 {
            frame(&mut app, &ctx, size, 1.0, Vec::new());
        }
    }
    let tab_id = app.browser.tabs[0].id;
    for id in [
        egui::Id::new("genez_new_tab"),
        egui::Id::new(("browser_tab", tab_id)),
        egui::Id::new("genez_maximize"),
    ] {
        let point = ctx.read_response(id).unwrap().rect.center();
        for pressed in [true, false] {
            let output = frame(
                &mut app,
                &ctx,
                size,
                1.0,
                vec![
                    egui::Event::PointerMoved(point),
                    pointer_button(point, egui::PointerButton::Primary, pressed),
                ],
            );
            assert_eq!(
                drag_count(&output),
                0,
                "Interactive tab/window targets must not start dragging"
            );
        }
        settle(&mut app, &ctx, size, 1.0);
    }
}

fn has_page_press(inputs: &[PageInput]) -> bool {
    inputs.iter().any(|input| {
        matches!(
            input,
            PageInput::Pointer {
                action: PointerAction::Down,
                ..
            }
        )
    })
}

#[test]
fn native_resize_starts_on_each_edge_press_once_and_owns_input_above_pages_and_panels() {
    use egui::ResizeDirection as Direction;
    let size = [1519, 902];
    let center = egui::pos2(700.0, 450.0);
    let edges = [
        (egui::pos2(759.5, 3.0), Direction::North),
        (egui::pos2(759.5, 899.0), Direction::South),
        (egui::pos2(3.0, 451.0), Direction::West),
        (egui::pos2(1516.0, 451.0), Direction::East),
        (egui::pos2(3.0, 3.0), Direction::NorthWest),
        (egui::pos2(1516.0, 3.0), Direction::NorthEast),
        (egui::pos2(3.0, 899.0), Direction::SouthWest),
        (egui::pos2(1516.0, 899.0), Direction::SouthEast),
    ];
    for scale in SCALES {
        for panel in [
            None,
            Some(Panel::Menu),
            Some(Panel::Security),
            Some(Panel::History),
        ] {
            for (point, direction) in edges {
                let ctx = egui::Context::default();
                let (mut app, recorder) = fixture_app(&ctx, size, None);
                settle(&mut app, &ctx, size, scale);
                if let Some(panel) = panel {
                    app.toggle_panel(&ctx, panel);
                    settle(&mut app, &ctx, size, scale);
                }
                recorder.take();
                let output = frame(
                    &mut app,
                    &ctx,
                    size,
                    scale,
                    vec![
                        egui::Event::PointerMoved(point),
                        pointer_button(point, egui::PointerButton::Primary, true),
                    ],
                );
                assert_eq!(resize_commands(&output), [direction]);
                assert_no_drag_or_close(&output);
                assert!(!has_page_press(&recorder.take()));
                assert!(
                    app.panel == panel,
                    "An edge press must not activate a shell action"
                );
                for events in [
                    vec![egui::Event::PointerMoved(center)],
                    vec![pointer_button(center, egui::PointerButton::Primary, false)],
                ] {
                    let output = frame(&mut app, &ctx, size, scale, events);
                    assert!(resize_commands(&output).is_empty());
                    assert_no_drag_or_close(&output);
                    assert!(!has_page_press(&recorder.take()));
                }
                if panel.is_some() {
                    key(
                        &mut app,
                        &ctx,
                        size,
                        scale,
                        Key::Escape,
                        egui::Modifiers::NONE,
                    );
                    assert!(app.panel.is_none());
                }
                recorder.take();
                click(&mut app, &ctx, size, scale, center);
                assert!(
                    has_page_press(&recorder.take()),
                    "Page input resumes after release"
                );
            }
        }
    }
}

#[test]
fn native_resize_ignores_secondary_buttons_existing_page_drags_and_finished_press_batches() {
    let size = [1519, 902];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    settle(&mut app, &ctx, size, 1.0);
    let edge = egui::pos2(1516.0, 451.0);
    let center = egui::pos2(700.0, 450.0);
    for pressed in [true, false] {
        let output = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![pointer_button(
                edge,
                egui::PointerButton::Secondary,
                pressed,
            )],
        );
        assert!(resize_commands(&output).is_empty());
        assert_no_drag_or_close(&output);
    }
    let _ = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![
            egui::Event::PointerMoved(center),
            pointer_button(center, egui::PointerButton::Primary, true),
        ],
    );
    assert!(has_page_press(&recorder.take()));
    let output = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![egui::Event::PointerMoved(edge)],
    );
    assert!(
        resize_commands(&output).is_empty(),
        "Resize cannot steal an existing page drag"
    );
    assert_no_drag_or_close(&output);
    let _ = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![pointer_button(edge, egui::PointerButton::Primary, false)],
    );
    let output = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![
            pointer_button(edge, egui::PointerButton::Primary, true),
            pointer_button(edge, egui::PointerButton::Primary, false),
        ],
    );
    assert!(
        resize_commands(&output).is_empty(),
        "A native resize cannot start after its release"
    );
    assert_no_drag_or_close(&output);

    let _ = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![pointer_button(edge, egui::PointerButton::Secondary, true)],
    );
    recorder.take();
    let output = frame(
        &mut app,
        &ctx,
        size,
        1.0,
        vec![
            pointer_button(edge, egui::PointerButton::Primary, true),
            pointer_button(edge, egui::PointerButton::Secondary, false),
        ],
    );
    assert!(
        resize_commands(&output).is_empty(),
        "Another button release invalidates the current Wayland press serial"
    );
    assert_no_drag_or_close(&output);
    assert!(!has_page_press(&recorder.take()));
}

#[test]
fn maximized_and_fullscreen_viewports_never_request_native_resize() {
    let size = [1519, 902];
    for (maximized, fullscreen) in [(true, false), (false, true)] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, size, None);
        settle(&mut app, &ctx, size, 1.0);
        for pressed in [true, false] {
            let output = frame_with_viewport(
                &mut app,
                &ctx,
                size,
                vec![pointer_button(
                    egui::pos2(1516.0, 899.0),
                    egui::PointerButton::Primary,
                    pressed,
                )],
                egui::ViewportInfo {
                    native_pixels_per_point: Some(1.0),
                    maximized: Some(maximized),
                    fullscreen: Some(fullscreen),
                    focused: Some(true),
                    ..Default::default()
                },
            );
            assert!(resize_commands(&output).is_empty());
            assert_no_drag_or_close(&output);
        }
    }
}

#[test]
fn cancelled_native_resize_does_not_keep_ownership_of_the_next_page_press() {
    let size = [1519, 902];
    for focus_lost in [false, true] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        settle(&mut app, &ctx, size, 1.0);
        let edge = egui::pos2(1516.0, 899.0);
        let output = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![pointer_button(edge, egui::PointerButton::Primary, true)],
        );
        assert_eq!(resize_commands(&output), [egui::ResizeDirection::SouthEast]);
        let _ = frame_with_viewport(
            &mut app,
            &ctx,
            size,
            vec![if focus_lost {
                egui::Event::WindowFocused(false)
            } else {
                egui::Event::PointerGone
            }],
            egui::ViewportInfo {
                native_pixels_per_point: Some(1.0),
                focused: Some(!focus_lost),
                ..Default::default()
            },
        );
        let _ = frame(
            &mut app,
            &ctx,
            size,
            1.0,
            vec![egui::Event::WindowFocused(true)],
        );
        recorder.take();
        click(&mut app, &ctx, size, 1.0, egui::pos2(700.0, 450.0));
        assert!(
            has_page_press(&recorder.take()),
            "A cancelled gesture cannot block the next page click"
        );
    }
}

fn supplied_frame(source: &Path, size: [u32; 2]) -> Option<Arc<PageFrame>> {
    let [width, height] = page_size(size);
    let path = if source.is_dir() {
        source.join(format!("page-{width}x{height}.png"))
    } else {
        source.to_owned()
    };
    if !path.exists() {
        eprintln!(
            "No real Servo frame for {width}x{height}: {}",
            path.display()
        );
        return None;
    }
    let image = image::open(&path)
        .unwrap_or_else(|error| panic!("Cannot decode Servo frame {}: {error}", path.display()))
        .into_rgba8();
    if image.width() != width || image.height() != height {
        eprintln!(
            "Skipping {}: native size does not match {width}x{height}",
            path.display()
        );
        return None;
    }
    Some(Arc::new(PageFrame {
        width,
        height,
        rgba: image.into_raw(),
        revision: 1,
        damage: None,
    }))
}

fn assert_preserved_page_pixels(
    path: &Path,
    source: &PageFrame,
    excluded: Option<egui::Rect>,
) -> u64 {
    let capture = image::open(path).unwrap().into_rgba8();
    let mut compared = 0;
    for y in 0..source.height {
        for x in 0..source.width {
            let (screen_x, screen_y) = (x + RAIL_WIDTH, y + PAGE_TOP);
            if excluded.is_some_and(|rect| {
                rect.contains(egui::pos2(screen_x as f32 + 0.5, screen_y as f32 + 0.5))
            }) {
                continue;
            }
            let offset = ((y * source.width + x) * 4) as usize;
            assert_eq!(
                capture.get_pixel(screen_x, screen_y).0.as_slice(),
                &source.rgba[offset..offset + 4],
                "Page pixels changed at ({x}, {y}) in {}",
                path.display()
            );
            compared += 1;
        }
    }
    assert!(
        compared > 0,
        "At least part of the native page remains visible"
    );
    compared
}

#[test]
fn export_minimal_captures_only_when_requested_and_never_synthesize_a_visited_site() {
    let Some(directory) = std::env::var_os("GENEZ_MINIMAL_CAPTURE_DIR") else {
        return;
    };
    let directory = PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    let source = std::env::var_os("GENEZ_MINIMAL_PAGE_FRAME").map(PathBuf::from);
    let mut exported = Vec::new();
    let mut visible_site_pixels_compared = 0_u64;
    for size in SIZES {
        let real_frame = source
            .as_deref()
            .and_then(|source| supplied_frame(source, size));
        for (name, panel) in [
            ("navigation", None),
            ("menu", Some(Panel::Menu)),
            ("security", Some(Panel::Security)),
            ("favorites", Some(Panel::Favorites)),
            ("keyring", Some(Panel::Keyring)),
            ("analysis", Some(Panel::Analysis)),
            ("home", None),
        ] {
            if name != "home" && real_frame.is_none() {
                continue;
            }
            let ctx = egui::Context::default();
            let (mut app, _) = fixture_app(&ctx, size, real_frame.clone());
            app.browser.tabs[0].address = std::env::var("GENEZ_MINIMAL_PAGE_URL")
                .unwrap_or_else(|_| "https://genez.local/welcome".into());
            app.browser.tabs[0].title = std::env::var("GENEZ_MINIMAL_PAGE_TITLE")
                .unwrap_or_else(|_| "Laboratoire Servo".into());
            app.sync_address();
            if name == "home" {
                app.view = View::Home;
            } else if let Some(panel) = panel {
                app.toggle_panel(&ctx, panel);
            }
            let path = directory.join(format!("minimal-{name}-{}x{}.png", size[0], size[1]));
            let mut preview = crate::preview::PreviewRenderer::default();
            for tick in 0..30 {
                let output = frame(&mut app, &ctx, size, 1.0, Vec::new());
                preview
                    .write(&ctx, output, size, (tick == 29).then_some(path.as_path()))
                    .unwrap();
            }
            if name != "home" {
                visible_site_pixels_compared += assert_preserved_page_pixels(
                    &path,
                    real_frame
                        .as_ref()
                        .expect("Only real page frames are exported"),
                    panel.map(|_| tool_paint_rect(&ctx)),
                );
            }
            exported.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    std::fs::write(
        directory.join("capture-source.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "renderer": "real egui shell and CPU mesh export",
            "page_frame_source": source,
            "page_pixels_resized_or_restyled": false,
            "uniform_test_fixtures_exported_as_sites": false,
            "visible_site_pixels_identical": visible_site_pixels_compared > 0,
            "visible_site_pixels_compared": visible_site_pixels_compared,
            "captures": exported,
            "limits": "External Servo pixels; no Internet or interactive desktop validation"
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn export_browser_owned_states_only_when_requested() {
    let Some(directory) = std::env::var_os("GENEZ_MINIMAL_CAPTURE_DIR") else {
        return;
    };
    let directory = PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    let size = [1024, 620];
    let mut captures = Vec::new();
    for name in ["home-module", "loading", "error", "missing-image"] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, size, None);
        app.reduced_motion = true;
        crate::theme::set_reduced_motion(&ctx, true);
        if name == "home-module" {
            app.view = View::Home;
            app.toggle_panel(&ctx, Panel::Favorites);
        } else {
            let tab = &mut app.browser.tabs[0];
            tab.frame = None;
            tab.loading = name == "loading";
            tab.error = (name == "error")
                .then(|| "Erreur d’interface de test ; aucun accès réseau.".to_owned());
        }
        let path = directory.join(format!("browser-ui-{name}-1024x620.png"));
        let mut preview = crate::preview::PreviewRenderer::default();
        for index in 0..4 {
            let output = frame(&mut app, &ctx, size, 1.0, Vec::new());
            preview
                .write(&ctx, output, size, (index == 3).then_some(path.as_path()))
                .unwrap();
        }
        captures.push(path.file_name().unwrap().to_string_lossy().into_owned());
    }
    std::fs::write(
        directory.join("browser-owned-states.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "renderer": "real egui browser-owned surfaces",
            "state_injected_for_ui_validation": true,
            "site_rendering_or_network_success_claimed": false,
            "captures": captures,
            "limits": "UI state fixtures only; no website content, native worker or HTTP exercised"
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn history_switch_purges_tabs_and_resumes_without_backfill() {
    let ctx = egui::Context::default();
    let size = [1024, 620];
    let (mut app, _) = fixture_app(&ctx, size, None);
    app.reduced_motion = true;
    crate::theme::set_reduced_motion(&ctx, true);
    settle(&mut app, &ctx, size, 1.0);
    app.toggle_favorite();
    let favorites: Vec<_> = app.favorites.iter().map(|f| f.url.clone()).collect();
    app.browser.new_tab();
    app.browser.tabs[1].address = "https://other.example/private".into();
    settle(&mut app, &ctx, size, 1.0);
    click_id(&mut app, &ctx, size, 1.0, "rail_history");
    settle(&mut app, &ctx, size, 1.0);
    click_id(&mut app, &ctx, size, 1.0, "history_toggle");
    let output = settle(&mut app, &ctx, size, 1.0);
    assert!(app.browser.settings.history_disabled);
    assert!(rendered_text(&output).contains("Historique désactivé"));
    assert_eq!(app.browser.tabs.len(), 1);
    assert!(app.browser.active().unwrap().address.is_empty());
    assert!(app.visits.is_empty() && app.observed_locations.is_empty());
    assert_eq!(
        app.favorites
            .iter()
            .map(|f| f.url.clone())
            .collect::<Vec<_>>(),
        favorites
    );
    app.browser.tabs[0].address = "https://during-off.example/".into();
    settle(&mut app, &ctx, size, 1.0);
    assert!(app.visits.is_empty());
    click_id(&mut app, &ctx, size, 1.0, "history_toggle");
    settle(&mut app, &ctx, size, 1.0);
    assert!(!app.browser.settings.history_disabled);
    assert!(app.visits.is_empty());
    assert!(app.browser.session_snapshot().tabs[0].address().is_none());
    app.browser.new_tab();
    app.browser.tabs[1].address = "https://after.example/".into();
    settle(&mut app, &ctx, size, 1.0);
    assert_eq!(app.visits.len(), 1);
}

#[test]
fn interface_language_switches_in_place_without_translating_sites_or_user_data() {
    use crate::{
        branding::tests::capture_dir,
        i18n::Language,
        profiles_ui_tests::{button_surface_rect, painted_text_rect},
        theme,
    };
    let size = [900, 620];
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, size, None);
    theme::set_reduced_motion(&ctx, true);
    let languages = app.browser.settings.identity.languages.clone();
    app.browser.tabs[0].title = "Historique".into();
    let original = app.browser.current_session_key();
    let captures = capture_dir("GENEZ_LANGUAGE_CAPTURE_DIR");
    let mut preview = crate::preview::PreviewRenderer::default();
    // Forward texture changes even on frames that are not exported.
    let mut draw = |app: &mut GenezApp, events: Vec<egui::Event>, name: Option<&str>| {
        let output = frame(app, &ctx, size, 1., events);
        if let Some(dir) = &captures {
            preview
                .write(
                    &ctx,
                    output.clone(),
                    size,
                    name.map(|n| dir.join(n)).as_deref(),
                )
                .unwrap();
        }
        output
    };
    recorder.take();
    app.toggle_panel(&ctx, Panel::Profiles);
    for _ in 0..3 {
        draw(&mut app, vec![], None);
    }
    let before = draw(&mut app, vec![], Some("settings-fr.png"));
    let pos = button_surface_rect(&before, "English").center();
    for pressed in [true, false] {
        draw(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
            None,
        );
    }
    assert_eq!(theme::language(&ctx), Language::English);
    for _ in 0..3 {
        draw(&mut app, vec![], None);
    }
    let after = draw(&mut app, vec![], Some("settings-en.png"));
    for label in [
        "Profiles and settings",
        "Display",
        "Profiles",
        "Interface language",
        "English",
        "Français",
        "Top",
        "Left",
        "Right",
    ] {
        painted_text_rect(&after, label);
    }
    assert!(app.panel == Some(Panel::Profiles));
    assert_eq!(app.browser.settings.identity.languages, languages);
    assert_eq!(app.browser.current_session_key(), original);
    assert!(!has_page_activation(&recorder.take()));
    app.close_panel(&ctx);
    app.open_home_tab();
    app.favorites[0].title = "Paramètres du profil".into();
    for _ in 0..3 {
        draw(&mut app, vec![], None);
    }
    let home = draw(&mut app, vec![], Some("home-en.png"));
    for label in [
        "Historique",
        "New tab",
        "Your bookmarks",
        "History",
        "Downloads",
        "Privacy",
        "Paramètres du profil",
    ] {
        painted_text_rect(&home, label);
    }
    assert_eq!(crate::i18n::current(), Language::French);
}
