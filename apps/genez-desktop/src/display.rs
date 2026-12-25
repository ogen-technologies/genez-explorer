//! Window-local timing. An output change must never be mistaken for a slow
//! frame or turn a transient missing monitor into a permanent 60 Hz cap.
use eframe::GlowMonitor;
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default)]
struct Output {
    monitor: Option<GlowMonitor>,
    seen: Option<Instant>,
    wayland_millihertz: Option<u32>,
    last_tick: Option<Instant>,
}

fn valid(rate: u32) -> Option<u32> {
    (24_000..=240_000).contains(&rate).then_some(rate)
}

impl Output {
    fn refresh(&self) -> Option<u32> {
        self.monitor
            .and_then(|m| m.refresh_millihertz)
            .and_then(valid)
            .or(self.wayland_millihertz)
    }

    fn update(&mut self, monitor: Option<GlowMonitor>, now: Instant) -> bool {
        if monitor.is_some() {
            self.seen = Some(now);
        } else if self
            .seen
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(250))
        {
            return false;
        }
        if self.monitor == monitor {
            return false;
        }
        self.monitor = monitor;
        self.wayland_millihertz = None;
        self.last_tick = None;
        true
    }

    fn next_tick(&mut self, now: Instant, retained: bool) -> (bool, Duration) {
        let rate = self.refresh().unwrap_or(60_000);
        let period = Duration::from_nanos(1_000_000_000_000_u64.div_ceil(u64::from(rate)));
        if retained {
            if let Some(last) = self.last_tick {
                let remaining = period.saturating_sub(now.saturating_duration_since(last));
                if !remaining.is_zero() {
                    return (false, remaining);
                }
            }
        }
        self.last_tick = Some(now);
        (true, period)
    }

    fn feedback(&mut self, ns: u32) {
        // Never infer Hz from the interval between our own frames. Wayland may
        // report zero on variable refresh displays. Prefer the actual mode.
        if ns != 0 {
            let period = u64::from(ns);
            self.wayland_millihertz = u32::try_from((1_000_000_000_000 + period / 2) / period)
                .ok()
                .and_then(valid);
        }
    }
}

thread_local! {
    static OUTPUT: Cell<Output> = Cell::new(Output::default());
}

pub fn update(monitor: Option<GlowMonitor>) -> bool {
    OUTPUT.with(|slot| {
        let mut state = slot.get();
        let changed = state.update(monitor, Instant::now());
        slot.set(state);
        changed
    })
}

pub fn feedback(ns: u32) {
    OUTPUT.with(|slot| {
        let mut state = slot.get();
        state.feedback(ns);
        slot.set(state);
    });
}

/// Actual draws take their timing from the window system. When retaining
/// the surface, coalesce all input-driven redraws inside one refresh period.
pub fn tick(retained: bool) -> Duration {
    let mut state = OUTPUT.get();
    let (due, remaining) = state.next_tick(Instant::now(), retained);
    OUTPUT.set(state);
    if due {
        genez_infrastructure::gpu_presentation::begin_presentation(state.refresh());
    }
    remaining
}

pub fn reset() {
    OUTPUT.set(Output::default());
}

pub fn refresh() -> Option<u32> {
    OUTPUT.get().refresh()
}

pub fn summary() -> Option<String> {
    let state = OUTPUT.get();
    let monitor = state.monitor?;
    let [w, h] = monitor.size_px;
    let number = monitor
        .index
        .map(|i| format!(" {i}/{}", monitor.count))
        .unwrap_or_default();
    let hz = state
        .refresh()
        .map(|rate| format!(" · {:.2} Hz", f64::from(rate) / 1000.))
        .unwrap_or_default();
    Some(tr_format!(
        "Écran{number} · {w} × {h}{hz}",
        "Display{number} · {w} × {h}{hz}"
    ))
}

pub fn diagnostics() -> serde_json::Value {
    let state = OUTPUT.get();
    serde_json::json!({
        "index": state.monitor.and_then(|m| m.index),
        "count": state.monitor.map(|m| m.count),
        "size": state.monitor.map(|m| m.size_px),
        "mode_millihertz": state.monitor.and_then(|m| m.refresh_millihertz),
        "wayland_millihertz": state.wayland_millihertz,
        "effective_millihertz": state.refresh(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monitor_changes_prefer_mode_and_survive_transient_exit() {
        let mut output = Output::default();
        let start = Instant::now();
        let mut monitor = GlowMonitor {
            index: Some(1),
            count: 2,
            size_px: [3440, 1440],
            refresh_millihertz: Some(143_973),
        };
        assert!(output.update(Some(monitor), start));
        output.feedback(16_666_667);
        assert_eq!(output.refresh(), Some(143_973));
        assert!(!output.update(None, start + Duration::from_millis(100)));
        assert_eq!(output.refresh(), Some(143_973));
        monitor.index = Some(2);
        monitor.refresh_millihertz = Some(60_000);
        assert!(output.update(Some(monitor), start + Duration::from_millis(150)));
        assert_eq!(output.refresh(), Some(60_000));
        assert!(output.update(None, start + Duration::from_secs(1)));
        assert_eq!(output.refresh(), None);
    }
    #[test]
    fn retained_input_bursts_cannot_issue_one_animation_tick_per_input() {
        let start = Instant::now();
        let mut output = Output::default();
        output.feedback(6_944_444);
        let (due, period) = output.next_tick(start, false);
        assert!(due);
        assert_eq!(period, Duration::from_nanos(6_944_445));
        for i in 0..100 {
            let delta = Duration::from_micros(i * 60);
            assert_eq!(
                output.next_tick(start + delta, true),
                (false, period - delta)
            );
        }
        assert_eq!(output.next_tick(start + period, true), (true, period));
        assert_eq!(output.next_tick(start + period * 10, true), (true, period));
        assert!(!output.next_tick(start + period * 10, true).0);
    }

    #[test]
    fn feedback_uses_period_not_frame_intervals() {
        let mut output = Output::default();
        for ns in [0, 1, 4_000_000, 80_000_000, u32::MAX] {
            output.feedback(ns);
            assert_eq!(output.refresh(), None);
        }
        output.feedback(6_944_444);
        assert_eq!(output.refresh(), Some(144_000));
        output.feedback(0);
        assert_eq!(output.refresh(), Some(144_000));
    }
}
