//! Child-only descriptor selection for the Linux process launcher.
use super::{invalid, Channel};
use std::{
    io,
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command},
};

/// Apply the final Landlock ruleset to the calling thread and all helpers
/// already started by the GPU driver. Never fall back to a thread-local seal.
pub fn seal_gpu_bootstrap(rules: std::os::fd::OwnedFd) -> io::Result<()> {
    // Linux UAPI, Landlock ABI 8. The launcher has set no_new_privs.
    const LANDLOCK_RESTRICT_SELF_TSYNC: libc::c_uint = 1 << 3;
    // SAFETY: both arguments are scalars. The ruleset descriptor remains owned
    // until return, including the error path on kernels without TSYNC.
    let result = unsafe {
        libc::syscall(
            libc::SYS_landlock_restrict_self,
            rules.as_raw_fd(),
            LANDLOCK_RESTRICT_SELF_TSYNC,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Pass only stdio and the explicitly borrowed channels across exec. Consuming
/// the command prevents later reuse of a hook containing stale descriptor IDs.
pub fn spawn_with_channels<const N: usize>(
    mut command: Command,
    channels: [(&str, Option<&Channel>); N],
) -> io::Result<Child> {
    let mut allowed = [None; N];
    for (index, (name, channel)) in channels.iter().copied().enumerate() {
        if name.is_empty()
            || name.contains(['=', '\0'])
            || channels[..index].iter().any(|(key, _)| *key == name)
        {
            return Err(invalid("Invalid or duplicate channel variable"));
        }
        let Some(channel) = channel else {
            command.env_remove(name);
            continue;
        };
        let fd = channel.socket.as_raw_fd();
        if fd < 3 || allowed[..index].contains(&Some(fd)) {
            return Err(invalid("Invalid or duplicate channel descriptor"));
        }
        command.env(name, fd.to_string());
        allowed[index] = Some(fd);
    }

    // SAFETY: after fork the child has a private descriptor table. Only raw
    // syscalls and errno capture run here, with a fixed array prepared above.
    // CLOEXEC keeps Rust's exec-error pipe usable until exec actually succeeds.
    unsafe {
        command.pre_exec(move || {
            if libc::syscall(
                libc::SYS_close_range,
                3_u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            for &fd in allowed.iter().flatten() {
                // FD_CLOEXEC is the only descriptor flag on Linux.
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, process::Stdio};

    #[test]
    fn a_late_inheritable_file_is_filtered_even_without_ipc() {
        let file = File::open("/dev/null").unwrap();
        let fd = file.as_raw_fd();
        assert!(fd >= 3);
        let mut command = Command::new("/usr/bin/test");
        command.args(["!", &format!("/proc/self/fd/{fd}"), "-ef", "/dev/null"]);
        // SAFETY: simulate an unflagged file in the forked child only, before
        // our launch hook runs. The test process keeps ownership of the file.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = spawn_with_channels(command, []).unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn exec_failure_reaches_the_parent_with_an_empty_allowlist() {
        let error = spawn_with_channels(Command::new("/proc/self/genez-missing"), []).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn invalid_or_duplicate_channel_names_are_rejected_before_spawn() {
        for name in ["", "A=B", "A\0B", "TAKEN"] {
            let error = spawn_with_channels(
                Command::new("/proc/self/genez-missing"),
                [("TAKEN", None), (name, None)],
            )
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    #[ignore = "requires Unix socketpair"]
    fn explicit_channels_survive_exec_and_stay_private_in_the_parent() {
        let pairs = std::array::from_fn::<_, 4, _>(|_| Channel::pair().unwrap());
        let mut command = Command::new("/bin/sh");
        command
            .env_clear()
            .env("ABSENT", "3")
            .args([
                "-ec",
                r#"
                test -z "${ABSENT+x}"
                for fd in "$ONE" "$TWO" "$THREE" "$FOUR"; do
                    test -S "/proc/self/fd/$fd"
                done
                printf confirmed
            "#,
            ])
            .stdout(Stdio::piped());
        let output = spawn_with_channels(
            command,
            [
                ("ONE", Some(&pairs[0].1)),
                ("TWO", Some(&pairs[1].1)),
                ("THREE", Some(&pairs[2].1)),
                ("FOUR", Some(&pairs[3].1)),
                ("ABSENT", None),
            ],
        )
        .unwrap()
        .wait_with_output()
        .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"confirmed");
        for (_, child) in &pairs {
            // SAFETY: query descriptor flags while its owning Channel is alive.
            let flags = unsafe { libc::fcntl(child.socket.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        }
        let error = spawn_with_channels(
            Command::new("/bin/true"),
            [("A", Some(&pairs[0].1)), ("B", Some(&pairs[0].1))],
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
