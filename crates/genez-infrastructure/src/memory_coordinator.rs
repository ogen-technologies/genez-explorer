//! Admission decisions run on cached counters only. No UI thread reads procfs.
use genez_application::{ResourceUsage, SessionKey};
use std::{
    collections::HashMap,
    path::Path,
    sync::{mpsc, Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

const MIB: u64 = 1024 * 1024;
const INITIAL: usize = 4;
pub(crate) const BACKGROUND_DETAIL: Duration = Duration::from_secs(30);
#[derive(Default, Copy, Clone)]
pub(crate) struct Sample {
    pub rss: u64,
    pub pss: Option<u64>,
}

impl Sample {
    fn admission_cost(self) -> u64 {
        // Count shared mappings in full when proportional data isn't available.
        self.pss.unwrap_or(self.rss)
    }
}
#[derive(Default)]
struct State {
    pages: HashMap<u32, Slot>,
    host: Option<Sample>,
    last: Option<Instant>,
    limit: usize,
    pressure: bool,
    last_present: Option<Instant>,
    interval: Option<f32>,
    pending: Option<(SessionKey, u64, Instant)>,
    input: Option<(Instant, f32)>,
}
#[derive(Default)]
struct Slot {
    lifetime: Arc<()>,
    sample: Option<Sample>,
    last_detail: Option<(Instant, Sample)>,
}

impl Slot {
    // Only the analysis panel can use a recent proportional value. Admission
    // and the hard memory limit always use fresh counters.
    fn displayed_pss(&self, now: Instant) -> Option<u64> {
        let current = self.sample?;
        current.pss.or_else(|| {
            let (time, previous) = self.last_detail?;
            if now.saturating_duration_since(time) > BACKGROUND_DETAIL + Duration::from_secs(4)
                || previous.rss.abs_diff(current.rss) > 8 * MIB
            {
                return None;
            }
            previous.pss
        })
    }
}

type Job = Box<dyn FnOnce() + Send>;
#[derive(Default)]
pub(crate) struct MemoryCoordinator {
    state: Mutex<State>,
    sampler: OnceLock<Option<mpsc::SyncSender<Job>>>,
}
pub(crate) struct Registered {
    memory: Arc<MemoryCoordinator>,
    pid: u32,
    lifetime: Weak<()>,
}
impl Drop for Registered {
    fn drop(&mut self) {
        if let Ok(mut state) = self.memory.state.lock() {
            if self.lifetime.strong_count() == 0 {
                return;
            }
            state.pages.remove(&self.pid);
            if state.pages.is_empty() {
                *state = State::default();
            }
        }
    }
}
impl MemoryCoordinator {
    pub fn register(self: &Arc<Self>, pid: u32) -> Registered {
        let slot = Slot::default();
        let lifetime = Arc::downgrade(&slot.lifetime);
        if let Ok(mut state) = self.state.lock() {
            state.pages.insert(pid, slot);
        }
        Registered {
            memory: self.clone(),
            pid,
            lifetime,
        }
    }
    pub fn note_input(&self, key: SessionKey, revision: u64, now: Instant) {
        if let Ok(mut s) = self.state.try_lock() {
            if !s.pending.is_some_and(|(previous, _, t)| {
                previous == key && now.saturating_duration_since(t) < Duration::from_secs(1)
            }) {
                s.pending = Some((key, revision, now));
            }
        }
    }
    pub fn presented(&self, key: SessionKey, revision: u64, now: Instant) {
        if let Ok(mut s) = self.state.try_lock() {
            if let Some(last) = s.last_present.replace(now) {
                let secs = now.saturating_duration_since(last).as_secs_f32();
                s.interval = if (0.002..0.2).contains(&secs) {
                    Some(s.interval.map_or(secs, |prev| prev * 0.85 + secs * 0.15))
                } else {
                    None
                };
            }
            if let Some((origin, before, at)) = s.pending {
                if origin == key && revision > before {
                    s.pending = None;
                    let latency = now.saturating_duration_since(at);
                    if latency < Duration::from_secs(1) {
                        s.input = Some((now, latency.as_secs_f32() * 1000.));
                    }
                }
            }
        }
    }
    pub fn snapshot(&self, desktop: bool) -> ResourceUsage {
        let mut u = ResourceUsage {
            limit: INITIAL,
            ..Default::default()
        };
        if !desktop {
            return u;
        }
        let Ok(s) = self.state.lock() else { return u };
        if s.last_present
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            u.submitted_hz = s.interval.map(|i| 1. / i);
        }
        u.input_to_swap_ms = s
            .input
            .filter(|(t, _)| t.elapsed() < Duration::from_secs(10))
            .map(|(_, ms)| ms);
        if s.pressure {
            u.pressure = true;
            u.limit = s.pages.len().max(1);
        }
        if s.last.is_none_or(|t| t.elapsed() > Duration::from_secs(6)) {
            return u;
        }
        u.limit = s.limit.max(1);
        u.pressure = s.pressure;
        if let Some(host) = s.host {
            if s.pages.values().all(|slot| slot.sample.is_some()) {
                u.resident = Some(
                    host.rss
                        + s.pages
                            .values()
                            .filter_map(|slot| slot.sample)
                            .map(|p| p.rss)
                            .sum::<u64>(),
                );
                u.proportional = host.pss.and_then(|initial| {
                    let now = Instant::now();
                    s.pages.values().try_fold(initial, |sum, slot| {
                        sum.checked_add(slot.displayed_pss(now)?)
                    })
                });
            }
        }
        u
    }
    pub fn sample_bytes(&self, pid: u32) -> Option<[Sample; 2]> {
        let state = self.state.lock().ok()?;
        let page = state.pages.get(&pid)?.sample?;
        let host = state.host?;
        Some([page, host])
    }
    fn refresh(
        &self,
        now: Instant,
        pid: u32,
        lifetime: &Weak<()>,
        page: Option<Sample>,
    ) -> Option<bool> {
        let mut state = self.state.lock().ok()?;
        // Never apply an old /proc read to a new process with the same PID.
        let slot = state.pages.get_mut(&pid)?;
        if !lifetime.ptr_eq(&Arc::downgrade(&slot.lifetime)) {
            return None;
        }
        slot.sample = page;
        if let Some(full) = page.filter(|sample| sample.pss.is_some()) {
            slot.last_detail = Some((now, full));
        }
        if state
            .last
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(1500))
        {
            return Some(state.pressure);
        }
        drop(state);
        let host = read_sample(std::process::id(), None, true);
        let available = headroom();
        let mut s = self.state.lock().ok()?;
        if lifetime.strong_count() == 0 {
            return None;
        }
        s.last = Some(now);
        s.host = host;
        let size = s
            .pages
            .values()
            .filter_map(|slot| slot.sample)
            .map(Sample::admission_cost)
            .max()
            .unwrap_or_default();
        let good = host.is_some() && s.pages.values().all(|slot| slot.sample.is_some());
        let (limit, pressure) = admit(s.pages.len(), size, available.filter(|_| good), s.pressure);
        s.limit = limit;
        s.pressure = pressure;
        Some(pressure)
    }
}

impl Registered {
    /// One sampler per coordinator. The page actor keeps its inexpensive RSS
    /// watchdog, while smaps_rollup and cgroup scans run off the frame path.
    pub fn sample(
        &self,
        rss: Option<u64>,
        detailed: bool,
        complete: impl FnOnce(&MemoryCoordinator, u32, bool) + Send + 'static,
    ) {
        let pid = self.pid;
        let memory = Arc::downgrade(&self.memory);
        let lifetime = self.lifetime.clone();
        let job: Job = Box::new(move || {
            if lifetime.strong_count() == 0 {
                return;
            }
            let Some(memory) = memory.upgrade() else {
                return;
            };
            let page = read_sample(pid, rss, detailed);
            if let Some(pressure) = memory.refresh(Instant::now(), pid, &lifetime, page) {
                complete(&memory, pid, pressure);
            }
        });
        let sender = self.memory.sampler.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Job>(crate::pages::MAX_PAGES);
            std::thread::Builder::new()
                .name("genez-memory".into())
                .spawn(move || {
                    for work in rx {
                        work();
                    }
                })
                .ok()
                .map(|_| tx)
        });
        match sender {
            Some(tx) => match tx.try_send(job) {
                // A pending round already fills the bounded queue. Keep
                // the current pressure state until the next sample.
                Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
                Err(mpsc::TrySendError::Disconnected(work)) => work(),
            },
            None => job(),
        }
    }
}

fn admit(count: usize, cost: u64, available: Option<(u64, u64)>, pressured: bool) -> (usize, bool) {
    let Some((total, free)) = available else {
        // A missing rollup during a worker transition must not clear a pressure alarm.
        return if pressured {
            (count.max(1), true)
        } else {
            (INITIAL, false)
        };
    };
    let reserve = (total / 8).clamp(512 * MIB, 2048 * MIB);
    let cost = cost.saturating_add(cost / 4).clamp(512 * MIB, 1536 * MIB);
    let pressure = free < reserve + if pressured { cost } else { 0 };
    if pressure {
        return (count.max(1), true);
    }
    if free < reserve + cost {
        return (count.max(1), false);
    }
    // Admit only one new page per sample above the base capacity.
    let afford = ((free - reserve) / cost).min(8) as usize;
    (
        (count + afford)
            .min(INITIAL.max(count + 1))
            .min(crate::pages::MAX_PAGES),
        false,
    )
}
fn kib(data: &str, key: &str) -> Option<u64> {
    data.lines()
        .find_map(|line| {
            line.strip_prefix(key)?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })?
        .checked_mul(1024)
}
fn read_sample(pid: u32, rss: Option<u64>, detailed: bool) -> Option<Sample> {
    // Even on a background thread smaps_rollup walks VMAs under the process
    // memory lock. Use the cheap resident counter while frames are in flight.
    let detailed = detailed && !crate::gpu_presentation::recently_presenting();
    if let (false, Some(rss)) = (detailed, rss) {
        return Some(Sample { rss, pss: None });
    }
    sample_from(detailed, |name| {
        std::fs::read_to_string(format!("/proc/{pid}/{name}")).ok()
    })
}

fn sample_from(detailed: bool, read: impl Fn(&str) -> Option<String>) -> Option<Sample> {
    if detailed {
        if let Some(sample) = read("smaps_rollup").and_then(|s| {
            Some(Sample {
                rss: kib(&s, "Rss:")?,
                pss: Some(kib(&s, "Pss:")?),
            })
        }) {
            return Some(sample);
        }
    }
    Some(Sample {
        rss: kib(&read("status")?, "VmRSS:")?,
        pss: None,
    })
}
fn headroom() -> Option<(u64, u64)> {
    let s = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total = kib(&s, "MemTotal:")?;
    let mut free = kib(&s, "MemAvailable:")?;
    let base = Path::new("/sys/fs/cgroup");
    if base.join("cgroup.controllers").exists() {
        let membership = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let rel = membership.lines().find_map(|l| l.strip_prefix("0::/"))?;
        if Path::new(rel)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        let dir = base.join(rel);
        for parent in dir.ancestors().take_while(|d| *d != base) {
            let limit = std::fs::read_to_string(parent.join("memory.max")).ok()?;
            if limit.trim() == "max" {
                continue;
            }
            let cap: u64 = limit.trim().parse().ok()?;
            let current: u64 = std::fs::read_to_string(parent.join("memory.current"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            total = total.min(cap);
            free = free.min(cap.saturating_sub(current));
        }
    }
    Some((total, free))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pressure_never_evicts_and_hysteresis_protects_resume() {
        let m = |free: u64| Some((8192 * MIB, free * MIB));
        assert_eq!(admit(4, 0, None, false), (4, false));
        assert_eq!(admit(2, 0, None, true), (2, true));
        assert_eq!(admit(4, 0, m(6000), false), (5, false));
        assert_eq!(admit(8, 0, m(6000), false), (8, false));
        assert_eq!(admit(6, 0, m(700), false), (6, true));
        assert_eq!(admit(6, 0, m(1350), true), (6, true));
        assert_eq!(admit(6, 0, m(2000), true), (7, false));
    }
    #[test]
    fn replacement_process_ignores_queued_samples_and_old_registration() {
        let m = Arc::new(MemoryCoordinator::default());
        let id = std::process::id();
        let old = m.register(id);
        let new = m.register(id);
        assert_eq!(m.refresh(Instant::now(), id, &old.lifetime, None), None);
        drop(old);
        assert_eq!(m.state.lock().unwrap().pages.len(), 1);
        let (tx, rx) = mpsc::channel();
        new.sample(None, true, move |_, pid, _| {
            tx.send((pid, std::thread::current().id())).unwrap();
        });
        let (pid, thread) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(pid, id);
        assert_ne!(thread, std::thread::current().id());
        drop(new);
        assert!(m.state.lock().unwrap().pages.is_empty());
    }

    #[test]
    fn a_saturated_sampler_never_blocks_the_actor_or_keeps_the_coordinator_alive() {
        let m = Arc::new(MemoryCoordinator::default());
        let observer = Arc::downgrade(&m);
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        assert!(m.sampler.set(Some(tx)).is_ok());
        let slot = m.register(std::process::id());
        slot.sample(None, true, |_, _, _| panic!("stale task"));
        slot.sample(None, true, |_, _, _| panic!("queue grew"));
        drop(slot);
        drop(m);
        assert!(observer.upgrade().is_none());
        rx.try_recv().unwrap()();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn monitors_sum_the_host_only_once_and_release_departed_processes() {
        let m = Arc::new(MemoryCoordinator::default());
        let first = m.register(10);
        let _second = m.register(11);
        {
            let mut s = m.state.lock().unwrap();
            s.last = Some(Instant::now());
            s.host = Some(Sample {
                rss: 3,
                pss: Some(2),
            });
            for p in s.pages.values_mut() {
                p.sample = Some(Sample {
                    rss: 10,
                    pss: Some(6),
                });
            }
        }
        assert_eq!(m.snapshot(true).resident, Some(23));
        drop(first);
        assert_eq!(m.snapshot(true).proportional, Some(8));
        m.state.lock().unwrap().host = Some(Sample { rss: 3, pss: None });
        assert_eq!(m.snapshot(true).resident, Some(13));
        assert_eq!(m.snapshot(true).proportional, None);
    }

    #[test]
    fn a_stable_background_rollup_expires_and_is_never_an_admission_discount() {
        let now = Instant::now();
        let mut slot = Slot {
            sample: Some(Sample {
                rss: 101 * MIB,
                pss: None,
            }),
            last_detail: Some((
                now,
                Sample {
                    rss: 100 * MIB,
                    pss: Some(60 * MIB),
                },
            )),
            ..Slot::default()
        };
        assert_eq!(slot.displayed_pss(now + BACKGROUND_DETAIL), Some(60 * MIB));
        assert_eq!(slot.sample.unwrap().admission_cost(), 101 * MIB);
        assert!(slot.displayed_pss(now + Duration::from_secs(35)).is_none());
        slot.sample.as_mut().unwrap().rss += 10 * MIB;
        assert!(slot.displayed_pss(now).is_none());
    }

    #[test]
    fn active_sampling_skips_rollups_and_uses_resident_bytes_for_admission() {
        let hidden = read_sample(u32::MAX, Some(8192), false).unwrap();
        assert_eq!(hidden.admission_cost(), 8192);
        assert!(hidden.pss.is_none());
        let light = sample_from(false, |name| {
            assert_eq!(name, "status");
            Some("VmRSS: 512 kB".into())
        })
        .unwrap();
        assert_eq!(light.pss, None);
        assert_eq!(light.admission_cost(), 512 * 1024);
        let full = sample_from(true, |name| {
            assert_eq!(name, "smaps_rollup");
            Some("Rss: 512 kB\nPss: 320 kB".into())
        })
        .unwrap();
        assert_eq!(full.admission_cost(), 320 * 1024);
        let denied = sample_from(true, |name| {
            (name == "status").then(|| "VmRSS: 512 kB".into())
        })
        .unwrap();
        assert_eq!(denied.pss, None);
        assert!(sample_from(true, |_| None).is_none());
    }
}

#[test]
fn latency_is_consumed_only_by_a_newer_frame_of_the_same_session() {
    let key = SessionKey {
        tab: 1,
        generation: 1,
    };
    let now = Instant::now();
    let memory = MemoryCoordinator::default();
    memory.note_input(key, 4, now);
    memory.presented(key, 4, now);
    memory.presented(
        SessionKey {
            generation: 2,
            ..key
        },
        5,
        now,
    );
    assert_eq!(memory.snapshot(true).input_to_swap_ms, None);
    memory.presented(key, 5, now + Duration::from_millis(12));
    assert_eq!(memory.snapshot(true).input_to_swap_ms, Some(12.));
}
