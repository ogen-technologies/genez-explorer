//! One bounded readiness thread per native window. It polls duplicates only,
//! so the owner can still forward the original sync file on cancellation.
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::mpsc::{self, SyncSender},
    time::{Duration, Instant},
};

const LIMIT: usize = 6;
struct Request {
    fd: OwnedFd,
    deadline: Instant,
}

pub struct FenceWatch {
    sender: SyncSender<Request>,
    interrupt: UnixStream,
}

impl FenceWatch {
    pub fn new(wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Request>(LIMIT);
        let (interrupt, mut control) = UnixStream::pair()?;
        interrupt.set_nonblocking(true)?;
        control.set_nonblocking(true)?;
        std::thread::Builder::new()
            .name("genez-sync-file".into())
            .spawn(move || {
                let mut active = Vec::with_capacity(LIMIT);
                let mut fds = Vec::with_capacity(LIMIT + 1);
                let entry = |fd| libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                loop {
                    fds.clear();
                    fds.push(entry(control.as_raw_fd()));
                    let mut timeout = -1;
                    let now = Instant::now();
                    for request in &active {
                        let request: &Request = request;
                        fds.push(entry(request.fd.as_raw_fd()));
                        let millis = request
                            .deadline
                            .saturating_duration_since(now)
                            .as_millis()
                            .min(2000) as i32;
                        if timeout < 0 || timeout > millis {
                            timeout = millis.max(1);
                        }
                    }
                    // SAFETY: every pollfd is initialized, its owner outlives poll,
                    // and this thread has exclusive access to the whole slice.
                    let count =
                        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
                    if count < 0 {
                        if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        wake();
                        return;
                    }
                    let now = Instant::now();
                    let mut notify = false;
                    for index in (0..active.len()).rev() {
                        if fds[index + 1].revents != 0 || now >= active[index].deadline {
                            active.swap_remove(index);
                            notify = true;
                        }
                    }
                    if fds[0].revents != 0 {
                        match control.read(&mut [0; 64]) {
                            Ok(0) => return,
                            Err(err) if err.kind() != io::ErrorKind::WouldBlock => return,
                            _ => {}
                        }
                        while let Ok(request) = receiver.try_recv() {
                            if active.len() == LIMIT {
                                // Only the newest pending acquire of each tab is useful.
                                active.remove(0);
                                notify = true;
                            }
                            active.push(request);
                        }
                    }
                    if notify {
                        wake();
                    }
                }
            })?;
        Ok(Self { sender, interrupt })
    }

    pub fn watch(&self, fd: BorrowedFd<'_>, timeout: Duration) -> io::Result<()> {
        let fd = fd.try_clone_to_owned()?;
        let deadline = Instant::now() + timeout.min(Duration::from_secs(2));
        self.sender
            .try_send(Request { fd, deadline })
            .map_err(|_| io::Error::other("GPU watch queue unavailable"))?;
        match (&self.interrupt).write(&[1]) {
            Ok(_) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    #[test]
    fn wake_on_signal_and_deadline_without_consuming_the_original() {
        let (tx, rx) = mpsc::channel();
        let watcher = FenceWatch::new(move || {
            let _ = tx.send(());
        })
        .unwrap();
        let (mut original, mut other) = UnixStream::pair().unwrap();
        watcher
            .watch(original.as_fd(), Duration::from_secs(1))
            .unwrap();
        other.write_all(&[5]).unwrap();
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut bytes = [0];
        original.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, [5]);
        watcher
            .watch(original.as_fd(), Duration::from_millis(10))
            .unwrap();
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(!crate::fence_ready(original.as_fd()).unwrap());
    }
}
