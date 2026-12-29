//! End-to-end application tests: a real Browser controller, canonical DOM/CSS
//! engine and isolated, persistent Boa workers. Only HTTP transport is replaced.

use genez_application::{Browser, FetchRequest, FetchResponse, NetworkPort};
use genez_engine::{BrowserEngine, PageSnapshot};
use genez_infrastructure::ProcessScriptRuntime;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const APP_URL: &str = "https://browser.test/app";
const NEXT_URL: &str = "https://browser.test/next";
const BLOCKED_URL: &str = "https://browser.test/blocked";

const APP_HTML: &str = r#"<!doctype html><html><head><title>Browser core fixture</title>
<style>
  #counter { color: rgb(10, 20, 30); width: 80px; display:block; }
  #counter.active { color: #008000; }
  @media (min-width: 1000px) { #counter { display: flex; } }
</style></head><body>
<button id="counter">0</button><output id="computed"></output><output id="viewport"></output>
<a id="blocked" href="/blocked">Prevented navigation</a>
<a id="allowed" href="/next">Allowed navigation</a><output id="events"></output>
<script>
  window.boots = (window.boots || 0) + 1;
  document.body.setAttribute('data-boots', String(window.boots));
  let count = 0;
  const counter = document.querySelector('#counter');
  document.querySelector('#computed').textContent = getComputedStyle(counter).color;
  counter.addEventListener('click', () => {
    counter.textContent = String(++count);
    counter.classList.add('active');
    counter.style.width = String(100 + count) + 'px';
    document.querySelector('#computed').textContent = getComputedStyle(counter).color + '|' + getComputedStyle(counter).width + '|' + window.boots;
  });
  window.addEventListener('resize', () => {
    document.querySelector('#viewport').textContent = String(window.innerWidth) + 'x' + String(window.innerHeight) + '|' + getComputedStyle(counter).display;
  });
  document.querySelector('#blocked').addEventListener('click', event => {
    event.preventDefault();
    document.querySelector('#events').textContent = 'default prevented';
  });
  document.querySelector('#allowed').addEventListener('click', () => {
    document.querySelector('#events').textContent = 'allowed handler ran';
  });
</script></body></html>"#;

#[derive(Default)]
struct FixtureNetwork {
    requests: Mutex<Vec<String>>,
}

impl NetworkPort for FixtureNetwork {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        assert_eq!(request.url.scheme(), "https");
        assert_eq!(request.url.host_str(), Some("browser.test"));
        self.requests.lock().unwrap().push(request.url.to_string());
        let body = match request.url.path() {
            "/app" => APP_HTML,
            "/next" => "<!doctype html><html><head><title>Destination</title></head><body><p id='destination'>followed</p><script>document.body.setAttribute('data-destination-ready', 'yes');</script></body></html>",
            "/blocked" => return Err("A prevented default navigation reached the network".into()),
            other => return Err(format!("Unexpected fixture URL: {other}")),
        };
        Ok(FetchResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            body: body.into(),
            bytes: body.len() as u64,
        })
    }
}

impl FixtureNetwork {
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn browser() -> (Browser, Arc<FixtureNetwork>, Arc<ProcessScriptRuntime>) {
    let network = Arc::new(FixtureNetwork::default());
    let scripts = Arc::new(
        ProcessScriptRuntime::with_executable(env!("CARGO_BIN_EXE_genez-inspect").into())
            .expect("isolated page runtime"),
    );
    let mut browser = Browser::new(
        network.clone(),
        Arc::new(BrowserEngine::new()),
        scripts.clone(),
    )
    .expect("browser runtime");
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    (browser, network, scripts)
}

fn settle(browser: &mut Browser) {
    settle_tab(browser, browser.active_tab);
}

fn settle_tab(browser: &mut Browser, id: u64) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        browser.poll();
        let tab = browser.tabs.iter().find(|tab| tab.id == id).expect("tab");
        assert!(tab.error.is_none(), "browser failed: {:?}", tab.error);
        if !tab.loading {
            assert!(
                tab.document.is_some(),
                "completed navigation has a document"
            );
            return;
        }
        assert!(
            Instant::now() < deadline,
            "browser did not settle within 8 seconds"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn page(browser: &Browser) -> &PageSnapshot {
    browser
        .active()
        .unwrap()
        .document
        .as_ref()
        .unwrap()
        .page
        .as_deref()
        .expect("the visual engine supplies a canonical DOM/CSS snapshot")
}

fn text(browser: &Browser, selector: &str) -> String {
    let page = page(browser);
    let id = page.dom.query_selector(selector).unwrap().unwrap();
    page.dom.text_content(id)
}

fn attribute(browser: &Browser, selector: &str, name: &str) -> Option<String> {
    let page = page(browser);
    let id = page.dom.query_selector(selector).unwrap().unwrap();
    page.dom.element(id).unwrap().attr(name).map(str::to_string)
}

fn property(browser: &Browser, selector: &str, name: &str) -> String {
    let page = page(browser);
    let id = page.dom.query_selector(selector).unwrap().unwrap();
    page.styled
        .get(id)
        .unwrap()
        .css_properties()
        .get(name)
        .unwrap()
        .clone()
}

#[test]
fn queued_clicks_preserve_one_realm_and_resize_updates_js_and_css_together() {
    let (mut browser, network, scripts) = browser();
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);
    assert!(
        browser.active().unwrap().script_session,
        "warnings: {:?}, analysis: {:?}",
        browser
            .active()
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .warnings,
        browser.analysis.events().collect::<Vec<_>>()
    );
    assert_eq!(
        attribute(&browser, "body", "data-boots").as_deref(),
        Some("1")
    );
    assert_eq!(text(&browser, "#computed"), "rgb(10, 20, 30)");
    assert_eq!(property(&browser, "#counter", "width"), "80px");
    let original_node = page(&browser)
        .dom
        .query_selector("#counter")
        .unwrap()
        .unwrap();

    // There is deliberately no poll between dispatches: the second event must
    // wait behind the first, rather than run in a new realm or overwrite it.
    browser.dispatch_event("#counter", "click", None).unwrap();
    browser.dispatch_event("#counter", "click", None).unwrap();
    settle(&mut browser);
    assert_eq!(text(&browser, "#counter"), "2");
    assert_eq!(text(&browser, "#computed"), "rgb(0, 128, 0)|102px|1");
    assert_eq!(property(&browser, "#counter", "color"), "rgb(0, 128, 0)");
    assert_eq!(property(&browser, "#counter", "width"), "102px");
    assert_eq!(
        page(&browser).dom.query_selector("#counter").unwrap(),
        Some(original_node)
    );

    browser.set_viewport(1200.0, 700.0);
    settle(&mut browser);
    assert_eq!(text(&browser, "#viewport"), "1200x700|flex");
    assert_eq!(property(&browser, "#counter", "display"), "flex");
    assert_eq!(page(&browser).viewport.width, 1200.0);
    assert_eq!(page(&browser).viewport.height, 700.0);
    assert_eq!(
        attribute(&browser, "body", "data-boots").as_deref(),
        Some("1")
    );
    assert_eq!(network.requests(), [APP_URL]);
    assert_eq!(scripts.active_sessions(), 1);
}

#[test]
fn link_default_navigation_obeys_worker_prevent_default_and_runs_after_dispatch() {
    let (mut browser, network, scripts) = browser();
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);

    browser
        .dispatch_event("#blocked", "click", Some(BLOCKED_URL.into()))
        .unwrap();
    settle(&mut browser);
    assert_eq!(browser.active().unwrap().address, APP_URL);
    assert_eq!(text(&browser, "#events"), "default prevented");
    assert_eq!(network.requests(), [APP_URL]);

    browser
        .dispatch_event("#allowed", "click", Some(NEXT_URL.into()))
        .unwrap();
    // Dispatching a DOM event must not eagerly submit its default navigation.
    assert_eq!(browser.active().unwrap().address, APP_URL);
    assert_eq!(network.requests(), [APP_URL]);
    settle(&mut browser);
    assert_eq!(browser.active().unwrap().address, NEXT_URL);
    assert_eq!(browser.active().unwrap().title, "Destination");
    assert_eq!(text(&browser, "#destination"), "followed");
    assert_eq!(
        attribute(&browser, "body", "data-destination-ready").as_deref(),
        Some("yes")
    );
    assert_eq!(network.requests(), [APP_URL, NEXT_URL]);
    assert_eq!(scripts.active_sessions(), 1);
}

#[test]
fn clearing_an_inflight_generation_allows_a_fresh_realm_in_the_same_tab() {
    let (mut browser, network, scripts) = browser();
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);
    let tab_id = browser.active_tab;
    browser.dispatch_event("#counter", "click", None).unwrap();
    browser.dispatch_event("#counter", "click", None).unwrap();

    // Whether the worker has finished or is still running, its completion has
    // not been polled and must never restore the cleared generation.
    browser.clear_private_data();
    assert_eq!(browser.active_tab, tab_id);
    assert!(browser.active().unwrap().document.is_none());
    assert!(!browser.active().unwrap().script_session);
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);
    assert_eq!(browser.active_tab, tab_id);
    assert_eq!(text(&browser, "#counter"), "0");
    assert_eq!(
        attribute(&browser, "body", "data-boots").as_deref(),
        Some("1")
    );
    assert_eq!(property(&browser, "#counter", "width"), "80px");

    browser.dispatch_event("#counter", "click", None).unwrap();
    settle(&mut browser);
    assert_eq!(text(&browser, "#counter"), "1");
    assert_eq!(text(&browser, "#computed"), "rgb(0, 128, 0)|101px|1");
    assert_eq!(network.requests(), [APP_URL, APP_URL]);
    assert_eq!(scripts.active_sessions(), 1);
}

#[test]
fn a_background_link_navigation_preserves_the_users_selected_tab_and_its_realm() {
    let (mut browser, network, scripts) = browser();
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);
    let background = browser.active_tab;
    browser
        .dispatch_event("#allowed", "click", Some(NEXT_URL.into()))
        .unwrap();

    // Completion is deliberately not polled until a different tab is active.
    let foreground = browser.new_tab();
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);
    settle_tab(&mut browser, background);
    assert_eq!(browser.active_tab, foreground);
    assert_eq!(browser.active().unwrap().address, APP_URL);
    assert_eq!(text(&browser, "#counter"), "0");
    assert_eq!(
        attribute(&browser, "body", "data-boots").as_deref(),
        Some("1")
    );
    browser.dispatch_event("#counter", "click", None).unwrap();
    settle(&mut browser);
    assert_eq!(text(&browser, "#counter"), "1");

    browser.select_tab(background);
    assert_eq!(browser.active().unwrap().address, NEXT_URL);
    assert_eq!(text(&browser, "#destination"), "followed");
    let requests = network.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|url| url.as_str() == APP_URL)
            .count(),
        2
    );
    assert_eq!(
        requests
            .iter()
            .filter(|url| url.as_str() == NEXT_URL)
            .count(),
        1
    );
    assert_eq!(scripts.active_sessions(), 2);
}

#[test]
fn disabling_and_reenabling_javascript_replaces_the_realm_on_reload() {
    let (mut browser, network, scripts) = browser();
    browser.navigate(APP_URL).unwrap();
    settle(&mut browser);
    browser.dispatch_event("#counter", "click", None).unwrap();
    settle(&mut browser);
    assert_eq!(text(&browser, "#counter"), "1");

    let mut settings = browser.settings.clone();
    settings.javascript = false;
    browser.set_settings(settings).unwrap();
    assert!(!browser.active().unwrap().script_session);
    assert!(browser.dispatch_event("#counter", "click", None).is_err());
    browser.reload();
    settle(&mut browser);
    assert!(!browser.active().unwrap().script_session);
    assert_eq!(text(&browser, "#counter"), "0");
    assert_eq!(text(&browser, "#computed"), "");

    let mut settings = browser.settings.clone();
    settings.javascript = true;
    browser.set_settings(settings).unwrap();
    browser.reload();
    settle(&mut browser);
    assert!(browser.active().unwrap().script_session);
    assert_eq!(
        attribute(&browser, "body", "data-boots").as_deref(),
        Some("1")
    );
    browser.dispatch_event("#counter", "click", None).unwrap();
    settle(&mut browser);
    assert_eq!(text(&browser, "#counter"), "1");
    assert_eq!(network.requests(), [APP_URL, APP_URL, APP_URL]);
    assert_eq!(scripts.active_sessions(), 1);
}
#[test]
fn older_settings_default_new_privacy_capabilities_to_denied() {
    use genez_domain::security::{JavascriptNetworkPolicy, SecuritySettings, StoragePolicy};
    let mut original = serde_json::to_value(SecuritySettings::default()).unwrap();
    original
        .as_object_mut()
        .unwrap()
        .remove("javascript_network");
    original.as_object_mut().unwrap().remove("storage");
    let decoded: SecuritySettings = serde_json::from_value(original).unwrap();
    assert_eq!(decoded.javascript_network, JavascriptNetworkPolicy::DenyAll);
    assert_eq!(decoded.storage, StoragePolicy::RejectAll);
}
