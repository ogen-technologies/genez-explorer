//! Explicit integration benchmark: real Servo -> host actor -> egui texture deltas.
//! CPU submission is measured; this does not create a window or time GPU/display.
use crate::live_renderer::LiveRenderer;
use eframe::egui::{self, Color32};
use genez_application::{
    FetchRequest, FetchResponse, NetworkPort, PageEvent, PageOpen, PagePort, PageSurface,
    SessionKey,
};
use genez_infrastructure::ServoPageRuntime;
use std::{
    sync::{atomic::AtomicBool, mpsc, Arc},
    time::{Duration, Instant},
};

const HTML: &str = r#"<!doctype html><meta charset=utf-8><title>Host pipeline</title>
<style>body{margin:0;background:#101820}#marker{position:fixed;left:4px;top:4px;width:8px;height:8px;background:rgb(0,0,0)}
button{position:fixed;left:16px;top:24px;width:128px;height:40px}
.box{position:fixed;width:120px;height:60px;background:#45d0ba;animation:slide 2s linear infinite alternate}
#a{left:32px;top:100px}#b{right:32px;bottom:32px;background:#c570e4}
@keyframes slide{from{transform:translateX(0)}to{transform:translateX(180px)}}
canvas{position:fixed;left:32px;top:240px}</style>
<div id=marker></div><button id=hit>Native click</button><div id=a class=box></div><div id=b class=box></div>
<canvas width=640 height=80></canvas><script>
let count=0;hit.onclick=()=>{count++;marker.style.backgroundColor=`rgb(${count},0,0)`};
const c=document.querySelector('canvas').getContext('2d',{alpha:false});
function tick(t){c.fillStyle='#152034';c.fillRect(0,0,640,80);c.fillStyle='#3dff87';c.fillRect((t/4)%480,8,160,64);requestAnimationFrame(tick)}
requestAnimationFrame(tick);
</script>"#;

struct NoNetwork;
impl NetworkPort for NoNetwork {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
        Err("The render benchmark never uses the network".into())
    }
}

#[test]
#[ignore = "explicit integration performance benchmark; requires a built Servo worker"]
fn render_pipeline_benchmark() {
    let mut sizes = vec![[960, 640], [1920, 1080]];
    if std::env::var("GENEZ_PIPELINE_BENCH_4K").as_deref() == Ok("1") {
        sizes.push([3840, 2160]);
    }
    let cases: Vec<_> = sizes.into_iter().map(run_case).collect();
    let report = serde_json::json!({
        "benchmark": "genez-host-render-pipeline-v3",
        "measurement": "real Servo + binary pipe + actor + native input + egui CPU draw/tessellation + validated texture delta pixels; excludes GPU upload, window, physical display and Internet",
        "fixture": HTML,
        "debug_assertions": cfg!(debug_assertions),
        "cases": cases,
    });
    println!("{report}");
    if let Ok(path) = std::env::var("GENEZ_PIPELINE_BENCH_JSON") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
}

/// Exercise the real page actor with simulated root submissions. This fixture
/// intentionally makes no claim about physical GPU swaps or display latency.
#[test]
#[ignore = "requires a Servo worker, isolated presentation clock and one test thread"]
fn visible_static_page_survives_rapid_hide_show_and_releases_captures() {
    use genez_application::PageInput;
    use genez_infrastructure::gpu_presentation;
    struct ClockGuard;
    impl Drop for ClockGuard {
        fn drop(&mut self) {
            gpu_presentation::enable_external_clock(false);
        }
    }
    let _guard = ClockGuard;
    gpu_presentation::enable_external_clock(true);
    let pages: Arc<dyn PagePort> = Arc::new(
        ServoPageRuntime::new(Arc::new(NoNetwork))
            .unwrap()
            .with_desktop_surfaces(),
    );
    let key = SessionKey {
        tab: 1,
        generation: 2,
    };
    let submit = || {
        gpu_presentation::begin_presentation(Some(120_000));
        crate::gpu::on_frame(eframe::GlowFrameEvent {
            stage: eframe::GlowFrameStage::AfterSwap,
            viewport_id: egui::ViewportId::ROOT,
            screen_size_px: [640, 480],
            pixels_per_point: 1.,
            monitor: None,
        })
    };
    let poll = || {
        submit();
        std::thread::sleep(Duration::from_millis(8));
        let events = pages.poll();
        for event in &events {
            if let PageEvent::Error { message, .. } = event {
                panic!("{message}");
            }
            if let PageEvent::Surface { surface, .. } = event {
                crate::gpu::track_submission(key, Arc::downgrade(&pages), surface);
            }
        }
        events
    };
    let next = |previous: u64| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            for event in poll() {
                if let PageEvent::Surface { surface, .. } = event {
                    if surface.revision() > previous {
                        assert!(surface.is_valid());
                        return surface;
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "no surface after visibility transition"
            );
        }
    };
    pages.set_presented(Some(key.tab));
    pages
        .open(PageOpen {
            key,
            url: "https://retained.test/".parse().unwrap(),
            native_navigation: false,
            html: "<!doctype html><body style='background:#125634'>static".into(),
            original_html: None,
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            settings: genez_domain::security::SecuritySettings::default(),
            width: 640,
            height: 480,
            local: false,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
    let mut revision = next(0).revision();
    let evaluate = |script: &str| {
        pages
            .input(
                key,
                PageInput::Evaluate {
                    script: script.into(),
                },
            )
            .unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            for event in poll() {
                if let PageEvent::Evaluation { value, .. } = event {
                    assert!(value.contains("page-still-alive"), "{value}");
                    return;
                }
            }
            assert!(Instant::now() < end);
        }
    };
    evaluate("window.genezFixture='page-still-alive'");
    for wait in [true, false, false, true] {
        pages.set_presented(None);
        if wait {
            pages.input(key, PageInput::Snapshot).unwrap();
            for _ in 0..10 {
                assert!(!poll()
                    .iter()
                    .any(|e| matches!(e, PageEvent::Surface { .. } | PageEvent::Frame { .. })));
            }
        }
        pages.set_presented(Some(key.tab));
        let current = next(revision);
        assert!(
            matches!(current, PageSurface::Cpu(_)),
            "expected a fresh complete image"
        );
        revision = current.revision();
        evaluate("window.genezFixture");
    }
    submit();
    pages.close(key);
    if genez_infrastructure::render_metrics::enabled() {
        let data = genez_infrastructure::render_metrics::report();
        assert!(data["stages"]["AfterSwap"]["n"].as_u64().unwrap_or(0) >= 4);
    }
}

#[test]
#[ignore = "requires a Servo worker and a single presentation test thread"]
fn actor_delivers_mixed_scroll_patches_in_both_directions() {
    use genez_application::PageInput;
    let pages = ServoPageRuntime::new(Arc::new(NoNetwork))
        .unwrap()
        .with_desktop_surfaces();
    let key = SessionKey {
        tab: 1,
        generation: 1,
    };
    let (wake, work) = mpsc::sync_channel(1);
    pages.set_waker(Arc::new(move || {
        let _ = wake.try_send(());
    }));
    pages.set_presented(Some(key.tab));
    let html = r#"<!doctype html><style>
        body{margin:0}div{height:1px}
        header{position:fixed;top:0;width:100%;height:48px;background:#123456}
        </style><body><header></header><script>
        for(let y=0;y<960;y++) {
          const line=document.createElement('div');
          line.style.backgroundColor='rgb('+(y%256)+',56,79)';
          document.body.append(line);
        }
        </script>"#;
    pages
        .open(PageOpen {
            key,
            url: "https://scroll.test/".parse().unwrap(),
            native_navigation: false,
            html: html.into(),
            original_html: None,
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            settings: genez_domain::security::SecuritySettings::default(),
            width: 640,
            height: 480,
            local: false,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
    let wait = |offset: usize| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            for event in pages.poll() {
                let surface = match event {
                    PageEvent::Surface { surface, .. } => surface,
                    PageEvent::Error { message, .. } => panic!("{message}"),
                    _ => continue,
                };
                let pixel = |y: usize| -> [u8; 4] {
                    let bytes = match &surface {
                        PageSurface::Cpu(frame) => &frame.rgba[(y * 640 + 100) * 4..],
                        PageSurface::CpuTiled(frame) => frame.run(100, y),
                        PageSurface::External(_) => panic!("expected software rendering"),
                    };
                    bytes[..4].try_into().unwrap()
                };
                if pixel(120) != [(120 + offset) as u8, 56, 79, 255] {
                    continue;
                }
                for y in 0..480 {
                    let expected = if y < 48 {
                        [18, 52, 86, 255]
                    } else {
                        [(y + offset) as u8, 56, 79, 255]
                    };
                    assert_eq!(pixel(y), expected, "row {y}");
                }
                assert_eq!(surface.texture_origin() as usize, offset);
                return;
            }
            assert!(Instant::now() < deadline, "no image at {offset}");
            let _ = work.recv_timeout(Duration::from_millis(100));
        }
    };
    wait(0);
    for (dy, offset) in [(32., 32), (32., 64), (-32., 32), (-32., 0)] {
        pages
            .input(
                key,
                PageInput::Wheel {
                    x: 100.,
                    y: 100.,
                    dx: 0.,
                    dy,
                    smooth: false,
                },
            )
            .unwrap();
        wait(offset);
    }
    pages.close(key);
}

fn run_case([width, height]: [u32; 2]) -> serde_json::Value {
    let pages = ServoPageRuntime::new(Arc::new(NoNetwork))
        .unwrap()
        .with_desktop_surfaces();
    let key = SessionKey {
        tab: 1,
        generation: 1,
    };
    let (wake, work) = mpsc::sync_channel(1);
    pages.set_waker(Arc::new(move || {
        let _ = wake.try_send(());
    }));
    pages.set_presented(Some(1));
    pages
        .open(PageOpen {
            key,
            url: "https://pipeline.test/".parse().unwrap(),
            native_navigation: false,
            html: HTML.into(),
            original_html: None,
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            settings: genez_domain::security::SecuritySettings::default(),
            width,
            height,
            local: false,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
    let ctx = egui::Context::default();
    let mut renderer = LiveRenderer::default();
    renderer.set_generation(key.generation);
    let mut frame: Option<PageSurface> = None;
    let mut copied_bytes = 0usize;
    let mut mirrored = vec![Color32::TRANSPARENT; (width * height) as usize];
    let mut last_revision = 0;
    let mut renderer_name = String::new();
    let started = Instant::now();
    let seconds = std::env::var("GENEZ_PIPELINE_BENCH_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(20)
        .clamp(3, 120);
    let click_target = std::env::var("GENEZ_PIPELINE_BENCH_CLICKS")
        .ok()
        .and_then(|value| value.parse::<u8>().ok())
        .unwrap_or(100)
        .clamp(1, 200);
    let click_interval = Duration::from_secs_f64(seconds as f64 / f64::from(click_target + 1));
    let deadline = started + Duration::from_secs(seconds + u64::from(click_target) * 2 + 20);
    let mut measured: Option<Instant> = None;
    let mut times = Vec::new();
    let mut gaps = Vec::new();
    let mut previous_change: Option<Instant> = None;
    let mut changed = 0;
    let mut deltas = 0;
    let mut uploaded_bytes = 0;
    let mut received_frames = 0;
    let mut received_damage_frames = 0;
    let mut verified_damage_frames = 0;
    let mut clicks_sent = 0;
    let mut click_pending: Option<Instant> = None;
    let mut click_latencies = Vec::new();
    let mut next_click = Instant::now();
    let mut click_events = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "Pipeline deadline exceeded");
        for event in pages.poll() {
            match event {
                PageEvent::Frame { frame: next, .. } => {
                    if measured.is_some() {
                        received_frames += 1;
                        received_damage_frames += usize::from(next.damage.is_some());
                    }
                    frame = Some(PageSurface::Cpu(next));
                }
                PageEvent::Surface { surface, .. } => {
                    if measured.is_some() {
                        received_frames += 1;
                        match &surface {
                            PageSurface::CpuTiled(t) => {
                                received_damage_frames += 1;
                                copied_bytes += t.copied_bytes();
                            }
                            PageSurface::Cpu(f) => {
                                received_damage_frames += usize::from(f.damage.is_some())
                            }
                            _ => {}
                        }
                    }
                    frame = Some(surface);
                }
                PageEvent::Error { message, .. } => panic!("Native render error: {message}"),
                PageEvent::Capabilities { capabilities, .. } => {
                    renderer_name = capabilities.renderer
                }
                _ => {}
            }
        }
        let now = Instant::now();
        let Some(current) = frame.as_ref() else {
            let _ = work.recv_timeout(Duration::from_millis(100));
            continue;
        };
        if measured.is_none() && started.elapsed() > Duration::from_secs(1) {
            measured = Some(now);
            next_click = now;
        }
        if let Some(sent) = click_pending {
            assert!(
                sent.elapsed() < Duration::from_secs(2),
                "Click marker never reached egui texture"
            );
        }
        if measured.is_some_and(|time| now.duration_since(time) >= Duration::from_secs(seconds))
            && clicks_sent == click_target
            && click_pending.is_none()
        {
            break;
        }
        if measured.is_some()
            && clicks_sent < click_target
            && click_pending.is_none()
            && now >= next_click
        {
            let pos = egui::pos2(80.0, 48.0);
            click_events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ];
            clicks_sent += 1;
        }
        if current.revision() == last_revision
            && click_events.is_empty()
            && !renderer.has_pending_upload()
        {
            let _ = work.recv_timeout(Duration::from_millis(4));
            continue;
        }
        last_revision = current.revision();
        let before = renderer.upload_count();
        let before_damage = renderer.verified_damage_frames();
        let draw_started = Instant::now();
        if !click_events.is_empty() {
            click_pending = Some(Instant::now());
        }
        let output = ctx.run(
            egui::RawInput {
                // Headless egui has no GL driver to advertise the viewport budget.
                max_texture_side: Some(4096),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width as f32, height as f32),
                )),
                time: Some(started.elapsed().as_secs_f64()),
                focused: true,
                events: std::mem::take(&mut click_events),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        renderer
                            .show_surface_with_input(ui, 1, current, |interaction| {
                                for input in interaction.inputs.drain(..) {
                                    pages.input(key, input).unwrap();
                                }
                            })
                            .unwrap();
                    });
            },
        );
        std::hint::black_box(ctx.tessellate(output.shapes, output.pixels_per_point));
        let draw_ms = draw_started.elapsed().as_secs_f64() * 1000.0;
        // Apply the real egui deltas after the timed CPU submission. Checking
        // the source RGBA alone would miss faulty damage rectangles/uploads.
        for (id, delta) in output.textures_delta.set {
            if Some(id) != renderer.texture_id() {
                continue;
            }
            let egui::ImageData::Color(image) = delta.image else {
                continue;
            };
            let [x, y] = delta.pos.unwrap_or([0, 0]);
            if x + image.size[0] > width as usize || y + image.size[1] > height as usize {
                continue;
            }
            for row in 0..image.size[1] {
                let start = (y + row) * width as usize + x;
                mirrored[start..start + image.size[0]]
                    .copy_from_slice(&image.pixels[row * image.size[0]..(row + 1) * image.size[0]]);
            }
            if measured.is_some() {
                deltas += 1;
                uploaded_bytes += image.pixels.len() * 4;
            }
        }
        let submitted = Instant::now();
        if measured.is_some() {
            verified_damage_frames += renderer.verified_damage_frames() - before_damage;
            times.push(draw_ms);
            if renderer.upload_count() != before {
                changed += 1;
                if let Some(previous) = previous_change {
                    gaps.push(submitted.duration_since(previous).as_secs_f64() * 1000.0);
                }
                previous_change = Some(submitted);
            }
        }
        if let Some(sent) = click_pending {
            assert!(
                sent.elapsed() < Duration::from_secs(2),
                "Click marker never reached egui texture"
            );
            let marker = mirrored[6 * width as usize + 6];
            if marker.to_array() == [clicks_sent, 0, 0, 255] {
                click_latencies.push(submitted.duration_since(sent).as_secs_f64() * 1000.0);
                click_pending = None;
                next_click = submitted + click_interval;
            }
        }
    }
    let seconds = measured.unwrap().elapsed().as_secs_f64();
    pages.close(key);
    assert_eq!(clicks_sent, click_target);
    assert_eq!(click_latencies.len(), usize::from(click_target));
    assert!(changed > 60, "Too few real texture changes");
    serde_json::json!({
        "render_trace":genez_infrastructure::render_metrics::report(),
        "viewport":[width,height],"renderer":renderer_name,"seconds":seconds,
        "changed_frames":changed,"changed_frames_per_second":changed as f64/seconds,
        "egui_cpu_ms":distribution(&mut times),"texture_change_gap_ms":distribution(&mut gaps),
        "click_to_marker_texture_ms":distribution(&mut click_latencies),
        "clicks_sent":clicks_sent,"clicks_validated_in_texture":click_latencies.len(),
        "texture_deltas":deltas,"texture_delta_bytes":uploaded_bytes,
        "received_frames":received_frames,"received_damage_frames":received_damage_frames,
        "verified_damage_frames":verified_damage_frames,
        "tile_base_bytes_copied":copied_bytes,
        "texture_update_bytes_per_changed_frame":uploaded_bytes/changed,
        "texture_update_bytes_per_second":uploaded_bytes as f64/seconds,
        "physical_gpu_upload_measured":false,
    })
}

fn distribution(values: &mut [f64]) -> serde_json::Value {
    assert!(!values.is_empty());
    values.sort_by(f64::total_cmp);
    serde_json::json!({"samples":values.len(),"p50":values[values.len()/2],
        "p95":values[(values.len()*95).div_ceil(100)-1],
        "p99":values[(values.len()*99).div_ceil(100)-1],"max":values[values.len()-1]})
}
