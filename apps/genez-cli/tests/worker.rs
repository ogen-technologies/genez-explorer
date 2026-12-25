use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Output, Stdio},
};

use genez_application::{ScriptPort, SessionKey};
use genez_engine::{Block, StaticHtmlEngine, WebEngine};
use genez_infrastructure::ProcessScriptRuntime;
use genez_script::{PageWorkerRequest, PageWorkerResponse, ScriptInput, ScriptOutput};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires Linux confinement and the matching Servo executable"]
fn confinement_probes_discard_an_unrelated_open_file() {
    // Reproduce Mesa opening a file without O_CLOEXEC at the instant we fork.
    // Keep the extra descriptor in a separate process, away from other tests.
    let output = Command::new("/bin/sh")
        .args([
            "-c",
            r#"exec 8</dev/null; exec "$1" --diagnostics --json"#,
            "probe",
        ])
        .arg(env!("CARGO_BIN_EXE_genez-inspect"))
        .env("GENEZ_SANDBOX", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["protection"], "Active", "{report}");
    assert_eq!(report["navigation"], true, "{report}");
    assert!(report["failed_role"].is_null(), "{report}");
}

fn worker(request: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_genez-inspect"))
        .arg("--script-worker")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the actual CLI worker executable");
    child
        .stdin
        .take()
        .expect("worker stdin")
        .write_all(request)
        .expect("write and close one JSON request");
    child.wait_with_output().expect("wait for worker response")
}

#[test]
fn actual_worker_executes_modern_js_and_renders_the_mutated_dom() {
    let input = ScriptInput {
        url: "https://example.test/worker".into(),
        html: "<!doctype html><html><head><title>Initial</title></head><body><p id='app'>Initial</p></body></html>".into(),
        user_agent: concat!("Genez/", env!("CARGO_PKG_VERSION"), " integration").into(),
        scripts: vec![r#"
            class Result { constructor(value) { this.value = value; } }
            const result = new Result({ text: 'DOM transformé dans le worker' });
            document.querySelector('#app').textContent = result.value?.text ?? 'absent';
            const heading = document.createElement('h2');
            heading.textContent = 'Création JavaScript';
            document.body.appendChild(heading);
            Promise.resolve().then(() => { document.title = 'Boa dans un processus distinct'; });
            console.log('worker complete');
        "#.into()],
        ..ScriptInput::default()
    };
    let request = serde_json::to_vec(&input).unwrap();
    let output = worker(&request);
    assert!(
        output.status.success(),
        "worker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let response: ScriptOutput = serde_json::from_slice(&output.stdout)
        .expect("worker stdout contains only one JSON response");
    assert_eq!(response.executed, 1);
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.title.as_deref(),
        Some("Boa dans un processus distinct")
    );
    assert_eq!(response.console, vec!["log: worker complete"]);

    let url = genez_application::normalize_address(&input.url).unwrap();
    let document = StaticHtmlEngine.interpret(&url, &response.html).unwrap();
    assert_eq!(document.title, "Boa dans un processus distinct");
    assert_eq!(
        document.blocks,
        vec![
            Block::Paragraph("DOM transformé dans le worker".into()),
            Block::Heading {
                level: 2,
                text: "Création JavaScript".into()
            },
        ]
    );
}

#[test]
fn actual_worker_rejects_malformed_protocol_without_a_partial_response() {
    let output = worker(br#"{"unexpected":"field"}"#);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn actual_persistent_worker_retains_realm_between_two_clicks_and_resizes() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_genez-inspect"))
        .arg("--page-worker")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut transact = |request: PageWorkerRequest| -> PageWorkerResponse {
        serde_json::to_writer(&mut input, &request).unwrap();
        input.write_all(b"\n").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "worker ended before response"
        );
        serde_json::from_str(&line).unwrap()
    };
    let opened = transact(PageWorkerRequest::Open { input: ScriptInput {
        url: "https://example.test/persistent".into(),
        html: "<button id='counter'>zero</button>".into(),
        user_agent: "Genez test".into(),
        scripts: vec!["let count=0; document.querySelector('#counter').addEventListener('click', () => { document.querySelector('#counter').textContent = String(++count); }); window.addEventListener('resize', () => document.title=String(innerWidth));".into()],
        ..ScriptInput::default()
    } });
    assert!(opened.error.is_none(), "{:?}", opened.error);
    let original = opened
        .output
        .as_ref()
        .unwrap()
        .dom
        .as_ref()
        .unwrap()
        .query_selector("#counter")
        .unwrap()
        .unwrap();
    for count in 1..=2 {
        let response = transact(PageWorkerRequest::Dispatch {
            selector: "#counter".into(),
            event_type: "click".into(),
        });
        let snapshot = response.output.unwrap();
        assert!(snapshot.errors.is_empty(), "{:?}", snapshot.errors);
        assert!(
            snapshot.html.contains(&format!(">{count}</button>")),
            "{}",
            snapshot.html
        );
        assert_eq!(snapshot.executed, 1);
        assert_eq!(
            snapshot
                .dom
                .as_ref()
                .unwrap()
                .query_selector("#counter")
                .unwrap(),
            Some(original)
        );
    }
    let resized = transact(PageWorkerRequest::Resize {
        width: 1100.0,
        height: 700.0,
    });
    assert_eq!(resized.output.unwrap().title.as_deref(), Some("1100"));
    assert!(transact(PageWorkerRequest::Close).closed);
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn persistent_worker_errors_are_framed_and_next_request_still_works() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_genez-inspect"))
        .arg("--page-worker")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"action\":\"unknown\"}\n{\"action\":\"snapshot\"}\n{\"action\":\"close\"}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<PageWorkerResponse> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].error.is_some());
    assert!(lines[1].error.is_some());
    assert!(lines[2].closed);
}

#[test]
fn persistent_worker_rejects_oversized_frames_without_allocating_unbounded_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_genez-inspect"))
        .arg("--page-worker")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let bytes = vec![b' '; genez_script::MAX_PROTOCOL_BYTES + 32];
    // A worker may close its pipe while the last bytes are still being written.
    let _ = child.stdin.take().unwrap().write_all(&bytes);
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

fn process_runtime() -> ProcessScriptRuntime {
    ProcessScriptRuntime::with_executable(env!("CARGO_BIN_EXE_genez-inspect").into()).unwrap()
}

#[test]
fn process_pool_keeps_one_page_realm_and_closes_without_waiting_for_io() {
    let runtime = process_runtime();
    let key = SessionKey {
        tab: 10,
        generation: 1,
    };
    let cancelled = AtomicBool::new(false);
    let input = ScriptInput {
        url: "https://example.test/pool".into(), html: "<button id='counter'>zero</button>".into(),
        scripts: vec!["let count=0; document.querySelector('#counter').addEventListener('click', () => document.querySelector('#counter').textContent=String(++count)); window.addEventListener('resize', () => document.title=String(innerWidth));".into()],
        ..ScriptInput::default()
    };
    let opened = runtime.open_session(key, &input, &cancelled).unwrap();
    let id = opened
        .dom
        .as_ref()
        .unwrap()
        .query_selector("#counter")
        .unwrap()
        .unwrap();
    for count in 1..=2 {
        let output = runtime
            .dispatch_session(key, "#counter", "click", &cancelled)
            .unwrap();
        assert!(output.html.contains(&format!(">{count}</button>")));
        assert_eq!(output.executed, 1);
        assert_eq!(
            output
                .dom
                .as_ref()
                .unwrap()
                .query_selector("#counter")
                .unwrap(),
            Some(id)
        );
    }
    assert_eq!(
        runtime
            .resize_session(key, 1200.0, 700.0, &cancelled)
            .unwrap()
            .title
            .as_deref(),
        Some("1200")
    );
    assert_eq!(runtime.active_sessions(), 1);
    let closing = Instant::now();
    runtime.close_session(key);
    assert!(closing.elapsed() < Duration::from_millis(100));
    let deadline = Instant::now() + Duration::from_secs(1);
    while runtime.active_sessions() != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(runtime.active_sessions(), 0);
    assert!(
        runtime.open_session(key, &input, &cancelled).is_err(),
        "closed generations cannot reopen late"
    );
    let next = SessionKey {
        generation: 2,
        ..key
    };
    runtime.open_session(next, &input, &cancelled).unwrap();
    runtime.close_tab(next.tab);
}

#[test]
fn process_pool_preserves_prevent_default_from_page_event_handlers() {
    let runtime = process_runtime();
    let key = SessionKey {
        tab: 12,
        generation: 1,
    };
    let cancelled = AtomicBool::new(false);
    runtime.open_session(key, &ScriptInput {
        url: "https://example.test/pool".into(), html: "<a id='link' href='/next'>next</a>".into(),
        scripts: vec!["document.querySelector('#link').addEventListener('click', event => event.preventDefault());".into()],
        ..ScriptInput::default()
    }, &cancelled).unwrap();
    assert!(
        runtime
            .dispatch_session(key, "#link", "click", &cancelled)
            .unwrap()
            .default_prevented
    );
    runtime.close_session(key);
}

#[cfg(unix)]
#[test]
fn process_pool_cancels_blocked_workers_and_reaps_immediately_exiting_workers() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = std::env::temp_dir().join(format!("genez-blocked-worker-{}", std::process::id()));
    std::fs::write(&fixture, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Arc::new(ProcessScriptRuntime::with_executable(fixture.clone()).unwrap());
    let key = SessionKey {
        tab: 11,
        generation: 1,
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let active_runtime = runtime.clone();
    let active_cancel = cancelled.clone();
    let worker = std::thread::spawn(move || {
        active_runtime.open_session(
            key,
            &ScriptInput {
                url: "https://example.test/blocked".into(),
                html: "<p>blocked</p>".into(),
                ..ScriptInput::default()
            },
            &active_cancel,
        )
    });
    let started = Instant::now();
    while runtime.active_sessions() == 0 && started.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(runtime.active_sessions(), 1);
    cancelled.store(true, Ordering::Release);
    let closing = Instant::now();
    runtime.close_session(key);
    assert!(closing.elapsed() < Duration::from_millis(100));
    assert!(worker.join().unwrap().is_err());
    let deadline = Instant::now() + Duration::from_secs(1);
    while runtime.active_sessions() != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(runtime.active_sessions(), 0);
    std::fs::remove_file(fixture).unwrap();
    let wrong = ProcessScriptRuntime::with_executable("/bin/true".into()).unwrap();
    let started = Instant::now();
    assert!(wrong
        .open_session(
            SessionKey {
                tab: 99,
                generation: 1
            },
            &ScriptInput {
                url: "https://example.test/wrong".into(),
                ..ScriptInput::default()
            },
            &AtomicBool::new(false)
        )
        .is_err());
    assert!(started.elapsed() < Duration::from_secs(1));
}
