//! Validate untrusted Linux acquire fences at the desktop boundary. Readability
//! alone also accepts regular files, pipes, and already-signalled eventfds.
use std::{
    io,
    os::fd::{AsRawFd, BorrowedFd},
};

// Linux UAPI, <linux/magic.h> and <linux/sync_file.h>.
const ANON_INODE_FS_MAGIC: libc::c_long = 0x0904_1934;

#[repr(C)]
#[derive(Default)]
struct SyncFileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    sync_fence_info: u64,
}

const _: () = assert!(size_of::<SyncFileInfo>() == 56);

/// Query the fence without waiting for the GPU or allocating per-fence records.
pub fn validate_sync_file(fd: BorrowedFd<'_>) -> io::Result<()> {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: a live descriptor and storage for one native statfs.
    if unsafe { libc::fstatfs(fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatfs initialized stat on success. Refuse device nodes before
    // issuing a type-specific ioctl, even if their driver uses the same number.
    if unsafe { stat.assume_init() }.f_type != ANON_INODE_FS_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a Linux sync file",
        ));
    }
    let mut info = SyncFileInfo::default();
    let request = libc::_IOWR::<SyncFileInfo>(u32::from(b'>'), 4);
    // SAFETY: the ABI matches sync_file_info. num_fences and the optional
    // output array pointer are both zero, requesting only the summary.
    if unsafe { libc::ioctl(fd.as_raw_fd(), request, &mut info) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if info.status < 0 || info.num_fences == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid GPU fence",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsFd, FromRawFd, OwnedFd};

    #[test]
    fn readable_files_and_signalled_eventfds_are_not_acquire_fences() {
        for path in ["/dev/null", "/proc/self/status"] {
            let file = std::fs::File::open(path).unwrap();
            assert!(validate_sync_file(file.as_fd()).is_err());
        }
        // SAFETY: eventfd takes no pointers. Adopt its fresh descriptor once.
        let raw = unsafe { libc::eventfd(1, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        assert!(raw >= 0);
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        assert!(validate_sync_file(fd.as_fd()).is_err());
    }
}
