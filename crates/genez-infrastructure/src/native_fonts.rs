//! Native Linux font compatibility without changing page styles or system
//! Fontconfig state. The owning page runtime keeps the private directory alive.
use std::process::Command;

#[derive(Default)]
pub(crate) struct NativeFonts {
    #[cfg(target_os = "linux")]
    overlay: std::sync::OnceLock<Option<tempfile::TempDir>>,
}

impl NativeFonts {
    /// Called on the page worker, after its environment and library path have
    /// been configured. The first worker performs bounded Fontconfig queries;
    /// subsequent workers share the same private files until this owner drops.
    pub(crate) fn apply(&self, command: &mut Command) {
        #[cfg(target_os = "linux")]
        {
            if linux::has_custom_config(command) {
                return;
            }
            if let Some(directory) = self.overlay.get_or_init(|| linux::prepare(command)) {
                command.env("FONTCONFIG_FILE", directory.path().join("fonts.conf"));
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = command;
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        collections::BTreeSet,
        fs,
        io::Read,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    const MAX_OUTPUT: usize = 64 * 1024;
    const MAX_FACES: usize = 16;
    const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
    const CUSTOM_CONFIG_KEYS: &[&str] =
        &["FONTCONFIG_FILE", "FONTCONFIG_PATH", "FONTCONFIG_SYSROOT"];
    const FONT_ENVIRONMENT_KEYS: &[&str] = &[
        "LD_LIBRARY_PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "LANG",
        "LANGUAGE",
        "LC_ALL",
        "LC_CTYPE",
    ];

    pub(super) fn has_custom_config(command: &Command) -> bool {
        CUSTOM_CONFIG_KEYS.iter().any(|key| {
            // Respect explicit user configuration, including deliberately
            // empty values, rather than replacing its semantics with ours.
            std::env::var_os(key).is_some()
                || command
                    .get_envs()
                    .any(|(name, value)| name == *key && value.is_some())
        })
    }

    pub(super) fn prepare(worker: &Command) -> Option<tempfile::TempDir> {
        let system_config = Path::new("/etc/fonts/fonts.conf");
        if !system_config.is_file() {
            return None;
        }
        // Absolute distro tool paths avoid consulting a shell or a modified
        // PATH. Missing tools, custom setups and query errors leave fonts alone.
        let installed = query(
            worker,
            "/usr/bin/fc-list",
            &["Arial", "--format", "%{family}\n"],
        )?;
        if !installed.trim().is_empty() {
            return None;
        }
        let equivalent = query(
            worker,
            "/usr/bin/fc-match",
            &["Arial", "--format", "%{family}\n"],
        )?;
        if !is_liberation_sans(&equivalent) {
            return None;
        }
        let faces = query(
            worker,
            "/usr/bin/fc-list",
            &["Liberation Sans", "--format", "%{file}\n"],
        )?;
        let plan = FontPlan::from_queries(&installed, &equivalent, &faces)?;
        create_overlay(&plan, system_config)
    }

    fn is_liberation_sans(value: &str) -> bool {
        value
            .trim()
            .split(',')
            .next()
            .is_some_and(|family| family.trim().eq_ignore_ascii_case("Liberation Sans"))
    }

    struct FontPlan {
        faces: Vec<PathBuf>,
    }

    impl FontPlan {
        fn from_queries(installed: &str, equivalent: &str, faces: &str) -> Option<Self> {
            if !installed.trim().is_empty() || !is_liberation_sans(equivalent) {
                return None;
            }
            let mut paths = BTreeSet::new();
            for entry in faces.lines().map(str::trim).filter(|line| !line.is_empty()) {
                if entry.chars().any(char::is_control) {
                    return None;
                }
                let path = Path::new(entry);
                if !path.is_absolute() {
                    return None;
                }
                let path = path.canonicalize().ok()?;
                if !fs::metadata(&path).ok()?.is_file() {
                    return None;
                }
                paths.insert(path);
                if paths.len() > MAX_FACES {
                    return None;
                }
            }
            (!paths.is_empty()).then(|| Self {
                faces: paths.into_iter().collect(),
            })
        }
    }

    fn create_overlay(plan: &FontPlan, system_config: &Path) -> Option<tempfile::TempDir> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .prefix("genez-native-fonts-")
            .tempdir()
            .ok()?;
        let fonts = directory.path().join("fonts");
        let cache = directory.path().join("cache");
        fs::create_dir(&fonts).ok()?;
        fs::create_dir(&cache).ok()?;
        for (index, source) in plan.faces.iter().enumerate() {
            symlink(source, fonts.join(format!("liberation-sans-{index}.ttf"))).ok()?;
        }
        let config = overlay_xml(&fonts, &cache, system_config)?;
        fs::write(directory.path().join("fonts.conf"), config).ok()?;
        Some(directory)
    }

    fn overlay_xml(fonts: &Path, cache: &Path, system_config: &Path) -> Option<String> {
        let fonts = escape_path(fonts)?;
        let cache = escape_path(cache)?;
        let system_config = escape_path(system_config)?;
        // The private cache must be the first candidate, before system/user
        // cache directories imported by the normal configuration. Only our
        // tiny symlink directory requires a fresh scan; never run fc-cache.
        Some(format!(
            "<?xml version=\"1.0\"?>\n\
             <!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
             <fontconfig>\n\
             <cachedir>{cache}</cachedir>\n\
             <include ignore_missing=\"no\">{system_config}</include>\n\
             <dir>{fonts}</dir>\n\
             <match target=\"scan\">\n\
             <test name=\"family\" compare=\"eq\"><string>Liberation Sans</string></test>\n\
             <edit name=\"family\" mode=\"append\" binding=\"weak\"><string>Arial</string></edit>\n\
             </match>\n\
             </fontconfig>\n"
        ))
    }

    fn escape_path(path: &Path) -> Option<String> {
        let text = path.to_str()?;
        if !path.is_absolute() || text.chars().any(char::is_control) {
            return None;
        }
        Some(
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
                .replace('\'', "&apos;"),
        )
    }

    struct QueryChild(Child);

    impl Drop for QueryChild {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }

    fn query(worker: &Command, executable: &str, arguments: &[&str]) -> Option<String> {
        let mut command = Command::new(executable);
        command
            .args(arguments)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // In particular, use the very same Fontconfig shared library as the
        // worker, rather than interrogating a different system library.
        for (key, value) in worker.get_envs() {
            if FONT_ENVIRONMENT_KEYS.iter().any(|allowed| key == *allowed) {
                if let Some(value) = value {
                    command.env(key, value);
                }
            }
        }
        let mut child = QueryChild(genez_gpu::channel::spawn_with_channels(command, []).ok()?);
        let mut stdout = child.0.stdout.take()?;
        let (sender, receiver) = mpsc::sync_channel(1);
        // Never wait on a blocking pipe on the owner thread. Read at most one
        // byte beyond the bound, then terminate an oversized producer as well.
        let reader = thread::Builder::new()
            .name("genez-font-query".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let result = stdout
                    .by_ref()
                    .take((MAX_OUTPUT + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes);
                let _ = sender.send(result);
            })
            .ok()?;
        let deadline = Instant::now() + QUERY_TIMEOUT;
        let mut output = None;
        let mut status = None;
        let result = loop {
            if Instant::now() >= deadline {
                break None;
            }
            if status.is_none() {
                match child.0.try_wait() {
                    Ok(current) => status = current,
                    Err(_) => break None,
                }
            }
            if status.is_some_and(|status| !status.success()) {
                break None;
            }
            if output.is_none() {
                match receiver.recv_timeout(Duration::from_millis(5)) {
                    Ok(Ok(bytes)) if bytes.len() <= MAX_OUTPUT => output = Some(bytes),
                    Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            } else if status.is_none() {
                thread::sleep(Duration::from_millis(5));
            }
            if status.is_some() && output.is_some() {
                break output.and_then(|bytes| String::from_utf8(bytes).ok());
            }
        };
        // Kill and reap before returning on timeout, output overflow or error.
        drop(child);
        // The trusted Fontconfig tools do not spawn descendants. Do not make
        // the deadline depend on joining a pipe reader that has not exited yet.
        if reader.is_finished() {
            let _ = reader.join();
        }
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn face(directory: &Path, name: &str) -> PathBuf {
            let path = directory.join(name);
            fs::write(&path, b"unit fixture, never passed to Fontconfig").unwrap();
            path
        }

        #[test]
        fn existing_arial_or_another_equivalent_never_creates_an_overlay_plan() {
            assert!(FontPlan::from_queries("Arial\n", "Liberation Sans\n", "").is_none());
            assert!(FontPlan::from_queries("", "Noto Sans\n", "").is_none());
            assert!(FontPlan::from_queries("", "Liberation Sans\n", "").is_none());
        }

        #[test]
        fn user_fontconfig_overrides_are_preserved_without_running_tools() {
            for key in CUSTOM_CONFIG_KEYS {
                let mut command = Command::new("never-executed");
                command.env(key, "user-choice");
                assert!(has_custom_config(&command));
                let fonts = crate::native_fonts::NativeFonts::default();
                fonts.apply(&mut command);
                assert!(fonts.overlay.get().is_none());
                assert_eq!(
                    command
                        .get_envs()
                        .find(|(name, _)| name == key)
                        .and_then(|(_, value)| value),
                    Some(std::ffi::OsStr::new("user-choice"))
                );
            }
        }

        #[test]
        fn font_sources_must_be_absolute_regular_files_and_bounded() {
            let directory = tempfile::tempdir().unwrap();
            assert!(FontPlan::from_queries("", "Liberation Sans", "relative.ttf").is_none());
            assert!(FontPlan::from_queries(
                "",
                "Liberation Sans",
                directory.path().to_str().unwrap()
            )
            .is_none());
            let paths: Vec<_> = (0..=MAX_FACES)
                .map(|index| face(directory.path(), &format!("face-{index}.ttf")))
                .collect();
            let query = paths
                .iter()
                .map(|path| path.to_str().unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(FontPlan::from_queries("", "Liberation Sans", &query).is_none());
            let single = paths[0].to_str().unwrap();
            let plan =
                FontPlan::from_queries("", "Liberation Sans\n", &format!("{single}\n{single}\n"))
                    .unwrap();
            assert_eq!(plan.faces, vec![paths[0].canonicalize().unwrap()]);
        }

        #[test]
        fn private_config_escapes_paths_preserves_system_and_cleans_up() {
            let sources = tempfile::tempdir().unwrap();
            let source = face(sources.path(), "font & <quotes> ' \".ttf");
            let system_config = sources.path().join("base & fonts.conf");
            fs::write(&system_config, "<fontconfig/>").unwrap();
            let plan =
                FontPlan::from_queries("", "Liberation Sans", source.to_str().unwrap()).unwrap();
            let path;
            {
                let overlay = create_overlay(&plan, &system_config).unwrap();
                path = overlay.path().to_owned();
                let config = fs::read_to_string(path.join("fonts.conf")).unwrap();
                assert!(config.find("<cachedir>").unwrap() < config.find("<include").unwrap());
                assert!(config.contains("base &amp; fonts.conf"));
                assert!(config.contains("<string>Arial</string>"));
                assert!(!config.contains("<string>serif</string>"));
                assert!(!config.contains("<string>sans-serif</string>"));
                assert!(path.join("cache").is_dir());
                assert_eq!(
                    fs::read_link(path.join("fonts/liberation-sans-0.ttf")).unwrap(),
                    source.canonicalize().unwrap()
                );
                assert!(escape_path(&source)
                    .unwrap()
                    .contains("&amp; &lt;quotes&gt; &apos; &quot;"));
            }
            assert!(!path.exists());
            assert!(source.is_file());
            assert!(escape_path(Path::new("relative")).is_none());
            assert!(escape_path(Path::new("/invalid\npath")).is_none());
        }
    }
}
