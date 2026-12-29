//! Independent pools for HTTP brokerage and native connection establishment.
//! The reader never waits for network I/O. Each generation gets one turn.
use genez_application::SessionKey;
use genez_worker::BROKER_SLOTS;
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
};

type Job = Box<dyn FnOnce() + Send>;
type Turns = VecDeque<(SessionKey, VecDeque<Job>)>;

#[derive(Default)]
struct Queue {
    turns: Turns,
    closed: bool,
}

impl Queue {
    fn push(&mut self, key: SessionKey, job: Job, limit: usize) -> bool {
        if self.closed {
            return false;
        }
        if let Some((_, jobs)) = self.turns.iter_mut().find(|(k, _)| *k == key) {
            if jobs.len() >= limit {
                return false;
            }
            jobs.push_back(job);
        } else {
            self.turns.push_back((key, VecDeque::from([job])));
        }
        true
    }

    fn next(&mut self) -> Option<Job> {
        let (key, mut jobs) = self.turns.pop_front()?;
        let job = jobs.pop_front();
        if !jobs.is_empty() {
            self.turns.push_back((key, jobs));
        }
        job
    }
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

impl Shared {
    fn run(&self) {
        loop {
            let job = {
                let Ok(queue) = self.queue.lock() else { return };
                let Ok(mut queue) = self
                    .ready
                    .wait_while(queue, |q| !q.closed && q.turns.is_empty())
                else {
                    return;
                };
                if queue.closed {
                    return;
                }
                queue.next()
            };
            if let Some(job) = job {
                job();
            }
        }
    }
}

struct Workers(Arc<Shared>);

impl Workers {
    fn start(count: usize) -> std::io::Result<Self> {
        let pool = Self(Arc::default());
        for _ in 0..count {
            let state = pool.0.clone();
            thread::Builder::new()
                .name("genez-servo-network".into())
                .spawn(move || state.run())?;
        }
        Ok(pool)
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        if let Ok(mut queue) = self.0.queue.lock() {
            queue.closed = true;
            queue.turns.clear();
        }
        self.0.ready.notify_all();
    }
}

/// Dropping a registration discards queued work for that generation.
#[derive(Default)]
pub(crate) struct NetworkPool<const THREADS: usize, const QUEUED: usize>(
    OnceLock<std::io::Result<Workers>>,
);
pub(crate) type BrokerPool = NetworkPool<BROKER_SLOTS, BROKER_SLOTS>;
// The engine's private site channel permits at most 64 outstanding requests.
// Share the connector threads across tabs without competing with filtered HTTP.
pub(crate) type ConnectionPool = NetworkPool<16, 64>;

pub(crate) struct Registration {
    shared: Arc<Shared>,
    key: SessionKey,
    limit: usize,
}

impl<const THREADS: usize, const QUEUED: usize> NetworkPool<THREADS, QUEUED> {
    pub fn register(&self, key: SessionKey) -> Result<Registration, String> {
        let workers = self
            .0
            .get_or_init(|| Workers::start(THREADS))
            .as_ref()
            .map_err(|_| "Courtier réseau Servo indisponible.")?;
        Ok(Registration {
            shared: workers.0.clone(),
            key,
            limit: QUEUED,
        })
    }
}

impl Registration {
    pub fn submit(&self, job: impl FnOnce() + Send + 'static) -> bool {
        let queued = self
            .shared
            .queue
            .lock()
            .is_ok_and(|mut q| q.push(self.key, Box::new(job), self.limit));
        if queued {
            self.shared.ready.notify_one();
        }
        queued
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut queue) = self.shared.queue.lock() {
            queue.turns.retain(|(k, _)| *k != self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn a_full_connection_queue_does_not_block_replacement_or_run_cancelled_jobs() {
        let pool = NetworkPool::<1, 64>::default();
        let register = |generation| pool.register(SessionKey { tab: 1, generation }).unwrap();
        let stale = register(1);
        let (events, rx) = mpsc::channel();
        let (release, latch) = mpsc::channel();
        let running = events.clone();
        let timeout = Duration::from_secs(3);
        assert!(stale.submit(move || {
            running.send("started").unwrap();
            let _ = latch.recv_timeout(timeout);
        }));
        assert_eq!(rx.recv_timeout(timeout).unwrap(), "started");
        for _ in 0..64 {
            let old = events.clone();
            assert!(stale.submit(move || old.send("stale").unwrap()));
        }
        assert!(!stale.submit(|| panic!("accepted overflow")));
        let next = register(2);
        assert!(next.submit(move || events.send("new").unwrap()));
        drop(stale);
        release.send(()).unwrap();
        assert_eq!(rx.recv_timeout(timeout).unwrap(), "new");
    }

    #[test]
    fn bounded_fair_queue_and_generation_cancellation() {
        let shared = Arc::new(Shared::default());
        let registration = |tab, generation| Registration {
            key: SessionKey { tab, generation },
            shared: shared.clone(),
            limit: BROKER_SLOTS,
        };
        let a = registration(1, 1);
        let b = registration(2, 1);
        let stale = registration(1, 0);
        let log = Arc::new(Mutex::new(Vec::new()));
        for r in [&a, &stale, &b] {
            for _ in 0..BROKER_SLOTS {
                let log = log.clone();
                let key = r.key;
                assert!(r.submit(move || log.lock().unwrap().push(key)));
            }
            assert!(!r.submit(|| panic!()));
        }
        drop(stale);
        while let Some(job) = shared.queue.lock().unwrap().next() {
            job();
        }
        assert_eq!(*log.lock().unwrap(), [a.key, b.key].repeat(BROKER_SLOTS));
    }
}
