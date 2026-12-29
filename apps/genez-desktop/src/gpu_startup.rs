//! Choose a GPU before creating the first window or acquiring a profile.
//! The trial has a separate process, GL context and confined Servo worker.
use genez_application::{PageExternalFrame, PageInput, PageSurface};
use genez_gpu::Context;
use genez_infrastructure::{gpu_presentation, worker_launcher};
use std::{
    fs, io,
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

static OFFLOAD_DECLINED: AtomicBool = AtomicBool::new(false);
const DRM_ROOT: &str = "/sys/class/drm";

// Run only on the built-in demo in the short-lived trial. Importing one
// compositor frame does not exercise Servo's separate WebGL thread.
const WEBGL_PROBE: &str = r#"
    ['webgl', 'webgl2'].every(api => {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 2;
        const gl = canvas.getContext(api);
        if (!gl) return false;
        gl.clearColor(0, 1, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        const pixel = new Uint8Array(4);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
        return gl.getError() === gl.NO_ERROR && !gl.isContextLost() &&
            pixel[0] === 0 && pixel[1] === 255 && pixel[2] === 0 && pixel[3] === 255;
    })
"#;

pub fn offload_declined() -> bool {
    OFFLOAD_DECLINED.load(Ordering::Relaxed)
}

#[derive(Debug, PartialEq)]
struct Candidate {
    minor: u8,
    nvidia: bool,
    pci: String,
}

fn attribute(root: &Path, key: &str) -> Option<String> {
    Some(fs::read_to_string(root.join(key)).ok()?.trim().into())
}

// On this combination the confined WebGL thread can crash inside EGL.
// Avoid provoking that crash at every startup. A driver change automatically
// puts the device back through the normal capability checks.
fn incompatible_webgl(root: &Path, minor: u32) -> bool {
    let device = root.join(format!("renderD{minor}/device"));
    attribute(&device, "vendor").as_deref() == Some("0x10de")
        && attribute(&device, "device").as_deref() == Some("0x25a0")
        && attribute(&device, "driver/module/version").as_deref() == Some("595.112.07")
}

/// Check the actual render node too, including a GPU chosen outside Genez.
/// A rejected device leaves the window accelerated and Servo in compatibility mode.
pub(super) fn shared_device(context: &Context) -> Result<gpu_presentation::GpuHostDevice, String> {
    if incompatible_webgl(Path::new(DRM_ROOT), context.capabilities().device.minor) {
        return Err("Partage GPU désactivé pour ce pilote NVIDIA instable avec WebGL.".into());
    }
    context.self_test_shared_surface()?;
    let format = context
        .validated_format()
        .ok_or("Le partage d’images n’a validé aucun format natif.")?;
    Ok(gpu_presentation::GpuHostDevice {
        render_node: context.render_node_fd()?,
        formats: vec![format],
    })
}

fn powered(root: &Path) -> bool {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            matches!(
                attribute(&path, "type").as_deref(),
                Some("Mains" | "USB_PD" | "USB_PD_DRP")
            ) && attribute(&path, "online").as_deref() == Some("1")
        })
}

fn pci_address(name: &str) -> Option<String> {
    (name.len() == 12
        && name.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b':',
            10 => b == b'.',
            _ => b.is_ascii_hexdigit(),
        }))
    .then(|| format!("pci-{}", name.replace([':', '.'], "_")))
}

fn candidate(root: &Path) -> Option<Candidate> {
    let mut primary = false;
    let mut choices = Vec::new();
    for entry in fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name();
        let Some(minor) = name
            .to_str()?
            .strip_prefix("renderD")
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| *n >= 128)
        else {
            continue;
        };
        let device = entry.path().join("device");
        match attribute(&device, "boot_vga").as_deref() {
            Some("1") => {
                primary = true;
                continue;
            }
            Some("0") => {}
            _ => continue,
        }
        let nvidia = match attribute(&device, "vendor").as_deref() {
            Some("0x10de") => true,
            Some("0x1002" | "0x8086") => false,
            _ => continue,
        };
        let Some(pci) = device
            .canonicalize()
            .ok()
            .and_then(|p| pci_address(p.file_name()?.to_str()?))
        else {
            continue;
        };
        choices.push(Candidate { minor, nvidia, pci });
    }
    // An ambiguous topology stays under control of the desktop.
    if primary && choices.len() == 1 {
        choices.pop()
    } else {
        None
    }
}

impl Candidate {
    fn apply(&self, command: &mut Command) {
        if self.nvidia {
            command
                .env("__NV_PRIME_RENDER_OFFLOAD", "1")
                .env("__GLX_VENDOR_LIBRARY_NAME", "nvidia");
        } else {
            command.env("DRI_PRIME", &self.pci);
        }
    }

    fn accepts(&self, executable: &Path) -> io::Result<bool> {
        let mut trial = Command::new(executable);
        self.apply(&mut trial);
        trial
            .arg("--probe-sharing")
            .arg(self.minor.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if !genez_infrastructure::render_metrics::enabled() {
            trial.stderr(Stdio::null());
        }
        let mut child = genez_gpu::channel::spawn_supervised(trial, [])?;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success());
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                child.wait()?;
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn select(arguments: &[String]) {
    if !worker_launcher::PRODUCTION
        || std::env::var("GENEZ_SHARED_GPU").as_deref() == Ok("0")
        || std::env::var("GENEZ_SERVO_RENDERER").as_deref() == Ok("software")
        || [
            "GENEZ_AUTO_OFFLOAD",
            "DRI_PRIME",
            "__NV_PRIME_RENDER_OFFLOAD",
            "__GLX_VENDOR_LIBRARY_NAME",
            "__EGL_VENDOR_LIBRARY_FILENAMES",
            "LIBGL_ALWAYS_SOFTWARE",
            "MESA_LOADER_DRIVER_OVERRIDE",
        ]
        .iter()
        .any(|var| std::env::var_os(var).is_some())
        || !powered(Path::new("/sys/class/power_supply"))
    {
        return;
    }
    let root = Path::new(DRM_ROOT);
    let Some(choice) = candidate(root) else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !incompatible_webgl(root, choice.minor.into()) && choice.accepts(&exe).unwrap_or(false) {
        let mut launch = Command::new(exe);
        choice.apply(&mut launch);
        // No process-wide mutation of GL loader variables on a live session.
        let error = launch.args(arguments).env("GENEZ_AUTO_OFFLOAD", "1").exec();
        eprintln!("GPU dédié indisponible au lancement ({error})");
    }
    OFFLOAD_DECLINED.store(true, Ordering::Relaxed);
}

fn verify_image(
    context: &Context,
    frame: &PageExternalFrame,
    deadline: Instant,
) -> Result<(), String> {
    let image = crate::gpu::validate(frame)?;
    let fd = image
        .duplicate_plane_fds()?
        .pop()
        .ok_or("Plan GPU absent")?;
    let _import = context.import_surface(image.descriptor(), fd.as_fd())?;
    let fence = image
        .take_acquire_fence()
        .ok_or("Synchronisation absente")?;
    let result = loop {
        if Instant::now() >= deadline {
            break Err("Délai de validation GPU dépassé".into());
        }
        match genez_gpu::fence_ready(fence.as_fd()) {
            Ok(true) => break Ok(()),
            Ok(false) => std::thread::sleep(Duration::from_millis(1)),
            Err(error) => break Err(error.to_string()),
        }
    };
    image.release_with_fence(fence);
    result
}

fn webgl_passed(reply: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(reply)
        .is_ok_and(|value| value == serde_json::json!({"Boolean":true}))
}

fn verify(minor: u8) -> Result<(), String> {
    let context = Context::current()?;
    if context.capabilities().device.minor != u32::from(minor) {
        return Err("Le pilote a conservé le GPU par défaut.".into());
    }
    gpu_presentation::install_host(shared_device(&context)?);
    worker_launcher::check(true);
    worker_launcher::require_navigation()?;
    let mut browser = crate::create_browser(true)?;
    browser.set_viewport(320., 200.);
    browser.open_demo()?;
    browser.set_page_presented(true);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut probing_webgl = false;
    while Instant::now() < deadline {
        browser.poll();
        if let Some(tab) = browser.active() {
            if tab.error.is_some() {
                return Err("Échec du test de rendu local".into());
            }
            if let Some(caps) = &tab.capabilities {
                if let Some(reason) = &caps.presentation_fallback {
                    return Err(reason.clone());
                }
                if !caps.sandboxed {
                    return Err("Confinement absent".into());
                }
                if probing_webgl {
                    if let Some(reply) = &tab.page_evaluation {
                        if webgl_passed(reply) {
                            return Ok(());
                        }
                        return Err("Échec du test WebGL local".into());
                    }
                } else if tab.page_complete {
                    if let Some(PageSurface::External(frame)) = &tab.surface {
                        verify_image(&context, frame, deadline)?;
                        browser.page_input(PageInput::Evaluate {
                            script: WEBGL_PROBE.into(),
                        })?;
                        probing_webgl = true;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("Délai de validation GPU dépassé".into())
}

pub fn probe(minor: u8) -> Result<(), Box<dyn std::error::Error>> {
    if !worker_launcher::PRODUCTION || minor < 128 {
        return Err("Périphérique de rendu indisponible".into());
    }
    let completed = Arc::new(AtomicBool::new(false));
    let success = completed.clone();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_visible(false)
            .with_inner_size([32., 32.]),
        ..Default::default()
    };
    // Finish during context creation, before winit maps the trial window.
    let result = eframe::run_native(
        "Genez",
        options,
        Box::new(move |_| {
            verify(minor).map_err(io::Error::other)?;
            success.store(true, Ordering::Release);
            Err(io::Error::other("Diagnostic terminé").into())
        }),
    );
    if completed.load(Ordering::Acquire) {
        Ok(())
    } else {
        result?;
        Err("Diagnostic interrompu".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl_requires_a_positive_boolean_from_the_local_document() {
        assert!(webgl_passed(r#"{"Boolean":true}"#));
        for reply in [
            r#"{"Boolean":false}"#,
            r#"{"String":"true"}"#,
            r#"{"Boolean":true,"other":true}"#,
            "true",
            "null",
            "invalid",
        ] {
            assert!(!webgl_passed(reply));
        }
    }

    #[test]
    fn webgl_exception_tracks_the_render_node_and_driver_release() {
        let root = tempfile::tempdir().unwrap();
        let device = root.path().join("renderD131/device");
        fs::create_dir_all(device.join("driver/module")).unwrap();
        let version = device.join("driver/module/version");
        fs::write(device.join("vendor"), "0x10de\n").unwrap();
        fs::write(device.join("device"), "0x25a0\n").unwrap();
        assert!(!incompatible_webgl(root.path(), 131));
        fs::write(&version, "595.112.07\n").unwrap();
        assert!(incompatible_webgl(root.path(), 131));
        assert!(!incompatible_webgl(root.path(), 128));
        fs::write(&version, "595.112.08\n").unwrap();
        assert!(!incompatible_webgl(root.path(), 131));
        fs::write(&version, "595.112.07\n").unwrap();
        fs::write(device.join("device"), "0x25a1").unwrap();
        assert!(!incompatible_webgl(root.path(), 131));
        fs::write(device.join("device"), "0x25a0").unwrap();
        fs::write(device.join("vendor"), "0x8086").unwrap();
        assert!(!incompatible_webgl(root.path(), 131));
    }

    #[test]
    fn only_a_canonical_pci_address_can_be_passed_to_mesa() {
        assert_eq!(
            pci_address("0000:01:00.0").as_deref(),
            Some("pci-0000_01_00_0")
        );
        for value in ["1", "pci-0000_01_00_0", "0000:01:00.0!", "0000:01:00.z"] {
            assert!(pci_address(value).is_none());
        }
    }

    #[test]
    fn trial_requires_one_secondary_device_and_a_boot_adapter() {
        let root = tempfile::tempdir().unwrap();
        let create = |minor: u8, pci: &str, primary: &str| {
            let device = root.path().join(pci);
            let dir = root.path().join(format!("renderD{minor}"));
            fs::create_dir(&device).unwrap();
            fs::create_dir(&dir).unwrap();
            fs::write(device.join("boot_vga"), primary).unwrap();
            fs::write(device.join("vendor"), "0x10de").unwrap();
            std::os::unix::fs::symlink(device, dir.join("device")).unwrap();
        };
        create(129, "0000:01:00.0", "0");
        assert_eq!(candidate(root.path()), None);
        create(128, "0000:00:02.0", "1");
        assert_eq!(
            candidate(root.path()),
            Some(Candidate {
                minor: 129,
                nvidia: true,
                pci: "pci-0000_01_00_0".into(),
            })
        );
        create(130, "0000:02:00.0", "0");
        assert_eq!(candidate(root.path()), None);
    }

    #[test]
    fn missing_power_state_and_battery_never_request_offload() {
        let root = tempfile::tempdir().unwrap();
        let supply = root.path().join("AC");
        fs::create_dir(&supply).unwrap();
        assert!(!powered(root.path()));
        fs::write(supply.join("type"), "Battery").unwrap();
        fs::write(supply.join("online"), "1").unwrap();
        assert!(!powered(root.path()));
        fs::write(supply.join("type"), "Mains\n").unwrap();
        assert!(powered(root.path()));
        fs::write(supply.join("online"), "0").unwrap();
        assert!(!powered(root.path()));
    }
}
