//! Private, full-duplex image socket. Control JSONL never carries these bytes.
//!
//! Keep the wire format stable. A single sendmsg carries the prefix, JSON
//! and pixel slices, with rights attached to the start. A partial write
//! resumes as plain stream data and never reattaches descriptors. Receive
//! at most one fixed prefix at a time, including from older one-byte writers.
use std::borrow::Cow;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod launch;
mod pressure;
pub use pressure::WriteSignal;
mod surface;
pub use launch::{seal_gpu_bootstrap, spawn_supervised, spawn_with_channels};
pub use surface::{GpuCommand, GpuResponse};

const MAGIC: [u8; 4] = *b"GZIM";
pub const VERSION: u16 = 1;
pub const MAX_HEADER: usize = 64 * 1024;
pub const MAX_PAYLOAD: usize = 32 * 1024 * 1024;
pub const MAX_FDS: usize = 5;
const PREFIX: usize = 16;
const INLINE_HEADER: usize = 512;
// SAFETY: CMSG_SPACE is a pure size calculation with a small fixed argument.
const CONTROL_BYTES: usize =
    unsafe { libc::CMSG_SPACE((MAX_FDS * size_of::<i32>()) as u32) as usize };
const CONTROL_WORDS: usize = CONTROL_BYTES.div_ceil(size_of::<usize>());

fn encode_header<'a>(
    metadata: &impl serde::Serialize,
    inline: &'a mut [u8; INLINE_HEADER],
) -> io::Result<Cow<'a, [u8]>> {
    let mut writer = &mut inline[..];
    match serde_json::to_writer(&mut writer, metadata) {
        Ok(()) => {
            let len = INLINE_HEADER - writer.len();
            Ok(Cow::Borrowed(&inline[..len]))
        }
        Err(error) if error.io_error_kind() == Some(io::ErrorKind::WriteZero) => {
            // Rare large metadata is still bounded while serializing.
            let mut bytes = vec![0; MAX_HEADER];
            let mut writer = &mut bytes[..];
            serde_json::to_writer(&mut writer, metadata)
                .map_err(|_| invalid("Image metadata exceeds its bound"))?;
            let len = MAX_HEADER - writer.len();
            bytes.truncate(len);
            Ok(Cow::Owned(bytes))
        }
        Err(error) => Err(io::Error::other(error)),
    }
}

#[derive(Debug)]
pub struct Packet {
    pub header: serde_json::Value,
    pub payload: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}

pub struct Channel {
    socket: UnixStream,
    sending: Arc<Mutex<()>>,
    receiving: Arc<Mutex<()>>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
impl Channel {
    pub fn pair() -> io::Result<(Self, Self)> {
        let (left, right) = UnixStream::pair()?;
        Ok((Self::new(left), Self::new(right)))
    }
    fn new(socket: UnixStream) -> Self {
        Self {
            socket,
            sending: Arc::new(Mutex::new(())),
            receiving: Arc::new(Mutex::new(())),
        }
    }
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            socket: self.socket.try_clone()?,
            sending: self.sending.clone(),
            receiving: self.receiving.clone(),
        })
    }
    /// Consume a uniquely inherited descriptor, restore CLOEXEC immediately,
    /// and reject stdin/stdout/stderr aliases or non-socket descriptors.
    pub fn from_inherited_env(variable: &str) -> io::Result<Option<Self>> {
        let value = match std::env::var(variable) {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => return Ok(None),
            Err(_) => return Err(invalid("Image descriptor is not UTF-8")),
        };
        let fd = value
            .parse::<i32>()
            .ok()
            .filter(|fd| *fd >= 3)
            .ok_or_else(|| invalid("Invalid image descriptor"))?;
        // Validate that this descriptor exists before FromRawFd's ownership
        // contract is entered. An invalid environment integer is not an fd.
        // SAFETY: fcntl accepts any integer and reports EBADF without access.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this process exclusively owns the inherited descriptor named
        // by its trusted launcher. FromRawFd transfers that ownership once.
        let socket = unsafe { UnixStream::from_raw_fd(fd) };
        // SAFETY: fcntl operates on our owned live descriptor. SO_TYPE validates
        // it before any image bytes or SCM_RIGHTS can be accepted.
        unsafe {
            if libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut kind = 0_i32;
            let mut length = std::mem::size_of::<i32>() as libc::socklen_t;
            if libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&mut kind as *mut i32).cast(),
                &mut length,
            ) < 0
                || kind != libc::SOCK_STREAM
            {
                return Err(invalid("Image descriptor must be a private Unix stream"));
            }
            let mut domain = 0_i32;
            let mut length = std::mem::size_of::<i32>() as libc::socklen_t;
            if libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_DOMAIN,
                (&mut domain as *mut i32).cast(),
                &mut length,
            ) < 0
                || domain != libc::AF_UNIX
            {
                return Err(invalid("Image descriptor must use the local Unix domain"));
            }
        }
        Ok(Some(Self::new(socket)))
    }
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(timeout)
    }
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket.set_write_timeout(timeout)
    }
    pub fn shutdown(&self) -> io::Result<()> {
        self.socket.shutdown(std::net::Shutdown::Both)
    }
    pub fn send(&self, packet: &Packet) -> io::Result<()> {
        self.send_frame(&packet.header, &packet.payload, &packet.fds)
    }
    pub fn send_parts(
        &self,
        metadata: &impl serde::Serialize,
        payload: &[u8],
        fds: &[BorrowedFd<'_>],
    ) -> io::Result<()> {
        self.send_frame(metadata, payload, fds)
    }

    fn send_frame(
        &self,
        metadata: &impl serde::Serialize,
        payload: &[u8],
        fds: &[impl AsFd],
    ) -> io::Result<()> {
        if payload.len() > MAX_PAYLOAD || fds.len() > MAX_FDS {
            return Err(invalid("Image packet exceeds its bounds"));
        }
        let mut inline = [0; INLINE_HEADER];
        let header = encode_header(metadata, &mut inline)?;
        let mut prefix = [0_u8; PREFIX];
        prefix[..4].copy_from_slice(&MAGIC);
        prefix[4..6].copy_from_slice(&VERSION.to_le_bytes());
        prefix[6..8].copy_from_slice(&(fds.len() as u16).to_le_bytes());
        prefix[8..12].copy_from_slice(&(header.len() as u32).to_le_bytes());
        prefix[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        let _guard = self
            .sending
            .lock()
            .map_err(|_| invalid("Image sender poisoned"))?;
        self.send_segments([&prefix, &header, payload], fds, &mut [0; CONTROL_WORDS])
    }

    fn send_segments(
        &self,
        parts: [&[u8]; 3],
        fds: &[impl AsFd],
        control: &mut [usize],
    ) -> io::Result<()> {
        let mut vectors = parts.map(|bytes| libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        });
        // SAFETY: send_frame bounds descriptor counts before this calculation.
        let size = (fds.len() * size_of::<i32>()) as u32;
        let space = unsafe { libc::CMSG_SPACE(size) as usize };
        if space > size_of_val(control) {
            return Err(invalid("Insufficient descriptor storage"));
        }
        // SAFETY: zero initialization is valid for msghdr; all live buffers
        // have sufficient capacity and outlive this synchronous sendmsg call.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = vectors.as_mut_ptr();
            message.msg_iovlen = if parts[2].is_empty() { 2 } else { 3 };
            if !fds.is_empty() {
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = space;
                let item = libc::CMSG_FIRSTHDR(&message);
                if item.is_null() {
                    return Err(invalid("Unable to create descriptor header"));
                }
                (*item).cmsg_level = libc::SOL_SOCKET;
                (*item).cmsg_type = libc::SCM_RIGHTS;
                (*item).cmsg_len = libc::CMSG_LEN(size) as usize;
                let target = libc::CMSG_DATA(item).cast::<i32>();
                for (index, fd) in fds.iter().enumerate() {
                    target.add(index).write(fd.as_fd().as_raw_fd());
                }
            }
            loop {
                let result = libc::sendmsg(self.socket.as_raw_fd(), &message, libc::MSG_NOSIGNAL);
                if result > 0 {
                    let sent = result as usize;
                    if sent == parts[0].len() + parts[1].len() + parts[2].len() {
                        return Ok(());
                    }
                    return finish_short_write(&mut &self.socket, parts, sent).inspect_err(|_| {
                        let _ = self.shutdown();
                    });
                }
                let error = io::Error::last_os_error();
                if result < 0 && error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(if result < 0 {
                    error
                } else {
                    io::Error::new(io::ErrorKind::WriteZero, "Image channel closed")
                });
            }
        }
    }
    /// Site-service and bootstrap packets have much smaller budgets than pixels.
    pub fn recv_bounded(
        &self,
        header: usize,
        payload: usize,
        descriptors: usize,
    ) -> io::Result<Packet> {
        self.recv_checked(header, payload, descriptors, |_, _, _| Ok(None))
    }

    pub fn recv(&self) -> io::Result<Packet> {
        self.recv_bounded(MAX_HEADER, MAX_PAYLOAD, MAX_FDS)
    }

    /// Convenience for trusted peers that need only buffer recycling.
    pub fn recv_with_buffer(
        &self,
        allocate: impl FnOnce(&serde_json::Value, usize) -> Option<Vec<u8>>,
    ) -> io::Result<Packet> {
        self.recv_checked(MAX_HEADER, MAX_PAYLOAD, MAX_FDS, |value, size, _| {
            Ok(allocate(value, size))
        })
    }

    /// Validate the role-specific envelope, including rights, before reserving
    /// or consuming any payload. An error terminates this stream.
    pub fn recv_checked(
        &self,
        header: usize,
        payload: usize,
        descriptors: usize,
        prepare: impl FnOnce(&serde_json::Value, usize, &[OwnedFd]) -> io::Result<Option<Vec<u8>>>,
    ) -> io::Result<Packet> {
        let _guard = self
            .receiving
            .lock()
            .map_err(|_| invalid("Channel poisoned"))?;
        let (prefix, fds) = self.receive_prefix()?;
        let result = read_limited(
            &mut &self.socket,
            prefix,
            fds,
            prepare,
            (header, payload, descriptors),
        );
        if result.is_err() {
            let _ = self.shutdown();
        }
        result
    }

    fn receive_prefix(&self) -> io::Result<([u8; PREFIX], Vec<OwnedFd>)> {
        let mut prefix = [0; PREFIX];
        let mut iovec = libc::iovec {
            iov_base: prefix.as_mut_ptr().cast(),
            iov_len: prefix.len(),
        };
        let mut control = [0usize; CONTROL_WORDS];
        // SAFETY: buffers are writable, live and bounded; recvmsg sets all
        // ancillary lengths. MSG_CMSG_CLOEXEC applies to every received fd.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut iovec;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            let received = loop {
                message.msg_controllen = CONTROL_BYTES;
                let result = libc::recvmsg(
                    self.socket.as_raw_fd(),
                    &mut message,
                    libc::MSG_CMSG_CLOEXEC,
                );
                if result > 0 {
                    break result as usize;
                }
                let error = io::Error::last_os_error();
                if result < 0 && error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(if result < 0 {
                    error
                } else {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "Image channel closed")
                });
            };
            let mut fds = Vec::new();
            let mut unexpected = false;
            let mut item = libc::CMSG_FIRSTHDR(&message);
            while !item.is_null() {
                let start = item as usize;
                let end = (message.msg_control as usize).saturating_add(message.msg_controllen);
                if (*item).cmsg_len < libc::CMSG_LEN(0) as usize
                    || start.saturating_add((*item).cmsg_len) > end
                {
                    let _ = self.shutdown();
                    return Err(invalid("Malformed ancillary descriptor bounds"));
                }
                if (*item).cmsg_level == libc::SOL_SOCKET && (*item).cmsg_type == libc::SCM_RIGHTS {
                    let size = (*item).cmsg_len.saturating_sub(libc::CMSG_LEN(0) as usize);
                    if !size.is_multiple_of(std::mem::size_of::<i32>()) {
                        unexpected = true;
                    }
                    let source = libc::CMSG_DATA(item).cast::<i32>();
                    for index in 0..size / std::mem::size_of::<i32>() {
                        // recvmsg transferred ownership of each descriptor;
                        // wrapping immediately closes them even on later error.
                        fds.push(OwnedFd::from_raw_fd(source.add(index).read()));
                    }
                } else {
                    unexpected = true;
                }
                item = libc::CMSG_NXTHDR(&message, item);
            }
            if message.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC) != 0
                || unexpected
                || fds.len() > MAX_FDS
            {
                let _ = self.shutdown();
                return Err(invalid("Truncated or unexpected image descriptors"));
            }
            // Own all received rights before any fallible short-read recovery.
            if received < PREFIX {
                (&self.socket)
                    .read_exact(&mut prefix[received..])
                    .inspect_err(|_| {
                        let _ = self.shutdown();
                    })?;
            }
            Ok((prefix, fds))
        }
    }
}

// SCM_RIGHTS is already transferred after any positive sendmsg.
// A fresh sendmsg here could duplicate ownership at the receiver.
#[cold]
fn finish_short_write(
    output: &mut impl Write,
    parts: [&[u8]; 3],
    mut sent: usize,
) -> io::Result<()> {
    for part in parts {
        if sent < part.len() {
            output.write_all(&part[sent..])?;
        }
        sent = sent.saturating_sub(part.len());
    }
    Ok(())
}

fn read_limited(
    input: &mut impl Read,
    prefix: [u8; PREFIX],
    fds: Vec<OwnedFd>,
    prepare: impl FnOnce(&serde_json::Value, usize, &[OwnedFd]) -> io::Result<Option<Vec<u8>>>,
    limits: (usize, usize, usize),
) -> io::Result<Packet> {
    if prefix[..4] != MAGIC || u16::from_le_bytes(prefix[4..6].try_into().unwrap()) != VERSION {
        return Err(invalid("Invalid image channel magic/version"));
    }
    let fd_count = u16::from_le_bytes(prefix[6..8].try_into().unwrap()) as usize;
    let header_len = u32::from_le_bytes(prefix[8..12].try_into().unwrap()) as usize;
    let payload_len = u32::from_le_bytes(prefix[12..16].try_into().unwrap()) as usize;
    if fd_count != fds.len()
        || fd_count > MAX_FDS.min(limits.2)
        || header_len > MAX_HEADER.min(limits.0)
        || payload_len > MAX_PAYLOAD.min(limits.1)
    {
        return Err(invalid("Invalid image packet lengths or descriptor count"));
    }
    let mut inline = [0; INLINE_HEADER];
    let mut large;
    let bytes = if header_len <= inline.len() {
        &mut inline[..header_len]
    } else {
        large = vec![0; header_len];
        &mut large[..]
    };
    input.read_exact(bytes)?;
    let header =
        serde_json::from_slice(bytes).map_err(|_| invalid("Invalid image metadata JSON"))?;
    let mut payload = prepare(&header, payload_len, &fds)?.unwrap_or_else(|| vec![0; payload_len]);
    if payload.capacity() > MAX_PAYLOAD {
        return Err(invalid("Recycled image buffer exceeds its bound"));
    }
    payload.resize(payload_len, 0);
    input.read_exact(&mut payload)?;
    Ok(Packet {
        header,
        payload,
        fds,
    })
}
impl AsFd for Channel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn read_tail(
        input: &mut impl Read,
        first: u8,
        fds: Vec<OwnedFd>,
        allocate: impl FnOnce(&serde_json::Value, usize) -> Option<Vec<u8>>,
    ) -> io::Result<Packet> {
        let mut prefix = [0; PREFIX];
        prefix[0] = first;
        input.read_exact(&mut prefix[1..])?;
        read_limited(
            input,
            prefix,
            fds,
            |h, len, _| Ok(allocate(h, len)),
            (MAX_HEADER, MAX_PAYLOAD, MAX_FDS),
        )
    }
    #[test]
    #[ignore = "requires an execution environment permitting Unix socketpair and SCM_RIGHTS"]
    fn binary_payloads_and_owned_fds_remain_atomic_across_packets() {
        let (left, right) = Channel::pair().unwrap();
        let fd: OwnedFd = File::open("/dev/null").unwrap().into();
        left.send(&Packet {
            header: serde_json::json!({"event":"gpu_device"}),
            payload: vec![0, 10, 255],
            fds: vec![fd],
        })
        .unwrap();
        left.send(&Packet {
            header: serde_json::json!({"event":"frame_raw"}),
            payload: vec![10, 0, 10],
            fds: vec![],
        })
        .unwrap();
        let first = right.recv().unwrap();
        assert_eq!(first.payload, [0, 10, 255]);
        assert_eq!(first.fds.len(), 1);
        // SAFETY: fcntl reads flags of our live received owned descriptor.
        assert_ne!(
            unsafe { libc::fcntl(first.fds[0].as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        let second = right.recv().unwrap();
        assert_eq!(second.payload, [10, 0, 10]);
        assert!(second.fds.is_empty());
    }
    #[test]
    fn forged_lengths_and_truncation_are_refused_before_payload_allocation() {
        for forged in [u32::MAX, MAX_PAYLOAD as u32 + 1] {
            let mut prefix = [0_u8; PREFIX];
            prefix[..4].copy_from_slice(&MAGIC);
            prefix[4..6].copy_from_slice(&VERSION.to_le_bytes());
            prefix[12..16].copy_from_slice(&forged.to_le_bytes());
            assert_eq!(
                read_tail(&mut &prefix[1..], prefix[0], vec![], |_, _| panic!(
                    "Forged lengths cannot allocate pixels"
                ))
                .unwrap_err()
                .kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
    fn wire(header: &serde_json::Value, payload: &[u8]) -> Vec<u8> {
        let header = serde_json::to_vec(header).unwrap();
        let mut prefix = [0_u8; PREFIX];
        prefix[..4].copy_from_slice(&MAGIC);
        prefix[4..6].copy_from_slice(&VERSION.to_le_bytes());
        prefix[8..12].copy_from_slice(&(header.len() as u32).to_le_bytes());
        prefix[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        [prefix.as_slice(), header.as_slice(), payload].concat()
    }
    #[test]
    fn smaller_control_frames_are_rejected_before_body_allocation() {
        let bytes = wire(&serde_json::json!({"op":"header"}), b"secret");
        for limits in [(4, 4096, 0), (128, 0, 0)] {
            let mut input = &bytes[PREFIX..];
            let error = read_limited(
                &mut input,
                bytes[..PREFIX].try_into().unwrap(),
                vec![],
                |_, _, _| panic!("allocation before validation"),
                limits,
            )
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(input.len(), bytes.len() - PREFIX);
        }
    }

    #[test]
    fn framed_binary_boundaries_recycle_pixels_and_preserve_the_next_header() {
        let one = wire(
            &serde_json::json!({"event":"frame_raw","byte_len":4}),
            &[0, 10, 0, 255],
        );
        let two = wire(&serde_json::json!({"event":"gpu_busy"}), &[]);
        let mut input = std::io::Cursor::new([one, two].concat());
        let mut recycled = Vec::with_capacity(16);
        recycled.resize(2, 99);
        let address = recycled.as_ptr();
        let mut first = [0];
        input.read_exact(&mut first).unwrap();
        let packet = read_tail(&mut input, first[0], vec![], |header, length| {
            assert_eq!(header["event"], "frame_raw");
            assert_eq!(length, 4);
            Some(recycled)
        })
        .unwrap();
        assert_eq!(packet.payload.as_ptr(), address);
        assert_eq!(packet.payload, [0, 10, 0, 255]);
        input.read_exact(&mut first).unwrap();
        let packet = read_tail(&mut input, first[0], vec![], |_, _| None).unwrap();
        assert_eq!(packet.header["event"], "gpu_busy");
        assert!(packet.payload.is_empty());
        assert_eq!(input.position() as usize, input.get_ref().len());
    }
    #[test]
    fn malformed_metadata_and_descriptor_counts_close_received_ownership() {
        let mut bytes = wire(&serde_json::json!({"event":"frame_raw"}), &[1, 2, 3, 4]);
        bytes[6..8].copy_from_slice(&1_u16.to_le_bytes());
        assert!(read_tail(&mut &bytes[1..], bytes[0], vec![], |_, _| panic!(
            "Descriptor mismatch must precede allocation"
        ))
        .is_err());
        let path =
            std::env::temp_dir().join(format!("genez-channel-error-fd-{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let target = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
        let bytes = wire(&serde_json::json!({"event":"frame_raw"}), &[]);
        assert!(read_tail(&mut &bytes[1..], bytes[0], vec![file.into()], |_, _| None).is_err());
        assert!(
            !std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| std::fs::read_link(entry.path()).ok().as_ref() == Some(&target)),
            "A descriptor count error must close the transferred OwnedFd"
        );
        let mut bytes = wire(&serde_json::json!({"event":"frame_raw"}), &[]);
        bytes[PREFIX] = b'!';
        assert!(read_tail(&mut &bytes[1..], bytes[0], vec![], |_, _| panic!(
            "Invalid JSON must precede pixel allocation"
        ))
        .is_err());
        let bytes = wire(&serde_json::json!({"event":"frame_raw"}), &[1, 2, 3, 4]);
        assert_eq!(
            read_tail(&mut &bytes[1..bytes.len() - 1], bytes[0], vec![], |_, _| {
                None
            })
            .unwrap_err()
            .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
    #[test]
    #[ignore = "requires an execution environment permitting Unix socketpair and SCM_RIGHTS"]
    fn truncated_ancillary_rights_are_rejected_without_leaking_descriptors() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "genez-channel-fd-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let target = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
        let count = || {
            std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| std::fs::read_link(entry.path()).ok().as_ref() == Some(&target))
                .count()
        };
        let owned: Vec<OwnedFd> = (0..9).map(|_| file.try_clone().unwrap().into()).collect();
        let baseline = count();
        let (left, right) = Channel::pair().unwrap();
        left.send_segments([b"G", b"", b""], &owned, &mut [0; 32])
            .unwrap();
        assert_eq!(right.recv().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            count(),
            baseline,
            "Delivered and truncated SCM_RIGHTS descriptors must all close"
        );
    }

    #[test]
    fn inline_metadata_uses_the_stack_and_large_headers_have_a_hard_limit() {
        for n in [
            2,
            INLINE_HEADER - 1,
            INLINE_HEADER,
            INLINE_HEADER + 1,
            MAX_HEADER,
        ] {
            let value = serde_json::Value::String("a".repeat(n - 2));
            let mut inline = [0; INLINE_HEADER];
            let encoded = encode_header(&value, &mut inline).unwrap();
            assert_eq!(matches!(encoded, Cow::Borrowed(_)), n <= INLINE_HEADER);
            assert_eq!(encoded.as_ref(), serde_json::to_vec(&value).unwrap());
            let bytes = wire(&value, &[]);
            let packet = read_tail(&mut &bytes[1..], bytes[0], vec![], |_, _| None).unwrap();
            assert_eq!(packet.header, value);
        }
        let too_large = serde_json::Value::String("a".repeat(MAX_HEADER - 1));
        assert_eq!(
            encode_header(&too_large, &mut [0; INLINE_HEADER])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn rejected_envelope_never_reads_the_claimed_pixel_body() {
        let mut bytes = wire(&serde_json::json!({"event":"gpu_busy"}), b"unread");
        bytes[12..16].copy_from_slice(&(MAX_PAYLOAD as u32).to_le_bytes());
        let mut input = &bytes[PREFIX..];
        let error = read_limited(
            &mut input,
            bytes[..PREFIX].try_into().unwrap(),
            vec![],
            |header, size, rights| {
                assert_eq!(header["event"], "gpu_busy");
                assert_eq!(size, MAX_PAYLOAD);
                assert!(rights.is_empty());
                Err(invalid("GPU messages cannot contain pixels"))
            },
            (4096, MAX_PAYLOAD, 1),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(input, b"unread");
    }

    #[test]
    fn a_short_send_resumes_at_every_possible_boundary() {
        for payload in [&b""[..], &b"\0\npixels"[..]] {
            let parts = [&b"GZIM prefix"[..], &b"{}"[..], payload];
            let frame = parts.concat();
            for sent in 1..=frame.len() {
                let mut bytes = frame[..sent].to_vec();
                finish_short_write(&mut bytes, parts, sent).unwrap();
                assert_eq!(bytes, frame);
            }
        }
    }

    #[test]
    #[ignore = "requires Unix socketpair and SCM_RIGHTS"]
    fn one_byte_legacy_writes_and_vectored_writes_can_alternate() {
        let (left, right) = Channel::pair().unwrap();
        let marker = File::open("/dev/null").unwrap();
        let meta = serde_json::json!({"event":"gpu_frame"});
        let mut old = wire(&meta, b"abc");
        old[6..8].copy_from_slice(&1u16.to_le_bytes());
        left.send_segments(
            [&old[..1], b"", b""],
            &[marker.as_fd()],
            &mut [0; CONTROL_WORDS],
        )
        .unwrap();
        (&left.socket).write_all(&old[1..]).unwrap();
        left.send_parts(&meta, b"def", &[marker.as_fd()]).unwrap();
        let packet = right.recv().unwrap();
        assert_eq!(packet.payload, b"abc");
        assert_eq!(packet.fds.len(), 1);
        // Emulate an old receiver reading only the first byte with recvmsg.
        let mut first = [0u8];
        let mut control = [0usize; CONTROL_WORDS];
        // SAFETY: valid one-byte iovec and aligned control storage, with one
        // known SCM_RIGHTS descriptor sent by the other end of this pair.
        let fd = unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            let mut vector = libc::iovec {
                iov_base: first.as_mut_ptr().cast(),
                iov_len: 1,
            };
            msg.msg_iov = &mut vector;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = CONTROL_BYTES;
            assert_eq!(
                libc::recvmsg(right.socket.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC),
                1
            );
            let item = libc::CMSG_FIRSTHDR(&msg);
            assert!(!item.is_null());
            assert_eq!((*item).cmsg_type, libc::SCM_RIGHTS);
            assert_eq!((*item).cmsg_len, libc::CMSG_LEN(4) as usize);
            OwnedFd::from_raw_fd(libc::CMSG_DATA(item).cast::<i32>().read())
        };
        let packet = read_tail(&mut &right.socket, first[0], vec![fd], |_, _| None).unwrap();
        assert_eq!(packet.payload, b"def");
        assert_eq!(packet.header, meta);
    }

    #[test]
    #[ignore = "requires Unix socketpair and SCM_RIGHTS"]
    fn rejected_packet_closes_the_desynchronized_stream() {
        let (left, right) = Channel::pair().unwrap();
        left.send_parts(&serde_json::json!({"event":"bad"}), b"garbage", &[])
            .unwrap();
        let error = right
            .recv_checked(64, 8, 0, |_, _, _| Err(invalid("rejected")))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(left
            .send_parts(&serde_json::json!({"event":"retry"}), &[], &[])
            .is_err());
    }
}
