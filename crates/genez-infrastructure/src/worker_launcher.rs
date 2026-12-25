//! The parent admits network access only after a real, content-free bootstrap.
//! A probe never confines the UI process. Each subsequent worker must also ACK.
use genez_gpu::channel::{spawn_with_channels, Channel};
pub use genez_sandbox::build_contract;
pub use genez_worker::{Role, POLICY, PROTOCOL};
use std::{
    io,
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};

pub const PRODUCTION: bool = genez_sandbox::PRODUCTION;
pub const BLOCKED: &str = "Navigation suspendue. Vérifiez le confinement Linux.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Protection {
    Development,
    Checking,
    Active,
    Unavailable,
    Failed,
}
impl Protection {
    pub fn permits_navigation(self) -> bool {
        matches!(self, Self::Active | Self::Development)
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Checking => "Vérification du confinement Linux…",
            Self::Active => "Confinement Linux confirmé",
            Self::Unavailable => "Initialisation impossible. Vérifiez le moteur Servo, les sockets Unix, Landlock ABI 6 et seccomp.",
            Self::Failed => "Un processus n’a pas confirmé son confinement. Les connexions sont suspendues.",
            Self::Development => "Développement sans confinement",
        }
    }
}
static STATE: AtomicU8 = AtomicU8::new(if PRODUCTION {
    Protection::Checking as u8
} else {
    Protection::Development as u8
});
pub fn protection() -> Protection {
    match STATE.load(Ordering::Acquire) {
        x if x == Protection::Development as u8 && !PRODUCTION => Protection::Development,
        x if x == Protection::Checking as u8 => Protection::Checking,
        x if x == Protection::Active as u8 => Protection::Active,
        x if x == Protection::Unavailable as u8 => Protection::Unavailable,
        _ => Protection::Failed,
    }
}
pub fn require_navigation() -> Result<(), String> {
    protection()
        .permits_navigation()
        .then_some(())
        .ok_or_else(|| BLOCKED.to_owned())
}
pub(crate) fn required() -> bool {
    PRODUCTION || std::env::var("GENEZ_SANDBOX").as_deref() == Ok("1")
}

#[derive(Default)]
pub(crate) struct ServoChannels<'a> {
    pub image: Option<&'a Channel>,
    pub site: Option<&'a Channel>,
    pub audio: Option<&'a Channel>,
}

fn spawn(
    mut cmd: Command,
    role: Role,
    hardened: bool,
    channels: ServoChannels<'_>,
) -> io::Result<Child> {
    let token = role.token(hardened);
    cmd.env("GENEZ_WORKER_TOKEN", &token);
    let bootstrap = hardened.then(Channel::pair).transpose()?;
    if let Some((parent, _)) = &bootstrap {
        parent.set_read_timeout(Some(Duration::from_secs(3)))?;
    }
    let mut child = spawn_with_channels(
        cmd,
        [
            (
                "GENEZ_BOOTSTRAP_FD",
                bootstrap.as_ref().map(|(_, worker)| worker),
            ),
            ("GENEZ_IMAGE_FD", channels.image),
            ("GENEZ_SITE_FD", channels.site),
            ("GENEZ_AUDIO_FD", channels.audio),
        ],
    )?;
    let Some((parent, worker)) = bootstrap else {
        return Ok(child);
    };
    drop(worker);
    if !parent
        .recv_bounded(128, 0, 0)
        .is_ok_and(|msg| msg.header == serde_json::json!({"ready":token, "production":PRODUCTION}))
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::other(BLOCKED));
    }
    Ok(child)
}

pub(crate) fn launch_host(executable: &Path, role: Role) -> io::Result<Child> {
    let flag = match role {
        Role::Script => "--script-worker",
        Role::Page => "--page-worker",
        Role::Inventory => "--inventory-worker",
        Role::Servo => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
    };
    let mut cmd = Command::new(executable);
    cmd.arg(flag)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    launch(cmd, role, ServoChannels::default())
}

pub(crate) fn launch_servo(cmd: Command, channels: ServoChannels<'_>) -> io::Result<Child> {
    launch(cmd, Role::Servo, channels)
}

fn launch(cmd: Command, role: Role, channels: ServoChannels<'_>) -> io::Result<Child> {
    require_navigation().map_err(io::Error::other)?;
    let hardened = required();
    let result = spawn(cmd, role, hardened, channels);
    if result.is_err() && hardened {
        STATE.store(Protection::Failed as u8, Ordering::Release);
    }
    result
}
pub fn bootstrap(role: Role) -> Result<(), String> {
    let channel = Channel::from_inherited_env("GENEZ_BOOTSTRAP_FD").map_err(|e| e.to_string())?;
    genez_sandbox::enter(role, channel.is_some()).map_err(|e| e.to_string())?;
    if let Some(channel) = channel {
        channel
            .send_parts(
                &serde_json::json!({"ready":role.token(true), "production":PRODUCTION}),
                &[],
                &[],
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Both front ends must dispatch workers before creating a window, profile or
/// network stack. Return false only for arguments owned by the front end.
pub fn dispatch(program: &str, first: Option<&str>) -> Result<bool, String> {
    match first {
        Some("--sandbox-probe") => probe_child()?,
        Some("--worker-contract") => println!("{}", build_contract()),
        Some("--worker-protocol") => println!("{PROTOCOL}"),
        Some("--license") => {
            use std::io::Write;
            write!(
                std::io::stdout().lock(),
                "genez-explorer {} · {}\nCopyright (C) 2026 genez-explorer contributors\n\n{}",
                env!("CARGO_PKG_VERSION"),
                env!("CARGO_PKG_LICENSE"),
                include_str!("../../../LICENSE")
            )
            .map_err(|error| error.to_string())?;
        }
        Some("--version" | "-V") => println!(
            "{program} {} · protocole {PROTOCOL} · politique {POLICY}",
            env!("CARGO_PKG_VERSION")
        ),
        Some("--diagnostics") => println!("{}", diagnostics()),
        Some("--inventory-worker") => crate::inventory::run()?,
        Some("--page-worker") => {
            bootstrap(Role::Page)?;
            genez_script::run_page_worker()?;
        }
        Some("--script-worker") => {
            bootstrap(Role::Script)?;
            genez_script::run_worker()?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

pub fn probe_child() -> Result<(), String> {
    let name = std::env::args().nth(2).ok_or(BLOCKED)?;
    let role = Role::HOST_ROLES
        .into_iter()
        .find(|r| r.name() == name)
        .ok_or(BLOCKED)?;
    bootstrap(role)
}

fn check_role(role: Role) -> io::Result<()> {
    let mut command = if role == Role::Servo {
        let mut cmd = Command::new(crate::pages::servo_executable());
        cmd.env_clear();
        if let Some(libraries) = crate::pages::servo_libraries() {
            cmd.env("LD_LIBRARY_PATH", libraries);
        }
        cmd
    } else {
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.env_clear();
        cmd
    };
    command
        .args(["--sandbox-probe", role.name()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = spawn(command, role, true, ServoChannels::default())?;
    // The ACK completed the probe. Do not leave a hanging child on the retry path.
    let _ = child.kill();
    child.wait()?;
    Ok(())
}
pub fn check(live: bool) -> Protection {
    preflight(live).0
}
fn preflight(live: bool) -> (Protection, Option<(&'static str, String)>) {
    if !required() {
        return (protection(), None);
    }
    STATE.store(Protection::Checking as u8, Ordering::Release);
    let failed = Role::HOST_ROLES
        .into_iter()
        .chain(live.then_some(Role::Servo))
        .find_map(|role| {
            check_role(role)
                .err()
                .map(|err| (role.name(), format!("{:?}", err.kind())))
        });
    let state = if failed.is_none() {
        Protection::Active
    } else {
        Protection::Unavailable
    };
    let _ = STATE.compare_exchange(
        Protection::Checking as u8,
        state as u8,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    (protection(), failed)
}

pub fn diagnostics() -> serde_json::Value {
    let (state, failed) = preflight(true);
    serde_json::json!({
        "failed_role": failed.as_ref().map(|f| f.0), "error_kind": failed.map(|f| f.1),
        "project": "genez-explorer", "version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL, "policy": POLICY,
        "production": PRODUCTION, "protection":format!("{state:?}"),
        "navigation":state.permits_navigation(), "message":state.description(),
        "drm_present":std::path::Path::new("/dev/dri").is_dir(),
        "sound_present":std::path::Path::new("/dev/snd").is_dir()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_confirmed_production_policy_can_navigate() {
        for state in [
            Protection::Checking,
            Protection::Failed,
            Protection::Unavailable,
        ] {
            assert!(!state.permits_navigation());
        }
        assert!(Protection::Active.permits_navigation());
    }
    #[test]
    #[ignore = "requires Unix socketpair"]
    fn invalid_bootstrap_cannot_confirm_a_worker() {
        let error = spawn(
            Command::new("/usr/bin/true"),
            Role::Script,
            true,
            ServoChannels::default(),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), BLOCKED);
    }
}
