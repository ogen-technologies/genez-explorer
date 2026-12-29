//! Offline integration through the desktop event loop and a real Servo process.
use super::*;
use genez_application::PageSurface;
use std::time::{Duration, Instant};

const SIZE: [u32; 2] = SIZES[0];
struct SearchFixture;
impl NetworkPort for SearchFixture {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
        let html = r#"<!doctype html><meta charset=utf-8><title>Search</title>
            <style>*{margin:0}body{height:2400px;background:white}
            div{display:flex;position:absolute;top:36px;left:40px;width:440px}
            textarea{flex:100%;font:16px/22px sans-serif;height:22px;border:0;
            border-bottom:8px solid transparent;padding:14px 0 0;background:transparent;
            color:black;resize:none;overflow:hidden auto;outline:none}</style>
            <div><textarea name=q rows=1></textarea></div>"#;
        Ok(FetchResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/html".into())],
            bytes: html.len() as u64,
            body: html.to_string(),
        })
    }
}

#[track_caller]
fn wait_for(
    app: &mut GenezApp,
    ctx: &egui::Context,
    condition: impl Fn(&GenezApp, &PageSurface) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        frame(app, ctx, SIZE, 1.25, vec![]);
        if let Some(surface) = app.live_renderer.presented_surface() {
            if condition(app, &surface) {
                return;
            }
        }
        let tab = app.browser.active().unwrap();
        assert!(
            Instant::now() < deadline,
            "timeout: {:?}, {:?}, {:?}, {:?}, {:?}",
            app.notice,
            tab.error,
            tab.title,
            tab.root_scroll,
            app.live_renderer.presented_surface().map(|s| (
                s.width(),
                s.height(),
                s.revision(),
                ink(&s)
            ))
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn red_channel(surface: &PageSurface, x: usize, y: usize) -> u8 {
    match surface {
        PageSurface::Cpu(f) => f.rgba[(y * f.width as usize + x) * 4],
        PageSurface::CpuTiled(f) => f.run(x, y)[0],
        _ => panic!("test requires CPU presentation"),
    }
}

// The editable area is white before a click. Count dark caret and text pixels.
fn ink(surface: &PageSurface) -> usize {
    let mut count = 0;
    for y in 38..80 {
        for x in 38..170 {
            let red = red_channel(surface, x, y);
            count += usize::from(red < 180);
        }
    }
    count
}

fn browser_app(ctx: &egui::Context, profile: genez_domain::security::SecurityProfile) -> GenezApp {
    let network = Arc::new(SearchFixture);
    let pages = Arc::new(
        genez_infrastructure::ServoPageRuntime::new(network.clone())
            .unwrap()
            .with_desktop_surfaces(),
    );
    let mut browser = Browser::with_page_runtime(
        network,
        Arc::new(genez_engine::BrowserEngine::new()),
        Arc::new(NoScripts),
        pages,
    )
    .unwrap();
    browser.settings = genez_domain::security::SecuritySettings::for_profile(profile);
    let mut app = GenezApp::from_context(ctx, browser);
    frame(&mut app, ctx, SIZE, 1.25, vec![]);
    app
}

#[track_caller]
fn wait_for_value(app: &mut GenezApp, ctx: &egui::Context, expected: &str) {
    // The script task can run before the last queued native key has arrived.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        frame(app, ctx, SIZE, 1.25, vec![]);
        let value = app
            .smoke_evaluate_string("document.activeElement.value || document.activeElement.tagName")
            .unwrap();
        if value == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected:?}, found {value:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires GENEZ_SERVO_EXECUTABLE and software rendering"]
fn actual_servo_search_input_and_scroll() {
    let ctx = egui::Context::default();
    let mut app = browser_app(&ctx, genez_domain::security::SecurityProfile::Strict);
    app.navigate(FIXTURE_URL);
    wait_for(&mut app, &ctx, |app, s| {
        app.browser.active().unwrap().title == "Search"
            && [s.width(), s.height()] == page_size(SIZE)
    });
    for _ in 0..2 {
        click(
            &mut app,
            &ctx,
            SIZE,
            1.25,
            egui::pos2(RAIL_WIDTH as f32 + 120., PAGE_TOP as f32 + 60.),
        );
        frame(
            &mut app,
            &ctx,
            SIZE,
            1.25,
            vec![
                egui::Event::PointerGone,
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ],
        );
    }
    wait_for(&mut app, &ctx, |_, s| ink(s) > 0);
    assert_eq!(
        app.smoke_evaluate_string("document.activeElement.tagName")
            .unwrap(),
        "TEXTAREA"
    );
    for (key, ch) in [(Key::C, "c"), (Key::A, "a"), (Key::F, "f")] {
        let stroke = |pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            SIZE,
            1.25,
            vec![stroke(true), egui::Event::Text(ch.into()), stroke(false)],
        );
    }
    wait_for_value(&mut app, &ctx, "caf");
    wait_for(&mut app, &ctx, |_, s| ink(s) > 60);
    use egui::{
        Event::Ime,
        ImeEvent::{Commit, Disabled, Enabled, Preedit},
    };
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.25,
        vec![
            Ime(Enabled),
            Ime(Preedit("e".into())),
            Ime(Commit("é".into())),
            Ime(Disabled),
            Ime(Enabled),
            Ime(Preedit("z".into())),
            Ime(Disabled),
            egui::Event::Text("!".into()),
        ],
    );
    wait_for_value(&mut app, &ctx, "café!");
    wait_for(&mut app, &ctx, |app, _| {
        app.browser.active().unwrap().root_scroll.is_some()
    });
    let start = app.browser.active().unwrap().root_scroll.unwrap();
    assert_eq!(start.position, 0.);
    assert!((start.visible - page_size(SIZE)[1] as f32 / 2400.).abs() < 0.001);
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.25,
        vec![
            egui::Event::PointerMoved(egui::pos2(360., 350.)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -180.),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    wait_for(&mut app, &ctx, |app, s| {
        ink(s) == 0
            && app
                .browser
                .active()
                .unwrap()
                .root_scroll
                .is_some_and(|s| s.position > 0. && s.position < 0.5)
    });
    click(
        &mut app,
        &ctx,
        SIZE,
        1.25,
        egui::pos2(SIZE[0] as f32 - 14., SIZE[1] as f32 - 36.),
    );
    wait_for(&mut app, &ctx, |app, s| {
        ink(s) == 0
            && app
                .browser
                .active()
                .unwrap()
                .root_scroll
                .is_some_and(|s| s.position > 0.99)
    });
    assert_eq!(
        app.smoke_evaluate_string("String(scrollY)").unwrap(),
        (2400 - page_size(SIZE)[1]).to_string()
    );
    app.smoke_evaluate_string("window.scrollTo(0,0); 'ok'")
        .unwrap();
    wait_for(&mut app, &ctx, |app, s| {
        ink(s) > 60
            && app
                .browser
                .active()
                .unwrap()
                .root_scroll
                .is_some_and(|s| s.position == 0.)
    });
    // A scrollable child must never keep the document's scrollbar alive.
    app.smoke_evaluate_string(
        r#"document.body.innerHTML='<section style="height:100px;overflow:auto"><p style="height:2000px"></p></section>';
           document.body.style.height='100px';
           document.querySelector("section").scrollTop=500; 'ok'"#
    ).unwrap();
    wait_for(&mut app, &ctx, |app, s| {
        ink(s) == 0 && app.browser.active().unwrap().root_scroll.is_none()
    });
}

#[test]
#[ignore = "requires GENEZ_SERVO_EXECUTABLE, software rendering and loopback"]
fn actual_servo_link_navigation_replaces_the_document_pixels() {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/first", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    std::thread::scope(|scope| {
        let (stop, run) = std::sync::mpsc::channel::<()>();
        scope.spawn(move || {
            while matches!(run.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = serve_navigation_fixture(&mut stream);
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let ctx = egui::Context::default();
        let mut app = browser_app(&ctx, genez_domain::security::SecurityProfile::Standard);
        app.navigate(&address);
        wait_for(&mut app, &ctx, |app, s| {
            app.browser.active().unwrap().title == "First"
                && ink(s) > 100
                && app.browser.active().unwrap().root_scroll.is_some()
        });
        let epoch = app.browser.active().unwrap().document_epoch;
        let session = app.browser.current_session_key();
        click(
            &mut app,
            &ctx,
            SIZE,
            1.25,
            egui::pos2(RAIL_WIDTH as f32 + 70., PAGE_TOP as f32 + 52.),
        );
        wait_for(&mut app, &ctx, |app, s| {
            app.browser.active().unwrap().title == "Second"
                && red_channel(s, 75, 12) == 0
                && ink(s) == 0
                && app.browser.active().unwrap().root_scroll.is_none()
        });
        assert_eq!(app.browser.current_session_key(), session);
        assert!(app.browser.active().unwrap().document_epoch > epoch);
        drop(stop);
    });
}

fn serve_navigation_fixture(stream: &mut std::net::TcpStream) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    const FIRST: &str = r#"<!doctype html><title>First</title>
        <body style="margin:0;height:2500px">
        <a href="/next" style="display:block;color:black;font:32px/100px sans-serif">Previous text</a>"#;
    const NEXT: &str = r#"<!doctype html><title>Second</title>
        <body style="margin:0;background:white"><div style="height:20px;background:black"></div>"#;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = String::new();
    BufReader::new(stream.take(4096)).read_line(&mut request)?;
    let body = if request.starts_with("GET /first ") {
        FIRST
    } else {
        NEXT
    };
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(), body)
}
