//! A busy document and an unresponsive embedding loop have distinct deadlines.
use super::{WorkerMessage, RESPONSE_TIMEOUT};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

const SCRIPT_LIMIT: Duration = Duration::from_secs(12);
const NATIVE_CONTEXT_TIMEOUT: Duration = Duration::from_secs(30);
// Private evaluations share the worker's u64 command channel with user
// evaluations. Tag them so even a very late reply can be discarded in O(1).
const SCRIPT_PROBE: u64 = 1 << 63;
const WORKER_RSS_LIMIT: u64 = 1536 * 1024 * 1024;

/// One worker per tab. Keep the high-water mark so that releasing a previous
/// document never causes the next navigation to start filling the cache again.
#[derive(Default)]
pub(super) struct MemoryWatch {
    peak: u64,
}

impl MemoryWatch {
    pub fn observe(&mut self, rss: Option<u64>) {
        self.peak = self.peak.max(rss.unwrap_or_default());
    }

    pub fn over_limit(&self) -> bool {
        self.peak > WORKER_RSS_LIMIT
    }

    pub fn compact_history(&self, native: bool) -> bool {
        // Reserve headroom for the incoming document and the compositor
        // before the current one can be released at commit.
        native && self.peak >= WORKER_RSS_LIMIT / 3
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Deadline {
    pub at: Instant,
    pub reason: &'static str,
}

impl Deadline {
    pub fn expired(now: Instant, at: Instant, reason: &'static str) -> Option<Self> {
        (now > at).then_some(Self { at, reason })
    }

    /// Only drain the relevant FIFO, never wait. Each reader stamps a message
    /// after validating its complete payload, before enqueueing. Even a flood
    /// of unrelated events cannot renew the deadline.
    pub fn before_timeout(
        self,
        queue: &Receiver<Result<WorkerMessage, String>>,
    ) -> Option<Result<WorkerMessage, String>> {
        match queue.try_recv() {
            Ok(Ok(message)) if message.received_at <= self.at => Some(Ok(message)),
            Ok(Err(error)) => Some(Err(error)),
            Err(TryRecvError::Disconnected) => Some(Err("Sortie Servo fermée.".into())),
            Ok(Ok(_)) | Err(TryRecvError::Empty) => None,
        }
    }
}

#[derive(Default)]
pub(super) struct ScriptWatch {
    pending: Option<(u64, Instant)>,
    unavailable_since: Option<Instant>,
    owner_progress: bool,
}

impl ScriptWatch {
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn sent(&mut self, sequence: u64, now: Instant) -> u64 {
        debug_assert!(!self.pending());
        debug_assert_eq!(sequence & SCRIPT_PROBE, 0);
        self.pending = Some((sequence, now));
        self.owner_progress = false;
        sequence | SCRIPT_PROBE
    }

    /// The old script global can disappear before its evaluation completes.
    /// Preserve the first unconfirmed time across repeated replacements.
    pub fn document_started(&mut self) -> bool {
        if let Some((_, sent)) = self.pending.take() {
            self.unavailable_since.get_or_insert(sent);
            self.owner_progress = false;
            return true;
        }
        false
    }

    /// Only a matched Pong for a later command proves the native owner
    /// progressed past this evaluation. Paint traffic alone proves nothing.
    pub fn owner_replied(&mut self, id: u64, native: bool) {
        if native && self.pending.is_some_and(|(probe, _)| id > probe) {
            self.owner_progress = true;
        }
    }

    pub fn delayed(&self, now: Instant) -> bool {
        self.owner_progress
            && self
                .pending
                .is_some_and(|(_, at)| now > at + RESPONSE_TIMEOUT)
    }

    /// Consume every private response, but only the current one proves health.
    pub fn evaluated(&mut self, id: Option<u64>) -> bool {
        let Some(id) = id.filter(|id| id & SCRIPT_PROBE != 0) else {
            return false;
        };
        if self
            .pending
            .is_some_and(|(probe, _)| probe | SCRIPT_PROBE == id)
        {
            *self = Self::default();
        }
        true
    }

    pub fn missing_context(&mut self, id: Option<u64>, native_loading: bool, now: Instant) -> bool {
        let Some(id) = id.filter(|id| id & SCRIPT_PROBE != 0) else {
            return false;
        };
        if !self
            .pending
            .is_some_and(|(probe, _)| probe | SCRIPT_PROBE == id)
        {
            return true;
        }
        if !native_loading {
            return false;
        }
        self.pending = None;
        self.owner_progress = false;
        self.unavailable_since.get_or_insert(now);
        true
    }

    pub fn timeout(&self, now: Instant) -> Option<Deadline> {
        let context = self.unavailable_since.and_then(|since| {
            Deadline::expired(now, since + NATIVE_CONTEXT_TIMEOUT,
                "Contexte JavaScript indisponible depuis trente secondes pendant la navigation ; processus Servo arrêté.")
        });
        context
            .into_iter()
            .chain(self.probe_timeout(now))
            .min_by_key(|deadline| deadline.at)
    }

    fn probe_timeout(&self, now: Instant) -> Option<Deadline> {
        let (_, started) = self.pending?;
        if self.owner_progress {
            Deadline::expired(now, started + SCRIPT_LIMIT,
                "JavaScript ne répond plus depuis douze secondes. Le processus de cet onglet a été arrêté.")
        } else {
            Deadline::expired(
                now,
                started + RESPONSE_TIMEOUT,
                "JavaScript ne répond plus depuis cinq secondes ; processus Servo arrêté.",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn heavy_native_tabs_release_history_without_relaxing_the_rss_limit() {
        let mut watch = MemoryWatch::default();
        watch.observe(None);
        watch.observe(Some(512 * 1024 * 1024 - 1));
        assert!(!watch.compact_history(true));
        watch.observe(Some(512 * 1024 * 1024));
        assert!(watch.compact_history(true));
        assert!(!watch.compact_history(false));
        watch.observe(None);
        watch.observe(Some(128 * 1024 * 1024));
        assert!(watch.compact_history(true));
        watch.observe(Some(1536 * 1024 * 1024));
        assert!(!watch.over_limit());
        watch.observe(Some(1536 * 1024 * 1024 + 1));
        assert!(watch.over_limit());
        assert!(!MemoryWatch::default().compact_history(true));
    }

    #[test]
    fn only_a_later_owner_acknowledgement_on_native_pages_allows_recovery() {
        let start = Instant::now();
        for (native, pong, recoverable) in [(true, 20, true), (true, 18, false), (false, 20, false)]
        {
            let mut watch = ScriptWatch::default();
            let probe = watch.sent(19, start);
            watch.owner_replied(pong, native);
            let slow = start + Duration::from_secs(8);
            assert_eq!(watch.delayed(slow), recoverable);
            assert_eq!(watch.timeout(slow).is_none(), recoverable);
            assert!(!watch.evaluated(Some(17)));
            assert!(watch.pending());
            assert!(watch.evaluated(Some(probe)));
            assert!(!watch.delayed(slow));
            watch.sent(23, slow);
            assert!(watch.timeout(slow + Duration::from_secs(6)).is_some());
        }
    }

    #[test]
    fn replacing_a_slow_page_requires_a_fresh_reply_and_drops_retired_probes() {
        let start = Instant::now();
        let mut watch = ScriptWatch::default();
        let old = watch.sent(10, start);
        watch.owner_replied(11, true);
        assert!(watch.delayed(start + Duration::from_secs(6)));
        assert!(watch.document_started());
        assert!(!watch.document_started());
        assert!(!watch.pending());
        let current = watch.sent(12, start + Duration::from_secs(9));
        watch.owner_replied(13, true);
        assert!(watch.evaluated(Some(old)));
        assert!(watch.missing_context(Some(old), false, start));
        assert!(!watch.evaluated(Some(12)));
        assert!(!watch.evaluated(None));
        assert!(watch.pending());
        assert!(watch.timeout(start + Duration::from_secs(13)).is_none());
        assert!(watch.delayed(start + Duration::from_secs(15)));
        assert!(watch.evaluated(Some(current)));
        assert!(watch.timeout(start + Duration::from_secs(40)).is_none());
        assert!(watch.evaluated(Some(old)));
        assert!(!watch.pending());
    }

    #[test]
    fn repeated_replacements_cannot_mask_an_unresponsive_tab() {
        let start = Instant::now();
        let mut watch = ScriptWatch::default();
        for id in 0..15 {
            watch.sent(id, start + Duration::from_secs(2 * id));
            assert!(watch.document_started());
        }
        assert_eq!(
            watch.timeout(start + Duration::from_secs(31)).unwrap().at,
            start + NATIVE_CONTEXT_TIMEOUT
        );
    }

    #[test]
    fn owner_activity_cannot_extend_the_original_hard_limit() {
        let start = Instant::now();
        let mut watch = ScriptWatch::default();
        watch.sent(1, start);
        for id in 2..40 {
            watch.owner_replied(id, true);
        }
        assert!(watch.timeout(start + SCRIPT_LIMIT).is_none());
        let deadline = watch
            .timeout(start + SCRIPT_LIMIT + Duration::from_millis(1))
            .unwrap();
        assert_eq!(deadline.at, start + SCRIPT_LIMIT);
    }

    #[test]
    fn context_errors_are_correlated_and_cannot_renew_the_navigation_limit() {
        let start = Instant::now();
        let mut watch = ScriptWatch::default();
        let first = watch.sent(100, start);
        assert!(!watch.missing_context(Some(first), false, start));
        assert!(!watch.missing_context(Some(99), true, start));
        assert!(watch.missing_context(Some(first), true, start));
        assert!(!watch.pending());
        let later = start + Duration::from_secs(10);
        assert!(watch.timeout(later).is_none());
        let second = watch.sent(101, later);
        assert!(watch
            .timeout(later + Duration::from_secs(6))
            .unwrap()
            .reason
            .contains("cinq"));
        assert!(watch.missing_context(Some(second), true, later));
        assert!(watch.timeout(start + Duration::from_secs(31)).is_some());
        let third = watch.sent(102, later);
        assert!(watch.evaluated(Some(third)));
        assert!(watch.timeout(start + Duration::from_secs(31)).is_none());
    }

    #[test]
    fn a_response_waiting_in_the_parent_counts_only_if_it_arrived_in_time() {
        let at = Instant::now();
        let (tx, rx) = mpsc::sync_channel(2);
        let deadline = Deadline {
            at,
            reason: "expired",
        };
        assert!(deadline.before_timeout(&rx).is_none());
        for received_at in [at, at + Duration::from_millis(1)] {
            tx.send(Ok(WorkerMessage {
                received_at,
                value: serde_json::json!({"event":"pong","id":9}),
                rgba: None,
                layout: None,
                fds: vec![],
            }))
            .unwrap();
        }
        assert!(matches!(deadline.before_timeout(&rx), Some(Ok(_))));
        assert!(deadline.before_timeout(&rx).is_none());
    }
}
