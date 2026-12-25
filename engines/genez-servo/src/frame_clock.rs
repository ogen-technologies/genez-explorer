//! One animation clock follows either the embedding window's submitted frames
//! or a monotonic compatibility timer. It has no GL, IPC or Servo dependency.
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

pub(crate) const REFRESH_RATE_HZ: u16 = 60;
pub(crate) const FRAME_DURATION: Duration =
    Duration::from_nanos(1_000_000_000u64.div_ceil(REFRESH_RATE_HZ as u64));
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_FRAME_CALLBACKS: usize = crate::protocol::MAX_TABS * 2;
type InterestCallback = Box<dyn Fn(bool)>;
pub(crate) type FrameCallback = Box<dyn Fn() + Send + 'static>;

/// One monotonic frame clock per owner thread. Servo invokes animation
/// observers before painting; this driver supplies their next frame boundary
/// without a 120 Hz timer thread competing with the 60 Hz presentation path.
pub(crate) struct FrameClock {
    origin: Instant,
    trace: bool,
    callback_us: Cell<u64>,
    interval: Cell<Duration>,
    deadline: Cell<Instant>,
    callbacks: RefCell<Vec<FrameCallback>>,
    external: Cell<bool>,
    announced: Cell<bool>,
    sequence: Cell<u64>,
    interest: RefCell<Option<InterestCallback>>,
}

impl FrameClock {
    pub(crate) fn new(now: Instant, interval: Duration) -> Self {
        Self {
            origin: now,
            trace: std::env::var("GENEZ_RENDER_TRACE").as_deref() == Ok("1"),
            callback_us: Cell::new(0),
            interval: Cell::new(interval),
            deadline: Cell::new(now + interval),
            callbacks: RefCell::new(Vec::new()),
            external: Cell::new(false),
            announced: Cell::new(false),
            sequence: Cell::new(0),
            interest: RefCell::new(None),
        }
    }

    pub(crate) fn advance(&self, now: Instant) {
        if self.external.get() || now < self.deadline.get() {
            return;
        }
        // Skip missed frames rather than replaying a burst after a slow render.
        let elapsed = now.saturating_duration_since(self.origin).as_nanos();
        let remainder = elapsed % self.interval.get().as_nanos();
        let until_next = Duration::from_nanos((self.interval.get().as_nanos() - remainder) as u64);
        self.deadline.set(now + until_next);
        self.fire();
    }

    pub(crate) fn on_interest(&self, callback: impl Fn(bool) + 'static) {
        *self.interest.borrow_mut() = Some(Box::new(callback));
    }

    fn interest(&self, pending: bool) {
        if self.announced.get() != pending
            && let Some(notify) = self.interest.borrow().as_ref()
        {
            self.announced.set(pending);
            notify(pending);
        }
    }

    fn fire(&self) {
        // Servo registers the next animation callback asynchronously. Keep
        // interest until an empty tick, so a continuous animation needs only
        // one start and one stop notification, even across many thousands of
        // refreshes. An idle page consumes at most one extra display tick.
        if self.callbacks.borrow().is_empty() {
            self.interest(false);
            return;
        }
        let mut callbacks = std::mem::take(&mut *self.callbacks.borrow_mut());
        let start = self.trace.then(Instant::now);
        for callback in callbacks.drain(..) {
            callback();
        }
        // Never overwrite callbacks registered during dispatch.
        let mut next = self.callbacks.borrow_mut();
        if next.is_empty() && next.capacity() < callbacks.capacity() {
            *next = callbacks;
        }
        if let Some(start) = start {
            self.callback_us.set(
                self.callback_us
                    .get()
                    .saturating_add(start.elapsed().as_micros() as u64),
            );
        }
    }

    pub(crate) fn take_callback_us(&self) -> u64 {
        self.callback_us.replace(0)
    }

    pub(crate) fn configure(&self, external: bool, millihertz: u32) -> Result<(), String> {
        if !(24_000..=240_000).contains(&millihertz) {
            return Err("Presentation refresh must be between 24000 and 240000 millihertz".into());
        }
        self.interval.set(Duration::from_nanos(
            1_000_000_000_000_u64.div_ceil(u64::from(millihertz)),
        ));
        self.deadline.set(Instant::now() + self.interval.get());
        self.external.set(external);
        self.interest(external && !self.callbacks.borrow().is_empty());
        Ok(())
    }

    pub(crate) fn begin_frame(&self, sequence: u64) -> Result<(), String> {
        if !self.external.get() {
            return Err("External BeginFrame was not configured".into());
        }
        if sequence == 0 {
            return Err("BeginFrame sequence must be positive".into());
        }
        if sequence <= self.sequence.get() {
            return Ok(());
        }
        self.sequence.set(sequence);
        self.fire();
        Ok(())
    }

    pub(crate) fn poll_interval(&self, now: Instant, trimmed: bool) -> Duration {
        if trimmed && self.callbacks.borrow().is_empty() {
            Duration::from_secs(1)
        } else if self.external.get() || self.callbacks.borrow().is_empty() {
            IDLE_POLL_INTERVAL
        } else {
            self.deadline
                .get()
                .saturating_duration_since(now)
                .min(IDLE_POLL_INTERVAL)
        }
    }
}

impl FrameClock {
    pub(crate) fn observe(&self, callback: FrameCallback) {
        let mut callbacks = self.callbacks.borrow_mut();
        let first = callbacks.is_empty();
        if callbacks.len() < MAX_FRAME_CALLBACKS {
            callbacks.push(callback);
            drop(callbacks);
            if first && self.external.get() {
                self.interest(true);
            }
        } else {
            // Repeated forced captures must not grow an unbounded callback
            // list or lose Servo's wakeup when this small bound is reached.
            drop(callbacks);
            callback();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn frame_callback(counter: &Arc<AtomicUsize>) -> FrameCallback {
        let counter = counter.clone();
        Box::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        })
    }

    #[test]
    fn animation_clock_supports_high_refresh_without_busy_idle_polling() {
        let origin = Instant::now();
        let interval = Duration::from_nanos(1_000_000_000_u64.div_ceil(144));
        let clock = FrameClock::new(origin, interval);
        let calls = Arc::new(AtomicUsize::new(0));
        assert_eq!(clock.poll_interval(origin, false), IDLE_POLL_INTERVAL);
        assert_eq!(clock.poll_interval(origin, true), Duration::from_secs(1));
        clock.observe(frame_callback(&calls));
        assert_eq!(clock.poll_interval(origin, true), interval);
        assert_eq!(clock.poll_interval(origin, false), interval);
        clock.advance(origin + interval);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            clock.poll_interval(origin + interval, false),
            IDLE_POLL_INTERVAL
        );
        // Metrics are consumed once per capture, including after an idle period.
        clock.callback_us.set(27);
        assert_eq!(clock.take_callback_us(), 27);
        assert_eq!(clock.take_callback_us(), 0);
    }

    #[test]
    fn animation_clock_fires_once_at_the_boundary_and_skips_missed_frames() {
        let origin = Instant::now();
        let clock = FrameClock::new(origin, FRAME_DURATION);
        let calls = Arc::new(AtomicUsize::new(0));
        clock.observe(frame_callback(&calls));
        clock.advance(origin + FRAME_DURATION - Duration::from_nanos(1));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        clock.advance(origin + FRAME_DURATION);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            clock.poll_interval(origin + FRAME_DURATION, false),
            IDLE_POLL_INTERVAL
        );

        clock.observe(frame_callback(&calls));
        let delayed = origin + FRAME_DURATION * 9 + Duration::from_millis(4);
        clock.advance(delayed);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(clock.deadline.get(), origin + FRAME_DURATION * 10);
        clock.advance(delayed);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "No catch-up callback storm"
        );
    }

    #[test]
    fn external_frame_clock_announces_interest_and_never_ticks_from_wall_time() {
        let origin = Instant::now();
        let clock = FrameClock::new(origin, FRAME_DURATION);
        let events = Rc::new(RefCell::new(VecDeque::new()));
        let notification = events.clone();
        clock.on_interest(move |pending| notification.borrow_mut().push_back(pending));
        let calls = Arc::new(AtomicUsize::new(0));
        clock.observe(frame_callback(&calls));
        // Configuring after the observer was already registered bootstraps
        // the host even though no page pixels have been captured yet.
        clock.configure(true, 59_940).unwrap();
        assert!(matches!(events.borrow_mut().pop_back(), Some(true)));
        clock.advance(origin + FRAME_DURATION * 100);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            clock.poll_interval(origin + FRAME_DURATION * 100, false),
            IDLE_POLL_INTERVAL
        );
        clock.begin_frame(1).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(events.borrow().is_empty());
        clock.observe(frame_callback(&calls));
        clock.begin_frame(1).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "Duplicate ticks cannot advance animation"
        );
        clock.begin_frame(2).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(clock.begin_frame(0).is_err());
        assert!(events.borrow().is_empty());
        clock.begin_frame(3).unwrap();
        assert!(matches!(events.borrow_mut().pop_back(), Some(false)));
        assert_eq!(
            clock.interval.get(),
            Duration::from_nanos(1_000_000_000_000_u64.div_ceil(59_940))
        );
        clock.configure(false, 60_000).unwrap();
        clock.observe(frame_callback(&calls));
        clock.advance(Instant::now() + FRAME_DURATION * 2);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            3,
            "Legacy timing resumes explicitly"
        );
    }

    #[test]
    fn continuous_animation_has_two_interest_edges_and_rearms_after_idle() {
        let clock = FrameClock::new(Instant::now(), FRAME_DURATION);
        let events = Rc::new(RefCell::new(Vec::new()));
        let notified = events.clone();
        clock.on_interest(move |active| notified.borrow_mut().push(active));
        clock.configure(true, 144_000).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        for sequence in 1..=1440 {
            clock.observe(frame_callback(&calls));
            clock.begin_frame(sequence).unwrap();
            clock.begin_frame(sequence).unwrap();
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1440);
        assert_eq!(*events.borrow(), [true]);
        clock.begin_frame(1441).unwrap();
        clock.begin_frame(1442).unwrap();
        assert_eq!(*events.borrow(), [true, false]);
        assert!(clock.callbacks.borrow().capacity() > 0);
        clock.observe(frame_callback(&calls));
        assert_eq!(*events.borrow(), [true, false, true]);
        clock.configure(false, 60_000).unwrap();
        assert_eq!(*events.borrow(), [true, false, true, false]);
    }

    #[test]
    fn animation_clock_bounds_callbacks_and_never_loses_their_wakeup() {
        let origin = Instant::now();
        let clock = FrameClock::new(origin, FRAME_DURATION);
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..MAX_FRAME_CALLBACKS + 7 {
            clock.observe(frame_callback(&calls));
        }
        assert_eq!(clock.callbacks.borrow().len(), MAX_FRAME_CALLBACKS);
        assert_eq!(calls.load(Ordering::Relaxed), 7);
        assert_eq!(
            clock.poll_interval(origin + FRAME_DURATION, false),
            Duration::ZERO
        );
        clock.advance(origin + FRAME_DURATION);
        assert_eq!(calls.load(Ordering::Relaxed), MAX_FRAME_CALLBACKS + 7);
        assert_eq!(
            clock.poll_interval(origin + FRAME_DURATION, false),
            IDLE_POLL_INTERVAL
        );
    }
}
