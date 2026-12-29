//! Real Servo + Browser + process/binary broker. HTTP alone is a deterministic
//! fixture. Explicitly ignored in ordinary CI, which does not build Servo.
use genez_application::{
    Browser, BytesResponse, DocumentResponse, FetchRequest, FetchResponse, HttpReadMethod,
    NetworkPort, PageInput, PointerAction, ResourceRequestOptions, ScriptPort,
};
use genez_engine::BrowserEngine;
use genez_infrastructure::ServoPageRuntime;
use std::{
    sync::{atomic::AtomicBool, Arc, Mutex},
    time::{Duration, Instant},
};

const HTML: &str = r#"<!doctype html><title>Initial</title>
<link rel=stylesheet href='/style.css'><script type=module src='/entry.js'></script>
<button id=counter>0</button><output id=ready>waiting</output>
<a id=prevent href='/never'>prevent</a><a id=next href='/next'>next</a>
<img id=pixel src='/pixel.png'><img src='https://tracker.test/blocked.png'>
<div style='height:2000px'>Scroll content</div>"#;
const ENTRY: &str = r#"import { marker } from './dependency.js';
document.querySelector('#ready').textContent=await Promise.resolve(marker);
document.title='Modules ready';let count=0;
document.querySelector('#counter').addEventListener('click',()=>{document.querySelector('#counter').textContent=String(++count);});
document.querySelector('#prevent').addEventListener('click',event=>event.preventDefault());"#;
// Valid 1x1 PNG, deliberately binary (not UTF-8).
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 8, 215, 99, 248, 207, 192, 240, 31, 0, 5,
    0, 1, 255, 114, 156, 82, 103, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[derive(Default)]
struct Fixture {
    requests: Mutex<Vec<String>>,
    forbid_scripts: bool,
}
impl NetworkPort for Fixture {
    fn fetch_document(&self, r: &FetchRequest) -> Result<DocumentResponse, String> {
        if r.url.path() != "/legacy-bytes" {
            return self.fetch(r).map(|response| DocumentResponse {
                response,
                original: None,
            });
        }
        let original = self.fetch_bytes(r)?;
        // This Latin-1 fixture uses only bytes shared with Windows-1252. Its
        // Unicode copy is for the inventory; Servo must receive original bytes.
        let body = original.body.iter().map(|&byte| char::from(byte)).collect();
        Ok(DocumentResponse {
            response: FetchResponse {
                status: original.status,
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                body,
                bytes: original.bytes,
            },
            original: Some(original),
        })
    }
    fn fetch(&self, r: &FetchRequest) -> Result<FetchResponse, String> {
        let response = self.fetch_bytes(r)?;
        Ok(FetchResponse {
            status: response.status,
            headers: response.headers,
            body: String::from_utf8(response.body)
                .map_err(|_| "Binary resource passed through the text interface")?,
            bytes: response.bytes,
        })
    }
    fn fetch_bytes(&self, r: &FetchRequest) -> Result<BytesResponse, String> {
        assert_eq!(r.url.scheme(), "https");
        assert_eq!(r.url.host_str(), Some("fixture.test"));
        assert!(r.cookie_header.is_none());
        self.requests.lock().unwrap().push(r.url.to_string());
        let (status,mime,body)=match r.url.path() {
            "/"=>(200,"text/html",HTML.as_bytes().to_vec()),
            "/style.css"=>return Ok(BytesResponse{status:302,headers:vec![("location".into(),"/assets/theme.css".into())],body:vec![],bytes:0}),
            "/assets/theme.css"=>(200,"text/css",b"#counter{display:grid;color:rgb(12,34,56);width:100px;height:50px;background-image:url(pixel.png)}".to_vec()),
            "/entry.js"=>(200,"text/javascript",ENTRY.as_bytes().to_vec()),
            "/dependency.js"=>(200,"text/javascript",b"export const marker='module-loaded';".to_vec()),
            "/pixel.png"|"/assets/pixel.png"=>(200,"image/png",PNG.to_vec()),
            "/next"=>(200,"text/html",b"<title>Destination</title><p id=destination>followed</p>".to_vec()),
            "/loop"=>(200,"text/html",b"<script>while(true){}</script>".to_vec()),
            "/legacy"=>(200,"text/html; charset=iso-8859-1","<meta charset=windows-1252><title>Recherche avancée — été</title><p id=legacy>Déjà recherché : français, € et 日本語</p><form method=get action='/results'><input name=q value='été français'><button id=search>Rechercher</button></form>".as_bytes().to_vec()),
            "/legacy-bytes"=>(200,"text/html; charset=iso-8859-1",b"<meta charset=utf-8><title>Recherche avanc\xe9e</title><p id=legacy>fran\xe7ais</p><form method=get action='/results'><input type=hidden name=ie value=ISO-8859-1><input name=q value='\xe9t\xe9 fran\xe7ais'><button id=search>Rechercher</button></form>".to_vec()),
            "/results"=>(200,"text/html","<title>Résultats</title><p>Recherche effectuée</p>".as_bytes().to_vec()),
            "/sri"=>(200,"text/html",b"<title>SRI initial</title><p id=sri></p><script src='/good.js' crossorigin=anonymous integrity='sha256-lijEFpdljG21gNDh5ghNSERn5fIwSyhpS5bti41O0R8='></script><script src='/bad.js' crossorigin=anonymous integrity='sha256-lijEFpdljG21gNDh5ghNSERn5fIwSyhpS5bti41O0R8='></script>".to_vec()),
            "/good.js"=>(200,"text/javascript",b"document.querySelector('#sri').textContent+='good';document.title='SRI good';".to_vec()),
            "/bad.js"=>(200,"text/javascript",b"document.querySelector('#sri').textContent+='bad';document.title='SRI bad';".to_vec()),
            other=>return Err(format!("Unexpected network request {other}")),
        };
        let mut headers = vec![
            ("content-type".into(), mime.into()),
            (
                "set-cookie".into(),
                "private=secret; Secure; SameSite=None".into(),
            ),
        ];
        if self.forbid_scripts && r.url.path() == "/" {
            headers.push(("content-security-policy".into(), "script-src 'none'".into()));
        }
        Ok(BytesResponse {
            status,
            headers,
            bytes: body.len() as u64,
            body,
        })
    }
    fn fetch_resource(
        &self,
        request: &FetchRequest,
        options: &ResourceRequestOptions,
    ) -> Result<BytesResponse, String> {
        assert_eq!(options.method, HttpReadMethod::Get);
        assert!(options.headers.iter().all(|(name, _)| !matches!(
            name.to_ascii_lowercase().as_str(),
            "cookie" | "authorization" | "referer"
        )));
        self.fetch_bytes(request)
    }
}
struct NeverBoa;
impl ScriptPort for NeverBoa {
    fn execute(
        &self,
        _: &genez_script::ScriptInput,
        _: &AtomicBool,
    ) -> Result<genez_script::ScriptOutput, String> {
        panic!("The live mode must not start Boa");
    }
}
fn browser(forbid_scripts: bool) -> (Browser, Arc<Fixture>, Arc<ServoPageRuntime>) {
    let network = Arc::new(Fixture {
        forbid_scripts,
        ..Fixture::default()
    });
    let pages = Arc::new(
        ServoPageRuntime::new(network.clone())
            .expect("build Servo before running ignored integration tests"),
    );
    let mut browser = Browser::with_page_runtime(
        network.clone(),
        Arc::new(BrowserEngine::new()),
        Arc::new(NeverBoa),
        pages.clone(),
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    (browser, network, pages)
}
#[track_caller]
fn wait(browser: &mut Browser, condition: impl Fn(&Browser) -> bool) {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        browser.poll();
        assert!(
            browser.active().unwrap().error.is_none(),
            "{:?}",
            browser.active().unwrap().error
        );
        if condition(browser) {
            return;
        }
        let tab = browser.active().unwrap();
        assert!(
            Instant::now() < until,
            "Servo timeout: tab={} loading={} live={} frame={} eval={} protected={:?}",
            tab.id,
            tab.loading,
            tab.live_page,
            tab.frame.is_some(),
            tab.page_evaluation.is_some(),
            tab.capabilities.as_ref().map(|c| c.sandboxed)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn loaded(browser: &mut Browser) {
    wait(browser, |b| {
        !b.active().unwrap().loading && b.active().unwrap().frame.is_some()
    });
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn hidden_native_surface_defers_capture_and_presents_fresh_pixels_on_return() {
    let (mut browser, _, _) = browser(false);
    browser.navigate("https://fixture.test/").unwrap();
    loaded(&mut browser);
    browser.set_page_presented(false);
    // Allow a capture already in flight at the moment of hiding to finish.
    let settle = Instant::now() + Duration::from_millis(300);
    while Instant::now() < settle {
        browser.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let previous = browser.active().unwrap().frame.clone().unwrap();
    assert_eq!(eval(&mut browser, "String(document.hidden)"), "true");
    // Hidden WebViews have no pointer hit-test surface. Programmatic document
    // changes must still be accepted without producing background captures.
    eval(&mut browser, "window.scrollTo(0,200);'requested'");
    let scrolled = Instant::now() + Duration::from_secs(3);
    while eval(&mut browser, "String(window.scrollY)") != "200" {
        assert!(
            Instant::now() < scrolled,
            "Hidden DOM scroll was not applied"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    browser.page_input(PageInput::Snapshot).unwrap();
    // LoadComplete can precede the first painted document. Give the resumed
    // frame an unmistakable visual change, independent of a blank bootstrap
    // capture or a viewport containing only the white body after scrolling.
    assert_eq!(
        eval(
            &mut browser,
            "document.body.style.backgroundColor='#0f294f';String(window.scrollY)"
        ),
        "200"
    );
    let hidden = Instant::now() + Duration::from_millis(150);
    while Instant::now() < hidden {
        browser.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        browser.active().unwrap().frame.as_ref().unwrap().revision,
        previous.revision
    );
    browser.set_page_presented(true);
    wait(&mut browser, |browser| {
        browser
            .active()
            .unwrap()
            .frame
            .as_ref()
            .is_some_and(|frame| frame.revision > previous.revision && frame.rgba != previous.rgba)
    });
    assert_eq!(eval(&mut browser, "String(window.scrollY)"), "200");
}
#[track_caller]
fn eval(browser: &mut Browser, script: &str) -> String {
    browser
        .tabs
        .iter_mut()
        .find(|t| t.id == browser.active_tab)
        .unwrap()
        .page_evaluation = None;
    browser
        .page_input(PageInput::Evaluate {
            script: script.into(),
        })
        .unwrap();
    wait(browser, |b| b.active().unwrap().page_evaluation.is_some());
    let result: serde_json::Value =
        serde_json::from_str(browser.active().unwrap().page_evaluation.as_ref().unwrap()).unwrap();
    result
        .get("String")
        .and_then(|v| v.as_str())
        .expect("trusted inspection expression returns a string")
        .to_string()
}
fn click(browser: &mut Browser, selector: &str) {
    let point=eval(browser,&format!("(()=>{{let r=document.querySelector('{selector}').getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2].join(',')}})()"));
    let coordinates: Vec<f32> = point.split(',').map(|n| n.parse().unwrap()).collect();
    for action in [PointerAction::Down, PointerAction::Up] {
        browser
            .page_input(PageInput::Pointer {
                x: coordinates[0],
                y: coordinates[1],
                action,
            })
            .unwrap();
    }
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn real_browser_servo_brokers_modules_redirected_css_binary_images_and_link_navigation() {
    let (mut browser, network, pages) = browser(false);
    browser
        .navigate("https://fixture.test/?private=token")
        .unwrap();
    loaded(&mut browser);
    wait(&mut browser, |b| {
        b.active().unwrap().title == "Modules ready"
    });
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state=eval(&mut browser,"[document.querySelector('#ready').textContent,getComputedStyle(document.querySelector('#counter')).color,document.querySelector('#pixel').naturalWidth].join('|')");
        if state == "module-loaded|rgb(12, 34, 56)|1" {
            break;
        }
        assert!(
            Instant::now() < ready_deadline,
            "resources not ready: {state}"
        );
    }
    assert_eq!(browser.active().unwrap().title, "Modules ready");
    assert!(!browser.active().unwrap().script_session);
    // CSS background images may start loading only when the corresponding
    // display list is painted, after scripts and computed styles are ready.
    wait(&mut browser, |_| {
        network
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|url| url.ends_with("/assets/pixel.png"))
    });
    assert!(
        network
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.ends_with("/assets/pixel.png")),
        "CSS references must use the final redirected URL"
    );
    assert!(browser.analysis.events().any(|e| e.domain == "tracker.test"
        && e.outcome == genez_domain::analysis::EventOutcome::Blocked));
    assert!(browser
        .analysis
        .events()
        .all(|e| !e.resource.contains("token") && !e.detail.contains("secret")));
    let before = browser.active().unwrap().frame.as_ref().unwrap().revision;
    click(&mut browser, "#counter");
    click(&mut browser, "#counter");
    let deadline = Instant::now() + Duration::from_secs(5);
    while eval(
        &mut browser,
        "document.querySelector('#counter').textContent",
    ) != "2"
    {
        assert!(Instant::now() < deadline);
    }
    wait(&mut browser, |b| {
        b.active().unwrap().frame.as_ref().unwrap().revision > before
    });
    click(&mut browser, "#prevent");
    assert_eq!(
        eval(
            &mut browser,
            "document.querySelector('#counter').textContent"
        ),
        "2"
    );
    assert!(!network
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.ends_with("/never")));
    let first_tab = browser.active_tab;
    browser.new_tab();
    browser.navigate("https://fixture.test/").unwrap();
    loaded(&mut browser);
    wait(&mut browser, |b| {
        b.active().unwrap().title == "Modules ready"
    });
    assert_eq!(
        eval(
            &mut browser,
            "document.querySelector('#counter').textContent"
        ),
        "0",
        "new tabs have independent realms"
    );
    browser.select_tab(first_tab);
    assert_eq!(
        eval(
            &mut browser,
            "document.querySelector('#counter').textContent"
        ),
        "2",
        "the first realm survives switching tabs"
    );
    browser.set_viewport(900.0, 650.0);
    wait(&mut browser, |b| {
        b.active().unwrap().frame.as_ref().unwrap().width == 900
            && b.active().unwrap().frame.as_ref().unwrap().height == 650
    });
    let old = browser.current_session_key().unwrap();
    click(&mut browser, "#next");
    wait(&mut browser, |b| {
        b.active().unwrap().title == "Destination" && !b.active().unwrap().loading
    });
    assert!(browser.current_session_key().unwrap().generation > old.generation);
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
    assert!(browser.active().unwrap().frame.is_none());
    assert_eq!(browser.analysis.events().len(), 0);
}
fn wait_until_no_sessions(pages: &ServoPageRuntime) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while pages.active_sessions() != 0 {
        assert!(Instant::now() < deadline, "processes leaked");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn original_server_csp_is_enforced_in_the_live_browser() {
    let (mut browser, network, pages) = browser(true);
    browser.navigate("https://fixture.test/").unwrap();
    loaded(&mut browser);
    let deadline = Instant::now() + Duration::from_secs(5);
    while eval(
        &mut browser,
        "document.querySelector('#ready')?.textContent ?? 'pending'",
    ) != "waiting"
    {
        assert!(Instant::now() < deadline);
    }
    assert_eq!(browser.active().unwrap().title, "Initial");
    assert!(
        !network
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.ends_with("/dependency.js")),
        "a blocked module must never execute its imports"
    );
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn unresponsive_page_is_killed_and_a_fresh_generation_can_recover() {
    let (mut browser, _, pages) = browser(false);
    browser.navigate("https://fixture.test/loop").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        browser.poll();
        if browser.active().unwrap().error.is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "watchdog failed");
        std::thread::sleep(Duration::from_millis(10));
    }
    wait_until_no_sessions(&pages);
    let mut settings = browser.settings.clone();
    settings.user_agent = "Genez integration custom UA".into();
    browser.set_settings(settings).unwrap();
    browser.navigate("https://fixture.test/").unwrap();
    loaded(&mut browser);
    assert_eq!(
        eval(&mut browser, "navigator.userAgent"),
        "Genez integration custom UA"
    );
    let started = Instant::now();
    browser.stop();
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "UI stop must not wait for the child process"
    );
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn subresource_integrity_is_checked_after_broker_interception() {
    let (mut browser, network, pages) = browser(false);
    browser.navigate("https://fixture.test/sri").unwrap();
    wait(&mut browser, |b| {
        b.active().unwrap().page_complete && b.active().unwrap().frame.is_some()
    });
    assert_eq!(browser.active().unwrap().title, "SRI good");
    assert_eq!(
        eval(&mut browser, "document.querySelector('#sri').textContent"),
        "good",
        "the altered script must fail integrity instead of executing"
    );
    assert!(
        network
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|url| url.ends_with("/bad.js")),
        "integrity is checked on the real broker-supplied bytes"
    );
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn locked_down_demo_stays_offline_and_renders_without_javascript() {
    let (mut browser, network, pages) = browser(false);
    browser
        .set_settings(genez_domain::security::SecuritySettings::for_profile(
            genez_domain::security::SecurityProfile::LockedDown,
        ))
        .unwrap();
    browser.open_demo().unwrap();
    loaded(&mut browser);
    assert!(!browser.settings.javascript);
    assert!(network.requests.lock().unwrap().is_empty());
    assert!(
        browser
            .active()
            .unwrap()
            .frame
            .as_ref()
            .unwrap()
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[0] > 20 && pixel[1] > 20 && pixel[2] > 20),
        "real styled pixels must be rendered"
    );
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn transcoded_unicode_stays_intact_in_servo_and_get_forms_navigate_through_browser_policy() {
    let (mut browser, network, pages) = browser(false);
    browser.navigate("https://fixture.test/legacy").unwrap();
    loaded(&mut browser);
    assert_eq!(
        eval(
            &mut browser,
            "document.querySelector('#legacy').textContent"
        ),
        "Déjà recherché : français, € et 日本語"
    );
    assert_eq!(eval(&mut browser, "document.characterSet"), "UTF-8");
    click(&mut browser, "#search");
    wait(&mut browser, |b| {
        b.active().unwrap().title == "Résultats" && !b.active().unwrap().loading
    });
    let requested = network
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|url| url.contains("/results?"))
        .cloned()
        .expect("GET form reaches parent document policy and transport");
    assert!(
        requested.contains("q=%C3%A9t%C3%A9+fran%C3%A7ais"),
        "{requested}"
    );
    assert!(browser
        .analysis
        .events()
        .all(|event| !event.resource.contains("fran%C3%A7ais")));
    browser.back();
    loaded(&mut browser);
    assert_eq!(
        eval(
            &mut browser,
            "document.querySelector('#legacy').textContent"
        ),
        "Déjà recherché : français, € et 日本語"
    );
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the native Servo executable and its libraries"]
fn original_document_bytes_preserve_legacy_charset_and_accented_form_queries() {
    let (mut browser, network, pages) = browser(false);
    browser
        .navigate("https://fixture.test/legacy-bytes")
        .unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "document.characterSet"), "windows-1252");
    assert_eq!(
        eval(
            &mut browser,
            "document.querySelector('#legacy').textContent"
        ),
        "français"
    );
    click(&mut browser, "#search");
    wait(&mut browser, |b| {
        b.active().unwrap().title == "Résultats" && !b.active().unwrap().loading
    });
    let requested = network
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|url| url.contains("/results?"))
        .cloned()
        .expect("The legacy GET form reaches the controlled transport");
    assert!(requested.contains("ie=ISO-8859-1"), "{requested}");
    assert!(requested.contains("q=%E9t%E9+fran%E7ais"), "{requested}");
    assert!(!requested.contains("%C3%A9"), "{requested}");
    assert!(browser
        .analysis
        .events()
        .all(|event| !event.resource.contains("%E9")));
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[derive(Clone, Debug)]
struct ResourceTrace {
    url: String,
    method: HttpReadMethod,
    headers: Vec<(String, String)>,
}

#[derive(Default)]
struct ModernFixture(Mutex<Vec<ResourceTrace>>);
impl ModernFixture {
    fn respond(&self, r: &FetchRequest, options: &ResourceRequestOptions) -> BytesResponse {
        assert!(r.cookie_header.is_none());
        assert!(options.headers.iter().all(|(name, _)| !matches!(
            name.to_ascii_lowercase().as_str(),
            "cookie" | "authorization" | "referer"
        )));
        self.0.lock().unwrap().push(ResourceTrace {
            url: r.url.to_string(),
            method: options.method,
            headers: options.headers.clone(),
        });
        let mut status = 200;
        let mut headers = vec![
            ("content-type".into(), "text/plain".into()),
            (
                "set-cookie".into(),
                "private=never-store-this-value; Secure; SameSite=None".into(),
            ),
        ];
        let body = match r.url.path() {
            "/modern" => {
                headers[0].1 = "text/html".into();
                "<!doctype html><title>Modern APIs</title><p id=ready>ready</p>".to_owned()
            }
            "/api" => "read-ok".to_owned(),
            "/missing" => {
                status = 404;
                "missing-body".into()
            }
            "/head" => {
                headers.push(("x-proof".into(), "head-ok".into()));
                String::new()
            }
            "/redirect" => {
                status = 302;
                headers.push(("location".into(), "/api".into()));
                String::new()
            }
            "/redirect-port" => {
                status = 302;
                headers.push(("location".into(), "https://fixture.test:4443/api".into()));
                String::new()
            }
            "/denied" => "unreadable-cross-origin".into(),
            "/cors" | "/preflight" | "/credentials" | "/bad-preflight" => {
                headers.push((
                    "access-control-allow-origin".into(),
                    "https://fixture.test".into(),
                ));
                headers.push(("access-control-allow-credentials".into(), "true".into()));
                headers.push(("access-control-allow-methods".into(), "GET, HEAD".into()));
                headers.push((
                    "access-control-allow-headers".into(),
                    if r.url.path() == "/bad-preflight" {
                        "content-type"
                    } else {
                        "content-type, x-genez-test"
                    }
                    .into(),
                ));
                headers.push(("access-control-expose-headers".into(), "x-proof".into()));
                headers.push(("x-proof".into(), "native-cors".into()));
                if options.method == HttpReadMethod::Options {
                    status = 204;
                    String::new()
                } else {
                    "cross-read-ok".into()
                }
            }
            "/wildcard" => {
                headers.push(("access-control-allow-origin".into(), "*".into()));
                "wildcard-body".into()
            }
            path => panic!("Unexpected modern fixture URL: {path}"),
        };
        BytesResponse {
            status,
            headers,
            bytes: body.len() as u64,
            body: body.into_bytes(),
        }
    }
}
impl NetworkPort for ModernFixture {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        let response = self.respond(request, &ResourceRequestOptions::default());
        Ok(FetchResponse {
            status: response.status,
            headers: response.headers,
            body: String::from_utf8(response.body).unwrap(),
            bytes: response.bytes,
        })
    }
    fn fetch_resource(
        &self,
        request: &FetchRequest,
        options: &ResourceRequestOptions,
    ) -> Result<BytesResponse, String> {
        Ok(self.respond(request, options))
    }
}
fn modern_browser() -> (Browser, Arc<ModernFixture>, Arc<ServoPageRuntime>) {
    let network = Arc::new(ModernFixture::default());
    let pages = Arc::new(ServoPageRuntime::new(network.clone()).unwrap());
    let mut browser = Browser::with_page_runtime(
        network.clone(),
        Arc::new(BrowserEngine::new()),
        Arc::new(NeverBoa),
        pages.clone(),
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(
        genez_domain::security::SecurityProfile::Strict,
    );
    (browser, network, pages)
}
#[track_caller]
fn async_eval(browser: &mut Browser, expression: &str) -> String {
    assert_eq!(eval(browser, &format!("(()=>{{globalThis.__genezResult='pending';Promise.resolve().then(async()=>({expression})).then(value=>globalThis.__genezResult=String(value),error=>globalThis.__genezResult='rejected:'+error.name);return 'started'}})()")), "started");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = eval(browser, "globalThis.__genezResult");
        if result != "pending" {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "async expression timed out: {expression}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn native_origin_read_fetch_xhr_and_privacy_are_preserved() {
    let (mut browser, network, pages) = modern_browser();
    browser.navigate("https://fixture.test/modern").unwrap();
    loaded(&mut browser);
    assert_eq!(
        eval(&mut browser, "location.origin"),
        "https://fixture.test"
    );
    assert_eq!(
        eval(&mut browser, "String(navigator.cookieEnabled)"),
        "false"
    );
    assert_eq!(
        eval(
            &mut browser,
            "(()=>{document.cookie='private=js-secret; Secure';return document.cookie})()"
        ),
        ""
    );
    assert_eq!(eval(&mut browser, "['localStorage','sessionStorage'].map(name=>{try{window[name];return 'allowed'}catch(error){return error.name}}).join('|')"), "SecurityError|SecurityError");
    assert_eq!(
        async_eval(&mut browser, "fetch('/api').then(r=>r.text())"),
        "read-ok"
    );
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('/missing').then(async r=>[r.status,await r.text()].join('|'))"
        ),
        "404|missing-body"
    );
    assert_eq!(async_eval(&mut browser, "fetch('/head',{method:'HEAD'}).then(async r=>[r.status,r.headers.get('x-proof'),await r.text()].join('|'))"), "200|head-ok|");
    assert_eq!(
        async_eval(&mut browser, "fetch('/redirect').then(r=>r.text())"),
        "read-ok"
    );
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('/redirect',{redirect:'error'}).then(()=> 'unexpected')"
        ),
        "rejected:TypeError"
    );
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('/redirect',{redirect:'manual'}).then(r=>[r.type,r.status].join('|'))"
        ),
        "opaqueredirect|0"
    );
    assert_eq!(async_eval(&mut browser, "new Promise((resolve,reject)=>{const xhr=new XMLHttpRequest();xhr.open('GET','/api');xhr.onload=()=>resolve(xhr.status+'|'+xhr.responseText);xhr.onerror=reject;xhr.send()})"), "200|read-ok");
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('/api',{method:'POST',body:'never-send-this-body'}).then(()=> 'unexpected')"
        ),
        "rejected:TypeError"
    );
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('/api',{headers:{Authorization:'never-send-auth'}}).then(()=> 'unexpected')"
        ),
        "rejected:TypeError"
    );
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('/redirect-port').then(()=> 'unexpected')"
        ),
        "rejected:TypeError"
    );
    assert!(!network
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.url.contains(":4443")));
    assert!(browser
        .analysis
        .events()
        .all(|e| !e.detail.contains("never-store-this-value")
            && !e.detail.contains("never-send-auth")));
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn native_webcrypto_rsa_signatures_round_trip_through_jwk() {
    let (mut browser, _, pages) = modern_browser();
    browser.navigate("https://fixture.test/modern").unwrap();
    loaded(&mut browser);
    let result = async_eval(
        &mut browser,
        r#"(async () => {
            const api = crypto.subtle;
            const algorithm = {name:"RSASSA-PKCS1-v1_5", hash:"SHA-256"};
            const keys = await api.generateKey({...algorithm, modulusLength:2048,
                publicExponent:new Uint8Array([1,0,1])}, true, ["sign","verify"]);
            const jwk = await api.exportKey("jwk", keys.privateKey);
            const key = await api.importKey("jwk", jwk, algorithm, false, ["sign"]);
            const bytes = new Uint8Array([1,2,3]);
            const signature = await api.sign(algorithm, key, bytes);
            if (!await api.verify(algorithm, keys.publicKey, signature, bytes)) return "invalid";
            bytes[0] = 4;
            return !await api.verify(algorithm, keys.publicKey, signature, bytes);
        })()"#,
    );
    assert_eq!(result, "true");
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn native_cors_preflight_and_credentials_modes_enforce_server_headers() {
    use genez_domain::security::{CookiePolicy, SecurityProfile, SecuritySettings};
    let (mut browser, network, pages) = modern_browser();
    let mut settings = SecuritySettings::for_profile(SecurityProfile::Balanced);
    settings.cookies = CookiePolicy::RejectAll;
    browser.set_settings(settings).unwrap();
    browser.navigate("https://fixture.test/modern").unwrap();
    loaded(&mut browser);
    assert_eq!(async_eval(&mut browser, "fetch('https://api.test/cors').then(async r=>[await r.text(),r.headers.get('x-proof')].join('|'))"), "cross-read-ok|native-cors");
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('https://api.test/denied').then(()=> 'unexpected')"
        ),
        "rejected:TypeError"
    );
    assert_eq!(async_eval(&mut browser, "fetch('https://api.test/api?mode=same-origin',{mode:'same-origin'}).then(()=> 'unexpected')"), "rejected:TypeError");
    assert_eq!(async_eval(&mut browser, "new Promise(resolve=>{try{const socket=new WebSocket('wss://api.test/denied');socket.onopen=()=>resolve('unexpected');socket.onerror=()=>resolve('blocked')}catch(error){resolve('blocked')}})"), "blocked");
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('https://api.test/wildcard',{credentials:'include'}).then(()=> 'unexpected')"
        ),
        "rejected:TypeError"
    );
    assert_eq!(
        async_eval(
            &mut browser,
            "fetch('https://api.test/credentials',{credentials:'include'}).then(r=>r.text())"
        ),
        "cross-read-ok"
    );
    assert_eq!(async_eval(&mut browser, "fetch('https://api.test/preflight',{headers:{'Content-Type':'application/json','X-Genez-Test':'private-header-token'}}).then(r=>r.text())"), "cross-read-ok");
    assert_eq!(async_eval(&mut browser, "fetch('https://api.test/bad-preflight',{headers:{'X-Genez-Test':'private-header-token'}}).then(()=> 'unexpected')"), "rejected:TypeError");
    assert_eq!(async_eval(&mut browser, "fetch('https://api.test/denied',{mode:'no-cors'}).then(async r=>[r.type,r.status,await r.text()].join('|'))"), "opaque|0|");
    let trace = network.0.lock().unwrap();
    let preflight = trace
        .iter()
        .find(|r| r.method == HttpReadMethod::Options && r.url.ends_with("/preflight"))
        .expect("real native preflight reaches broker");
    assert!(preflight.headers.iter().any(
        |(name, value)| name.eq_ignore_ascii_case("origin") && value == "https://fixture.test"
    ));
    assert!(preflight.headers.iter().any(|(name, value)| name
        .eq_ignore_ascii_case("access-control-request-method")
        && value == "GET"));
    assert!(trace.iter().any(|r| r.method == HttpReadMethod::Get
        && r.url.ends_with("/preflight")
        && r.headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("x-genez-test")
                && value == "private-header-token")));
    assert!(!trace
        .iter()
        .any(|r| r.method == HttpReadMethod::Get && r.url.ends_with("/bad-preflight")));
    assert!(!trace
        .iter()
        .any(|r| r.url.contains("mode=same-origin") || r.url.starts_with("wss:")));
    drop(trace);
    assert!(browser
        .analysis
        .events()
        .all(|e| !e.detail.contains("private-header-token")));
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
}

#[test]
#[ignore = "requires the separately compiled real Servo runtime and native libraries"]
fn native_page_storage_is_opt_in_isolated_inspectable_and_cleared_with_confirmation() {
    use genez_domain::security::StoragePolicy;
    let (mut browser, _, pages) = modern_browser();
    let mut settings = browser.settings.clone();
    settings.storage = StoragePolicy::PageMemory;
    browser.set_settings(settings).unwrap();
    browser.navigate("https://fixture.test/modern").unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "(()=>{localStorage.setItem('private-key','private-value');sessionStorage.setItem('session-key','session-value');return localStorage.getItem('private-key')+'|'+sessionStorage.getItem('session-key')})()"), "private-value|session-value");
    browser.inspect_page_storage().unwrap();
    wait(&mut browser, |b| {
        b.active()
            .unwrap()
            .storage_sites
            .iter()
            .any(|s| s.site == "fixture.test" && s.local && s.session)
    });
    let first = browser.active_tab;
    browser.new_tab();
    browser.navigate("https://fixture.test/modern").unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "[localStorage.getItem('private-key'),sessionStorage.getItem('session-key')].map(String).join('|')"), "null|null");
    browser.select_tab(first);
    assert_eq!(
        eval(&mut browser, "localStorage.getItem('private-key')"),
        "private-value"
    );
    browser.clear_page_storage().unwrap();
    assert!(browser.active().unwrap().storage_clear_pending);
    wait(&mut browser, |b| !b.active().unwrap().storage_clear_pending);
    assert!(browser.active().unwrap().storage_sites.is_empty());
    assert_eq!(
        eval(
            &mut browser,
            "[localStorage.length,sessionStorage.length].join('|')"
        ),
        "0|0"
    );
    assert_eq!(eval(&mut browser, "(()=>{try{localStorage.setItem('quota','x'.repeat(6*1024*1024));return 'accepted'}catch(error){return error.name}})()"), "QuotaExceededError");
    eval(
        &mut browser,
        "(localStorage.setItem('private-key','reload-value'),'set')",
    );
    browser.reload();
    loaded(&mut browser);
    assert_eq!(
        eval(&mut browser, "String(localStorage.getItem('private-key'))"),
        "null"
    );
    assert!(browser
        .analysis
        .events()
        .all(|e| !e.resource.contains("private-key")
            && !e.detail.contains("private-value")
            && !e.detail.contains("session-value")));
    browser.clear_private_data();
    wait_until_no_sessions(&pages);
    assert!(browser.active().unwrap().storage_sites.is_empty());
}

/// A deterministic origin (or HTTP CONNECT proxy) on loopback only. No real
/// profile or external DNS is needed, even for the disconnected-proxy case.
struct LocalOrigin {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl LocalOrigin {
    /// RFC 6455 upgrade for the loopback proxy fixture. Send one text frame
    /// and a normal close, then check the browser's masked close response.
    fn upgrade(stream: &mut std::net::TcpStream, request: &[u8]) {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use sha1::{Digest, Sha1};
        use std::io::{Read, Write};

        let key = std::str::from_utf8(request)
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
            .unwrap()
            .1
            .trim();
        let accept = STANDARD.encode(Sha1::digest(format!(
            "{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        )));
        write!(
            stream,
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
            Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\
            Set-Cookie: upgrade=ok; HttpOnly; SameSite=Lax; Path=/\r\n\r\n"
        )
        .unwrap();
        stream.write_all(b"\x81\x04live\x88\x02\x03\xe8").unwrap();
        let mut close = [0; 8];
        stream.read_exact(&mut close).unwrap();
        assert_eq!(close[..2], [0x88, 0x82]);
        assert_eq!(
            [close[6] ^ close[2], close[7] ^ close[3]],
            1000u16.to_be_bytes()
        );
    }

    fn start() -> Self {
        use std::{
            io::{Read, Write},
            sync::atomic::Ordering,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let records = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(3));
                    continue;
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                for _ in 0..2 {
                    let mut data = Vec::new();
                    while !data.ends_with(b"\r\n\r\n") && data.len() < 32768 {
                        let mut b = [0];
                        if stream.read_exact(&mut b).is_err() {
                            break;
                        }
                        data.push(b[0]);
                    }
                    if data.is_empty() {
                        break;
                    }
                    let header = String::from_utf8_lossy(&data).to_ascii_lowercase();
                    records.lock().unwrap().push(header.clone());
                    if header.starts_with("connect ") {
                        let _ = stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
                        continue;
                    }
                    if header.starts_with("get /socket?") {
                        Self::upgrade(&mut stream, &data);
                    } else if header.starts_with("get /login ") {
                        let _=stream.write_all(b"HTTP/1.1 302 Found\r\nSet-Cookie: user=test; HttpOnly; SameSite=Lax; Path=/\r\nLocation: /home\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    } else {
                        let body = "<!doctype html><title>Local</title><p>Ready</p>";
                        let _=write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
                    }
                    break;
                }
            }
        });
        Self {
            port,
            stop,
            requests,
            worker: Some(worker),
        }
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{}", self.port, path)
    }
}
impl Drop for LocalOrigin {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

#[test]
#[ignore = "uses two real Servo processes and a local HTTP server"]
fn profile_cookies_and_history_in_real_servo_tabs() {
    let origin = LocalOrigin::start();
    let (mut browser, _, _) = browser(false);
    browser.set_settings(Default::default()).unwrap();
    browser.navigate(&origin.url("login")).unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "document.cookie"), "");
    assert!(origin
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("get /home ") && r.contains("user=test")));
    assert_eq!(
        eval(
            &mut browser,
            "document.cookie='ui=dark; Path=/';document.cookie"
        ),
        "ui=dark"
    );
    browser.new_tab();
    browser.navigate(&origin.url("second")).unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "document.cookie"), "ui=dark");
    assert!(origin
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("get /second ")
            && r.contains("user=test")
            && r.contains("ui=dark")));
    assert_eq!(
        eval(
            &mut browser,
            "fetch('/no-credentials',{credentials:'omit'});'sent'"
        ),
        "sent"
    );
    wait(&mut browser, |_| {
        origin
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.starts_with("get /no-credentials "))
    });
    assert!(origin
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.starts_with("get /no-credentials "))
        .all(|r| !r.contains("cookie:")));
    browser.set_history_enabled(false);
    assert_eq!(browser.tabs.len(), 1);
    browser.navigate(&origin.url("private")).unwrap();
    loaded(&mut browser);
    assert_eq!(
        eval(
            &mut browser,
            "history.pushState({},'', '/next');history.back();String(history.length)"
        ),
        "1"
    );
    assert_eq!(eval(&mut browser, "document.cookie"), "ui=dark");
    assert!(browser.analysis.indexed_events().is_empty());
    assert!(!browser.active().unwrap().history.can_back());
    assert!(browser.session_snapshot().tabs[0].address().is_none());
    browser.set_history_enabled(true);
    assert!(browser.session_snapshot().tabs[0].address().is_none());
    browser.navigate(&origin.url("public")).unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "String(history.length)"), "1");
    assert!(!browser.active().unwrap().history.can_back());
    assert_eq!(
        browser.session_snapshot().tabs[0].address(),
        Some(origin.url("public").as_str())
    );
    browser.navigate(&origin.url("next")).unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "String(history.length)"), "2");
    assert!(browser.active().unwrap().history.can_back());
    browser.clear_private_data();
    browser.navigate(&origin.url("cleared")).unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "document.cookie"), "");
}

#[test]
#[ignore = "uses a real Servo process and two loopback TCP listeners"]
fn profile_proxy_route_in_real_servo_fails_closed() {
    use genez_domain::network::{Route, RouteKind, Secret};
    let (mut browser, _, _) = browser(false);
    browser.set_settings(Default::default()).unwrap();
    let direct = LocalOrigin::start();
    let proxy = LocalOrigin::start();
    let id = "b".repeat(32);
    browser.network.routes.push(Route {
        id: id.clone(),
        name: "Proxy".into(),
        kind: RouteKind::HttpConnect,
        host: "127.0.0.1".into(),
        port: proxy.port,
        user: Secret::default(),
        password: Secret::default(),
    });
    browser.network.default_route = Some(id.clone());
    browser.navigate(&direct.url("proxied")).unwrap();
    loaded(&mut browser);
    assert!(proxy
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("connect 127.0.0.1:")));
    assert!(proxy
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("get /proxied ")));
    assert!(direct.requests.lock().unwrap().is_empty());
    assert_eq!(
        eval(
            &mut browser,
            "document.cookie='route=isolated; Path=/';document.cookie"
        ),
        "route=isolated"
    );
    let ws = format!(
        r#"new Promise(resolve => {{
            const socket = new WebSocket('ws://127.0.0.1:{}/socket?ticket=test-only');
            let message = '';
            socket.onmessage = e => message = e.data;
            socket.onerror = () => resolve('blocked');
            socket.onclose = e => resolve([message, e.code, e.wasClean].join(','));
        }})"#,
        direct.port
    );
    assert_eq!(async_eval(&mut browser, &ws), "live,1000,true");
    assert_eq!(eval(&mut browser, "document.cookie"), "route=isolated");
    assert_eq!(async_eval(&mut browser, &ws), "live,1000,true");
    assert!(browser
        .analysis
        .events()
        .all(|event| !event.resource.contains("ticket=test-only")));
    assert!(direct.requests.lock().unwrap().is_empty());
    assert!(proxy
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("get /socket?ticket=test-only ")
            && r.contains("route=isolated")
            && r.contains("upgrade=ok")));
    drop(proxy);
    assert_eq!(async_eval(&mut browser, &ws), "blocked");
    assert!(direct.requests.lock().unwrap().is_empty());
    browser.new_tab();
    browser.navigate(&direct.url("blocked")).unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    while browser.active().unwrap().loading && Instant::now() < until {
        browser.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(direct.requests.lock().unwrap().is_empty());
    browser
        .select_route(browser.active_tab, Some("direct".into()))
        .unwrap();
    browser.navigate(&direct.url("direct")).unwrap();
    loaded(&mut browser);
    assert_eq!(eval(&mut browser, "document.cookie"), "");
    assert!(direct
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|r| !r.contains("route=isolated")));
    assert!(direct
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("get /direct ")));
}

#[test]
#[ignore = "requires real Servo"]
fn native_find_and_zoom_preserve_the_document_and_select_utf16_ranges() {
    use genez_domain::interaction::{Action, Notice};
    let (mut browser, _, _) = browser(false);
    browser.navigate("https://fixture.test/").unwrap();
    loaded(&mut browser);
    let key = browser.current_session_key();
    assert_eq!(
        eval(&mut browser, "document.body.textContent='Été 😃 ÉTÉ'"),
        "Été 😃 ÉTÉ"
    );
    browser.zoom_to(120).unwrap();
    browser
        .page_input(PageInput::Tool(Action::Find {
            request: 53,
            index: 1,
            query: "été".into(),
        }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        browser.poll();
        if let Some(Notice::Found { request: 53, count }) = browser.take_notice() {
            assert_eq!(
                count,
                2,
                "body = {:?}, selection = {:?}",
                eval(&mut browser, "document.body.innerText"),
                eval(&mut browser, "getSelection().toString()")
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no result, error {:?}",
            browser.active().unwrap().error
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(eval(&mut browser, "getSelection().toString()"), "ÉTÉ");
    assert_eq!(browser.active().unwrap().zoom, 120);
    assert_eq!(key, browser.current_session_key());
}
