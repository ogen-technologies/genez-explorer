use genez_application::{Browser, NetworkPort, PageInput};
use genez_domain::security::{SecurityProfile, SecuritySettings};
use genez_engine::BrowserEngine;
use genez_infrastructure::{HttpTransport, ProcessScriptRuntime};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

mod web_health;

fn main() {
    if let Err(error) = run() {
        eprintln!("Genez : {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    use genez_infrastructure::worker_launcher as security;
    if security::dispatch(env!("CARGO_BIN_NAME"), args.first().map(String::as_str))? {
        return Ok(());
    }
    if args
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!(
            "genez-inspect [--servo] [--demo | https://domaine]
genez-inspect --render-svg fichier.svg [--demo | https://domaine]
genez-inspect --servo [--size 1360x820] [--wait-ms 4000] --render-png fichier.png [--demo | https://domaine]
genez-inspect --servo [--size 1360x820] [--wait-ms 4000] --web-health [--demo | https://domaine]
genez-inspect --version | --license | --diagnostics --json

Avec --servo, --protection accepte standard (par défaut), balanced, filtered ou strict.
Sans adresse, il ouvre le laboratoire embarqué hors réseau."
        );
        return Ok(());
    }
    let live = args.iter().any(|argument| argument == "--servo");
    args.retain(|argument| argument != "--servo");
    let mut args = args.into_iter().peekable();
    let mut profile = None;
    let mut viewport = None;
    let mut delay = None;
    while let Some(flag @ ("--size" | "--wait-ms" | "--protection")) =
        args.peek().map(String::as_str)
    {
        let is_size = flag == "--size";
        let is_profile = flag == "--protection";
        args.next();
        let value = args.next().ok_or("Valeur d’option manquante.")?;
        if is_profile {
            if !live || profile.is_some() {
                return Err("--protection demande --servo et un seul profil.".into());
            }
            profile = Some(match value.as_str() {
                "standard" => SecurityProfile::Standard,
                "balanced" => SecurityProfile::BalancedInteractive,
                "filtered" => SecurityProfile::Balanced,
                "strict" => SecurityProfile::Strict,
                _ => return Err("Profil de protection inconnu.".into()),
            });
        } else if is_size && viewport.is_none() {
            viewport = Some(capture_size(&value)?);
        } else if !is_size && delay.is_none() {
            delay = Some(
                value
                    .parse::<u64>()
                    .ok()
                    .filter(|v| *v <= 30_000)
                    .ok_or("Délai de capture attendu entre 0 et 30000 ms.")?,
            );
        } else {
            return Err("Option de capture en double.".into());
        }
    }
    let mut argument = args.next();
    let health = argument.as_deref() == Some("--web-health");
    if health {
        if !live {
            return Err("--web-health demande --servo.".into());
        }
        argument = args.next();
    }
    let mut svg_path = None;
    let mut png_path = None;
    if let Some(format @ ("--render-svg" | "--render-png")) = argument.as_deref() {
        let path = args
            .next()
            .filter(|s| !s.is_empty() && !s.starts_with("--"))
            .ok_or_else(|| format!("Chemin de sortie manquant pour {format}."))?;
        if format == "--render-svg" {
            svg_path = Some(path);
        } else {
            png_path = Some(path);
        }
        argument = args.next();
    }
    if args.next().is_some()
        || argument
            .as_deref()
            .is_some_and(|s| s.starts_with('-') && s != "--demo")
    {
        return Err("Arguments invalides. Utilisez genez-inspect --help.".into());
    }
    if live && svg_path.is_some() {
        return Err(
            "L’export SVG utilise le moteur interne. Utilisez --render-png avec Servo.".into(),
        );
    }
    if !live && png_path.is_some() {
        return Err("L’export PNG demande --servo.".into());
    }
    if health && (png_path.is_some() || svg_path.is_some()) {
        return Err("Choisissez un seul format de sortie.".into());
    }
    if !health && png_path.is_none() && (viewport.is_some() || delay.is_some()) {
        return Err(
            "--size et --wait-ms demandent --servo avec --render-png ou --web-health.".into(),
        );
    }
    if security::PRODUCTION && !live && !matches!(argument.as_deref(), None | Some("--demo")) {
        return Err("Utilisez --servo pour inspecter les sites en production.".into());
    }
    security::check(live);
    security::require_navigation()?;
    let network: Arc<dyn NetworkPort> = Arc::new(HttpTransport::new()?);
    let engine = Arc::new(BrowserEngine::new());
    let scripts = Arc::new(ProcessScriptRuntime::new()?);
    let mut browser = if live {
        let pages = Arc::new(genez_infrastructure::ServoPageRuntime::new(
            network.clone(),
        )?);
        Browser::with_page_runtime(
            network,
            Arc::new(genez_infrastructure::inventory::ProcessInventory),
            scripts,
            pages,
        )?
    } else {
        Browser::new(network, engine, scripts)?
    };
    if let Some(profile) = profile {
        browser.set_settings(SecuritySettings::for_servo(profile))?;
    }
    if let Some((w, h)) = viewport {
        browser.set_viewport(w as f32, h as f32);
    }
    if argument.is_none() || argument.as_deref() == Some("--demo") {
        browser.open_demo()?;
    } else if let Some(address) = argument {
        browser.navigate(&address)?;
    }
    let started = Instant::now();
    while browser.active().is_some_and(|tab| {
        tab.error.is_none()
            && if live {
                tab.frame.is_none()
            } else {
                tab.loading
            }
    }) {
        browser.poll();
        if started.elapsed() > Duration::from_secs(45) {
            browser.stop();
            return Err("Délai d’inspection dépassé.".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(error) = browser.active().and_then(|tab| tab.error.clone()) {
        return Err(error);
    }
    if live {
        // A composed frame is available before all subframes finish loading.
        // Inspect parser readiness, then request a fresh live frame instead of
        // waiting for Servo's load-quiescence screenshot API indefinitely.
        loop {
            browser
                .tabs
                .iter_mut()
                .find(|tab| tab.id == browser.active_tab)
                .ok_or("Onglet absent.")?
                .page_evaluation = None;
            browser.page_input(PageInput::Evaluate {
                script: "document.readyState".into(),
            })?;
            // Committing a new document clears the previous evaluation. Only
            // retry this read-only probe, with the original overall deadline.
            let probe = Instant::now();
            while browser
                .active()
                .is_some_and(|tab| tab.page_evaluation.is_none() && tab.error.is_none())
            {
                browser.poll();
                if started.elapsed() > Duration::from_secs(45) {
                    browser.stop();
                    return Err("Délai d’inspection dépassé.".into());
                }
                if probe.elapsed() >= Duration::from_secs(1) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if let Some(error) = browser.active().and_then(|tab| tab.error.clone()) {
                return Err(error);
            }
            let tab = browser.active().ok_or("Onglet absent.")?;
            let Some(value) = &tab.page_evaluation else {
                continue;
            };
            let result: serde_json::Value =
                serde_json::from_str(value).map_err(|_| "Inspection de page invalide.")?;
            if matches!(
                result.get("String").and_then(|value| value.as_str()),
                Some("interactive" | "complete")
            ) {
                break;
            }
            if started.elapsed() > Duration::from_secs(45) {
                browser.stop();
                return Err("Délai d’inspection dépassé.".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The parser can be interactive while a module graph and web fonts
        // are still loading. Keep delivering page events until capture.
        let settle = Duration::from_millis(delay.unwrap_or_default());
        let ready = Instant::now();
        while ready.elapsed() < settle {
            browser.poll();
            if let Some(error) = browser.active().and_then(|tab| tab.error.clone()) {
                return Err(error);
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        if health {
            println!("{}", web_health::sample(&mut browser)?);
            return Ok(());
        }
        let previous = browser
            .active()
            .and_then(|tab| tab.frame.as_ref())
            .map_or(0, |frame| frame.revision);
        browser.page_input(PageInput::FullSnapshot)?;
        while browser.active().is_some_and(|tab| {
            tab.error.is_none()
                && tab
                    .frame
                    .as_ref()
                    .is_none_or(|frame| frame.revision <= previous)
        }) {
            browser.poll();
            if started.elapsed() > Duration::from_secs(45) + settle {
                browser.stop();
                return Err("Délai de capture dépassé.".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(error) = browser.active().and_then(|tab| tab.error.clone()) {
            return Err(error);
        }
    }
    let events: Vec<_> = browser.analysis.events().collect();
    let document = browser.active().and_then(|tab| tab.document.as_ref());
    if let Some(path) = png_path {
        let frame = browser
            .active()
            .and_then(|tab| tab.frame.as_ref())
            .ok_or("Aucune image Servo disponible.")?;
        image::save_buffer_with_format(
            &path,
            &frame.rgba,
            frame.width,
            frame.height,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|error| format!("Export PNG impossible : {error}"))?;
        println!(
            "{path} : rendu Servo réel {}×{}.",
            frame.width, frame.height
        );
        return Ok(());
    }
    if let Some(path) = svg_path {
        let page = document
            .and_then(|document| document.page.as_ref())
            .ok_or_else(|| "Aucun document graphique à exporter.".to_string())?;
        // Match exported glyphs to the deterministic measurement backend.
        // Mixing its monospace advances with an arbitrary author font can
        // overlap words in the SVG, even when the native layout is correct.
        let mut export = page.as_ref().clone();
        for style in &mut export.styled.styles {
            style.font_family = "monospace".into();
        }
        let layout = export.layout(export.viewport, &genez_layout::MonospaceMeasurer)?;
        std::fs::write(&path, genez_layout::to_svg(&layout))
            .map_err(|error| format!("Export SVG impossible : {error}"))?;
        println!("{path} : {} boîtes, {} commandes de dessin. Mesure typographique monospace pour cet export hors écran.",layout.boxes.len(),layout.commands.len());
        return Ok(());
    }
    let report = serde_json::json!({
        "engine":if live {"Servo / SpiderMonkey / WebRender"} else {"Genez / Boa / Taffy"},
        "inventory_scope":if live && document.is_none() {"native_requests_only"} else if live {"initial_html"} else {"current_dom"},
        "servo_frame":browser.active().and_then(|tab|tab.frame.as_ref()).map(|frame|serde_json::json!({"width":frame.width,"height":frame.height,"revision":frame.revision})),
        "title":browser.active().map(|tab|&tab.title),
        "nodes":document.map(|document|document.node_count),
        "estimated_document_bytes":document.map(|document|document.estimated_bytes),
        "warnings":document.map(|document|&document.warnings),
        "dom_revision":document.and_then(|document|document.page.as_ref()).map(|page|page.dom.revision),
        "computed_styles":document.and_then(|document|document.page.as_ref()).map(|page|page.styled.styles.len()),
        "persistent_javascript":browser.active().map(|tab|tab.script_session||(tab.live_page&&browser.settings.javascript)),
        "events":events,
        "dropped":browser.analysis.dropped(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|_| "Export JSON impossible.".to_string())?
    );
    Ok(())
}

fn capture_size(value: &str) -> Result<(u32, u32), String> {
    let (w, h) = value
        .split_once('x')
        .ok_or("Taille attendue LARGEURxHAUTEUR.")?;
    let w = w.parse::<u32>().map_err(|_| "Largeur invalide.")?;
    let h = h.parse::<u32>().map_err(|_| "Hauteur invalide.")?;
    if w == 0 || h == 0 || genez_application::PageFrame::bounded_dimensions(w, h) != (w, h) {
        return Err("Taille de capture hors limites.".into());
    }
    Ok((w, h))
}

#[test]
fn capture_dimensions_must_round_trip_through_the_frame_budget() {
    assert_eq!(capture_size("1360x820"), Ok((1360, 820)));
    for arg in ["0x600", "800x0", "huge", "4096x4294967295", "1360x820x2"] {
        assert!(capture_size(arg).is_err());
    }
}
