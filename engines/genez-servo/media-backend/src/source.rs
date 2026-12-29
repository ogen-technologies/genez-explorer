#![forbid(unsafe_code)]
//! Seekable encoded bytes, held only by an anonymous in-memory file.
//! A per-process quota includes all concurrent players and decoders.
use crate::ffi::SourceAction;
use rustix::fs::{memfd_create, MemfdFlags};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Condvar, Mutex,
};
use std::time::Duration;

static RETAINED: AtomicU64 = AtomicU64::new(0);
const PROCESS_LIMIT: u64 = 256 * 1024 * 1024;
pub const MEDIA_LIMIT: u64 = 128 * 1024 * 1024;
struct State {
    file: File,
    length: u64,
    cursor: u64,
    ended: bool,
}
impl Drop for State {
    fn drop(&mut self) {
        RETAINED.fetch_sub(self.length, Ordering::Relaxed);
    }
}
pub struct Source {
    state: Mutex<State>,
    changed: Condvar,
    cancelled: AtomicBool,
    interrupted: AtomicBool,
}
impl Source {
    pub fn new() -> io::Result<Self> {
        let file = File::from(memfd_create("genez-media", MemfdFlags::CLOEXEC)?);
        Ok(Self {
            state: Mutex::new(State {
                file,
                length: 0,
                cursor: 0,
                ended: false,
            }),
            changed: Condvar::new(),
            cancelled: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
        })
    }
    pub fn append(&self, bytes: &[u8]) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let length = state
            .length
            .checked_add(bytes.len() as u64)
            .ok_or("Media resource too large")?;
        if length > MEDIA_LIMIT {
            return Err("Encoded media exceeds the 128 MiB per-resource limit".into());
        }
        let n = bytes.len() as u64;
        let mut size = RETAINED.load(Ordering::Relaxed);
        loop {
            let next = size
                .checked_add(n)
                .filter(|total| *total <= PROCESS_LIMIT)
                .ok_or("Encoded media exceeds the page budget")?;
            match RETAINED.compare_exchange_weak(size, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(observed) => size = observed,
            }
        }
        if let Err(error) = state.file.write_all_at(bytes, state.length) {
            RETAINED.fetch_sub(n, Ordering::Relaxed);
            let _ = state.file.set_len(state.length);
            return Err(error.to_string());
        }
        state.length = length;
        self.changed.notify_all();
        Ok(())
    }
    pub fn finish(&self) {
        self.state.lock().unwrap().ended = true;
        self.changed.notify_all();
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.changed.notify_all();
    }
    pub fn interrupt(&self) {
        self.interrupted.store(true, Ordering::Release);
        self.changed.notify_all();
    }
    pub fn resume(&self) {
        self.interrupted.store(false, Ordering::Release);
    }
    pub fn seek(&self, offset: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        if offset > MEDIA_LIMIT || (state.ended && offset > state.length) {
            return false;
        }
        state.cursor = offset;
        self.interrupted.store(false, Ordering::Release);
        self.changed.notify_all();
        true
    }
    pub fn read(&self, requested: u32) -> SourceAction {
        let mut state = self.state.lock().unwrap();
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return SourceAction::End;
            }
            if self.interrupted.load(Ordering::Acquire) {
                return SourceAction::Wake;
            }
            if state.cursor < state.length {
                let count = (state.length - state.cursor)
                    .min(u64::from(requested).clamp(4096, 65536))
                    as usize;
                let mut bytes = vec![0; count];
                if state.file.read_exact_at(&mut bytes, state.cursor).is_err() {
                    return SourceAction::End;
                }
                state.cursor += count as u64;
                return SourceAction::Data(bytes);
            }
            if state.ended {
                return SourceAction::End;
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap()
                .0;
        }
    }
    pub fn length(&self) -> u64 {
        self.state.lock().unwrap().length
    }
    pub fn ended(&self) -> bool {
        self.state.lock().unwrap().ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn anonymous_spool_supports_real_rewind_and_cancellation() {
        let source = Arc::new(Source::new().unwrap());
        source.append(b"abcdef").unwrap();
        assert!(matches!(source.read(4096), SourceAction::Data(bytes) if bytes == b"abcdef"));
        assert!(source.seek(2));
        assert!(matches!(source.read(4096), SourceAction::Data(bytes) if bytes == b"cdef"));
        let reader = source.clone();
        let waiting = std::thread::spawn(move || reader.read(4096));
        source.cancel();
        assert!(matches!(waiting.join().unwrap(), SourceAction::End));
        let link = std::fs::read_link(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&source.state.lock().unwrap().file)
        ))
        .unwrap();
        assert!(
            link.to_string_lossy().starts_with("/memfd:genez-media"),
            "{link:?}"
        );
    }
}
