//! Exercise the public use cases against controlled adapters. Gates establish
//! worker ordering explicitly; no assertion relies on a fixed sleep duration.

use std::{
    sync::{
        atomic::AtomicBool,
        mpsc::{self, Receiver, Sender, SyncSender},
        Arc,
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

use genez_application::{Browser, FetchRequest, FetchResponse, NetworkPort, ScriptPort, MAX_TABS};
use genez_domain::security::CookiePolicy;
use genez_engine::StaticHtmlEngine;
use genez_script::{ScriptInput, ScriptOutput};

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

struct DisabledScripts;

impl ScriptPort for DisabledScripts {
    fn execute(&self, _: &ScriptInput, _: &AtomicBool) -> Result<ScriptOutput, String> {
        Err("Le moteur JavaScript ne doit pas être appelé dans ces tests.".into())
    }
}

fn browser(network: Arc<dyn NetworkPort>) -> Browser {
    let mut browser = Browser::new(
        network,
        Arc::new(StaticHtmlEngine),
        Arc::new(DisabledScripts),
    )
    .expect("browser runtime");
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    // These tests concern navigation generations and privacy, not ECMAScript.
    browser.settings.javascript = false;
    browser
}

fn response(title: &str) -> FetchResponse {
    let body = format!("<!doctype html><title>{title}</title><p>{title}</p>");
    FetchResponse {
        status: 200,
        headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
        bytes: body.len() as u64,
        body,
    }
}

struct GateNetwork {
    started: Sender<Call>,
}

struct Call {
    path: String,
    worker: ThreadId,
    cookie_header: Option<String>,
    // Dropping an unfinished call disconnects the adapter instead of leaving
    // a navigation worker blocked when an assertion fails.
    reply: SyncSender<Result<FetchResponse, String>>,
}

impl Call {
    fn finish(self, response: FetchResponse) {
        self.reply
            .send(Ok(response))
            .expect("navigation worker still waiting");
    }
}

impl NetworkPort for GateNetwork {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.started
            .send(Call {
                path: request.url.path().to_owned(),
                worker: thread::current().id(),
                cookie_header: request.cookie_header.clone(),
                reply,
            })
            .map_err(|_| "Test terminé.".to_string())?;
        // Intentionally ignore cancellation: stale adapter completions are an
        // unavoidable condition that the application must handle independently.
        receiver
            .recv_timeout(TEST_TIMEOUT)
            .map_err(|_| "Adaptateur de test libéré.".to_string())?
    }
}

fn gates() -> (Arc<GateNetwork>, Receiver<Call>) {
    let (sender, receiver) = mpsc::channel();
    (Arc::new(GateNetwork { started: sender }), receiver)
}

fn call(receiver: &Receiver<Call>, expected_path: &str) -> Call {
    let call = receiver
        .recv_timeout(TEST_TIMEOUT)
        .expect("network call started");
    assert_eq!(call.path, expected_path);
    call
}

fn park_tab(browser: &mut Browser, receiver: &Receiver<Call>, path: &str) -> Call {
    browser.new_tab();
    browser
        .navigate(&format!("https://example.com{path}"))
        .expect("park navigation");
    call(receiver, path)
}

fn await_document(browser: &mut Browser, tab_id: u64, title: &str) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        browser.poll();
        let tab = browser
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .expect("tab exists");
        if !tab.loading {
            assert_eq!(tab.error, None);
            assert_eq!(tab.document.as_ref().expect("loaded document").title, title);
            return;
        }
        assert!(Instant::now() < deadline, "navigation did not complete");
        thread::yield_now();
    }
}

#[test]
fn late_navigation_cannot_replace_the_current_document_or_history() {
    let (network, receiver) = gates();
    let mut browser = browser(network);
    let main = browser.active_tab;
    browser.navigate("https://example.com/old").unwrap();
    let old = call(&receiver, "/old");
    let old_worker = old.worker;
    browser.navigate("https://example.com/current").unwrap();
    call(&receiver, "/current").finish(response("Current"));
    await_document(&mut browser, main, "Current");

    // Occupy the other three workers. The next call can only start on the old
    // worker, after that worker has sent its obsolete completion to the UI.
    let parked = [
        park_tab(&mut browser, &receiver, "/park-a"),
        park_tab(&mut browser, &receiver, "/park-b"),
        park_tab(&mut browser, &receiver, "/park-c"),
    ];
    old.finish(response("Obsolete"));
    let barrier = park_tab(&mut browser, &receiver, "/barrier");
    assert_eq!(barrier.worker, old_worker);
    assert!(
        !browser.poll(),
        "obsolete completion must not mutate browser state"
    );
    let tab = browser.tabs.iter().find(|tab| tab.id == main).unwrap();
    assert_eq!(tab.address, "https://example.com/current");
    assert_eq!(tab.document.as_ref().unwrap().title, "Current");
    assert_eq!(tab.error, None);
    assert_eq!(tab.history.current(), Some("https://example.com/current"));
    assert!(browser
        .analysis
        .events()
        .all(|event| !event.resource.ends_with("/old")));
    drop((parked, barrier));
}

#[test]
fn purge_invalidates_in_flight_callbacks_even_when_the_same_tab_navigates_again() {
    let (network, receiver) = gates();
    let mut browser = browser(network);
    browser.settings.cookies = CookiePolicy::SessionFirstParty;
    let main = browser.active_tab;
    browser.navigate("https://example.com/private").unwrap();
    let old = call(&receiver, "/private");
    let old_worker = old.worker;

    browser.clear_private_data();
    let tab = browser.active().unwrap();
    assert_eq!(tab.id, main);
    assert!(tab.address.is_empty() && tab.document.is_none());
    assert_eq!(tab.history.current(), None);
    assert_eq!(browser.analysis.events().len(), 0);

    browser.navigate("https://example.com/fresh").unwrap();
    let fresh = call(&receiver, "/fresh");
    assert!(fresh.cookie_header.is_none());
    let parked = [
        park_tab(&mut browser, &receiver, "/park-a"),
        park_tab(&mut browser, &receiver, "/park-b"),
    ];
    let mut stale_response = response("Private stale document");
    stale_response.headers.push((
        "set-cookie".into(),
        "sid=private-stale-value; Secure; SameSite=None; Path=/".into(),
    ));
    old.finish(stale_response);
    let barrier = park_tab(&mut browser, &receiver, "/barrier");
    assert_eq!(barrier.worker, old_worker);
    assert!(!browser.poll(), "purged callback must be ignored");
    let tab = browser.tabs.iter().find(|tab| tab.id == main).unwrap();
    assert!(
        tab.loading,
        "stale callback must not stop the new navigation"
    );
    assert_eq!(tab.error, None);
    assert_eq!(tab.history.current(), Some("https://example.com/fresh"));
    assert_eq!(browser.analysis.events().len(), 0);

    fresh.finish(response("Fresh"));
    await_document(&mut browser, main, "Fresh");
    browser.select_tab(main);
    browser.navigate("https://example.com/probe").unwrap();
    let probe = call(&receiver, "/probe");
    assert!(
        probe.cookie_header.is_none(),
        "purged response must not restore cookies"
    );
    probe.finish(response("Probe"));
    await_document(&mut browser, main, "Probe");
    assert!(browser
        .analysis
        .events()
        .all(|event| !event.resource.ends_with("/private")));
    drop((parked, barrier));
}

struct ImmediateNetwork;

impl NetworkPort for ImmediateNetwork {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        Ok(response(request.url.path()))
    }
}

struct RedirectNetwork;

impl NetworkPort for RedirectNetwork {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        if request.url.path() == "/redirect" {
            Ok(FetchResponse {
                status: 302,
                headers: vec![("location".into(), "/final".into())],
                body: String::new(),
                bytes: 0,
            })
        } else {
            Ok(response(request.url.path()))
        }
    }
}

#[test]
fn redirect_resolves_one_history_entry_and_reload_keeps_the_forward_branch() {
    let mut browser = browser(Arc::new(RedirectNetwork));
    let main = browser.active_tab;
    browser.navigate("https://example.com/redirect").unwrap();
    await_document(&mut browser, main, "/final");
    let tab = browser.active().unwrap();
    assert_eq!(tab.address, "https://example.com/final");
    assert_eq!(tab.history.current(), Some("https://example.com/final"));
    assert!(
        !tab.history.can_back(),
        "redirect is part of one navigation"
    );
    browser.reload();
    await_document(&mut browser, main, "/final");
    assert!(!browser.active().unwrap().history.can_back());

    browser.navigate("https://example.com/later").unwrap();
    await_document(&mut browser, main, "/later");
    browser.back();
    await_document(&mut browser, main, "/final");
    browser.reload();
    await_document(&mut browser, main, "/final");
    assert!(browser.active().unwrap().history.can_forward());
    browser.forward();
    await_document(&mut browser, main, "/later");
}

#[test]
fn history_branch_survives_reload_and_discards_only_the_abandoned_forward_path() {
    let mut browser = browser(Arc::new(ImmediateNetwork));
    let main = browser.active_tab;
    for path in ["/a", "/b", "/c"] {
        browser
            .navigate(&format!("https://example.com{path}"))
            .unwrap();
        await_document(&mut browser, main, path);
    }
    browser.back();
    await_document(&mut browser, main, "/b");
    assert!(browser.active().unwrap().history.can_forward());
    browser.reload();
    await_document(&mut browser, main, "/b");
    assert!(browser.active().unwrap().history.can_forward());
    browser.navigate("https://example.com/d").unwrap();
    await_document(&mut browser, main, "/d");
    assert!(!browser.active().unwrap().history.can_forward());
    browser.forward();
    assert_eq!(
        browser.active().unwrap().history.current(),
        Some("https://example.com/d")
    );
    browser.back();
    await_document(&mut browser, main, "/b");
}

#[test]
fn tab_capacity_and_closing_the_last_tab_keep_a_valid_empty_selection() {
    let mut browser = browser(Arc::new(ImmediateNetwork));
    for _ in 0..MAX_TABS + 5 {
        browser.new_tab();
    }
    assert_eq!(browser.tabs.len(), MAX_TABS);
    assert_eq!(browser.new_tab(), browser.active_tab);
    while browser.tabs.len() > 1 {
        browser.close_tab(browser.active_tab);
        assert!(browser.active().is_some());
    }
    let last = browser.active_tab;
    browser.close_tab(last);
    assert_eq!(browser.tabs.len(), 1);
    assert_ne!(browser.active_tab, last);
    let replacement = browser.active().unwrap();
    assert!(replacement.address.is_empty() && replacement.document.is_none());
    assert_eq!(replacement.history.current(), None);
}
