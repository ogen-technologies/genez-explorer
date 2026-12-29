#![forbid(unsafe_code)]
//! Bounded native status, separate from page console messages and media URLs.
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

const CAPACITY: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaDiagnostic {
    pub kind: &'static str,
    pub factory: Option<String>,
    pub detail: String,
}

fn queue() -> &'static Mutex<VecDeque<MediaDiagnostic>> {
    static DIAGNOSTICS: OnceLock<Mutex<VecDeque<MediaDiagnostic>>> = OnceLock::new();
    DIAGNOSTICS.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub(crate) fn record(kind: &'static str, factory: Option<&str>, detail: &str) {
    let mut queue = queue().lock().unwrap_or_else(|error| error.into_inner());
    append(&mut queue, kind, factory, detail);
}

fn append(
    queue: &mut VecDeque<MediaDiagnostic>,
    kind: &'static str,
    factory: Option<&str>,
    detail: &str,
) {
    let diagnostic = MediaDiagnostic {
        kind,
        factory: factory.map(|name| name.chars().take(64).collect()),
        detail: detail.chars().take(512).collect(),
    };
    if queue.back() == Some(&diagnostic) {
        return;
    }
    if queue.len() == CAPACITY {
        queue.pop_front();
    }
    queue.push_back(diagnostic);
}

pub fn take_diagnostics() -> Vec<MediaDiagnostic> {
    let mut queue = queue().lock().unwrap_or_else(|error| error.into_inner());
    queue.drain(..).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_are_bounded_deduplicated_and_preserve_utf8() {
        let mut queue = VecDeque::new();
        for index in 0..100 {
            append(
                &mut queue,
                "test",
                Some("pulsesink"),
                &format!("{index}:{}", "é".repeat(1000)),
            );
        }
        append(&mut queue, "test", Some("pulsesink"), "last");
        append(&mut queue, "test", Some("pulsesink"), "last");
        let records: Vec<_> = queue.drain(..).collect();
        assert_eq!(records.len(), CAPACITY);
        assert!(records
            .iter()
            .all(|entry| entry.detail.chars().count() <= 512));
        assert_eq!(records.last().unwrap().detail, "last");
        assert!(queue.is_empty());
    }
}
