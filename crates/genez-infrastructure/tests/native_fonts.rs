//! Explicit integration check against the retained Servo executable. Ordinary
//! tests do not require a native engine, Fontconfig tools or installed fonts.
#![cfg(target_os = "linux")]

use genez_application::{
    FetchRequest, FetchResponse, NetworkPort, PageEvent, PageInput, PageOpen, PagePort, SessionKey,
};
use genez_domain::security::{SecurityProfile, SecuritySettings};
use genez_infrastructure::ServoPageRuntime;
use serde_json::Value;
use std::{
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

struct Offline;
impl NetworkPort for Offline {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
        panic!("The native font regression must never access the network")
    }
}

fn wait(pages: &ServoPageRuntime, predicate: impl Fn(&PageEvent) -> bool) -> PageEvent {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        for event in pages.poll() {
            if let PageEvent::Error { message, .. } = &event {
                panic!("Native font regression: {message}");
            }
            if predicate(&event) {
                return event;
            }
        }
        assert!(Instant::now() < deadline, "Native font check timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires installed Servo, default Linux Fontconfig, Liberation Sans and Noto Serif"]
fn native_arial_alias_preserves_dom_css_canvas_faces_and_explicit_serif() {
    for key in ["FONTCONFIG_FILE", "FONTCONFIG_PATH", "FONTCONFIG_SYSROOT"] {
        assert!(
            std::env::var_os(key).is_none_or(|value| value.is_empty()),
            "This regression requires default Fontconfig ({key} is customized)"
        );
    }
    let pages = ServoPageRuntime::new(Arc::new(Offline)).unwrap();
    let key = SessionKey {
        tab: 1,
        generation: 1,
    };
    let settings = SecuritySettings::for_profile(SecurityProfile::Strict);
    let expected_user_agent = settings.user_agent.clone();
    pages
        .open(PageOpen {
            key,
            url: url::Url::parse("https://genez.local/welcome").unwrap(),
            native_navigation: false,
            html: "<!doctype html><meta charset=utf-8><title>Native fonts</title><style>body{font-family:Arial;font-size:16px}h1{font-size:28px}#serif{font-family:serif}</style><h1>Typographie native GENEZ</h1><p>Arial : GENEZ navigateur moderne — café é è ç à 0123456789</p><p id=serif>Sérif : GENEZ navigateur moderne — café é è ç à 0123456789</p><canvas></canvas>".into(),
            original_html: None,
            headers: Vec::new(),
            settings,
            width: 1000,
            height: 600,
            local: true,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
    wait(&pages, |event| {
        matches!(event, PageEvent::Load { complete: true, .. })
    });
    pages.input(key, PageInput::Evaluate { script: r#"JSON.stringify((()=>{
      const sample='GENEZ navigateur moderne — café é è ç à 0123456789';
      const canvas=document.querySelector('canvas').getContext('2d');
      function metrics(family,variant='') {
        const cssFamily=/^(serif|sans-serif)$/.test(family)?family:JSON.stringify(family);
        canvas.font=`${variant} 16px ${cssFamily}`;
        const span=document.createElement('span');
        span.style.cssText=`display:inline-block;font:${variant} 16px ${cssFamily}`;
        span.textContent=sample;document.body.append(span);
        const rect=span.getBoundingClientRect(),style=getComputedStyle(span);
        const result={canvas:canvas.measureText(sample).width,width:rect.width,height:rect.height,family:style.fontFamily};
        span.remove();return result;
      }
      return {userAgent:navigator.userAgent,bodyFont:getComputedStyle(document.body).fontFamily,
        faces:['','bold','italic','bold italic'].map(variant=>({variant,arial:metrics('Arial',variant),liberation:metrics('Liberation Sans',variant)})),
        serif:metrics('serif'),notoSerif:metrics('Noto Serif'),sans:metrics('sans-serif'),notoSans:metrics('Noto Sans')};
    })())"#.into() }).unwrap();
    let PageEvent::Evaluation { value, .. } = wait(&pages, |event| {
        matches!(event, PageEvent::Evaluation { .. })
    }) else {
        unreachable!()
    };
    let typed: Value = serde_json::from_str(&value).unwrap();
    let measured: Value = serde_json::from_str(typed["String"].as_str().unwrap()).unwrap();
    assert_eq!(measured["userAgent"], expected_user_agent);
    assert_eq!(measured["bodyFont"], "Arial", "No site CSS was rewritten");
    for face in measured["faces"].as_array().unwrap() {
        assert!(matches!(
            face["arial"]["family"].as_str(),
            Some("Arial" | "\"Arial\"")
        ));
        for metric in ["canvas", "width", "height"] {
            assert_eq!(face["arial"][metric], face["liberation"][metric], "{face}");
        }
    }
    for (generic, named) in [("serif", "notoSerif"), ("sans", "notoSans")] {
        assert_eq!(measured[generic]["width"], measured[named]["width"]);
        assert_eq!(measured[generic]["height"], measured[named]["height"]);
    }
    assert_ne!(
        measured["faces"][0]["arial"]["width"],
        measured["serif"]["width"]
    );
    if let Some(path) = std::env::var_os("GENEZ_FONT_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&serde_json::json!({
            "schema": 1,
            "status": "passed",
            "adapter": "production ServoPageRuntime and native_fonts",
            "network": "none, local built-in document",
            "engine_rebuilt": false,
            "measurements": measured,
            "limits": "Installed Ubuntu fonts and software headless Servo; not the Google page or a Firefox comparison"
        })).unwrap()).unwrap();
    }
    pages.close(key);
}
