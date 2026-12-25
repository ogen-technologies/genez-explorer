//! One CPU conversion in flight, one replaceable successor and one result.
//! No pixel scan, conversion, channel wait or join runs on the UI thread.
use std::sync::{Arc, Condvar, Mutex};

use eframe::egui;
#[cfg(test)]
use genez_application::PageFrame;
use genez_application::PageSurface;

use crate::frame_upload::{FramePreparer, FrameUpload};

struct Job {
    generation: u64,
    epoch: u64,
    tab: u64,
    base: Option<PageSurface>,
    frame: PageSurface,
}

pub(super) struct PreparedFrame {
    pub epoch: u64,
    pub tab: u64,
    pub base: Option<PageSurface>,
    pub frame: PageSurface,
    pub upload: Result<FrameUpload, String>,
}

#[derive(Default)]
struct State {
    epoch: u64,
    active: bool,
    pending: Option<Job>,
    completed: Option<PreparedFrame>,
    closed: bool,
}

pub(super) struct PreparationWorker {
    shared: Arc<(Mutex<State>, Condvar)>,
}

impl PreparationWorker {
    pub fn new(ctx: egui::Context) -> Result<Self, String> {
        Self::spawn(ctx, |_, _| {})
    }

    pub(super) fn spawn(
        ctx: egui::Context,
        mut before_prepare: impl FnMut(u64, u64) + Send + 'static,
    ) -> Result<Self, String> {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("genez-frame-preparation".into())
            .spawn(move || {
                let (mutex, wake) = &*thread_shared;
                let mut preparer = FramePreparer::default();
                let mut cache_epoch = 0;
                loop {
                    let job = {
                        let mut state = mutex.lock().unwrap_or_else(|error| error.into_inner());
                        loop {
                            if state.closed {
                                return;
                            }
                            if cache_epoch != state.epoch {
                                preparer.clear();
                                cache_epoch = state.epoch;
                            }
                            if let Some(job) = state.pending.take() {
                                state.active = true;
                                break job;
                            }
                            state = wake.wait(state).unwrap_or_else(|error| error.into_inner());
                        }
                    };
                    before_prepare(job.tab, job.frame.revision());
                    {
                        let mut state = mutex.lock().unwrap_or_else(|e| e.into_inner());
                        if state.closed || job.epoch != state.epoch {
                            state.active = false;
                            continue;
                        }
                    }
                    use genez_infrastructure::render_metrics::{self, Stage};
                    let start = render_metrics::enabled().then(std::time::Instant::now);
                    let upload = preparer.prepare_surface(job.base.as_ref(), &job.frame);
                    if let Some(start) = start {
                        let bytes = upload.as_ref().map_or(0, |upload| {
                            upload
                                .patches
                                .iter()
                                .map(|patch| patch.image.pixels.len() as u64 * 4)
                                .sum()
                        });
                        render_metrics::record(
                            genez_application::SessionKey {
                                tab: job.tab,
                                generation: job.generation,
                            },
                            job.frame.revision(),
                            Stage::Prepare,
                            start.elapsed(),
                            bytes,
                        );
                    }
                    let mut state = mutex.lock().unwrap_or_else(|error| error.into_inner());
                    state.active = false;
                    if !state.closed && state.epoch == job.epoch {
                        // Replacing a result is safe: every result describes
                        // its actual immutable base, never the preceding job.
                        state.completed = Some(PreparedFrame {
                            epoch: job.epoch,
                            tab: job.tab,
                            base: job.base,
                            frame: job.frame,
                            upload,
                        });
                        drop(state);
                        ctx.request_repaint();
                    }
                }
            })
            .map_err(|error| format!("Préparation des images indisponible : {error}"))?;
        Ok(Self { shared })
    }

    pub fn epoch(&self) -> u64 {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .epoch
    }

    #[cfg(test)]
    pub fn submit(&self, tab: u64, base: Option<PageSurface>, frame: PageSurface) {
        self.submit_generation(tab, 0, base, frame)
    }
    pub fn submit_generation(
        &self,
        tab: u64,
        generation: u64,
        base: Option<PageSurface>,
        frame: PageSurface,
    ) {
        let mut state = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.pending = Some(Job {
            generation,
            epoch: state.epoch,
            tab,
            base,
            frame,
        });
        self.shared.1.notify_one();
    }

    pub fn take(&self) -> Option<PreparedFrame> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .completed
            .take()
    }

    #[cfg(test)]
    pub fn has_result(&self) -> bool {
        self.shared.0.lock().unwrap().completed.is_some()
    }

    pub fn invalidate(&self) {
        let mut state = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.epoch = state.epoch.wrapping_add(1);
        state.pending = None;
        state.completed = None;
        self.shared.1.notify_one();
    }
}

impl Drop for PreparationWorker {
    fn drop(&mut self) {
        let mut state = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.closed = true;
        state.pending = None;
        state.completed = None;
        self.shared.1.notify_one();
        // Dropping the JoinHandle detached the thread at spawn. It exits after
        // the bounded current conversion; shutdown never joins from a frame.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    fn frame(revision: u64, value: u8) -> PageSurface {
        PageSurface::Cpu(Arc::new(PageFrame {
            width: 4,
            height: 4,
            revision,
            rgba: [value, 20, 30, 255].repeat(16),
            damage: None,
        }))
    }

    #[test]
    fn busy_conversion_never_blocks_submission_and_keeps_only_the_latest_successor() {
        let (started, active) = mpsc::channel();
        let (allow, wait) = mpsc::channel();
        let worker = PreparationWorker::spawn(egui::Context::default(), move |_, revision| {
            started.send(revision).unwrap();
            wait.recv().unwrap();
        })
        .unwrap();
        worker.submit(1, None, frame(1, 1));
        assert_eq!(active.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        worker.submit(1, None, frame(2, 2));
        worker.submit(1, None, frame(3, 3));
        {
            let state = worker.shared.0.lock().unwrap();
            assert!(state.active);
            assert_eq!(state.pending.as_ref().unwrap().frame.revision(), 3);
            assert!(state.completed.is_none());
        }
        allow.send(()).unwrap();
        assert_eq!(active.recv_timeout(Duration::from_secs(2)).unwrap(), 3);
        let first = worker.take().unwrap();
        assert_eq!(first.frame.revision(), 1);
        assert_eq!(
            first.upload.unwrap().patches[0].image.pixels[0],
            egui::Color32::from_rgb(1, 20, 30)
        );
        allow.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let latest = loop {
            if let Some(result) = worker.take() {
                break result;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert_eq!(latest.frame.revision(), 3);
        assert_eq!(
            latest.upload.unwrap().patches[0].image.pixels[0],
            egui::Color32::from_rgb(3, 20, 30)
        );
    }

    #[test]
    fn invalidation_discards_an_active_old_generation_and_its_result() {
        let (started, active) = mpsc::channel();
        let (allow, wait) = mpsc::channel();
        let worker = PreparationWorker::spawn(egui::Context::default(), move |_, _| {
            started.send(()).unwrap();
            wait.recv().unwrap();
        })
        .unwrap();
        worker.submit(1, None, frame(1, 1));
        active.recv_timeout(Duration::from_secs(2)).unwrap();
        let before = worker.epoch();
        worker.invalidate();
        worker.submit(2, None, frame(1, 2));
        allow.send(()).unwrap();
        active.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(worker.take().is_none());
        assert_ne!(worker.epoch(), before);
        allow.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let latest = loop {
            if let Some(result) = worker.take() {
                break result;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert_eq!(latest.tab, 2);
        assert_eq!(latest.epoch, worker.epoch());
        assert!(latest.base.is_none());
    }

    #[test]
    fn a_static_frame_completion_requests_the_real_egui_repaint_callback() {
        let ctx = egui::Context::default();
        let (wake, repaint) = mpsc::channel();
        ctx.set_request_repaint_callback(move |info| {
            let _ = wake.send(info.delay);
        });
        for _ in 0..4 {
            let _ = ctx.run(Default::default(), |_| {});
        }
        while repaint.try_recv().is_ok() {}
        let worker = PreparationWorker::new(ctx).unwrap();
        worker.submit(1, None, frame(1, 10));
        assert_eq!(
            repaint.recv_timeout(Duration::from_secs(2)).unwrap(),
            Duration::ZERO
        );
        assert_eq!(worker.take().unwrap().frame.revision(), 1);
    }
}
