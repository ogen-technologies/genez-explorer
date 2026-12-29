use crate::{
    cookies::SessionCookies,
    navigation::{
        inspect_document, run_navigation, run_navigation_with_page, NavigationJob, NavigationReport,
    },
    NetworkPort, ScriptPort, SessionKey,
};
use genez_css::Viewport;
use genez_domain::{
    analysis::{AnalysisEvent, EventKind, EventOutcome},
    security::SecuritySettings,
};
use genez_engine::{ExternalStylesheet, Resource, WebEngine};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex, Weak,
    },
    thread,
};
use url::Url;

pub(crate) const WORKER_COUNT: usize = 4;
const JOB_CAPACITY: usize = 32;
type WakeCallback = Arc<dyn Fn() + Send + Sync>;
type WakeSlot = Arc<Mutex<Option<WakeCallback>>>;

#[derive(Clone, Debug)]
pub(crate) enum PageEvent {
    Dispatch {
        selector: String,
        event_type: String,
        default_navigation: Option<String>,
    },
    Resize(Viewport),
}

pub(crate) struct EventJob {
    pub key: SessionKey,
    pub url: Url,
    pub event: PageEvent,
    pub styles: Vec<ExternalStylesheet>,
    pub viewport: Viewport,
    pub known_resources: Vec<Resource>,
    pub settings: SecuritySettings,
    pub cancelled: Arc<AtomicBool>,
}

enum Job {
    Navigate(NavigationJob),
    Event(EventJob),
}
impl Job {
    fn key(&self) -> SessionKey {
        match self {
            Self::Navigate(job) => SessionKey {
                tab: job.tab_id,
                generation: job.generation,
            },
            Self::Event(job) => job.key,
        }
    }
    fn cancelled(&self) -> bool {
        match self {
            Self::Navigate(job) => job.cancelled.load(Ordering::Acquire),
            Self::Event(job) => job.cancelled.load(Ordering::Acquire),
        }
    }
}

pub(crate) struct Completion {
    pub tab: u64,
    pub generation: u64,
    pub report: NavigationReport,
}
pub(crate) struct Runtime {
    jobs: SyncSender<Job>,
    pub results: Receiver<Completion>,
    waker: WakeSlot,
}
impl Runtime {
    pub fn new(
        network: Arc<dyn NetworkPort>,
        engine: Arc<dyn WebEngine>,
        scripts: Arc<dyn ScriptPort>,
        cookies: Arc<Mutex<SessionCookies>>,
        pages: Option<Weak<dyn crate::PagePort>>,
    ) -> Result<Self, String> {
        let (jobs, receiver) = mpsc::sync_channel::<Job>(JOB_CAPACITY);
        let (sender, results) = mpsc::sync_channel(JOB_CAPACITY);
        let receiver = Arc::new(Mutex::new(receiver));
        let waker = Arc::new(Mutex::new(None::<Arc<dyn Fn() + Send + Sync>>));
        for number in 0..WORKER_COUNT {
            let worker_waker = waker.clone();
            let (receiver, sender, network, engine, scripts, cookies, pages) = (
                receiver.clone(),
                sender.clone(),
                network.clone(),
                engine.clone(),
                scripts.clone(),
                cookies.clone(),
                pages.clone(),
            );
            thread::Builder::new()
                .name(format!("genez-navigation-{number}"))
                .spawn(move || loop {
                    let received = match receiver.lock() {
                        Ok(receiver) => receiver.recv(),
                        Err(_) => break,
                    };
                    let Ok(job) = received else {
                        break;
                    };
                    if job.cancelled() {
                        continue;
                    }
                    let key = job.key();
                    let report = match (job, pages.as_ref()) {
                        (Job::Navigate(job), Some(runtime)) => {
                            // Idle threads must not defer teardown past Browser::drop.
                            // A closed runtime must never fall back to another engine.
                            let Some(pages) = runtime.upgrade() else {
                                break;
                            };
                            run_navigation_with_page(
                                &job,
                                network.as_ref(),
                                engine.as_ref(),
                                scripts.as_ref(),
                                cookies.as_ref(),
                                Some(pages.as_ref()),
                            )
                        }
                        (Job::Navigate(job), None) => run_navigation(
                            &job,
                            network.as_ref(),
                            engine.as_ref(),
                            scripts.as_ref(),
                            cookies.as_ref(),
                        ),
                        (Job::Event(job), _) => run_event(&job, engine.as_ref(), scripts.as_ref()),
                    };
                    if sender
                        .send(Completion {
                            tab: key.tab,
                            generation: key.generation,
                            report,
                        })
                        .is_err()
                    {
                        break;
                    }
                    let wake = worker_waker.lock().ok().and_then(|wake| wake.clone());
                    if let Some(wake) = wake {
                        wake();
                    }
                })
                .map_err(|error| format!("Impossible de créer un worker : {error}"))?;
        }
        Ok(Self {
            jobs,
            results,
            waker,
        })
    }
    pub fn set_waker(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(wake);
        }
    }
    pub fn submit(&self, job: NavigationJob) -> Result<(), String> {
        self.enqueue(Job::Navigate(job))
    }
    pub fn event(&self, job: EventJob) -> Result<(), String> {
        self.enqueue(Job::Event(job))
    }
    fn enqueue(&self, job: Job) -> Result<(), String> {
        self.jobs
            .try_send(job)
            .map_err(|_| "File de travaux pleine. Réessayez après le traitement en cours.".into())
    }
}

fn run_event(job: &EventJob, engine: &dyn WebEngine, scripts: &dyn ScriptPort) -> NavigationReport {
    let mut report = NavigationReport {
        url: job.url.to_string(),
        document: None,
        events: Vec::new(),
        error: None,
        session_active: true,
        page_session: false,
        default_navigation: None,
    };
    let output = match &job.event {
        PageEvent::Dispatch {
            selector,
            event_type,
            ..
        } => scripts.dispatch_session(job.key, selector, event_type, &job.cancelled),
        PageEvent::Resize(viewport) => {
            scripts.resize_session(job.key, viewport.width, viewport.height, &job.cancelled)
        }
    };
    match output {
        Ok(output) => {
            let source = match &output.dom {
                Some(dom) => genez_engine::DocumentSource::Dom(dom),
                None => genez_engine::DocumentSource::Html(&output.html),
            };
            let document = engine.render(genez_engine::PageRequest {
                url: &job.url,
                source,
                external_styles: &job.styles,
                viewport: job.viewport,
            });
            match document {
                Ok(mut document) => {
                    let added: Vec<_> = document
                        .resources
                        .iter()
                        .filter(|resource| {
                            !job.known_resources.iter().any(|known| known == *resource)
                        })
                        .cloned()
                        .collect();
                    let discovered = genez_engine::Document {
                        resources: added,
                        ..genez_engine::Document::default()
                    };
                    report.events.extend(inspect_document(
                        job.key.tab,
                        &job.url,
                        &discovered,
                        &job.settings,
                    ));
                    document.warnings.push(format!(
                        "JavaScript persistant : {} script(s) initial(aux), {} erreur(s).",
                        output.executed,
                        output.errors.len()
                    ));
                    document.refresh_estimate();
                    report.document = Some(document);
                    if let PageEvent::Dispatch {
                        default_navigation, ..
                    } = &job.event
                    {
                        if !output.default_prevented {
                            report.default_navigation = default_navigation.clone();
                        }
                    }
                }
                Err(error) => report.error = Some(error),
            }
        }
        Err(error) => {
            report.error = Some(error);
            report.session_active = false;
            scripts.close_session(job.key);
        }
    }
    report.events.push(AnalysisEvent {
        sequence: 0,
        tab_id: job.key.tab,
        domain: job.url.host_str().unwrap_or("local").into(),
        kind: EventKind::Script,
        outcome: if report.error.is_some() {
            EventOutcome::Failed
        } else {
            EventOutcome::Observed
        },
        resource: job.url.to_string(),
        detail: match job.event {
            PageEvent::Dispatch { .. } => {
                "Événement DOM traité dans le contexte JavaScript persistant."
            }
            PageEvent::Resize(_) => "Viewport et cascade CSS du contexte JavaScript actualisés.",
        }
        .into(),
        bytes: 0,
    });
    report
}
