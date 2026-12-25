//! Explicit, operator-started endurance fixture. No user profile, URL input or remote control.
use crate::app::{GenezApp, View};
use eframe::{egui, App as _};
use genez_application::{PageInput, PageSurface, PointerAction};
use genez_infrastructure::{downloads::Download, render_metrics, worker_launcher};
use serde_json::{json, Value};
use std::{
    io::Write,
    sync::mpsc::{self, SyncSender},
    time::{Duration, Instant},
};

const CYCLE: u64 = 300;
const INTERVAL: u64 = 5;

pub fn run(port: u16, seconds: u64, parallax: bool) -> Result<(), Box<dyn std::error::Error>> {
    if !worker_launcher::PRODUCTION
        || port < 1024
        || if parallax {
            !(2..=30).contains(&seconds)
        } else {
            !(CYCLE..=86400).contains(&seconds) || !seconds.is_multiple_of(CYCLE)
        }
        || std::env::var("GENEZ_QUALIFICATION").as_deref() != Ok("1")
        || !render_metrics::enabled()
    {
        return Err("Utilisez le lanceur local de qualification.".into());
    }
    if parallax {
        crate::gpu_startup::select(&std::env::args().skip(1).collect::<Vec<_>>());
    }
    worker_launcher::check(true);
    worker_launcher::require_navigation()?;
    let browser = crate::create_browser(true)?;
    let dir = tempfile::Builder::new()
        .prefix("genez-qualification-")
        .tempdir()?;
    let (tx, rx) = mpsc::sync_channel::<Value>(4);
    let writer = std::thread::Builder::new()
        .name("genez-measures".into())
        .spawn(move || {
            for mut sample in rx {
                let rate = sample["monitor"]["effective_millihertz"]
                    .as_u64()
                    .and_then(|r| u32::try_from(r).ok());
                let mut metrics = render_metrics::report_for_refresh(rate);
                sample["stages"] = metrics["stages"].take();
                sample["lost"] = metrics["lost"].take();
                if writeln!(std::io::stdout().lock(), "{sample}").is_err() {
                    break;
                }
            }
        })?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(crate::branding::window_icon(crate::theme::BG))
            .with_maximized(!parallax)
            .with_fullscreen(parallax),
        glow_frame_callback: Some(std::sync::Arc::new(crate::gpu::on_frame)),
        glow_reuse_frame: crate::gpu::reuse_policy(),
        ..Default::default()
    };
    eframe::run_native(
        "Genez · Qualification locale",
        options,
        Box::new(move |cc| {
            crate::gpu::initialize(&cc.egui_ctx);
            let app = GenezApp::from_context(&cc.egui_ctx, browser);
            Ok(Box::new(Run {
                app,
                dir,
                tx,
                seconds: if parallax { seconds * 4 + 30 } else { seconds },
                parallax,
                chrome: parallax && std::env::var("GENEZ_PARALLAX_CHROME").as_deref() == Ok("1"),
                pixels: if parallax && std::env::var("GENEZ_PARALLAX_PIXELS").as_deref() == Ok("1")
                {
                    PixelCheck::Ready
                } else {
                    PixelCheck::Off
                },
                phase: "",
                phase_start: Instant::now(),
                origin: format!("http://127.0.0.1:{port}"),
                start: Instant::now(),
                last: 0,
                download: None,
                done: false,
            }))
        }),
    )?;
    writer.join().map_err(|_| "Collecte interrompue")?;
    Ok(())
}

/// Only the explicit full-screen fixture may request this readback. Sample
/// three fixed points once during warmup. No pixels leave the process.
#[derive(Clone, Copy, PartialEq)]
enum PixelCheck {
    Off,
    Ready,
    Requested,
    Passed,
}

impl PixelCheck {
    fn matches(image: &egui::ColorImage) -> bool {
        let [w, h] = image.size;
        if w < 10 || h < 2 {
            return false;
        }
        // Transparent, translucent red and opaque cyan over #204060. Allow
        // two quantization steps for the premultiplied blend.
        [(3, [32, 64, 96]), (5, [128, 64, 64]), (7, [0, 192, 240])]
            .into_iter()
            .all(|(x, expected)| {
                image[(x * w / 10, h / 2)].to_array()[..3]
                    .iter()
                    .zip(expected)
                    .all(|(v, e)| v.abs_diff(e) <= 2)
            })
    }

    fn warmup(&mut self, ctx: &egui::Context, elapsed: Duration) -> Result<(), String> {
        match self {
            Self::Ready if elapsed >= Duration::from_millis(250) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                *self = Self::Requested;
            }
            Self::Requested => {
                let valid = ctx.input(|i| {
                    i.events.iter().find_map(|event| match event {
                        egui::Event::Screenshot { image, .. } => Some(Self::matches(image)),
                        _ => None,
                    })
                });
                match valid {
                    Some(true) => *self = Self::Passed,
                    Some(false) => return Err("pixels".into()),
                    None => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
}

struct Run {
    app: GenezApp,
    download: Option<Download>,
    dir: tempfile::TempDir,
    tx: SyncSender<Value>,
    seconds: u64,
    parallax: bool,
    chrome: bool,
    pixels: PixelCheck,
    phase: &'static str,
    phase_start: Instant,
    origin: String,
    start: Instant,
    last: u64,
    done: bool,
}

impl Run {
    fn perform(&mut self, second: u64) -> Result<(), String> {
        worker_launcher::require_navigation()?;
        let t = second % CYCLE;
        let browser = &mut self.app.browser;
        match t {
            2 => {
                browser.navigate(&format!("{}/scene", self.origin))?;
                self.app.view = View::Browser;
            }
            65 => {
                browser.new_tab();
                browser.navigate(&format!("{}/media", self.origin))?;
            }
            125 => {
                let settings = browser.settings_for(browser.active_tab)?;
                self.download = Some(Download::start(
                    &format!("{}/file", self.origin),
                    &self.dir.path().join(format!("sample-{}", second / CYCLE)),
                    settings,
                )?);
            }
            130..=151 => {
                browser.new_tab();
                if browser
                    .resource_usage()
                    .is_some_and(|s| s.active < s.limit && !s.pressure)
                {
                    browser.navigate(&format!("{}/scene/{}", self.origin, t))?;
                }
            }
            155..=225 if t.is_multiple_of(5) => {
                let ids: Vec<_> = browser
                    .tabs
                    .iter()
                    .filter(|tab| tab.live_page)
                    .map(|tab| tab.id)
                    .collect();
                if !ids.is_empty() {
                    browser.select_tab(ids[(t / 5) as usize % ids.len()]);
                }
            }
            230 => {
                if !self.download.take().is_some_and(|d| {
                    let status = d.progress();
                    status.bytes == 49_152 && status.result == Some(Ok(()))
                }) {
                    return Err("download".into());
                }
                browser.select_tab(browser.tabs[0].id);
                while browser.tabs.len() > 1 {
                    browser.close_tab(browser.tabs[browser.tabs.len() - 1].id);
                }
            }
            _ => {}
        }
        if browser.tabs.iter().any(|tab| {
            tab.error.is_some()
                || tab
                    .capabilities
                    .as_ref()
                    .is_some_and(|c| !c.sandboxed || c.media_error.is_some())
        }) {
            return Err("page".into());
        }
        if matches!(t,20..=59 | 80..=119 | 245..=299)
            && !browser
                .active()
                .is_some_and(|tab| tab.live_page && tab.surface.is_some())
        {
            return Err("missing-surface".into());
        }
        if browser
            .active()
            .is_some_and(|tab| tab.live_page && tab.surface.is_some())
        {
            let input = |action| PageInput::Pointer {
                x: 38.,
                y: 32.,
                action,
            };
            if t.is_multiple_of(5) {
                browser.page_input(input(PointerAction::Down))?;
                browser.page_input(input(PointerAction::Up))?;
            }
            browser.page_input(PageInput::Wheel {
                x: 230.,
                y: 280.,
                dx: 0.,
                dy: if t % 12 < 6 { 120. } else { -120. },
                smooth: false,
            })?;
        }
        self.app.sync_address();
        Ok(())
    }

    // Use the same page input and presentation accounting for the native
    // full-screen scene and for a scene embedded inside the normal shell.
    fn parallax_frame(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
    ) -> Result<bool, String> {
        worker_launcher::require_navigation()?;
        if self.chrome {
            self.app.update(ctx, frame);
        } else {
            self.app.browser.poll();
        }
        let browser = &mut self.app.browser;
        if self.phase.is_empty() {
            if crate::gpu::initialized() {
                if !self.chrome {
                    let size = ctx.screen_rect().size();
                    browser.set_viewport(size.x, size.y);
                }
                browser.navigate(&format!("{}/scene", self.origin))?;
                self.app.view = View::Browser;
                browser.set_page_presented(true);
                self.phase = "loading";
            }
            ctx.request_repaint();
            return Ok(false);
        }
        let tab = browser.active().ok_or("page")?;
        if tab.error.is_some() {
            return Err("page".into());
        }
        if tab.capabilities.as_ref().is_some_and(|c| !c.sandboxed) {
            return Err("confinement".into());
        }
        let next = ["warmup", "idle", "move", "zoom", "combined", "done"]
            .into_iter()
            .find(|phase| tab.title == *phase);
        if let (Some(surface), Some((key, port))) =
            (tab.surface.as_ref(), browser.presentation_target())
        {
            if !self.chrome {
                let renderer = &mut self.app.live_renderer;
                renderer.set_generation(key.generation);
                renderer.set_document(key.tab, tab.document_epoch, tab.root_scroll);
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        renderer.show_surface_with_input(ui, key.tab, surface, |_| {})
                    })
                    .inner?;
                renderer.track_presentation(key, port);
            }
            if matches!(self.phase, "move" | "combined") {
                let t = self.phase_start.elapsed().as_secs_f32();
                browser.page_input(PageInput::Pointer {
                    x: (0.5 + 0.43 * (t * 2.7).sin()) * surface.width() as f32,
                    y: (0.5 + 0.38 * (t * 3.3).cos()) * surface.height() as f32,
                    action: PointerAction::Move,
                })?;
            }
        }
        if self.phase == "warmup" {
            self.pixels.warmup(ctx, self.phase_start.elapsed())?;
            if next == Some("idle")
                && matches!(self.pixels, PixelCheck::Ready | PixelCheck::Requested)
            {
                return Err("pixels".into());
            }
        }
        if let Some(phase) = next.filter(|p| *p != self.phase) {
            self.send_phase(false, phase == "done")?;
            self.phase = phase;
            self.phase_start = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        Ok(self.phase == "done")
    }

    fn send_phase(&self, failure: bool, complete: bool) -> Result<(), String> {
        let mut sample = self.sample(self.start.elapsed().as_secs());
        sample["phase"] = json!(self.phase);
        sample["chrome"] = json!(self.chrome);
        if self.pixels != PixelCheck::Off {
            sample["pixels_verified"] = json!(self.pixels == PixelCheck::Passed);
        }
        sample["elapsed_ms"] = json!(self.phase_start.elapsed().as_millis());
        sample["failure"] = json!(failure);
        sample["complete"] = json!(complete);
        self.tx.try_send(sample).map_err(|_| "metrics".into())
    }

    fn sample(&self, second: u64) -> Value {
        let browser = &self.app.browser;
        let tab = browser.active();
        let caps = tab.and_then(|t| t.capabilities.as_ref());
        let surface = tab.and_then(|t| t.surface.as_ref());
        let usage = browser.resource_usage().unwrap_or_default();
        json!({
            "schema":1,"second":second,"tabs":browser.tabs.len(),"pages":usage.active,
            "pressure":usage.pressure,"cpu_cache":usage.cpu_pool,"gpu_pool":usage.gpu_pool,
            "size":surface.map(|s|[s.width(),s.height()]),
            "external":matches!(surface,Some(PageSurface::External(_))),
            "renderer":caps.map(|c|&c.renderer),
            "ui_renderer":crate::gpu::renderer_name(),
            "monitor":crate::display::diagnostics(),
            "offload_declined":crate::gpu_startup::offload_declined(),
            "presentation":caps.map(|c|&c.presentation_backend),
            "fallback":caps.and_then(|c|c.presentation_fallback.as_deref()),
            "backend":caps.map(|c|format!("{:?}",c.graphics_backend)),
            "sandboxed":caps.map(|c|c.sandboxed),
            "audio":caps.and_then(|c|c.audio_output.as_ref()),
            "webgl":caps.map(|c|c.webgl),
            "mse":caps.map(|c|c.media_source),
            "refresh_hz":caps.map(|c|c.refresh_rate_hz)
        })
    }
}
impl eframe::App for Run {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.done {
            return;
        }
        if self.parallax {
            let outcome = self.parallax_frame(ctx, frame);
            if outcome != Ok(false) || self.start.elapsed().as_secs() >= self.seconds {
                if outcome != Ok(true) {
                    let reason = match outcome.err().as_deref() {
                        Some("page") => "page",
                        Some("pixels") => "échec du contrôle des couleurs et de la transparence",
                        Some("confinement") => "confinement",
                        Some(_) => "rendu",
                        None => "délai dépassé",
                    };
                    eprintln!("Scène locale interrompue ({reason})");
                    let _ = self.send_phase(true, false);
                }
                self.done = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        self.app.update(ctx, frame);
        let elapsed = self.start.elapsed().as_secs();
        if elapsed > self.last {
            let mut reason = (elapsed - self.last > 10).then_some("stall");
            for second in self.last + 1..=elapsed.min(self.seconds) {
                if reason.is_some() {
                    break;
                }
                if let Err(message) = self.perform(second) {
                    // Only emit fixed reason codes, never URLs, paths or media errors.
                    reason = Some(match message.as_str() {
                        "download" => "download",
                        "page" => "page",
                        "missing-surface" => "missing-surface",
                        _ => "scenario",
                    });
                }
            }
            let mut failed = reason.is_some();
            if failed || elapsed / INTERVAL != self.last / INTERVAL || elapsed >= self.seconds {
                let mut sample = self.sample(elapsed);
                sample["failure"] = json!(failed);
                sample["reason"] = json!(reason);
                sample["complete"] = json!(!failed && elapsed >= self.seconds);
                if self.tx.try_send(sample).is_err() {
                    failed = true;
                }
            }
            self.last = elapsed;
            if failed || elapsed >= self.seconds {
                self.done = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

#[test]
fn pixel_probe_rejects_wrong_alpha_and_channel_order() {
    use egui::{Color32, ColorImage};
    let mut image = ColorImage::new([20, 10], Color32::from_rgb(32, 64, 96));
    image[(10, 5)] = Color32::from_rgb(129, 64, 65);
    image[(14, 5)] = Color32::from_rgb(0, 192, 240);
    assert!(PixelCheck::matches(&image));
    image[(6, 5)] = Color32::BLACK;
    assert!(!PixelCheck::matches(&image));
    image[(6, 5)] = Color32::from_rgb(32, 64, 96);
    image[(14, 5)] = Color32::from_rgb(240, 192, 0);
    assert!(!PixelCheck::matches(&image));
}
