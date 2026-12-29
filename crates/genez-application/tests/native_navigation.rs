//! Presentation contracts for the long-lived native Standard context. The
//! native engine integration separately exercises its real cookie/storage jar.
use genez_application::{
    Browser, FetchRequest, FetchResponse, NetworkPort, PageEvent, PageInput, PageOpen, PagePort,
    ScriptPort, SessionKey,
};
use genez_engine::BrowserEngine;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

struct NoParentNetwork;
impl NetworkPort for NoParentNetwork {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
        panic!("Standard navigates through Servo, not the parent HTTP adapter")
    }
}
struct NoSecondJavascript;
impl ScriptPort for NoSecondJavascript {
    fn execute(
        &self,
        _: &genez_script::ScriptInput,
        _: &AtomicBool,
    ) -> Result<genez_script::ScriptOutput, String> {
        panic!("Standard must run only its native JavaScript engine")
    }
}
#[derive(Default)]
struct RecordingPages {
    opens: Mutex<Vec<PageOpen>>,
    inputs: Mutex<Vec<(SessionKey, PageInput)>>,
    events: Mutex<Vec<PageEvent>>,
    closes: Mutex<Vec<SessionKey>>,
}
impl PagePort for RecordingPages {
    fn open(&self, page: PageOpen) -> Result<(), String> {
        self.opens.lock().unwrap().push(page);
        Ok(())
    }
    fn input(&self, key: SessionKey, input: PageInput) -> Result<(), String> {
        self.inputs.lock().unwrap().push((key, input));
        Ok(())
    }
    fn close(&self, key: SessionKey) {
        self.closes.lock().unwrap().push(key);
    }
    fn poll(&self) -> Vec<PageEvent> {
        std::mem::take(&mut self.events.lock().unwrap())
    }
}
fn setup() -> (Browser, Arc<RecordingPages>) {
    let pages = Arc::new(RecordingPages::default());
    let browser = Browser::with_page_runtime(
        Arc::new(NoParentNetwork),
        Arc::new(BrowserEngine::new()),
        Arc::new(NoSecondJavascript),
        pages.clone(),
    )
    .unwrap();
    (browser, pages)
}

#[test]
fn standard_navigations_and_toolbar_commands_retain_one_native_context() {
    let (mut browser, pages) = setup();
    browser.navigate("https://example.test/start").unwrap();
    let key = browser.current_session_key().unwrap();
    {
        let opens = pages.opens.lock().unwrap();
        assert_eq!(opens.len(), 1);
        assert!(opens[0].native_navigation);
        assert!(
            opens[0].html.is_empty()
                && opens[0].original_html.is_none()
                && opens[0].headers.is_empty()
        );
        assert!(!opens[0].cancelled.load(Ordering::Acquire));
    }
    assert!(browser.active().unwrap().document.is_none());
    browser
        .navigate("https://accounts.example.test/login")
        .unwrap();
    browser.reload();
    pages.events.lock().unwrap().push(PageEvent::History {
        key,
        entries: vec![
            "https://example.test/start".into(),
            "https://accounts.example.test/login".into(),
        ],
        current: 1,
    });
    browser.poll();
    browser.back();
    pages.events.lock().unwrap().push(PageEvent::History {
        key,
        entries: vec![
            "https://example.test/start".into(),
            "https://accounts.example.test/login".into(),
        ],
        current: 0,
    });
    browser.poll();
    browser.forward();
    browser.stop();
    assert_eq!(browser.current_session_key(), Some(key));
    assert_eq!(pages.opens.lock().unwrap().len(), 1);
    let inputs = pages.inputs.lock().unwrap();
    assert_eq!(inputs.len(), 5);
    assert!(inputs.iter().all(|(input_key, _)| *input_key == key));
    assert!(
        matches!(&inputs[0].1, PageInput::Navigate { url } if url == "https://accounts.example.test/login")
    );
    assert!(matches!(inputs[1].1, PageInput::Reload));
    assert!(matches!(inputs[2].1, PageInput::Back));
    assert!(matches!(inputs[3].1, PageInput::Forward));
    assert!(matches!(inputs[4].1, PageInput::Stop));
    assert!(!pages.opens.lock().unwrap()[0]
        .cancelled
        .load(Ordering::Acquire));
    // Opening the first native session closes an empty generation zero only;
    // the live generation must survive all subsequent toolbar operations.
    assert!(!pages.closes.lock().unwrap().contains(&key));
}

#[test]
fn committed_native_location_and_history_do_not_reopen_the_worker() {
    let (mut browser, pages) = setup();
    browser.navigate("https://example.test/start").unwrap();
    let key = browser.current_session_key().unwrap();
    pages.events.lock().unwrap().extend([
        PageEvent::LocationCommitted {
            key,
            url: "https://example.test/final".into(),
        },
        PageEvent::History {
            key,
            entries: vec![
                "https://example.test/start".into(),
                "https://example.test/final".into(),
                "https://example.test/next".into(),
            ],
            current: 1,
        },
        PageEvent::Title {
            key,
            title: "A native page".into(),
        },
        PageEvent::Load {
            key,
            complete: true,
        },
    ]);
    browser.poll();
    let tab = browser.active().unwrap();
    assert_eq!(tab.address, "https://example.test/final");
    assert_eq!(tab.title, "A native page");
    assert_eq!(tab.history.current(), Some("https://example.test/final"));
    assert!(tab.history.can_back() && tab.history.can_forward());
    assert!(tab.page_complete && !tab.loading);
    assert_eq!(pages.opens.lock().unwrap().len(), 1);
    assert!(pages.inputs.lock().unwrap().is_empty());
    pages.events.lock().unwrap().push(PageEvent::Load {
        key,
        complete: false,
    });
    browser.poll();
    assert!(browser.active().unwrap().loading);
    assert!(!browser.active().unwrap().page_complete);
    browser.clear_private_data();
    assert!(pages.opens.lock().unwrap()[0]
        .cancelled
        .load(Ordering::Acquire));
    pages
        .events
        .lock()
        .unwrap()
        .push(PageEvent::LocationCommitted {
            key,
            url: "https://stale.test/private".into(),
        });
    browser.poll();
    assert!(browser.active().unwrap().address.is_empty());
    assert!(!browser.active().unwrap().live_page);
}

#[test]
fn media_device_errors_remain_diagnostic_and_successful_output_clears_them() {
    let (mut browser, pages) = setup();
    browser.navigate("https://example.test/media").unwrap();
    let key = browser.current_session_key().unwrap();
    pages.events.lock().unwrap().extend([
        PageEvent::Capabilities {
            key,
            capabilities: genez_application::PageCapabilities::default(),
        },
        PageEvent::MediaStatus {
            key,
            status: genez_application::PageMediaStatus::Error {
                message: "No usable audio device".into(),
            },
        },
    ]);
    browser.poll();
    let tab = browser.active().unwrap();
    assert!(tab.live_page && tab.error.is_none());
    assert_eq!(
        tab.capabilities.as_ref().unwrap().media_error.as_deref(),
        Some("No usable audio device")
    );
    pages.events.lock().unwrap().push(PageEvent::MediaStatus {
        key,
        status: genez_application::PageMediaStatus::AudioOutput {
            factory: "pulsesink".into(),
        },
    });
    browser.poll();
    let capabilities = browser.active().unwrap().capabilities.as_ref().unwrap();
    assert_eq!(capabilities.audio_output.as_deref(), Some("pulsesink"));
    assert!(capabilities.media_error.is_none());
}

#[test]
fn loading_a_new_native_document_clears_a_previous_hidden_cursor() {
    let (mut browser, pages) = setup();
    browser.navigate("https://example.test/start").unwrap();
    let key = browser.current_session_key().unwrap();
    pages.events.lock().unwrap().push(PageEvent::Cursor {
        key,
        cursor: genez_application::PageCursor::None,
    });
    browser.poll();
    assert_eq!(
        browser.active().unwrap().cursor,
        genez_application::PageCursor::None
    );
    pages.events.lock().unwrap().push(PageEvent::Load {
        key,
        complete: false,
    });
    browser.poll();
    assert_eq!(
        browser.active().unwrap().cursor,
        genez_application::PageCursor::Default
    );
}

#[test]
fn crash_after_first_image_clears_pixels_and_blocks_late_input() {
    use genez_application::{PageFailure, PageFrame, TabLifecycle};
    let (mut browser, pages) = setup();
    browser.navigate("https://example.test/").unwrap();
    let key = browser.current_session_key().unwrap();
    let pixels = || PageEvent::Frame {
        key,
        frame: Arc::new(PageFrame {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
            damage: None,
            revision: 1,
        }),
    };
    pages.events.lock().unwrap().push(pixels());
    browser.poll();
    assert!(browser.active().unwrap().frame.is_some());
    pages.events.lock().unwrap().extend([
        PageEvent::Failed {
            key,
            cause: PageFailure::Timeout,
            message: "Moteur bloqué".into(),
        },
        pixels(),
    ]);
    browser.poll();
    let tab = browser.active().unwrap();
    assert!(tab.frame.is_none() && tab.surface.is_none() && !tab.live_page);
    assert_eq!(
        tab.lifecycle(true),
        TabLifecycle::Failed(PageFailure::Timeout)
    );
    assert_ne!(browser.current_session_key(), Some(key));
    assert!(browser.page_input(PageInput::Snapshot).is_err());
    browser.reload();
    assert_eq!(pages.opens.lock().unwrap().len(), 2);
}

#[test]
fn reopening_uses_the_committed_address_and_forgets_private_pages() {
    let (mut browser, pages) = setup();
    browser.navigate("https://first.test/").unwrap();
    let key = browser.current_session_key().unwrap();
    pages
        .events
        .lock()
        .unwrap()
        .push(PageEvent::LocationCommitted {
            key,
            url: "https://first.test/committed".into(),
        });
    browser.poll();
    browser.navigate("https://pending.test/").unwrap();
    assert_eq!(
        browser.session_snapshot().tabs[0].address(),
        Some("https://first.test/committed")
    );
    browser.close_tab(key.tab);
    browser.reopen_closed().unwrap();
    assert_eq!(
        browser.active().unwrap().address,
        "https://first.test/committed"
    );
    browser.close_tab(browser.active_tab);
    browser.set_history_enabled(false);
    assert!(browser.reopen_closed().is_err());
    browser.navigate("https://private.test/").unwrap();
    browser.set_history_enabled(true);
    browser.close_tab(browser.active_tab);
    assert!(browser.reopen_closed().is_err());
}

#[test]
fn stale_web_controls_cannot_write_after_closing_the_tab() {
    use genez_domain::interaction::Notice;
    let (mut browser, pages) = setup();
    browser.navigate("https://site.test/").unwrap();
    let key = browser.current_session_key().unwrap();
    browser.close_tab(key.tab);
    browser.navigate("https://second.test/").unwrap();
    pages.events.lock().unwrap().push(PageEvent::Tool {
        key,
        notice: Notice::Clipboard {
            request: 1,
            text: "stale".into(),
        },
    });
    browser.poll();
    assert!(browser.take_notice().is_none());
}
