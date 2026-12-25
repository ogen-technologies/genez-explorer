//! Native presentation adapter. Network and HTML interpretation remain behind ports.
#[macro_use]
mod i18n;
mod analysis_view;
mod app;
mod branding;
mod browser_view;
mod display;
mod frame_upload;
mod glass;
mod gpu;
mod gpu_startup;
mod home_view;
mod live_renderer;
mod network_view;
mod page_renderer;
mod pattern_ui;
mod preview;
mod privacy_view;
mod profile_service;
#[cfg(test)]
mod profile_service_tests;
mod profiles_ui;
#[cfg(test)]
mod profiles_ui_tests;
mod protection_ui;
mod qualification;
mod realtime;
#[cfg(test)]
mod render_pipeline_bench;
mod resources;
mod security_view;
mod shell;
mod site_icons;
mod startup;
mod theme;
mod web_tools;
mod widgets;
mod window_chrome;

use std::sync::Arc;

use genez_application::{Browser, NetworkPort};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use genez_infrastructure::worker_launcher as security;
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let first = arguments.first().map(String::as_str);
    if first == Some("--probe-sharing") {
        return gpu_startup::probe(arguments.get(1).ok_or("GPU absent")?.parse()?);
    }
    if security::dispatch("genez-explorer", first)? {
        return Ok(());
    }
    if arguments
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        println!("Usage: genez-explorer [--servo | --internal] [--smoke-test | --preview CHEMIN.png [--size LARGEURxHAUTEUR]]

Par défaut, le sélecteur de profils ouvre Servo avec la protection Standard.
--servo       Utiliser Servo, SpiderMonkey et WebRender dans un processus séparé.
--internal    Laboratoire Rust et JavaScript Boa, en développement uniquement.
--smoke-test  Vérifier le rendu et les interactions sans serveur d’affichage.
--preview     Exporter l’accueil natif en PNG, sans serveur d’affichage.
--size        Taille de capture, par défaut 1774x887.
--diagnostics --json  Vérifier la protection sans ouvrir de profil.
--license     Afficher le texte de la licence GNU GPL version 3.
--version     Afficher la version et le protocole.");
        return Ok(());
    }
    if let [option, port, seconds] = arguments.as_slice() {
        if matches!(
            option.as_str(),
            "--qualification-local" | "--parallax-local"
        ) {
            return qualification::run(
                port.parse()?,
                seconds.parse()?,
                option == "--parallax-local",
            );
        }
    }
    let mut preview_path = None;
    let mut preview_size = [1774, 887];
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--servo" | "--internal" | "--smoke-test" => {}
            "--preview" => {
                index += 1;
                preview_path = Some(
                    arguments
                        .get(index)
                        .ok_or("--preview nécessite un chemin PNG.")?
                        .clone(),
                );
            }
            "--size" => {
                index += 1;
                let value = arguments
                    .get(index)
                    .ok_or("--size nécessite LARGEURxHAUTEUR.")?;
                let (width, height) = value
                    .split_once('x')
                    .ok_or("Taille invalide : utilisez LARGEURxHAUTEUR.")?;
                preview_size = [width.parse()?, height.parse()?];
                if !(900..=7680).contains(&preview_size[0])
                    || !(620..=4320).contains(&preview_size[1])
                {
                    return Err("Taille de capture hors limites (900×620 à 7680×4320).".into());
                }
            }
            _ => return Err("Argument inconnu. Utilisez genez-explorer --help.".into()),
        }
        index += 1;
    }
    let force_servo = arguments.iter().any(|argument| argument == "--servo");
    let force_internal = arguments.iter().any(|argument| argument == "--internal");
    if force_servo && force_internal {
        return Err("Les options --servo et --internal sont mutuellement exclusives.".into());
    }
    if security::PRODUCTION && force_internal {
        return Err("Le laboratoire interne est réservé aux compilations de développement.".into());
    }
    let live = !force_internal;
    let smoke = arguments.iter().any(|argument| argument == "--smoke-test");
    if preview_path.is_some() || smoke {
        security::check(live);
        security::require_navigation()?;
        let browser = create_browser(live).map_err(std::io::Error::other)?;
        if let Some(path) = preview_path {
            app::GenezApp::write_preview(browser, std::path::Path::new(&path), preview_size)
                .map_err(std::io::Error::other)?;
            return Ok(());
        }
        if smoke {
            app::GenezApp::smoke_test(browser).map_err(std::io::Error::other)?;
            return Ok(());
        }
    }
    if live {
        gpu_startup::select(&arguments);
    }
    let vault = genez_infrastructure::AppDataVault::discover()?;
    let _installation =
        genez_infrastructure::Installation::enter(&vault, &theme::discover_appearance_path()?)?;
    let restart = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let restart_flag = restart.clone();
    let options = eframe::NativeOptions {
        viewport: startup::launcher_viewport(),
        glow_frame_callback: Some(Arc::new(gpu::on_frame)),
        glow_reuse_frame: gpu::reuse_policy(),
        ..Default::default()
    };
    eframe::run_native(
        "genez-explorer",
        options,
        Box::new(move |cc| {
            gpu::initialize(&cc.egui_ctx);
            let launcher = startup::StartupApp::new(cc, live, vault, restart_flag)
                .map_err(std::io::Error::other)?;
            Ok(Box::new(launcher))
        }),
    )?;
    if genez_infrastructure::render_metrics::enabled() {
        eprintln!("{}", genez_infrastructure::render_metrics::report());
    }
    if restart.load(std::sync::atomic::Ordering::Acquire) {
        use std::os::unix::process::CommandExt;
        // CLOEXEC releases the installation lease only when all old threads disappear.
        return Err(std::process::Command::new(std::env::current_exe()?)
            .arg(if live { "--servo" } else { "--internal" })
            .exec()
            .into());
    }
    Ok(())
}

/// Fresh network/script/page runtimes are composed for each launched profile.
fn create_browser(live: bool) -> Result<Browser, String> {
    let transport: Arc<dyn NetworkPort> = Arc::new(genez_infrastructure::HttpTransport::new()?);
    let scripts = Arc::new(genez_infrastructure::ProcessScriptRuntime::new()?);
    let engine = Arc::new(genez_engine::BrowserEngine::new());
    if live {
        let pages =
            genez_infrastructure::ServoPageRuntime::new(transport.clone())?.with_desktop_surfaces();
        Browser::with_page_runtime(
            transport,
            Arc::new(genez_infrastructure::inventory::ProcessInventory),
            scripts,
            Arc::new(pages),
        )
    } else {
        Browser::new(transport, engine, scripts)
    }
}
