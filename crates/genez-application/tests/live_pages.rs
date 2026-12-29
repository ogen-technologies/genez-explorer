use genez_application::{
    Browser, FetchRequest, FetchResponse, NetworkPort, PageEvent, PageExternalFrame, PageFrame,
    PageInput, PageOpen, PagePort, PageStorageSite, PageSurface, PageSurfaceResource, ScriptPort,
    SessionKey,
};
use genez_domain::{
    analysis::{AnalysisEvent, EventKind, EventOutcome},
    security::{CookiePolicy, SecurityProfile, SecuritySettings},
};
use genez_engine::BrowserEngine;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Network(Mutex<Vec<String>>);
impl NetworkPort for Network {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        self.0.lock().unwrap().push(request.url.to_string());
        assert!(request.cookie_header.is_none());
        Ok(FetchResponse {status:200,headers:vec![("content-type".into(),"text/html".into()),("content-security-policy".into(),"script-src 'none'".into())],body:"<title>Initial</title><link rel=stylesheet href='/style.css'><script>throw 'must run only in Servo';</script><p>Initial inventory</p>".into(),bytes:150})
    }
}
struct NeverScripts;
impl ScriptPort for NeverScripts {
    fn execute(
        &self,
        _: &genez_script::ScriptInput,
        _: &AtomicBool,
    ) -> Result<genez_script::ScriptOutput, String> {
        panic!("A live page must not execute a second JavaScript engine");
    }
}
#[derive(Default)]
struct Pages {
    opens: Mutex<Vec<PageOpen>>,
    events: Mutex<Vec<PageEvent>>,
    closed: Mutex<Vec<SessionKey>>,
    inputs: Mutex<Vec<SessionKey>>,
    pause: AtomicBool,
}
impl PagePort for Pages {
    fn open(&self, request: PageOpen) -> Result<(), String> {
        self.opens.lock().unwrap().push(request);
        while self.pause.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
    fn input(&self, key: SessionKey, _: PageInput) -> Result<(), String> {
        self.inputs.lock().unwrap().push(key);
        Ok(())
    }
    fn close(&self, key: SessionKey) {
        self.closed.lock().unwrap().push(key);
    }
    fn poll(&self) -> Vec<PageEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
}
impl Pages {
    fn push(&self, event: PageEvent) {
        self.events.lock().unwrap().push(event);
    }
}
fn setup() -> (Browser, Arc<Network>, Arc<Pages>) {
    let network = Arc::new(Network::default());
    let pages = Arc::new(Pages::default());
    let mut browser = Browser::with_page_runtime(
        network.clone(),
        Arc::new(BrowserEngine::new()),
        Arc::new(NeverScripts),
        pages.clone(),
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    (browser, network, pages)
}
fn wait(browser: &mut Browser, condition: impl Fn(&Browser) -> bool) {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        browser.poll();
        if condition(browser) {
            return;
        }
        assert!(Instant::now() < until, "condition not reached");
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn frame(key: SessionKey, revision: u64) -> PageEvent {
    PageEvent::Frame {
        key,
        frame: Arc::new(PageFrame {
            width: 2,
            height: 2,
            rgba: vec![0u8; 16],
            revision,
            damage: None,
        }),
    }
}

/// Only an ownership probe. No native image, fence, renderer or performance
/// capability is implemented or inferred by this dummy application resource.
#[derive(Debug)]
struct DummyPageSurfaceResource(Arc<AtomicUsize>);
impl PageSurfaceResource for DummyPageSurfaceResource {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl Drop for DummyPageSurfaceResource {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn external(revision: u64, drops: &Arc<AtomicUsize>) -> PageSurface {
    PageSurface::External(Arc::new(PageExternalFrame {
        width: 2,
        height: 2,
        revision,
        epoch: 1,
        slot: 0,
        frame_id: revision,
        resource: Arc::new(DummyPageSurfaceResource(drops.clone())),
    }))
}

fn open_surface_fixture() -> (Browser, Arc<Pages>, SessionKey) {
    let (mut browser, _, pages) = setup();
    browser.navigate("https://surfaces.test/").unwrap();
    wait(&mut browser, |browser| {
        browser.active().unwrap().document.is_some()
    });
    let key = browser.current_session_key().unwrap();
    (browser, pages, key)
}

#[test]
fn cpu_and_external_surfaces_share_the_current_generation_revision_order() {
    let (mut browser, pages, key) = open_surface_fixture();
    pages.push(frame(key, 10));
    browser.poll();
    let tab = browser.active().unwrap();
    let PageSurface::Cpu(cpu) = tab.surface.as_ref().unwrap() else {
        panic!("CPU surface expected")
    };
    assert!(Arc::ptr_eq(cpu, tab.frame.as_ref().unwrap()));
    let current_drops = Arc::new(AtomicUsize::new(0));
    pages.push(PageEvent::Surface {
        key,
        surface: external(11, &current_drops),
    });
    browser.poll();
    assert!(browser.active().unwrap().frame.is_none());
    assert!(
        matches!(browser.active().unwrap().surface.as_ref(), Some(PageSurface::External(frame)) if frame.revision==11)
    );
    let stale_drops = Arc::new(AtomicUsize::new(0));
    for revision in [9, 10, 11] {
        pages.push(frame(key, revision));
        pages.push(PageEvent::Surface {
            key,
            surface: external(revision, &stale_drops),
        });
    }
    browser.poll();
    assert_eq!(stale_drops.load(Ordering::SeqCst), 3);
    assert_eq!(current_drops.load(Ordering::SeqCst), 0);
    assert_eq!(
        browser
            .active()
            .unwrap()
            .surface
            .as_ref()
            .unwrap()
            .revision(),
        11
    );
    pages.push(frame(key, 12));
    browser.poll();
    assert_eq!(
        current_drops.load(Ordering::SeqCst),
        1,
        "CPU fallback releases the old external resource"
    );
    let tab = browser.active().unwrap();
    let PageSurface::Cpu(cpu) = tab.surface.as_ref().unwrap() else {
        panic!("CPU fallback expected")
    };
    assert_eq!(cpu.revision, 12);
    assert!(Arc::ptr_eq(cpu, tab.frame.as_ref().unwrap()));
    pages.push(PageEvent::Surface {
        key,
        surface: external(13, &current_drops),
    });
    browser.poll();
    assert_eq!(
        browser
            .active()
            .unwrap()
            .surface
            .as_ref()
            .unwrap()
            .revision(),
        13
    );
    assert!(browser.active().unwrap().frame.is_none());
    drop(browser);
    assert_eq!(current_drops.load(Ordering::SeqCst), 2);
}

#[test]
fn invalid_external_metadata_is_rejected_before_it_can_become_a_tab_surface() {
    type InvalidFrame = (&'static str, fn(&mut PageExternalFrame));
    let cases: [InvalidFrame; 8] = [
        ("zero width", |frame| frame.width = 0),
        ("zero height", |frame| frame.height = 0),
        ("oversized width", |frame| frame.width = 4097),
        ("oversized height", |frame| frame.height = 4097),
        ("oversized pixel budget", |frame| {
            frame.width = 4096;
            frame.height = 4096;
        }),
        ("zero epoch", |frame| frame.epoch = 0),
        ("zero frame id", |frame| frame.frame_id = 0),
        ("out of range slot", |frame| frame.slot = 3),
    ];
    for (name, corrupt) in cases {
        let (mut browser, pages, key) = open_surface_fixture();
        let drops = Arc::new(AtomicUsize::new(0));
        let mut surface = external(1, &drops);
        let PageSurface::External(frame) = &mut surface else {
            unreachable!()
        };
        corrupt(Arc::get_mut(frame).unwrap());
        pages.push(PageEvent::Surface { key, surface });
        browser.poll();
        let tab = browser.active().unwrap();
        assert!(tab.surface.is_none() && tab.frame.is_none(), "{name}");
        assert!(!tab.live_page, "{name}");
        assert!(
            tab.error
                .as_ref()
                .is_some_and(|error| error.contains("Surface")),
            "{name}"
        );
        assert!(pages.closed.lock().unwrap().contains(&key), "{name}");
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "{name}: an invalid event cannot retain its opaque resource"
        );
    }
    let (mut browser, pages, key) = open_surface_fixture();
    pages.push(PageEvent::Surface {
        key,
        surface: PageSurface::Cpu(Arc::new(PageFrame {
            width: 2,
            height: 2,
            revision: 1,
            rgba: vec![0; 15],
            damage: None,
        })),
    });
    browser.poll();
    assert!(browser.active().unwrap().surface.is_none());
    assert!(!browser.active().unwrap().live_page);
    assert!(pages.closed.lock().unwrap().contains(&key));
}

#[test]
fn hidden_external_resources_are_released_without_closing_the_page_and_cpu_frames_are_retained() {
    let (mut browser, pages, key) = open_surface_fixture();
    let drops = Arc::new(AtomicUsize::new(0));
    pages.push(PageEvent::Surface {
        key,
        surface: external(1, &drops),
    });
    browser.poll();
    let renderer_lease = browser.active().unwrap().surface.clone().unwrap();
    browser.set_page_presented(false);
    assert!(browser.active().unwrap().surface.is_none());
    assert!(browser.active().unwrap().live_page);
    assert!(!pages.closed.lock().unwrap().contains(&key));
    assert_eq!(
        drops.load(Ordering::SeqCst),
        0,
        "A live renderer lease still owns its final draw"
    );
    drop(renderer_lease);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    pages.push(frame(key, 2));
    browser.poll();
    browser.set_page_presented(false);
    let tab = browser.active().unwrap();
    let PageSurface::Cpu(cpu) = tab.surface.as_ref().unwrap() else {
        panic!("CPU snapshot should remain available")
    };
    assert!(Arc::ptr_eq(cpu, tab.frame.as_ref().unwrap()));
}

#[test]
fn hidden_tabs_reject_stale_images_until_a_new_session_resets_revision_order() {
    let (mut browser, pages, key) = open_surface_fixture();
    let drops = Arc::new(AtomicUsize::new(0));
    pages.push(PageEvent::Surface {
        key,
        surface: external(20, &drops),
    });
    browser.poll();
    browser.set_page_presented(false);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(browser.active().unwrap().surface.is_none());
    assert!(browser.active().unwrap().frame.is_none());

    for revision in [19, 20] {
        pages.push(frame(key, revision));
        pages.push(PageEvent::Surface {
            key,
            surface: PageSurface::Cpu(Arc::new(PageFrame {
                width: 2,
                height: 2,
                rgba: vec![0; 16],
                revision,
                damage: None,
            })),
        });
        pages.push(PageEvent::Surface {
            key,
            surface: external(revision, &drops),
        });
    }
    browser.poll();
    let tab = browser.active().unwrap();
    assert!(tab.surface.is_none(), "Hiding must preserve revision order");
    assert!(
        tab.frame.is_none(),
        "A stale CPU fallback must stay rejected"
    );
    assert!(tab.live_page);
    assert_eq!(drops.load(Ordering::SeqCst), 3);

    pages.push(PageEvent::Surface {
        key,
        surface: external(21, &drops),
    });
    browser.poll();
    assert_eq!(
        browser
            .active()
            .unwrap()
            .surface
            .as_ref()
            .unwrap()
            .revision(),
        21
    );
    browser.set_page_presented(false);
    assert_eq!(drops.load(Ordering::SeqCst), 4);

    browser
        .navigate("https://surfaces.test/new-session")
        .unwrap();
    wait(&mut browser, |browser| {
        browser.active().unwrap().document.is_some()
    });
    let next = browser.current_session_key().unwrap();
    assert_ne!(next, key);
    pages.push(PageEvent::Surface {
        key,
        surface: external(999, &drops),
    });
    pages.push(frame(next, 1));
    browser.poll();
    let tab = browser.active().unwrap();
    assert_eq!(tab.frame.as_ref().unwrap().revision, 1);
    assert_eq!(tab.surface.as_ref().unwrap().revision(), 1);
    assert!(tab.error.is_none());
    assert_eq!(drops.load(Ordering::SeqCst), 5);
}

#[test]
fn selecting_another_tab_and_replacing_a_surface_drop_only_unleased_resources() {
    let (mut browser, pages, key) = open_surface_fixture();
    let drops = Arc::new(AtomicUsize::new(0));
    pages.push(PageEvent::Surface {
        key,
        surface: external(1, &drops),
    });
    browser.poll();
    let renderer_lease = browser.active().unwrap().surface.clone().unwrap();
    pages.push(PageEvent::Surface {
        key,
        surface: external(2, &drops),
    });
    browser.poll();
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(renderer_lease);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    let other = browser.new_tab();
    browser.set_page_presented(true);
    assert_eq!(browser.active_tab, other);
    let previous = browser.tabs.iter().find(|tab| tab.id == key.tab).unwrap();
    assert!(previous.surface.is_none());
    assert!(previous.live_page);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    assert!(!pages.closed.lock().unwrap().contains(&key));
}

#[test]
fn navigation_close_and_browser_drop_cannot_retain_or_resurrect_external_resources() {
    let (mut browser, pages, old) = open_surface_fixture();
    let drops = Arc::new(AtomicUsize::new(0));
    pages.push(PageEvent::Surface {
        key: old,
        surface: external(20, &drops),
    });
    browser.poll();
    browser.navigate("https://surfaces.test/next").unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    wait(&mut browser, |browser| {
        browser.active().unwrap().document.is_some()
    });
    let key = browser.current_session_key().unwrap();
    assert_ne!(key, old);
    pages.push(PageEvent::Surface {
        key: old,
        surface: external(999, &drops),
    });
    pages.push(PageEvent::Surface {
        key,
        surface: external(1, &drops),
    });
    browser.poll();
    assert_eq!(
        drops.load(Ordering::SeqCst),
        2,
        "The previous generation event is dropped immediately"
    );
    assert_eq!(
        browser
            .active()
            .unwrap()
            .surface
            .as_ref()
            .unwrap()
            .revision(),
        1
    );
    assert!(browser.active().unwrap().error.is_none());
    browser.close_tab(key.tab);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
    pages.push(PageEvent::Surface {
        key,
        surface: external(1000, &drops),
    });
    browser.poll();
    assert_eq!(drops.load(Ordering::SeqCst), 4);
    browser.navigate("https://surfaces.test/profile").unwrap();
    wait(&mut browser, |browser| {
        browser.active().unwrap().document.is_some()
    });
    let profile = browser.current_session_key().unwrap();
    pages.push(PageEvent::Surface {
        key: profile,
        surface: external(1, &drops),
    });
    browser.poll();
    assert_eq!(drops.load(Ordering::SeqCst), 4);
    drop(browser);
    assert_eq!(
        drops.load(Ordering::SeqCst),
        5,
        "Dropping a profile's browser drops its final external front"
    );
    assert!(pages.closed.lock().unwrap().contains(&profile));
}

#[test]
fn live_page_owns_execution_and_loading_and_initial_response_policies_are_preserved() {
    let (mut browser, network, pages) = setup();
    browser.navigate("https://fixture.test/").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    assert!(browser.active().unwrap().loading);
    assert!(!browser.active().unwrap().script_session);
    assert_eq!(
        network.0.lock().unwrap().len(),
        1,
        "subresources belong to the live engine broker"
    );
    let key = browser.current_session_key().unwrap();
    assert!(pages.opens.lock().unwrap()[0]
        .headers
        .iter()
        .any(|(name, value)| name == "content-security-policy" && value == "script-src 'none'"));
    pages.push(frame(key, 1));
    pages.push(PageEvent::Title {
        key,
        title: "Live title".into(),
    });
    pages.push(PageEvent::Load {
        key,
        complete: true,
    });
    browser.poll();
    assert!(!browser.active().unwrap().loading);
    assert_eq!(browser.active().unwrap().title, "Live title");
    assert_eq!(
        browser.active().unwrap().frame.as_ref().unwrap().rgba.len(),
        16
    );
    browser.page_input(PageInput::Snapshot).unwrap();
    assert_eq!(*pages.inputs.lock().unwrap(), [key]);
}

#[test]
fn purge_discards_all_late_engine_events_and_accepts_a_new_generation() {
    let (mut browser, network, pages) = setup();
    browser.navigate("https://fixture.test/").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    let old = browser.current_session_key().unwrap();
    browser.clear_private_data();
    assert!(pages.opens.lock().unwrap()[0]
        .cancelled
        .load(Ordering::Acquire));
    pages.push(frame(old, 100));
    pages.push(PageEvent::Title {
        key: old,
        title: "private title".into(),
    });
    pages.push(PageEvent::Navigation {
        key: old,
        url: "https://fixture.test/late".into(),
    });
    pages.push(PageEvent::Audit {
        key: old,
        event: AnalysisEvent {
            sequence: 0,
            tab_id: old.tab,
            domain: "fixture.test".into(),
            kind: EventKind::Request,
            outcome: EventOutcome::Allowed,
            resource: "https://fixture.test/late".into(),
            detail: "late".into(),
            bytes: 1,
        },
    });
    browser.poll();
    assert_eq!(browser.analysis.events().len(), 0);
    assert!(browser.active().unwrap().frame.is_none());
    assert_eq!(network.0.lock().unwrap().len(), 1);
    browser.navigate("https://fixture.test/new").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    let new = browser.current_session_key().unwrap();
    assert!(new.generation > old.generation);
    pages.push(frame(old, 200));
    pages.push(frame(new, 1));
    pages.push(PageEvent::Load {
        key: new,
        complete: true,
    });
    browser.poll();
    assert_eq!(
        browser.active().unwrap().frame.as_ref().unwrap().revision,
        1
    );
    assert!(pages.closed.lock().unwrap().contains(&old));
}

#[test]
fn background_navigation_keeps_focus_and_passes_through_the_document_policy() {
    let (mut browser, network, pages) = setup();
    browser.navigate("https://fixture.test/one").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    let first = browser.current_session_key().unwrap();
    let second = browser.new_tab();
    browser.navigate("https://fixture.test/two").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    pages.push(PageEvent::Navigation {
        key: first,
        url: "http://fixture.test/unsafe".into(),
    });
    browser.poll();
    assert_eq!(browser.active_tab, second);
    assert_eq!(network.0.lock().unwrap().len(), 2);
    let tab = browser.tabs.iter().find(|t| t.id == first.tab).unwrap();
    assert!(tab.error.as_ref().unwrap().contains("HTTPS"));
}

#[test]
fn early_live_title_and_load_are_not_overwritten_by_navigation_completion() {
    let (mut browser, _, pages) = setup();
    pages.pause.store(true, Ordering::Release);
    browser.navigate("https://fixture.test/").unwrap();
    wait(&mut browser, |_| !pages.opens.lock().unwrap().is_empty());
    let key = browser.current_session_key().unwrap();
    pages.push(PageEvent::Title {
        key,
        title: "Ready before parent completion".into(),
    });
    pages.push(PageEvent::Load {
        key,
        complete: true,
    });
    browser.poll();
    pages.pause.store(false, Ordering::Release);
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    assert!(!browser.active().unwrap().loading);
    assert_eq!(
        browser.active().unwrap().title,
        "Ready before parent completion"
    );
}

#[test]
fn early_engine_failure_cannot_be_resurrected_by_late_navigation_completion() {
    let (mut browser, _, pages) = setup();
    pages.pause.store(true, Ordering::Release);
    browser.navigate("https://fixture.test/").unwrap();
    wait(&mut browser, |_| !pages.opens.lock().unwrap().is_empty());
    let key = browser.current_session_key().unwrap();
    pages.push(PageEvent::Error {
        key,
        message: "worker stopped".into(),
    });
    browser.poll();
    pages.pause.store(false, Ordering::Release);
    for _ in 0..10 {
        browser.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        browser.active().unwrap().error.as_deref(),
        Some("worker stopped")
    );
    assert!(browser.active().unwrap().document.is_none());
    assert!(!browser.active().unwrap().live_page);
    assert!(browser.page_input(PageInput::Snapshot).is_err());
}

#[test]
fn live_cookie_constraint_is_explicit_and_settings_close_the_previous_generation() {
    let (mut browser, _, pages) = setup();
    browser.open_demo().unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    let key = browser.current_session_key().unwrap();
    let mut settings = SecuritySettings::for_profile(SecurityProfile::Balanced);
    assert!(browser.set_settings(settings.clone()).is_err());
    assert!(browser.active().unwrap().live_page);
    settings.cookies = CookiePolicy::RejectAll;
    browser.set_settings(settings).unwrap();
    assert!(pages.closed.lock().unwrap().contains(&key));
    assert!(!browser.active().unwrap().live_page);
}

#[test]
fn redirected_document_keeps_address_history_and_live_origin_in_agreement() {
    struct Redirect;
    impl NetworkPort for Redirect {
        fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
            if request.url.host_str() == Some("original.test") {
                Ok(FetchResponse {
                    status: 302,
                    headers: vec![("location".into(), "https://final.test/page".into())],
                    body: String::new(),
                    bytes: 0,
                })
            } else {
                Ok(FetchResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "text/html".into())],
                    body: "<title>Final</title>".into(),
                    bytes: 20,
                })
            }
        }
    }
    let pages = Arc::new(Pages::default());
    let mut browser = Browser::with_page_runtime(
        Arc::new(Redirect),
        Arc::new(BrowserEngine::new()),
        Arc::new(NeverScripts),
        pages.clone(),
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    browser.navigate("https://original.test/").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    assert_eq!(browser.active().unwrap().address, "https://final.test/page");
    assert_eq!(
        browser.active().unwrap().history.current(),
        Some("https://final.test/page")
    );
    assert_eq!(
        pages.opens.lock().unwrap()[0].url.as_str(),
        "https://final.test/page"
    );
}

#[test]
fn plain_text_uses_an_escaped_html_representation_with_the_correct_mime() {
    struct PlainText;
    impl NetworkPort for PlainText {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            Ok(FetchResponse {
                status: 200,
                headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
                body: "<script>untrusted()</script>".into(),
                bytes: 28,
            })
        }
    }
    let pages = Arc::new(Pages::default());
    let mut browser = Browser::with_page_runtime(
        Arc::new(PlainText),
        Arc::new(BrowserEngine::new()),
        Arc::new(NeverScripts),
        pages.clone(),
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    browser.navigate("https://fixture.test/plain").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    let opens = pages.opens.lock().unwrap();
    assert!(opens[0]
        .html
        .contains("&lt;script&gt;untrusted()&lt;/script&gt;"));
    assert!(opens[0]
        .headers
        .iter()
        .any(|(name, value)| name == "content-type" && value == "text/html; charset=utf-8"));
}

#[test]
fn decoded_unicode_and_http_error_documents_reach_servo_with_utf8_transport_charset() {
    struct LegacyError;
    impl NetworkPort for LegacyError {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            Ok(FetchResponse {
                status: 404,
                headers: vec![
                    ("content-type".into(), "text/html; charset=ISO-8859-1".into()),
                    ("content-security-policy".into(), "script-src 'none'".into()),
                ],
                body: "<meta charset=windows-1252><title>Page introuvable — été</title><p>Déjà recherché</p>".into(),
                bytes: 100,
            })
        }
    }
    let pages = Arc::new(Pages::default());
    let mut browser = Browser::with_page_runtime(
        Arc::new(LegacyError),
        Arc::new(BrowserEngine::new()),
        Arc::new(NeverScripts),
        pages.clone(),
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    browser.navigate("https://fixture.test/missing").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    assert!(browser.active().unwrap().error.is_none());
    let opens = pages.opens.lock().unwrap();
    assert!(opens[0].html.contains("Déjà recherché"));
    assert_eq!(
        opens[0]
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .count(),
        1
    );
    assert!(opens[0]
        .headers
        .iter()
        .any(|(name, value)| name == "content-type" && value == "text/html; charset=utf-8"));
    assert!(opens[0]
        .headers
        .iter()
        .any(|(name, value)| name == "content-security-policy" && value == "script-src 'none'"));
    assert!(browser
        .analysis
        .events()
        .any(|e| e.kind == EventKind::Request
            && e.outcome == EventOutcome::Failed
            && e.detail.contains("404")));
}

#[test]
fn storage_clear_waits_for_native_confirmation_and_stale_snapshots_cannot_restore_data() {
    let (mut browser, _, pages) = setup();
    browser.navigate("https://fixture.test/").unwrap();
    wait(&mut browser, |b| b.active().unwrap().document.is_some());
    let key = browser.current_session_key().unwrap();
    let previous_storage_events = browser
        .analysis
        .events()
        .filter(|e| e.kind == EventKind::Storage)
        .count();
    let site = PageStorageSite {
        site: "fixture.test".into(),
        local: true,
        session: true,
    };
    pages.push(PageEvent::Storage {
        key,
        sites: vec![site.clone()],
        cleared: false,
    });
    browser.poll();
    assert_eq!(browser.active().unwrap().storage_sites, vec![site.clone()]);
    browser.clear_page_storage().unwrap();
    assert!(browser.active().unwrap().storage_clear_pending);
    assert_eq!(browser.active().unwrap().storage_sites, vec![site.clone()]);
    assert!(browser.clear_page_storage().is_err());
    pages.push(PageEvent::Storage {
        key,
        sites: vec![site.clone()],
        cleared: false,
    });
    browser.poll();
    assert!(browser.active().unwrap().storage_clear_pending);
    pages.push(PageEvent::Storage {
        key,
        sites: vec![],
        cleared: true,
    });
    browser.poll();
    assert!(!browser.active().unwrap().storage_clear_pending);
    assert!(browser.active().unwrap().storage_sites.is_empty());
    let storage_events: Vec<_> = browser
        .analysis
        .events()
        .filter(|e| e.kind == EventKind::Storage)
        .collect();
    assert_eq!(storage_events.len(), previous_storage_events + 2);
    assert!(storage_events.iter().all(|e| e.bytes == 0));
    browser.clear_private_data();
    pages.push(PageEvent::Storage {
        key,
        sites: vec![site],
        cleared: false,
    });
    browser.poll();
    assert!(browser.active().unwrap().storage_sites.is_empty());
    assert!(browser.analysis.events().len() == 0);
}

#[test]
fn interactive_mode_obeys_domain_filters_and_retires_on_return_to_filtered_reading() {
    let (mut browser, network, pages) = setup();
    let mut settings = SecuritySettings::for_servo(SecurityProfile::BalancedInteractive);
    settings.blocked_domains.insert("tracking.test".into());
    browser.set_settings(settings).unwrap();
    assert!(browser.navigate("https://ad.tracking.test/").is_err());
    assert!(pages.opens.lock().unwrap().is_empty());
    browser.navigate("https://fixture.test/#widget").unwrap();
    wait(&mut browser, |_| !pages.opens.lock().unwrap().is_empty());
    let key = {
        let opens = pages.opens.lock().unwrap();
        let open = &opens[0];
        assert!(open.native_navigation);
        assert_eq!(open.url.fragment(), Some("widget"));
        assert_eq!(open.settings.cookies, CookiePolicy::Session);
        open.key
    };
    assert!(network.0.lock().unwrap().is_empty());
    browser
        .set_settings(SecuritySettings::for_servo(SecurityProfile::Balanced))
        .unwrap();
    assert!(pages.closed.lock().unwrap().contains(&key));
    browser.navigate("https://fixture.test/").unwrap();
    wait(&mut browser, |_| pages.opens.lock().unwrap().len() == 2);
    assert!(!pages.opens.lock().unwrap()[1].native_navigation);
}
