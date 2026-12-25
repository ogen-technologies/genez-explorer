//! Per-worker cache eviction. Time advances on the actor's existing health
//! checks. No thread, page script, snapshot or persistence is needed.
use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_secs(300);
const PRESSURED: Duration = Duration::from_secs(60);
const OBSERVE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct IdleTab {
    hidden: Option<Instant>,
    probe: Option<(Instant, u64)>,
    retry: Option<Instant>,
    pending: Option<u64>,
    trimmed: bool,
}

impl IdleTab {
    pub fn hide(&mut self, now: Instant) {
        *self = Self {
            hidden: Some(now),
            ..Self::default()
        };
    }

    pub fn show(&mut self) {
        *self = Self::default();
    }

    /// False also covers unavailable counters. Keep the renderer warm when
    /// there isn't enough evidence to classify a background job as idle.
    pub fn request(
        &mut self,
        now: Instant,
        pressure: bool,
        id: u64,
        ticks: impl FnOnce() -> Option<u64>,
    ) -> bool {
        let Some(hidden) = self.hidden else {
            return false;
        };
        let delay = if pressure { PRESSURED } else { IDLE };
        let due = (hidden + delay).max(self.retry.unwrap_or(hidden));
        if self.trimmed || self.pending.is_some() || now + OBSERVE < due {
            return false;
        }
        if let Some((at, _)) = self.probe {
            if now < due || now.saturating_duration_since(at) < OBSERVE {
                return false;
            }
        }
        let before = self.probe.take();
        let Some(current) = ticks() else {
            self.retry = Some(now + RETRY);
            return false;
        };
        let Some((at, previous)) = before else {
            self.probe = Some((now, current));
            return false;
        };
        // Linux x86_64 /proc uses USER_HZ=100. Allow the worker's own
        // heartbeats, but defer at 2% of one core or more. A suspend or a
        // missed sampling window does not count as evidence of inactivity.
        let elapsed = now.saturating_duration_since(at);
        if elapsed > OBSERVE * 2
            || current
                .checked_sub(previous)
                .is_none_or(|delta| u128::from(delta) * 500 >= elapsed.as_millis())
        {
            self.retry = Some(now + RETRY);
            return false;
        }
        self.pending = Some(id);
        true
    }

    pub fn result(&mut self, now: Instant, id: u64, scheduled: bool) {
        if self.pending != Some(id) {
            return;
        }
        self.pending = None;
        self.trimmed = scheduled;
        if !scheduled {
            self.retry = Some(now + RETRY);
        }
    }
}

pub(super) fn cpu_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    process_ticks(&stat)
}

fn process_ticks(stat: &str) -> Option<u64> {
    // comm can contain spaces and closing parentheses. utime and stime
    // are fields 14 and 15, with state (3) immediately following comm.
    let mut fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace();
    let user: u64 = fields.nth(11)?.parse().ok()?;
    user.checked_add(fields.next()?.parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_trim_per_uninterrupted_hidden_period_and_no_stale_reply() {
        let mut tab = IdleTab::default();
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        assert!(!tab.request(now, true, 1, || panic!()));
        tab.hide(now);
        assert!(!tab.request(at(289), false, 1, || panic!()));
        assert!(!tab.request(at(290), false, 1, || Some(3)));
        assert!(!tab.request(at(299), false, 1, || panic!()));
        assert!(tab.request(at(300), false, 1, || Some(5)));
        assert!(!tab.request(at(302), false, 2, || panic!()));
        tab.show();
        tab.hide(at(303));
        tab.result(at(304), 1, true);
        assert!(!tab.request(at(353), true, 2, || Some(5)));
        assert!(tab.request(at(363), true, 2, || Some(6)));
        tab.result(at(364), 2, true);
        assert!(!tab.request(at(9999), true, 3, || panic!()));
    }

    #[test]
    fn activity_missing_data_and_worker_veto_defer_the_trim() {
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        let mut tab = IdleTab::default();
        tab.hide(now);
        assert!(!tab.request(at(50), true, 2, || None));
        assert!(!tab.request(at(70), true, 2, || Some(1)));
        assert!(!tab.request(at(80), true, 2, || Some(21)));
        assert!(!tab.request(at(100), true, 2, || Some(21)));
        assert!(tab.request(at(110), true, 2, || Some(21)));
        tab.result(at(111), 2, false);
        assert!(!tab.request(at(130), true, 3, || panic!()));
        assert!(!tab.request(at(131), true, 3, || Some(22)));
        assert!(tab.request(at(141), true, 3, || Some(23)));
    }

    #[test]
    fn process_time_includes_all_threads_and_excludes_children() {
        assert_eq!(
            process_ticks("1 (name ) test) S 1 2 3 4 5 6 7 8 9 10 11 12 13"),
            Some(23)
        );
        assert_eq!(process_ticks("1 (?) S"), None);
        assert_eq!(process_ticks(""), None);
    }
}
