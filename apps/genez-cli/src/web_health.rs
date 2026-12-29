//! Opt-in, bounded DOM observations. Never forward a page-controlled string to stdout.
use genez_application::{Browser, PageInput};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const INVALID: &str = "Mesure Web invalide ou indisponible.";
const PROBE: &str = r#"(() => {
    const links = document.querySelectorAll('link[rel~="stylesheet" i][href]:not([href=""])');
    const images = document.images;
    const dialogs = 'dialog[open],[role="dialog"],[role="alertdialog"]';
    const buttons = 'button,[role="button"],input[type="submit"],input[type="button"]';
    let inspected = 0, attached = 0, missing = 0, complete = 0, decoded = 0;
    for (; inspected < links.length && inspected < 256; inspected++) {
        const link = links[inspected];
        if (link.sheet) attached++;
        else if (!link.hasAttribute('disabled') && (!link.media || matchMedia(link.media).matches)) missing++;
    }
    const sampled = Math.min(images.length, 256);
    for (let i = 0; i < sampled; i++) {
        if (!images[i].complete) continue;
        complete++;
        if (images[i].naturalWidth > 0) decoded++;
    }
    // Test the panel and its actions independently. The midpoint can be
    // empty or transparent even when every button is reachable.
    function targets(selector, limit) {
        const nodes = document.querySelectorAll(selector);
        const count = Math.min(nodes.length, limit);
        let visible = 0, hits = 0;
        for (let i = 0; i < count; i++) {
            const node = nodes[i], r = node.getBoundingClientRect();
            const l = Math.max(0, r.left), t = Math.max(0, r.top);
            const b = Math.min(innerHeight, r.bottom), e = Math.min(innerWidth, r.right);
            if (e <= l || b <= t) continue;
            visible++;
            if (node.contains(document.elementFromPoint((l + e) / 2, (t + b) / 2))) hits++;
        }
        return [count, visible, hits];
    }
    return JSON.stringify([inspected, attached, missing, sampled, complete, decoded,
        ...targets(dialogs, 16), ...targets(':is(' + dialogs + ') :is(' + buttons + ')', 32)]);
})()"#;

pub(super) fn sample(browser: &mut Browser) -> Result<Value, String> {
    let tab = browser
        .tabs
        .iter_mut()
        .find(|t| t.id == browser.active_tab)
        .ok_or(INVALID)?;
    let key = (tab.session_key(), tab.document_epoch);
    tab.page_evaluation = None;
    browser.page_input(PageInput::Evaluate {
        script: PROBE.into(),
    })?;
    let started = Instant::now();
    loop {
        browser.poll();
        let tab = browser.active().ok_or(INVALID)?;
        if let Some(error) = &tab.error {
            return Err(error.clone());
        }
        if (tab.session_key(), tab.document_epoch) != key {
            return Err("Le document a changé pendant la mesure.".into());
        }
        if let Some(raw) = &tab.page_evaluation {
            return parse(raw).ok_or_else(|| INVALID.into());
        }
        if started.elapsed() > Duration::from_secs(5) {
            return Err("Délai de mesure Web dépassé.".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn parse(raw: &str) -> Option<Value> {
    if raw.len() > 256 {
        return None;
    }
    let result: Value = serde_json::from_str(raw).ok()?;
    let [links, attached, missing, images, complete, decoded, dialogs, in_view, hit, buttons, visible, reached]: [u16; 12] =
        serde_json::from_str(result.get("String")?.as_str()?).ok()?;
    if links > 256
        || attached > links
        || missing > links - attached
        || images > 256
        || complete > images
        || decoded > complete
        || dialogs > 16
        || in_view > dialogs
        || hit > in_view
        || buttons > 32
        || (dialogs == 0 && buttons != 0)
        || visible > buttons
        || reached > visible
    {
        return None;
    }
    Some(json!({
        "stylesheets": {"sampled": links, "attached": attached, "matching_without_sheet": missing},
        "images": {"sampled": images, "complete": complete, "with_width": decoded},
        "dialogs": {"sampled": dialogs, "in_view": in_view, "center_hit": hit},
        "dialog_buttons": {"sampled": buttons, "in_view": visible, "center_hit": reached}
    }))
}

#[test]
fn only_consistent_bounded_counts_leave_the_page() {
    let valid = parse(r#"{"String":"[3,2,1,6,5,4,2,2,1,4,3,2]","other":"ignored"}"#).unwrap();
    assert_eq!(valid["dialogs"]["center_hit"], 1);
    assert_eq!(valid["dialog_buttons"]["center_hit"], 2);
    assert_eq!(valid["stylesheets"]["attached"], 2);
    assert!(!valid.to_string().contains("ignored"));
    for input in [
        "[1,2,0,0,0,0,0,0,0,0,0,0]",
        "[2,1,2,0,0,0,0,0,0,0,0,0]",
        "[0,0,0,0,0,0,17,1,1,0,0,0]",
        "[0,0,0,2,1,2,0,0,0,0,0,0]",
        "[0,0,0,0,0,0,1,0,1,0,0,0]",
        "[257,0,0,0,0,0,0,0,0,0,0,0]",
        "[0,0,0,0,0,0,0,0,0,1,1,1]",
        "[0,0,0,0,0,0,1,1,1,33,1,1]",
        "[0,0,0,0,0,0,1,1,1,1,1,2]",
        "private",
        "[]",
    ] {
        assert!(parse(&json!({"String": input}).to_string()).is_none());
    }
}
