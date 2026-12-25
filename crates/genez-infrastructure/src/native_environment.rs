//! Inherit the desktop services the renderer needs, without copying unrelated
//! shell credentials into a page process.
use std::{ffi::OsString, process::Command};

const SESSION_KEYS: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XAUTHORITY",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "FONTCONFIG_SYSROOT",
    "DBUS_SESSION_BUS_ADDRESS",
    "PULSE_SERVER",
    "PULSE_COOKIE",
    "PULSE_CLIENTCONFIG",
    "PULSE_RUNTIME_PATH",
    "PULSE_SINK",
    "PULSE_LATENCY_MSEC",
    "PIPEWIRE_REMOTE",
    "PIPEWIRE_RUNTIME_DIR",
    "PIPEWIRE_LATENCY",
    "ALSA_CONFIG_PATH",
    "ALSA_CARD",
    "ALSA_PCM_CARD",
    "GST_PLUGIN_PATH",
    "GST_PLUGIN_PATH_1_0",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PLUGIN_SCANNER",
    "GST_PLUGIN_SCANNER_1_0",
    "DRI_PRIME",
    "__NV_PRIME_RENDER_OFFLOAD",
    "__GLX_VENDOR_LIBRARY_NAME",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "MESA_LOADER_DRIVER_OVERRIDE",
    "LIBGL_DRIVERS_PATH",
    "GENEZ_AUDIO_SINK",
    "GENEZ_REFRESH_RATE_HZ",
];

pub(crate) fn inherit(command: &mut Command) {
    if crate::worker_launcher::required() {
        // Only the browser-created playback pipe crosses this boundary. In
        // particular no display, session bus, audio server or plugin overrides.
        for key in ["GENEZ_REFRESH_RATE_HZ", "DRI_PRIME"] {
            if let Ok(value) = std::env::var(key) {
                if value.len() <= 3 && value.bytes().all(|v| v.is_ascii_digit()) {
                    command.env(key, value);
                }
            }
        }
        command.env("GST_REGISTRY_FORK", "no");
        if !crate::worker_launcher::PRODUCTION
            && std::env::var("GENEZ_AUDIO_SINK").as_deref() == Ok("fakesink")
        {
            command.env("GENEZ_AUDIO_SINK", "fakesink");
        }
        return;
    }
    apply(command, std::env::vars_os());
}

fn apply(command: &mut Command, values: impl IntoIterator<Item = (OsString, OsString)>) {
    let mut pulse_server = false;
    let mut pulse_config = false;
    let mut runtime_dir = None;
    for (key, value) in values {
        if key.to_str().is_some_and(|key| SESSION_KEYS.contains(&key))
            && !value.is_empty()
            && value.as_encoded_bytes().len() <= 16 * 1024
            && !value.as_encoded_bytes().contains(&0)
        {
            pulse_server |= key == "PULSE_SERVER";
            pulse_config |= key == "PULSE_CLIENTCONFIG";
            if key == "XDG_RUNTIME_DIR" {
                runtime_dir = Some(value.clone());
            }
            command.env(key, value);
        }
    }
    // The worker intentionally has no inherited HOME. An explicit local
    // session endpoint avoids depending on unrelated home/client settings.
    // Never override a selected server or an explicit Pulse client config.
    #[cfg(unix)]
    if !pulse_server && !pulse_config {
        use std::os::unix::fs::FileTypeExt;
        if let Some(runtime_dir) = runtime_dir {
            let socket = std::path::Path::new(&runtime_dir).join("pulse/native");
            if std::fs::metadata(&socket).is_ok_and(|metadata| metadata.file_type().is_socket()) {
                let mut address = OsString::from("unix:");
                address.push(socket);
                command.env("PULSE_SERVER", address);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_audio_services_survive_without_unrelated_credentials() {
        let mut command = Command::new("genez-servo");
        command.env_clear();
        apply(
            &mut command,
            [
                ("DISPLAY".into(), ":0".into()),
                ("XDG_RUNTIME_DIR".into(), "/run/user/1000".into()),
                (
                    "PULSE_SERVER".into(),
                    "unix:/run/user/1000/pulse/native".into(),
                ),
                ("DRI_PRIME".into(), "1".into()),
                ("GENEZ_AUDIO_SINK".into(), "fakesink".into()),
                ("FONTCONFIG_FILE".into(), "/custom/fonts.conf".into()),
                ("FONTCONFIG_PATH".into(), "/custom/fontconfig".into()),
                ("XDG_CONFIG_HOME".into(), "/custom/config".into()),
                ("AWS_SECRET_ACCESS_KEY".into(), "private".into()),
                ("HTTP_PROXY".into(), "private".into()),
            ],
        );
        let values: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.unwrap().to_owned()))
            .collect();
        assert_eq!(values.len(), 8);
        assert_eq!(
            values.get(&OsString::from("DISPLAY")),
            Some(&OsString::from(":0"))
        );
        assert!(!values.contains_key(&OsString::from("AWS_SECRET_ACCESS_KEY")));
        assert!(!values.contains_key(&OsString::from("HTTP_PROXY")));
        assert_eq!(
            values.get(&OsString::from("FONTCONFIG_FILE")),
            Some(&OsString::from("/custom/fonts.conf"))
        );
    }

    #[test]
    fn empty_oversized_and_invalid_values_are_not_forwarded() {
        let mut command = Command::new("genez-servo");
        command.env_clear();
        apply(
            &mut command,
            [
                ("DISPLAY".into(), "".into()),
                ("XAUTHORITY".into(), "x".repeat(16 * 1024 + 1).into()),
                ("PULSE_SERVER".into(), "bad\0value".into()),
            ],
        );
        assert_eq!(command.get_envs().count(), 0);
    }

    #[test]
    fn explicit_pulse_session_settings_are_preserved_without_home_credentials() {
        let mut command = Command::new("genez-servo");
        command.env_clear();
        apply(
            &mut command,
            [
                ("PULSE_SERVER".into(), "unix:/custom/pulse/native".into()),
                ("PULSE_CLIENTCONFIG".into(), "/custom/client.conf".into()),
                ("PULSE_SINK".into(), "selected-output".into()),
                ("PULSE_LATENCY_MSEC".into(), "40".into()),
                ("HOME".into(), "/private/home".into()),
            ],
        );
        let values: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.unwrap().to_owned()))
            .collect();
        assert_eq!(values.len(), 4);
        assert_eq!(
            values.get(&OsString::from("PULSE_SERVER")),
            Some(&OsString::from("unix:/custom/pulse/native"))
        );
        assert!(!values.contains_key(&OsString::from("HOME")));
    }
}
