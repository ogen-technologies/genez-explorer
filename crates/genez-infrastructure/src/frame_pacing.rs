//! A phase-locked capture budget, independent of rendering duration and pipe
//! latency. At most one capture is in flight in the page actor.
use std::time::{Duration, Instant};

/// One animation request can overlap a capture. The worker cannot queue a
/// second one behind the same slow snapshot. Prefer the latest display tick.
#[derive(Default)]
pub(crate) struct BeginFrameGate {
    last_sent: u64,
    overlap: Option<u64>,
    load: u32,
    stride: u64,
    observations: u8,
}
impl BeginFrameGate {
    pub(crate) fn take(&mut self, latest: u64, credit: bool, capture: Option<u64>) -> Option<u64> {
        if !credit || (capture.is_some() && self.overlap == capture) || !self.due(latest) {
            return None;
        }
        self.overlap = capture;
        self.last_sent = latest;
        Some(latest)
    }

    fn due(&self, sequence: u64) -> bool {
        sequence.saturating_sub(self.last_sent) >= self.stride.max(1)
    }

    pub(crate) fn capture_due(&self, sequence: u64, last: u64) -> bool {
        sequence.saturating_sub(last) >= self.stride.max(1)
    }

    // Average over several captures. Short spikes, including a first shader
    // compilation, must not halve the negotiated refresh rate.
    pub(crate) fn observe(&mut self, elapsed: Duration, rate: u32) {
        if !(24_000..=240_000).contains(&rate) {
            return;
        }
        let periods = (elapsed.as_micros() * u128::from(rate) / 1_000_000).min(6000) as u32;
        self.load = (self.load * 7 + periods) / 8;
        self.observations = self.observations.saturating_add(1);
        if self.observations < 8 {
            return;
        }
        let stride = self.stride.max(1);
        if self.load as u64 > stride * 1000 + 800 {
            self.stride = (stride + 1).min(6);
            self.observations = 0;
        } else if stride > 1 && (self.load as u64) < stride * 1000 - 500 {
            self.stride = stride - 1;
            self.observations = 0;
        }
    }
}

pub(crate) struct FramePacer {
    interval: Duration,
    deadline: Instant,
}

impl FramePacer {
    pub(crate) fn new(now: Instant, refresh_rate_hz: u16) -> Self {
        let hz = if (24..=240).contains(&refresh_rate_hz) {
            refresh_rate_hz
        } else {
            60
        };
        Self {
            interval: Duration::from_nanos(1_000_000_000_u64.div_ceil(u64::from(hz))),
            deadline: now,
        }
    }

    pub(crate) fn remaining(&self, now: Instant) -> Duration {
        self.deadline.saturating_duration_since(now)
    }

    pub(crate) fn capture_started(&mut self, now: Instant) {
        let late = now.saturating_duration_since(self.deadline).as_nanos();
        let remaining = self.interval.as_nanos() - late % self.interval.as_nanos();
        self.deadline = now + Duration::from_nanos(remaining as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_images_coalesce_ticks_without_replaying_a_burst_when_credit_returns() {
        let mut gate = BeginFrameGate::default();
        assert_eq!(gate.take(1, true, None), Some(1));
        assert_eq!(gate.take(2, true, Some(123)), Some(2));
        for sequence in 3..=120 {
            assert_eq!(gate.take(sequence, true, Some(123)), None);
        }
        // Capture has completed, but the UI still owns the pending image.
        for sequence in 121..=240 {
            assert_eq!(gate.take(sequence, false, None), None);
        }
        assert_eq!(gate.take(241, true, None), Some(241));
        assert_eq!(gate.take(241, true, None), None);
        assert_eq!(gate.take(239, true, None), None);
        assert_eq!(gate.take(242, true, None), Some(242));
    }

    #[test]
    fn sustained_overload_skips_slots_and_recovers_without_resizing() {
        let mut gate = BeginFrameGate::default();
        gate.observe(Duration::from_secs(1), 144_000);
        assert!(gate.capture_due(2, 1));
        for _ in 0..32 {
            gate.observe(Duration::from_millis(15), 144_000);
        }
        assert!(!gate.capture_due(2, 1));
        assert!(gate.capture_due(3, 1));
        for _ in 0..32 {
            gate.observe(Duration::from_millis(3), 144_000);
        }
        assert!(gate.capture_due(2, 1));
    }

    #[test]
    fn animation_can_start_from_idle_without_an_existing_dirty_frame() {
        let mut gate = BeginFrameGate::default();
        assert_eq!(gate.take(0, true, None), None);
        // No image request is needed before the refresh callback can run rAF.
        assert_eq!(gate.take(300, true, None), Some(300));
        assert_eq!(gate.take(301, true, None), Some(301));
    }

    #[test]
    fn late_capture_keeps_its_phase_instead_of_accumulating_pipe_latency() {
        let now = Instant::now();
        let mut pacer = FramePacer::new(now, 60);
        let interval = pacer.interval;
        assert!(pacer.remaining(now).is_zero());
        pacer.capture_started(now + Duration::from_millis(2));
        assert_eq!(pacer.deadline, now + interval);
        pacer.capture_started(now + interval + Duration::from_millis(3));
        assert_eq!(pacer.deadline, now + interval * 2);
        pacer.capture_started(now + interval * 9 + Duration::from_millis(5));
        assert_eq!(pacer.deadline, now + interval * 10);
        assert!(!pacer
            .remaining(now + interval * 9 + Duration::from_millis(5))
            .is_zero());
    }

    #[test]
    fn capture_budget_follows_negotiated_refresh_and_bounds_invalid_values() {
        let now = Instant::now();
        for hz in [24, 60, 90, 120, 144, 165, 240] {
            let mut pacer = FramePacer::new(now, hz);
            pacer.capture_started(now);
            assert_eq!(
                pacer.remaining(now).as_nanos(),
                u128::from(1_000_000_000_u64.div_ceil(u64::from(hz)))
            );
        }
        for invalid in [0, 1, 23, 241, u16::MAX] {
            assert_eq!(
                FramePacer::new(now, invalid).interval,
                FramePacer::new(now, 60).interval
            );
        }
    }
}
