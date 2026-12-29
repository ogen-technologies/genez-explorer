//! Invoked at the very beginning of the dedicated worker process.
use genez_worker::Role;
use std::{io, os::fd::OwnedFd};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod nvidia;

pub const PRODUCTION: bool = cfg!(feature = "production");

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn render_minor(value: &str) -> Option<u8> {
    let n: u8 = value.parse().ok()?;
    (n >= 128 && value == n.to_string()).then_some(n)
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[test]
fn gpu_policy_uses_only_canonical_render_minors() {
    for s in ["0", "64", "127", "256", "0128", "+128", "128/../../", ""] {
        assert_eq!(render_minor(s), None);
    }
    assert_eq!(render_minor("128"), Some(128));
    assert_eq!(render_minor("129"), Some(129));
}

pub fn build_contract() -> String {
    let mode = if PRODUCTION {
        "production"
    } else {
        "development"
    };
    format!(
        "GZ/{}/{}/{mode}",
        genez_worker::PROTOCOL,
        genez_worker::POLICY
    )
}

fn contract(
    role: Role,
    token: Option<&std::ffi::OsStr>,
    channel: bool,
    mandatory: bool,
) -> io::Result<bool> {
    use std::ffi::OsStr;
    if channel && token == Some(OsStr::new(&role.token(true))) {
        return Ok(true);
    }
    if !mandatory && !channel && (token.is_none() || token == Some(OsStr::new(&role.token(false))))
    {
        return Ok(false);
    }
    Err(io::Error::other(
        "Contrat de confinement absent ou invalide.",
    ))
}

pub fn enter(role: Role, channel: bool) -> io::Result<()> {
    if requires_policy(role, channel)? {
        enforce(role)?;
    }
    Ok(())
}

/// The only callback before the final seal is the trusted GPU handshake.
/// A seal error is fatal, even when the driver itself could fall back.
pub fn enter_servo<T>(
    channel: bool,
    init_display: impl FnOnce() -> io::Result<T>,
    seal_all_threads: fn(OwnedFd) -> io::Result<()>,
) -> io::Result<T> {
    let final_policy = if requires_policy(Role::Servo, channel)? {
        apply_rules(Role::Servo, true)?
    } else {
        None
    };
    let result = init_display();
    if let Some(policy) = final_policy {
        seal_all_threads(policy)?;
    }
    result
}

fn requires_policy(role: Role, channel: bool) -> io::Result<bool> {
    if contract(
        role,
        std::env::var_os("GENEZ_WORKER_TOKEN").as_deref(),
        channel,
        PRODUCTION,
    )? {
        if std::fs::read_dir("/proc/self/task")?.take(2).count() != 1 {
            return Err(io::Error::other(
                "Initialisation trop tardive du confinement.",
            ));
        }
        // Check the actual kernel state after exec, before acknowledging the
        // launch. A privileged exec, for example, could have cleared the signal.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if rustix::process::parent_process_death_signal()? != Some(rustix::process::Signal::KILL) {
            return Err(io::Error::other("Supervision du processus absente."));
        }
        return Ok(true);
    }
    Ok(false)
}

fn enforce(role: Role) -> io::Result<()> {
    apply_rules(role, false).map(|_| ())
}

#[test]
fn production_needs_both_the_correct_role_and_private_channel() {
    use std::ffi::OsStr;
    for role in Role::HOST_ROLES.into_iter().chain([Role::Servo]) {
        let expected = role.token(true);
        assert!(contract(role, None, false, true).is_err());
        assert!(contract(role, Some(OsStr::new(&expected)), false, true).is_err());
        assert!(contract(role, Some(OsStr::new(&role.token(false))), true, true).is_err());
        assert!(contract(role, Some(OsStr::new(&role.token(false))), false, true).is_err());
        assert!(contract(role, Some(OsStr::new(&expected)), true, true).unwrap());
    }
    assert!(contract(
        Role::Inventory,
        Some(OsStr::new(&Role::Servo.token(true))),
        true,
        true
    )
    .is_err());
}
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn apply_rules(_: Role, _: bool) -> io::Result<Option<OwnedFd>> {
    Err(io::Error::other("Confinement Linux x86_64 indisponible."))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn font_alias_directory(config: &std::path::Path) -> Option<std::path::PathBuf> {
    let root = config.parent()?;
    let directory = root.join("fonts");
    if !config.is_absolute()
        || config.file_name()? != "fonts.conf"
        || !root
            .file_name()?
            .to_str()?
            .starts_with("genez-native-fonts-")
        || !root.symlink_metadata().ok()?.is_dir()
        || !config.symlink_metadata().ok()?.is_file()
        || !directory.symlink_metadata().ok()?.is_dir()
    {
        return None;
    }
    Some(directory)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn apply_rules(role: Role, gpu_init: bool) -> io::Result<Option<OwnedFd>> {
    use landlock::{
        path_beneath_rules, Access, AccessFs, AccessNet, CompatLevel, Compatible, Ruleset,
        RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope, ABI,
    };
    use std::{fs, path::PathBuf};
    let allowed: Vec<u32> = if role == Role::Servo {
        [
            "GENEZ_IMAGE_FD",
            "GENEZ_SITE_FD",
            "GENEZ_BOOTSTRAP_FD",
            "GENEZ_AUDIO_FD",
        ]
        .iter()
        .filter_map(|k| std::env::var(k).ok()?.parse().ok())
        .collect()
    } else {
        std::env::var("GENEZ_BOOTSTRAP_FD")
            .ok()
            .and_then(|s| s.parse().ok())
            .into_iter()
            .collect()
    };
    if allowed
        .iter()
        .enumerate()
        .any(|(i, fd)| *fd < 3 || allowed[..i].contains(fd))
    {
        return Err(io::Error::other("Canal de processus invalide."));
    }
    // Reject unexpected file descriptions. Scanning itself briefly opens a directory.
    let fds = fs::read_dir("/proc/self/fd")?
        .map(|e| e.map(|d| d.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    for name in fds {
        let fd = name
            .to_string_lossy()
            .parse::<u32>()
            .map_err(io::Error::other)?;
        if fd > 2
            && !allowed.contains(&fd)
            && fs::symlink_metadata(format!("/proc/self/fd/{fd}")).is_ok()
        {
            return Err(io::Error::other("Descripteur hérité inattendu."));
        }
    }
    let mut paths = Vec::<PathBuf>::new();
    let mut font_aliases = None;
    let mut drm_directory = None;
    let mut devices = None;
    if role == Role::Servo {
        for name in [
            "/usr/lib",
            "/usr/share/fonts",
            "/usr/share/fontconfig",
            "/usr/share/glvnd",
            "/usr/share/drirc.d",
            "/usr/share/icu",
            "/usr/share/locale",
            "/usr/share/zoneinfo",
            "/etc/fonts",
            "/etc/localtime",
            "/etc/ld.so.cache",
            "/var/cache/fontconfig",
            "/etc/ssl/certs",
            "/dev/urandom",
            "/dev/null",
            "/proc/self/maps",
            "/proc/self/status",
            "/proc/meminfo",
            "/proc/cpuinfo",
            "/sys/devices/system/cpu",
        ] {
            let path = PathBuf::from(name);
            if path.exists() {
                paths.push(path);
            }
        }
        // Mesa identifies the pre-selected render device through specific PCI
        // attributes. libdrm also enumerates names, without opening nodes.
        if std::env::var("GENEZ_GPU_BOOTSTRAP").as_deref() == Ok("1") {
            if let Some(minor) = std::env::var("GENEZ_GPU_MINOR")
                .ok()
                .and_then(|s| render_minor(&s))
            {
                let root = PathBuf::from(format!("/sys/class/drm/renderD{minor}"));
                if fs::read_to_string(root.join("dev"))
                    .is_ok_and(|s| s.trim() == format!("226:{minor}"))
                {
                    if gpu_init && std::env::var_os("GENEZ_IMAGE_FD").is_some() {
                        devices = nvidia::nodes(&root, minor);
                    }
                    drm_directory = Some(PathBuf::from("/dev/dri"));
                    paths.push(root.join("uevent"));
                    for attr in [
                        "vendor",
                        "device",
                        "uevent",
                        "subsystem_device",
                        "subsystem_vendor",
                        "revision",
                    ] {
                        let path = root.join("device").join(attr);
                        if path.is_file() {
                            paths.push(path);
                        }
                    }
                }
            }
        }
        // Only the trusted launcher's staged library tree and private font overlay.
        if let Some(path) = std::env::var_os("LD_LIBRARY_PATH").map(PathBuf::from) {
            if path.ends_with("servo-sysroot/usr/lib/x86_64-linux-gnu") {
                paths.push(path);
            }
        }
        if let Some(path) = std::env::var_os("FONTCONFIG_FILE").map(PathBuf::from) {
            if let Some(directory) = font_alias_directory(&path) {
                font_aliases = Some(directory);
                paths.push(path);
            }
        }
    }
    let abi = ABI::V6;
    // EGL reopens nvidiactl for every DMA-BUF import. Revoke access to
    // the render node, GPU node and loader manifest before starting Servo.
    // Only the pinned control node remains available to this GPU worker.
    let mut final_policy = None;
    let mut loader = None;
    if let Some(nodes) = &devices {
        let rules = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(
                AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::IoctlDev | AccessFs::ReadDir,
            )
            .map_err(io::Error::other)?
            .create()
            .map_err(io::Error::other)?
            .add_rules(path_beneath_rules(
                &paths,
                AccessFs::ReadFile | AccessFs::ReadDir,
            ))
            .map_err(io::Error::other)?
            .add_rules(path_beneath_rules(
                font_aliases.iter().chain(&drm_directory),
                AccessFs::ReadDir,
            ))
            .map_err(io::Error::other)?;
        let rules = rules
            .add_rule(landlock::PathBeneath::new(
                nodes.control.try_clone()?,
                AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::IoctlDev,
            ))
            .map_err(io::Error::other)?;
        final_policy = Some(
            Option::<OwnedFd>::from(rules)
                .ok_or_else(|| io::Error::other("Politique GPU absente."))?,
        );
        let directory = PathBuf::from(nvidia::LOADER);
        paths.push(directory.join(nvidia::GBM));
        loader = Some(directory);
    }
    let status = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(abi))
        .map_err(io::Error::other)?
        .handle_access(AccessNet::from_all(abi))
        .map_err(io::Error::other)?
        .scope(Scope::AbstractUnixSocket)
        .map_err(io::Error::other)?
        .scope(Scope::Signal)
        .map_err(io::Error::other)?
        .create()
        .map_err(io::Error::other)?
        .add_rules(path_beneath_rules(
            paths,
            AccessFs::ReadFile | AccessFs::ReadDir,
        ))
        .map_err(io::Error::other)?
        // The overlay only needs enumeration. Symlink targets must already
        // belong to the system font trees above. No access to its cache or parent.
        .add_rules(path_beneath_rules(font_aliases, AccessFs::ReadDir))
        .map_err(io::Error::other)?
        .add_rules(path_beneath_rules(drm_directory, AccessFs::ReadDir))
        .map_err(io::Error::other)?
        .add_rules(path_beneath_rules(loader, AccessFs::ReadDir))
        .map_err(io::Error::other)?
        .add_rules(
            devices
                .into_iter()
                .flat_map(|nodes| [nodes.render, nodes.control, nodes.gpu])
                .map(|file| {
                    Ok::<_, landlock::RulesetError>(landlock::PathBeneath::new(
                        file,
                        AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::IoctlDev,
                    ))
                }),
        )
        .map_err(io::Error::other)?
        .restrict_self()
        .map_err(io::Error::other)?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
        return Err(io::Error::other("Protection Linux incomplète."));
    }
    install_filter(role, final_policy.is_some())?;
    Ok(final_policy)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn install_filter(role: Role, seal_gpu: bool) -> io::Result<()> {
    use libc::*;
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule,
    };
    use std::collections::BTreeMap;
    let arch = seccompiler::TargetArch::x86_64;
    let filter = |rules, default, hit| -> io::Result<()> {
        let program: BpfProgram = SeccompFilter::new(rules, default, hit, arch)
            .map_err(io::Error::other)?
            .try_into()
            .map_err(io::Error::other)?;
        seccompiler::apply_filter(&program).map_err(io::Error::other)
    };
    // glibc can fall back to the filterable clone ABI for pthread_create.
    filter(
        BTreeMap::from([(SYS_clone3, vec![])]),
        SeccompAction::Allow,
        SeccompAction::Errno(ENOSYS as u32),
    )?;
    let mut rules = BTreeMap::new();
    for call in [
        SYS_sendmsg,
        SYS_sendto,
        SYS_read,
        SYS_write,
        SYS_readv,
        SYS_writev,
        SYS_close,
        SYS_fstat,
        SYS_newfstatat,
        SYS_lseek,
        SYS_fcntl,
        SYS_dup,
        SYS_dup2,
        SYS_dup3,
        SYS_poll,
        SYS_ppoll,
        SYS_select,
        SYS_pselect6,
        SYS_pread64,
        SYS_pwrite64,
        SYS_sched_yield,
        SYS_sched_getaffinity,
        SYS_sched_getparam,
        SYS_sched_getscheduler,
        SYS_getpriority,
        SYS_gettid,
        SYS_getpid,
        SYS_getppid,
        SYS_getuid,
        SYS_getgid,
        SYS_geteuid,
        SYS_getegid,
        SYS_uname,
        SYS_sysinfo,
        SYS_brk,
        SYS_mmap,
        SYS_munmap,
        SYS_mprotect,
        SYS_mremap,
        SYS_madvise,
        SYS_mincore,
        SYS_getrandom,
        SYS_prlimit64,
        SYS_getrlimit,
        SYS_getrusage,
        SYS_set_tid_address,
        SYS_set_robust_list,
        SYS_rseq,
        SYS_futex,
        SYS_futex_waitv,
        SYS_membarrier,
        SYS_clock_gettime,
        SYS_clock_getres,
        SYS_gettimeofday,
        SYS_time,
        SYS_nanosleep,
        SYS_clock_nanosleep,
        SYS_rt_sigaction,
        SYS_rt_sigprocmask,
        SYS_rt_sigreturn,
        SYS_sigaltstack,
        SYS_tgkill,
        SYS_rt_sigtimedwait,
        SYS_restart_syscall,
        SYS_arch_prctl,
        SYS_epoll_create,
        SYS_epoll_create1,
        SYS_epoll_ctl,
        SYS_epoll_wait,
        SYS_epoll_pwait,
        SYS_eventfd2,
        SYS_pipe2,
        SYS_timerfd_create,
        SYS_timerfd_settime,
        SYS_timerfd_gettime,
        SYS_exit,
        SYS_exit_group,
    ] {
        rules.insert(call, vec![]);
    }
    // The launcher armed SIGKILL before exec. A confined worker must never
    // disarm or replace it. Linux interprets the option as a 32-bit int.
    let keep_supervision = SeccompCondition::new(
        0,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::Ne,
        PR_SET_PDEATHSIG as u64,
    )
    .map_err(io::Error::other)?;
    rules.insert(
        SYS_prctl,
        vec![SeccompRule::new(vec![keep_supervision]).map_err(io::Error::other)?],
    );
    if role == Role::Servo {
        for call in [
            SYS_openat,
            SYS_open,
            SYS_getdents64,
            SYS_statx,
            SYS_stat,
            SYS_lstat,
            SYS_statfs,
            SYS_access,
            SYS_faccessat,
            SYS_faccessat2,
            SYS_readlink,
            SYS_readlinkat,
            SYS_getcwd,
            SYS_getsockname,
            SYS_getpeername,
            SYS_getsockopt,
            SYS_setsockopt,
            SYS_recvmsg,
            SYS_sendmsg,
            SYS_recvfrom,
            SYS_sendto,
            SYS_recvmmsg,
            SYS_sendmmsg,
            SYS_shutdown,
            SYS_socketpair,
            SYS_memfd_create,
            SYS_ftruncate,
            SYS_ioctl,
            SYS_fsync,
            SYS_fdatasync,
        ] {
            rules.insert(call, vec![]);
        }
    }
    if seal_gpu {
        let tsync = SeccompCondition::new(1, SeccompCmpArgLen::Dword, SeccompCmpOp::Eq, 1 << 3)
            .map_err(io::Error::other)?;
        rules.insert(
            SYS_landlock_restrict_self,
            vec![SeccompRule::new(vec![tsync]).map_err(io::Error::other)?],
        );
    }
    let threads = CLONE_THREAD as u64;
    let thread = SeccompCondition::new(
        0,
        SeccompCmpArgLen::Qword,
        SeccompCmpOp::MaskedEq(threads),
        threads,
    )
    .map_err(io::Error::other)?;
    rules.insert(
        SYS_clone,
        vec![SeccompRule::new(vec![thread]).map_err(io::Error::other)?],
    );
    rules.insert(SYS_clone3, vec![]);
    filter(
        rules,
        SeccompAction::Errno(EPERM as u32),
        SeccompAction::Allow,
    )
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires NVIDIA GBM, Landlock ABI 8 and seccomp"]
    fn nvidia_bootstrap_is_sealed_across_driver_threads() {
        use std::{fs, path::PathBuf};
        if let Ok(number) = std::env::var("GENEZ_TEST_NVIDIA") {
            let path = format!("/dev/dri/renderD{number}");
            let final_rules = apply_rules(Role::Servo, true).unwrap().unwrap();
            let open = |name: &str| fs::OpenOptions::new().read(true).write(true).open(name);
            let check_seal = move || {
                assert!(open(&path).is_err());
                assert!(open("/dev/nvidia-modeset").is_err());
                assert!(open("/dev/dri/card0").is_err());
                assert!(fs::read("/etc/passwd").is_err());
                assert!(fs::read_dir(nvidia::LOADER).is_err());
                assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err());
                assert!(open("/dev/nvidiactl").is_ok());
            };
            assert!(open(&format!("/dev/dri/renderD{number}")).is_ok());
            assert!(open("/dev/nvidia-modeset").is_err());
            assert!(fs::read_dir(nvidia::LOADER).is_ok());
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let helper_barrier = barrier.clone();
            let helper_check = check_seal.clone();
            let helper = std::thread::spawn(move || {
                helper_barrier.wait();
                helper_check();
            });
            genez_gpu::channel::seal_gpu_bootstrap(final_rules).unwrap();
            barrier.wait();
            check_seal();
            helper.join().unwrap();
            return;
        }
        let minor = (128..=255u8)
            .find(|n| {
                let root = PathBuf::from(format!("/sys/class/drm/renderD{n}"));
                nvidia::nodes(&root, *n).is_some()
            })
            .expect("No validated NVIDIA render device");
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("GENEZ_TEST_NVIDIA", minor.to_string())
            .env("GENEZ_GPU_MINOR", minor.to_string())
            .env("GENEZ_GPU_BOOTSTRAP", "1")
            .env("GENEZ_IMAGE_FD", "254")
            .args([
                "--exact",
                "tests::nvidia_bootstrap_is_sealed_across_driver_threads",
                "--ignored",
                "--test-threads=1",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
    }

    #[test]
    #[ignore = "requires Landlock ABI 6 and seccomp"]
    fn native_policy_enumerates_only_the_private_alias_directory() {
        use std::{fs, path::PathBuf};
        if let Some(path) = std::env::var_os("GENEZ_TEST_OVERLAY") {
            let root = PathBuf::from(path);
            let aliases = root.join("fonts");
            enforce(Role::Servo).unwrap();
            assert!(fs::read(root.join("fonts.conf")).is_ok());
            assert_eq!(fs::read_dir(&aliases).unwrap().count(), 1);
            assert!(fs::read(aliases.join("untrusted.ttf")).is_err());
            assert!(fs::read_dir(&root).is_err());
            assert!(fs::read_dir(root.join("cache")).is_err());
            assert!(fs::write(aliases.join("other.ttf"), b"").is_err());
            return;
        }

        let temp = tempfile::Builder::new()
            .prefix("genez-native-fonts-")
            .tempdir()
            .unwrap();
        let root = temp.path();
        let config = root.join("fonts.conf");
        fs::write(&config, b"<fontconfig/>").unwrap();
        fs::create_dir(root.join("cache")).unwrap();
        fs::create_dir(root.join("fonts")).unwrap();
        fs::write(root.join("fonts/untrusted.ttf"), b"").unwrap();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("GENEZ_TEST_OVERLAY", root)
            .env("FONTCONFIG_FILE", &config)
            .args([
                "--exact",
                "tests::native_policy_enumerates_only_the_private_alias_directory",
                "--ignored",
                "--test-threads=1"
            ])
            .output()
            .unwrap()
            .status
            .success());

        fs::rename(root.join("fonts"), root.join("moved")).unwrap();
        std::os::unix::fs::symlink(root.join("moved"), root.join("fonts")).unwrap();
        assert!(font_alias_directory(&config).is_none());
    }

    #[test]
    #[ignore = "requires Landlock ABI 6 and seccomp"]
    fn native_policy_denies_private_files_and_allows_threads() {
        if std::env::var_os("GENEZ_PROBE_CHILD").is_some() {
            use rustix::process::{
                parent_process_death_signal, set_parent_process_death_signal, Signal,
            };
            set_parent_process_death_signal(Some(Signal::KILL)).unwrap();
            enforce(Role::Script).unwrap();
            for signal in [None, Some(Signal::TERM)] {
                assert_eq!(
                    set_parent_process_death_signal(signal),
                    Err(rustix::io::Errno::PERM)
                );
            }
            assert_eq!(parent_process_death_signal().unwrap(), Some(Signal::KILL));
            assert!(std::fs::read("/etc/passwd").is_err());
            assert!(std::fs::write("/dev/null", b"").is_err());
            assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err());
            assert!(std::process::Command::new("/usr/bin/true")
                .status()
                .is_err());
            assert_eq!(std::thread::spawn(|| 42).join().unwrap(), 42);
            return;
        }
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .env("GENEZ_PROBE_CHILD", "1")
            .args([
                "--exact",
                "tests::native_policy_denies_private_files_and_allows_threads",
                "--ignored",
                "--test-threads=1"
            ])
            .output()
            .unwrap()
            .status
            .success());
    }
}
