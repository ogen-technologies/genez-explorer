//! Opt-in renderer diagnostics. Only numeric samples are retained. The hot
//! path never waits for a reader, writes files or stores page/user content.
use genez_application::SessionKey;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    OnceLock,
};
use std::time::{Duration, Instant};

const CAPACITY: usize = 16384;
static LOST: AtomicU64 = AtomicU64::new(0);
static LOG: OnceLock<Option<Log>> = OnceLock::new();
struct Log {
    start: Instant,
    ring: concurrent_queue::ConcurrentQueue<Sample>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Stage {
    Input,
    InputToNextSwap,
    IpcAndQueue,
    BeginFrame,
    Animation,
    Paint,
    Readback,
    Encode,
    CaptureRoundTrip,
    Reconstruct,
    Received,
    Prepare,
    Prepared,
    Fence,
    Blit,
    Direct,
    AfterSwap,
    Presented,
    PresentationInterval,
    CompositorDiscarded,
    SwapInterval,
    Missed,
    Discarded,
    MemorySample,
    WorkerRss,
    WorkerPss,
    HostRss,
    HostPss,
    CpuPool,
    GpuPool,
}
#[derive(Clone, Copy)]
struct Sample {
    key: SessionKey,
    revision: u64,
    at: u64,
    stage: Stage,
    us: u64,
    bytes: u64,
}

fn log() -> Option<&'static Log> {
    LOG.get_or_init(|| {
        (std::env::var("GENEZ_RENDER_TRACE").as_deref() == Ok("1")).then(|| Log {
            start: Instant::now(),
            ring: concurrent_queue::ConcurrentQueue::bounded(
                if std::env::var("GENEZ_QUALIFICATION").as_deref() == Ok("1") {
                    131_072
                } else {
                    CAPACITY
                },
            ),
        })
    })
    .as_ref()
}

pub fn enabled() -> bool {
    log().is_some()
}

pub fn record(key: SessionKey, revision: u64, stage: Stage, elapsed: Duration, bytes: u64) {
    let Some(log) = log() else { return };
    // The window and page actor often publish at exactly the same instant.
    // Losing a presentation sample here would bias the measured frame rate.
    let previous = log.ring.force_push(Sample {
        key,
        revision,
        at: log.start.elapsed().as_micros() as u64,
        stage,
        us: elapsed.as_micros() as u64,
        bytes,
    });
    if !matches!(previous, Ok(None)) {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn worker(key: SessionKey, revision: u64, packet: &Value, start: Option<Instant>) {
    if !enabled() {
        return;
    }
    let roundtrip = start.map(|t| t.elapsed());
    if let Some(elapsed) = roundtrip {
        record(
            key,
            revision,
            Stage::CaptureRoundTrip,
            elapsed,
            packet["byte_len"].as_u64().unwrap_or(0),
        );
    }
    if let Some(t) = packet["timings"].as_array().filter(|t| t.len() == 5) {
        let v = |index: usize| t[index].as_u64().unwrap_or(0);
        if let Some(elapsed) = roundtrip {
            let worker = Duration::from_micros(v(0).saturating_add(v(1)).saturating_add(v(2)));
            record(
                key,
                revision,
                Stage::IpcAndQueue,
                elapsed.saturating_sub(worker),
                packet["byte_len"].as_u64().unwrap_or(0),
            );
        }
        record(
            key,
            revision,
            Stage::Animation,
            Duration::from_micros(v(4)),
            0,
        );
        record(key, revision, Stage::Paint, Duration::from_micros(v(0)), 0);
        if packet["event"] == "gpu_frame" {
            record(
                key,
                revision,
                if packet["direct"] == true {
                    Stage::Direct
                } else {
                    Stage::Blit
                },
                Duration::from_micros(v(1)),
                v(3),
            );
        } else {
            record(
                key,
                revision,
                Stage::Readback,
                Duration::from_micros(v(1)),
                v(3),
            );
            record(key, revision, Stage::Encode, Duration::from_micros(v(2)), 0);
        }
    }
}

pub(crate) fn memory(
    key: SessionKey,
    rev: u64,
    memory: Option<[crate::memory_coordinator::Sample; 2]>,
    cpu: usize,
    gpu: u64,
) {
    // Reuse the coordinator's rollups. Never read procfs twice for telemetry.
    if let Some([worker, host]) = memory {
        for (stage, size) in [
            (Stage::WorkerRss, Some(worker.rss)),
            (Stage::WorkerPss, worker.pss),
            (Stage::HostRss, Some(host.rss)),
            (Stage::HostPss, host.pss),
        ] {
            if let Some(size) = size {
                record(key, rev, stage, Duration::ZERO, size);
            }
        }
    }
    record(key, rev, Stage::CpuPool, Duration::ZERO, cpu as u64);
    record(key, rev, Stage::GpuPool, Duration::ZERO, gpu);
}

/// Drain between benchmark scenes or after the desktop event loop has exited.
pub fn report() -> Value {
    report_for_refresh(None)
}

/// Use the nominal mode of the measured output, never the observed frame
/// rate. The latter would make a sustained half-rate appear smooth.
pub fn report_for_refresh(refresh_millihertz: Option<u32>) -> Value {
    let Some(log) = log() else { return Value::Null };
    let mut samples: Vec<_> = (0..log.ring.len())
        .map_while(|_| log.ring.pop().ok())
        .collect();
    samples.sort_by_key(|s| s.at);
    let timing = refresh_millihertz
        .filter(|r| (24_000..=240_000).contains(r))
        .and_then(|rate| refresh_stats(&samples, rate));
    let mut report = summarize(samples, LOST.swap(0, Ordering::Relaxed));
    if let Some(timing) = timing {
        report["stages"]["PresentationInterval"]["refresh"] = timing;
    }
    report
}

fn refresh_stats(samples: &[Sample], rate: u32) -> Option<Value> {
    let mut passed = 0u64;
    let mut missed = 0u64;
    let mut run = 0u64;
    let mut longest = 0;
    let mut previous = None;
    for s in samples
        .iter()
        .filter(|s| s.stage == Stage::PresentationInterval)
    {
        // Round a compositor timestamp delta to its nearest vblank. The
        // estimate only applies to a fixed-rate display.
        let slots = (s.us * u64::from(rate) + 500_000_000) / 1_000_000_000;
        if previous.replace(s.key) != Some(s.key) {
            run = 0;
        }
        if slots == 1 {
            passed += 1;
            run += 1;
            longest = longest.max(run);
        } else {
            missed += slots.saturating_sub(1);
            run = 0;
        }
    }
    previous.map(|_| {
        json!({
            "millihertz":rate, "single":passed, "longest_run":longest,
            "estimated_missed":missed
        })
    })
}

fn summarize(samples: Vec<Sample>, lost: u64) -> Value {
    let mut groups = BTreeMap::new();
    // Pair each burst with the next newly submitted revision of the same
    // session. Only the marker benchmark can establish a causal pixel change.
    let mut pending = std::collections::HashMap::new();
    for &s in &samples {
        groups.entry(s.stage).or_insert_with(Vec::new).push(s);
        if s.stage == Stage::Input {
            // The producer can already be one or two revisions ahead of
            // the display. A newer event must not hide an eligible burst.
            let bursts: &mut VecDeque<Sample> = pending.entry(s.key).or_default();
            if bursts.back().is_some_and(|p| p.revision == s.revision) {
                bursts.pop_back();
            }
            if bursts.len() == 8 {
                bursts.pop_front();
            }
            bursts.push_back(s);
        } else if s.stage == Stage::AfterSwap {
            let Some(bursts) = pending.get_mut(&s.key) else {
                continue;
            };
            let mut latest = None;
            while bursts
                .front()
                .is_some_and(|input| input.revision < s.revision)
            {
                latest = bursts.pop_front();
            }
            if let Some(input) = latest {
                let us = s.at.saturating_sub(input.at);
                if us < 1_000_000 {
                    groups
                        .entry(Stage::InputToNextSwap)
                        .or_default()
                        .push(Sample {
                            stage: Stage::InputToNextSwap,
                            us,
                            ..s
                        });
                }
            }
        }
    }
    let mut stats = BTreeMap::new();
    for (stage, mut group) in groups {
        group.sort_unstable_by_key(|s| s.us);
        let percentile = |p: usize| group[(group.len() * p).div_ceil(100) - 1].us;
        let total = group
            .iter()
            .fold(0u64, |sum, s| sum.saturating_add(s.bytes));
        stats.insert(
            format!("{stage:?}"),
            json!({
                "n":group.len(),
                "p50_us":percentile(50),
                "p95_us":percentile(95),
                "p99_us":percentile(99),
                "max_us":group.last().unwrap().us,
                "bytes":total,
                "peak_bytes":group.iter().map(|s|s.bytes).max()
            }),
        );
    }
    let tail = samples
        .iter()
        .rev()
        .take(128)
        .rev()
        .map(|s| {
            json!([
                s.at,
                s.key.tab,
                s.key.generation,
                s.revision,
                format!("{:?}", s.stage),
                s.us,
                s.bytes
            ])
        })
        .collect::<Vec<_>>();
    json!({"lost":lost,"stages":stats,"recent":tail})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_streak_uses_the_mode_and_resets_at_gaps_and_tab_changes() {
        let rows: Vec<_> = [6945, 13890, 6945, 6945, 6945, 20834]
            .into_iter()
            .enumerate()
            .map(|(i, us)| Sample {
                key: SessionKey {
                    tab: u64::from(i >= 4),
                    generation: 1,
                },
                revision: i as u64,
                at: 0,
                stage: Stage::PresentationInterval,
                us,
                bytes: 0,
            })
            .collect();
        let r = refresh_stats(&rows, 144_000).unwrap();
        assert_eq!(r["single"], 4);
        assert_eq!(r["longest_run"], 2);
        assert_eq!(r["estimated_missed"], 3);
        assert_eq!(refresh_stats(&rows, 72_000).unwrap()["estimated_missed"], 1);
        assert!(refresh_stats(&[], 60_000).is_none());
    }

    #[test]
    fn input_is_bound_to_a_newer_swap_in_the_original_generation() {
        let key = SessionKey {
            tab: 1,
            generation: 2,
        };
        let sample = Sample {
            key,
            revision: 3,
            at: 1,
            stage: Stage::Input,
            us: 0,
            bytes: 0,
        };
        let swap = Sample {
            stage: Stage::AfterSwap,
            revision: 4,
            at: 7,
            ..sample
        };
        let report = summarize(
            vec![
                sample,
                Sample {
                    revision: 3,
                    at: 2,
                    ..swap
                },
                Sample {
                    key: SessionKey {
                        generation: 3,
                        ..key
                    },
                    at: 4,
                    ..swap
                },
                Sample {
                    revision: 4,
                    at: 5,
                    ..sample
                },
                swap,
                swap,
                Sample {
                    revision: 5,
                    at: 8,
                    ..swap
                },
            ],
            0,
        );
        let stage = &report["stages"]["InputToNextSwap"];
        assert_eq!(stage["n"], 2);
        assert_eq!(stage["p50_us"], 3);
        assert_eq!(stage["p95_us"], 6);
    }
    #[test]
    fn report_bounds_tail_and_uses_nearest_rank() {
        let samples = (1..=200)
            .map(|n| Sample {
                key: SessionKey {
                    tab: 1,
                    generation: 2,
                },
                revision: n,
                at: n,
                stage: Stage::Paint,
                us: n,
                bytes: 4,
            })
            .collect();
        let data = summarize(samples, 7);
        assert_eq!(data["lost"], 7);
        assert_eq!(data["stages"]["Paint"]["p95_us"], 190);
        assert_eq!(data["stages"]["Paint"]["bytes"], 800);
        assert_eq!(data["recent"].as_array().unwrap().len(), 128);
    }
}
