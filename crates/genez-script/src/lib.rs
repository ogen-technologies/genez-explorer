//! Persistent ECMAScript realms with Boa, a canonical Rust DOM and CSSOM.
//!
//! Untrusted documents must call this through the application worker process,
//! which supplies wall-clock and OS memory limits. Boa runtime limits are an
//! additional guard, not an OS sandbox. No network, filesystem, module loader,
//! persistent storage, timers or native application objects are exposed to JS.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    io::{BufRead, Read, Write},
    rc::Rc,
};

use boa_engine::{
    job::{Job, JobExecutor},
    js_string,
    module::IdleModuleLoader,
    property::Attribute,
    Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Source,
};
use genez_css::{StyleEngine, Viewport};
use genez_dom::DomDocument;
use scraper::{ElementRef, Html};

mod host;
use serde::{Deserialize, Serialize};
use url::Url;

pub const MAX_PROTOCOL_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_DOM_NODES: usize = 30_000;
pub const MAX_SCRIPTS: usize = 64;
pub const MAX_JOBS: usize = 512;
pub const LOOP_ITERATION_LIMIT: u64 = 100_000;

pub const CAPABILITIES: &[&str] = &[
    "ECMAScript réel : Boa 0.21, const/let, fonctions fléchées, classes, Promise et async/await",
    "DOM borné : texte, attributs, création, fragments, déplacement et suppression de nœuds",
    "innerHTML utilise le parseur HTML ; les scripts ajoutés dynamiquement restent inertes",
    "Scripts classiques dans l’ordre fourni ; chargement async/defer simplifié",
    "Sélecteurs CSS Servo, DOM canonique Rust et CSSOM réactive avec getComputedStyle",
    "Realm persistant par page, événements capture/cible/bulle et microtâches bornées",
    "Aucun module ES, import, fetch, XMLHttpRequest, WebSocket, worker, stockage ou minuteur",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptInput {
    pub url: String,
    pub html: String,
    /// Already authorized classic script sources, in execution order.
    pub scripts: Vec<String>,
    pub user_agent: String,
    #[serde(default)]
    pub stylesheets: Vec<String>,
    #[serde(default)]
    pub external_styles: Vec<genez_css::ExternalStylesheet>,
    #[serde(default = "default_viewport_width")]
    pub viewport_width: f32,
    #[serde(default = "default_viewport_height")]
    pub viewport_height: f32,
    /// Optional canonical snapshot from the renderer; validated before use.
    #[serde(default)]
    pub dom: Option<DomDocument>,
}

fn default_viewport_width() -> f32 {
    800.0
}
fn default_viewport_height() -> f32 {
    600.0
}

impl Default for ScriptInput {
    fn default() -> Self {
        Self {
            url: String::new(),
            html: String::new(),
            scripts: Vec::new(),
            user_agent: String::new(),
            stylesheets: Vec::new(),
            external_styles: Vec::new(),
            viewport_width: default_viewport_width(),
            viewport_height: default_viewport_height(),
            dom: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptOutput {
    pub html: String,
    pub title: Option<String>,
    /// Scripts whose top-level evaluation completed successfully.
    pub executed: usize,
    pub errors: Vec<String>,
    pub console: Vec<String>,
    /// Canonical snapshot retaining stable IDs across requests.
    #[serde(default)]
    pub dom: Option<DomDocument>,
    #[serde(default)]
    pub default_prevented: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScriptDeclaration {
    pub source: Option<String>,
    /// Resolved against the document URL. The caller must authorize the scheme,
    /// destination and redirects before downloading this declaration.
    pub url: Option<String>,
    pub module: bool,
    pub integrity: Option<String>,
}

/// Detect CSP metadata without the presentation inventory's metadata cap.
/// Refuse conservatively if this input cannot be inspected within DOM limits.
pub fn has_csp_meta(html: &str) -> bool {
    if html.len() > MAX_PROTOCOL_BYTES {
        return true;
    }
    let document = Html::parse_document(html);
    if document.tree.nodes().take(MAX_DOM_NODES + 1).count() > MAX_DOM_NODES {
        return true;
    }
    document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .any(|element| {
            element.value().name() == "meta"
                && element
                    .attr("http-equiv")
                    .is_some_and(|value| value.eq_ignore_ascii_case("content-security-policy"))
        })
}

/// Discover executable script declarations. Data scripts and scripts inside
/// inert templates are excluded. This function does not download or execute.
/// The application reports the public script cap if it is reached.
pub fn extract_scripts(html: &str, url: &Url) -> Vec<ScriptDeclaration> {
    if html.len() > MAX_PROTOCOL_BYTES {
        return Vec::new();
    }
    let document = Html::parse_document(html);
    if document.tree.nodes().take(MAX_DOM_NODES + 1).count() > MAX_DOM_NODES {
        return Vec::new();
    }
    document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .filter(|element| element.value().name() == "script")
        .filter(|element| {
            !element
                .ancestors()
                .filter_map(ElementRef::wrap)
                .any(|ancestor| matches!(ancestor.value().name(), "template" | "noscript"))
        })
        .filter_map(|element| {
            let kind = element
                .attr("type")
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let module = kind == "module";
            if !module
                && !matches!(
                    kind.as_str(),
                    "" | "text/javascript"
                        | "application/javascript"
                        | "text/ecmascript"
                        | "application/ecmascript"
                )
            {
                return None;
            }
            let source_url = element.attr("src").map(|source| {
                url.join(source)
                    .map(String::from)
                    .unwrap_or_else(|_| source.to_owned())
            });
            Some(ScriptDeclaration {
                source: source_url.is_none().then(|| element.text().collect()),
                url: source_url,
                module,
                integrity: element.attr("integrity").map(str::to_owned),
            })
        })
        .take(MAX_SCRIPTS)
        .collect()
}

/// A persistent, isolated JavaScript realm for a single loaded document.
/// Production callers must keep this object inside a bounded worker process.
pub struct ScriptSession {
    context: Context,
    snapshot_hook: boa_engine::object::JsObject,
    executor: Rc<BoundedJobs>,
    executed: usize,
    errors: Vec<String>,
}

impl ScriptSession {
    /// Initialize a realm without evaluating the supplied scripts. The caller
    /// evaluates them explicitly, allowing persistent workers to control tasks.
    pub fn new(input: ScriptInput) -> Result<Self, String> {
        validate_input(&input)?;
        let document = match input.dom {
            Some(document) => {
                document.validate().map_err(|error| error.to_string())?;
                document
            }
            None => DomDocument::parse(&input.html).map_err(|error| error.to_string())?,
        };
        let seed_json = serde_json::to_string(&serde_json::json!({"root":document.root,"url":input.url,"user_agent":input.user_agent,"viewport_width":input.viewport_width,"viewport_height":input.viewport_height})).map_err(|error| error.to_string())?;
        let executor = Rc::new(BoundedJobs::default());
        let mut context = Context::builder()
            .job_executor(executor.clone())
            .module_loader(Rc::new(IdleModuleLoader))
            .can_block(false)
            .build()
            .map_err(|error| format!("Initialisation JavaScript : {error}"))?;
        let limits = context.runtime_limits_mut();
        limits.set_loop_iteration_limit(LOOP_ITERATION_LIMIT);
        limits.set_recursion_limit(128);
        limits.set_stack_size_limit(1_024);
        limits.set_backtrace_limit(8);
        context.insert_data(host::HostState {
            page: RefCell::new(host::HostPage {
                document,
                url: Url::parse(&input.url).map_err(|error| error.to_string())?,
                stylesheets: input.stylesheets,
                external_styles: input.external_styles,
                viewport: Viewport {
                    width: input.viewport_width,
                    height: input.viewport_height,
                },
                style_engine: StyleEngine::new(),
                computed: None,
            }),
        });
        context
            .register_global_property(
                js_string!("__genezSeed"),
                JsString::from(seed_json.as_str()),
                Attribute::all(),
            )
            .map_err(|error| error.to_string())?;
        context
            .register_global_builtin_callable(
                js_string!("__genezDOM"),
                1,
                NativeFunction::from_fn_ptr(host::dom_native),
            )
            .map_err(|error| error.to_string())?;
        let snapshot_hook = context
            .eval(Source::from_bytes(include_str!("dom.js")))
            .map_err(|error| format!("Initialisation du DOM : {error}"))?
            .as_callable()
            .ok_or_else(|| "Le DOM n’a pas fourni son sérialiseur.".to_owned())?;
        Ok(Self {
            context,
            snapshot_hook,
            executor,
            executed: 0,
            errors: Vec::new(),
        })
    }

    pub fn evaluate(&mut self, scripts: &[String]) -> Result<ScriptOutput, String> {
        validate_scripts(scripts)?;
        self.executor.reset();
        for (index, script) in scripts.iter().enumerate() {
            match self.context.eval(Source::from_bytes(script)) {
                Ok(_) => self.executed = self.executed.saturating_add(1),
                Err(error) => self.record_error(&format!("Script {} : {error}", index + 1)),
            }
            if let Err(error) = self.context.run_jobs() {
                self.record_error(&format!("Microtâches : {error}"));
                break;
            }
        }
        if let Err(error) = self.snapshot_hook.call(
            &JsValue::undefined(),
            &[js_string!("ready").into()],
            &mut self.context,
        ) {
            self.record_error(&format!("Événements de chargement : {error}"));
        }
        if let Err(error) = self.context.run_jobs() {
            self.record_error(&format!("Microtâches : {error}"));
        }
        self.snapshot()
    }

    pub fn dispatch(&mut self, selector: &str, event_type: &str) -> Result<ScriptOutput, String> {
        if selector.len() > 4_096
            || event_type.is_empty()
            || event_type.len() > 128
            || event_type.chars().any(char::is_control)
        {
            return Err("Cible ou type d’événement invalide.".into());
        }
        self.executor.reset();
        let prevented = self
            .snapshot_hook
            .call(
                &JsValue::undefined(),
                &[
                    js_string!("dispatch").into(),
                    JsString::from(selector).into(),
                    JsString::from(event_type).into(),
                ],
                &mut self.context,
            )
            .map_err(|error| format!("Événement : {error}"))?
            .as_boolean()
            .unwrap_or(false);
        if let Err(error) = self.context.run_jobs() {
            self.record_error(&format!("Microtâches : {error}"));
        }
        let mut output = self.snapshot()?;
        output.default_prevented = prevented;
        Ok(output)
    }

    pub fn snapshot(&mut self) -> Result<ScriptOutput, String> {
        let result = self
            .snapshot_hook
            .call(&JsValue::undefined(), &[], &mut self.context)
            .map_err(|error| format!("Sérialisation du DOM : {error}"))?
            .to_string(&mut self.context)
            .map_err(|error| error.to_string())?
            .to_std_string_escaped();
        if result.len() > MAX_PROTOCOL_BYTES {
            return Err("La sortie JavaScript dépasse 2 Mio.".into());
        }
        let state: DomSnapshot = serde_json::from_str(&result)
            .map_err(|error| format!("Snapshot DOM invalide : {error}"))?;
        let document = self
            .context
            .get_data::<host::HostState>()
            .ok_or("DOM host unavailable")?
            .page
            .borrow()
            .document
            .clone();
        document.validate().map_err(|error| error.to_string())?;
        let mut errors = self.errors.clone();
        errors.extend(
            state
                .errors
                .into_iter()
                .map(|error| short_error(&error))
                .take(64usize.saturating_sub(errors.len())),
        );
        let output = ScriptOutput {
            html: document
                .serialize_html()
                .map_err(|error| error.to_string())?,
            title: state.title.filter(|title| !title.is_empty()),
            executed: self.executed,
            errors,
            console: state.console,
            dom: Some(document),
            default_prevented: false,
        };
        if serde_json::to_vec(&output)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_PROTOCOL_BYTES
        {
            return Err("La sortie JavaScript dépasse 2 Mio.".into());
        }
        Ok(output)
    }

    pub fn resize(&mut self, width: f32, height: f32) -> Result<ScriptOutput, String> {
        if !width.is_finite()
            || !height.is_finite()
            || !(1.0..=16384.0).contains(&width)
            || !(1.0..=16384.0).contains(&height)
        {
            return Err("Dimensions du viewport invalides.".into());
        }
        {
            let mut page = self
                .context
                .get_data::<host::HostState>()
                .ok_or("DOM host unavailable")?
                .page
                .borrow_mut();
            page.viewport = Viewport { width, height };
            page.computed = None;
        }
        self.executor.reset();
        self.snapshot_hook
            .call(
                &JsValue::undefined(),
                &[js_string!("resize").into()],
                &mut self.context,
            )
            .map_err(|error| format!("Resize : {error}"))?;
        if let Err(error) = self.context.run_jobs() {
            self.record_error(&format!("Microtâches : {error}"));
        }
        self.snapshot()
    }

    fn record_error(&mut self, error: &str) {
        if self.errors.len() < 64 {
            self.errors.push(short_error(error));
        }
    }
}

/// Compatibility entry point: one realm, one batch, one snapshot.
pub fn execute(input: ScriptInput) -> Result<ScriptOutput, String> {
    let scripts = input.scripts.clone();
    ScriptSession::new(input)?.evaluate(&scripts)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PageWorkerRequest {
    Open {
        input: ScriptInput,
    },
    Evaluate {
        scripts: Vec<String>,
    },
    Dispatch {
        selector: String,
        event_type: String,
    },
    Resize {
        width: f32,
        height: f32,
    },
    Snapshot,
    Close,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PageWorkerResponse {
    pub output: Option<ScriptOutput>,
    pub error: Option<String>,
    pub closed: bool,
}

/// JSON Lines protocol: one bounded line and one flushed response per request.
/// The process retains one realm; `open` replaces it and `close` terminates it.
pub fn run_page_worker() -> Result<(), String> {
    apply_page_process_limits()?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    let mut session: Option<ScriptSession> = None;
    loop {
        let mut bytes = Vec::new();
        let count = input
            .by_ref()
            .take(MAX_PROTOCOL_BYTES as u64 + 2)
            .read_until(b'\n', &mut bytes)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Ok(());
        }
        if bytes.len() > MAX_PROTOCOL_BYTES + 1 || bytes.last() != Some(&b'\n') {
            return Err("Trame du worker persistante invalide ou supérieure à 2 Mio.".into());
        }
        bytes.pop();
        let parsed = serde_json::from_slice::<PageWorkerRequest>(&bytes);
        let mut closed = false;
        let result = match parsed {
            Err(error) => Err(format!("Requête persistante invalide : {error}")),
            Ok(PageWorkerRequest::Open { input }) => {
                let scripts = input.scripts.clone();
                // Drop the old realm even if the next open request is invalid.
                session = None;
                match ScriptSession::new(input) {
                    Ok(mut next) => {
                        let result = next.evaluate(&scripts);
                        session = Some(next);
                        result
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(PageWorkerRequest::Evaluate { scripts }) => match session.as_mut() {
                Some(session) => session.evaluate(&scripts),
                None => Err("Aucune page ouverte.".into()),
            },
            Ok(PageWorkerRequest::Dispatch {
                selector,
                event_type,
            }) => match session.as_mut() {
                Some(session) => session.dispatch(&selector, &event_type),
                None => Err("Aucune page ouverte.".into()),
            },
            Ok(PageWorkerRequest::Snapshot) => match session.as_mut() {
                Some(session) => session.snapshot(),
                None => Err("Aucune page ouverte.".into()),
            },
            Ok(PageWorkerRequest::Resize { width, height }) => match session.as_mut() {
                Some(session) => session.resize(width, height),
                None => Err("Aucune page ouverte.".into()),
            },
            Ok(PageWorkerRequest::Close) => {
                closed = true;
                Err(String::new())
            }
        };
        let response = if closed {
            PageWorkerResponse {
                output: None,
                error: None,
                closed: true,
            }
        } else {
            match result {
                Ok(snapshot) => PageWorkerResponse {
                    output: Some(snapshot),
                    error: None,
                    closed: false,
                },
                Err(error) => PageWorkerResponse {
                    output: None,
                    error: Some(short_error(&error)),
                    closed: false,
                },
            }
        };
        let bytes = serde_json::to_vec(&response).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_PROTOCOL_BYTES {
            return Err("Réponse persistante supérieure à 2 Mio.".into());
        }
        output
            .write_all(&bytes)
            .and_then(|()| output.write_all(b"\n"))
            .and_then(|()| output.flush())
            .map_err(|error| error.to_string())?;
        if closed {
            return Ok(());
        }
    }
}

/// A single request/response worker protocol. The parent closes stdin after
/// writing one JSON request, then reads one bounded JSON response from stdout.
pub fn run_worker() -> Result<(), String> {
    apply_process_limits()?;
    let mut request = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_PROTOCOL_BYTES as u64 + 1)
        .read_to_end(&mut request)
        .map_err(|error| format!("Lecture du protocole JavaScript : {error}"))?;
    if request.len() > MAX_PROTOCOL_BYTES {
        return Err("L’entrée du worker dépasse 2 Mio.".into());
    }
    let input: ScriptInput = serde_json::from_slice(&request)
        .map_err(|error| format!("Entrée du worker invalide : {error}"))?;
    let output = execute(input)?;
    let response = serde_json::to_vec(&output).map_err(|error| error.to_string())?;
    if response.len() > MAX_PROTOCOL_BYTES {
        return Err("La sortie du worker dépasse 2 Mio.".into());
    }
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&response)
        .map_err(|error| error.to_string())?;
    stdout.flush().map_err(|error| error.to_string())
}

#[cfg(target_os = "linux")]
fn apply_process_limits() -> Result<(), String> {
    use nix::sys::resource::{setrlimit, Resource};
    const MEMORY_LIMIT: u64 = 512 * 1024 * 1024;
    setrlimit(Resource::RLIMIT_AS, MEMORY_LIMIT, MEMORY_LIMIT)
        .map_err(|error| format!("Limite mémoire du worker indisponible : {error}"))?;
    setrlimit(Resource::RLIMIT_CPU, 2, 2)
        .map_err(|error| format!("Limite CPU du worker indisponible : {error}"))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn apply_process_limits() -> Result<(), String> {
    // The parent always enforces a wall-clock deadline. Native memory/CPU
    // limits must be supplied by the platform before production use there.
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_page_process_limits() -> Result<(), String> {
    use nix::sys::resource::{setrlimit, Resource};
    const MEMORY_LIMIT: u64 = 512 * 1024 * 1024;
    setrlimit(Resource::RLIMIT_AS, MEMORY_LIMIT, MEMORY_LIMIT)
        .map_err(|error| error.to_string())?;
    setrlimit(Resource::RLIMIT_CPU, 30, 30).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn apply_page_process_limits() -> Result<(), String> {
    Ok(())
}

fn validate_input(input: &ScriptInput) -> Result<(), String> {
    let url = Url::parse(&input.url).map_err(|_| "URL JavaScript invalide.".to_owned())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Origine JavaScript HTTP(S) sans identifiants requise.".into());
    }
    if input.url.len() > 8_192 || input.user_agent.len() > 512 {
        return Err("URL ou user agent JavaScript trop long.".into());
    }
    if !input.viewport_width.is_finite()
        || !input.viewport_height.is_finite()
        || !(1.0..=16384.0).contains(&input.viewport_width)
        || !(1.0..=16384.0).contains(&input.viewport_height)
    {
        return Err("Dimensions du viewport invalides.".into());
    }
    if input.stylesheets.len() > 64
        || input.stylesheets.iter().map(String::len).sum::<usize>() > 512 * 1024
    {
        return Err("Limite de feuilles CSS JavaScript dépassée.".into());
    }
    if input.external_styles.len() > 64
        || input
            .external_styles
            .iter()
            .map(|sheet| sheet.css.len())
            .sum::<usize>()
            > 1024 * 1024
        || input
            .external_styles
            .iter()
            .any(|sheet| sheet.url.len() > 8_192 || sheet.css.len() > 512 * 1024)
    {
        return Err("Limite des feuilles CSS externes dépassée.".into());
    }
    if input.scripts.len() > MAX_SCRIPTS {
        return Err(format!(
            "Limite de {MAX_SCRIPTS} scripts par document dépassée."
        ));
    }
    if input.html.len() > MAX_PROTOCOL_BYTES
        || input.scripts.iter().map(String::len).sum::<usize>() > MAX_PROTOCOL_BYTES
        || serde_json::to_vec(input)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_PROTOCOL_BYTES
    {
        return Err("L’entrée JavaScript dépasse 2 Mio.".into());
    }
    Ok(())
}

fn validate_scripts(scripts: &[String]) -> Result<(), String> {
    if scripts.len() > MAX_SCRIPTS
        || scripts.iter().map(String::len).sum::<usize>() > MAX_PROTOCOL_BYTES
    {
        return Err("Budget de scripts dépassé.".into());
    }
    Ok(())
}

fn short_error(error: &str) -> String {
    error
        .chars()
        .filter(|character| !character.is_control() || character.is_whitespace())
        .take(2_048)
        .collect()
}

#[derive(Default)]
struct BoundedJobs {
    queue: RefCell<VecDeque<Job>>,
    enqueued: Cell<usize>,
    exceeded: Cell<bool>,
    unsupported: Cell<bool>,
}

impl BoundedJobs {
    fn reset(&self) {
        self.enqueued.set(0);
        self.exceeded.set(false);
        self.unsupported.set(false);
    }
}

impl JobExecutor for BoundedJobs {
    fn enqueue_job(self: Rc<Self>, job: Job, _: &mut Context) {
        if !matches!(job, Job::PromiseJob(_) | Job::GenericJob(_)) {
            self.unsupported.set(true);
            return;
        }
        if self.enqueued.get() >= MAX_JOBS {
            self.exceeded.set(true);
            return;
        }
        self.enqueued.set(self.enqueued.get() + 1);
        self.queue.borrow_mut().push_back(job);
    }

    fn run_jobs(self: Rc<Self>, context: &mut Context) -> JsResult<()> {
        loop {
            if self.exceeded.get() || self.unsupported.replace(false) {
                self.queue.borrow_mut().clear();
                return Err(JsNativeError::range()
                    .with_message(if self.exceeded.get() {
                        "Limite de 512 microtâches dépassée."
                    } else {
                        "Tâche asynchrone native ou import non pris en charge."
                    })
                    .into());
            }
            let Some(job) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            let result = match job {
                Job::PromiseJob(job) => job.call(context),
                Job::GenericJob(job) => job.call(context),
                _ => unreachable!("only synchronous jobs enter this queue"),
            };
            if let Err(error) = result {
                self.queue.borrow_mut().clear();
                return Err(error);
            }
            context.clear_kept_objects();
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct DomSnapshot {
    title: Option<String>,
    errors: Vec<String>,
    console: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(script: &str) -> ScriptInput {
        ScriptInput {url:"https://example.test/page".into(),html:"<!doctype html><html><head><title>Initial</title></head><body><p id='app'>Initial</p></body></html>".into(),scripts:vec![script.into()],user_agent:concat!("Genez/", env!("CARGO_PKG_VERSION")).into(),..ScriptInput::default()}
    }

    #[test]
    fn executes_modern_javascript_against_real_mutable_dom() {
        let result = execute(input(
            r#"
            const values = [1, 2, 3].map(value => value * 2);
            class Message { constructor(value) { this.value = value; } }
            let message = new Message({ text: `Somme ${values.reduce((a, b) => a + b, 0)}` });
            document.getElementById('app').textContent = message.value?.text ?? 'absent';
            document.title = 'JavaScript moderne';
            console.log('ok', values.length);
        "#,
        ))
        .unwrap();
        assert_eq!(result.executed, 1);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(result.html.contains("Somme 12"));
        assert_eq!(result.title.as_deref(), Some("JavaScript moderne"));
        assert_eq!(result.console, vec!["log: ok 3"]);
    }

    #[test]
    fn creates_moves_removes_and_escapes_dom_nodes() {
        let result = execute(input(
            r#"
            const paragraph = document.createElement('p');
            paragraph.className = 'notice';
            paragraph.textContent = '<script>alert(1)</script>';
            document.body.appendChild(paragraph);
            document.querySelector('#app').remove();
        "#,
        ))
        .unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(result.html.contains("class=\"notice\""));
        assert!(result
            .html
            .contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!result.html.contains("id=\"app\""));
    }

    #[test]
    fn inner_html_is_parsed_and_can_be_queried() {
        let result = execute(input(r#"
            document.querySelector('#app').innerHTML = '<strong class="result">Before</strong><span data-value="yes">B</span>';
            document.querySelector('p .result').textContent = 'After';
            document.querySelector('[data-value="yes"]').setAttribute('title', 'present');
            if (document.querySelectorAll('p span').length !== 1) throw new Error('selector failed');
        "#)).unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(result.html.contains(">After</strong>"));
        assert!(result.html.contains("title=\"present\""));
    }

    #[test]
    fn promise_jobs_and_loading_events_mutate_the_snapshot() {
        let result = execute(input(r#"
            document.addEventListener('DOMContentLoaded', () => {
                Promise.resolve().then(() => { document.querySelector('#app').textContent = 'Promise complete'; });
            });
        "#)).unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(result.html.contains("Promise complete"));
    }

    #[test]
    fn async_await_runs_through_bounded_promise_checkpoints() {
        let result = execute(input(
            r#"
            async function update() {
                const value = await Promise.resolve('Async complete');
                document.querySelector('#app').textContent = value;
            }
            update();
        "#,
        ))
        .unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(result.html.contains("Async complete"));
    }

    #[test]
    fn dynamically_added_script_remains_inert_and_no_native_io_is_exposed() {
        let result = execute(input(r#"
            document.body.innerHTML = '<script>document.title="unsafe";</script><p>Visible</p>';
            if (typeof process !== 'undefined' || typeof require !== 'undefined') throw Error('host exposure');
            try { fetch('https://leak.example/'); } catch (error) { console.log('fetch blocked'); }
            try { document.cookie = 'secret=value'; } catch (error) { console.log('cookie blocked'); }
        "#)).unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.title.as_deref(), Some("Initial"));
        assert!(result.html.contains("Visible"));
        assert_eq!(
            result.console,
            vec!["log: fetch blocked", "log: cookie blocked"]
        );
    }

    #[test]
    fn each_document_has_a_fresh_javascript_realm() {
        execute(input(
            "globalThis.secret = 'private'; Object.prototype.polluted = true;",
        ))
        .unwrap();
        let result = execute(input(
            "document.title = typeof secret + ':' + String(({}).polluted);",
        ))
        .unwrap();
        assert_eq!(result.title.as_deref(), Some("undefined:undefined"));
    }

    #[test]
    fn persistent_session_keeps_closures_listeners_and_stable_node_ids() {
        let request = input(
            r#"
            let count = 0;
            const target = document.getElementById('app');
            target.addEventListener('click', () => {
                count++;
                Promise.resolve().then(() => { target.textContent = `Count ${count}`; });
            });
        "#,
        );
        let scripts = request.scripts.clone();
        let mut session = ScriptSession::new(request).unwrap();
        let initial = session.evaluate(&scripts).unwrap();
        let original_id = initial
            .dom
            .as_ref()
            .unwrap()
            .query_selector("#app")
            .unwrap()
            .unwrap();
        let first = session.dispatch("#app", "click").unwrap();
        assert!(first.html.contains("Count 1"), "{}", first.html);
        let second = session.dispatch("#app", "click").unwrap();
        assert!(second.html.contains("Count 2"), "{}", second.html);
        assert_eq!(second.executed, 1);
        assert_eq!(
            second.dom.as_ref().unwrap().query_selector("#app").unwrap(),
            Some(original_id)
        );
        let next = session
            .evaluate(&["document.title = String(count);".into()])
            .unwrap();
        assert_eq!(next.title.as_deref(), Some("2"));
        assert_eq!(next.executed, 2);
    }

    #[test]
    fn cssom_mutations_invalidate_computed_styles_and_live_declarations() {
        let mut request = input(
            r#"
            const target = document.querySelector('body > p:nth-child(1):not(.hidden)');
            const computed = getComputedStyle(target);
            target.classList.add('warm');
            if (computed.color !== 'rgb(255, 0, 0)') throw Error('class cascade: ' + computed.color);
            target.style.setProperty('--accent', '#00ff00');
            target.style.color = 'var(--accent)';
            if (getComputedStyle(target).color !== 'rgb(0, 255, 0)') throw Error('variable cascade');
            target.style.cssText = 'font-size: 20px; padding: 4px; opacity: 0.5';
            if (target.style.fontSize !== '20px') throw Error('camelCase CSSOM');
            if (getComputedStyle(target).fontSize !== '20px') throw Error('font-size cascade');
            if (target.style.removeProperty('opacity') !== '0.5') throw Error('removeProperty');
            target.dataset.testValue = 'retained';
            if (Object.keys(target.dataset)[0] !== 'testValue') throw Error('dataset ownKeys');
            document.title = computed.fontSize;
        "#,
        );
        request.stylesheets.push(".warm { color: red; }".into());
        let output = execute(request).unwrap();
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert_eq!(output.title.as_deref(), Some("20px"));
        assert!(output.html.contains("data-test-value=\"retained\""));
        assert!(output.dom.as_ref().unwrap().revision > 0);
    }

    #[test]
    fn events_follow_capture_target_bubble_and_once_semantics() {
        let output = execute(input(r#"
            const order = [];
            const target = document.getElementById('app');
            document.body.addEventListener('click', () => order.push('capture'), true);
            document.body.addEventListener('click', () => order.push('bubble'));
            target.addEventListener('click', event => { order.push('target'); event.preventDefault(); }, { once: true });
            const first = target.dispatchEvent(new Event('click', { bubbles: true, cancelable: true }));
            if (first !== false) throw Error('cancelable event');
            target.click();
            document.title = order.join(',');
        "#)).unwrap();
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert_eq!(
            output.title.as_deref(),
            Some("capture,target,bubble,capture,bubble")
        );
    }

    #[test]
    fn resizing_changes_viewport_media_styles_and_emits_resize() {
        let mut request = input(
            r#"
            window.addEventListener('resize', () => {
                document.title = `${innerWidth}x${innerHeight}`;
                document.querySelector('#app').textContent = getComputedStyle(document.querySelector('#app')).color;
            });
        "#,
        );
        request
            .stylesheets
            .push("#app {color:red} @media (min-width: 1000px) { #app {color:blue} }".into());
        let scripts = request.scripts.clone();
        let mut session = ScriptSession::new(request).unwrap();
        session.evaluate(&scripts).unwrap();
        let output = session.resize(1200.0, 700.0).unwrap();
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert_eq!(output.title.as_deref(), Some("1200x700"));
        assert!(output.html.contains("rgb(0, 0, 255)"), "{}", output.html);
        assert!(session.resize(f32::INFINITY, 600.0).is_err());
    }

    #[test]
    fn canonical_input_is_used_and_hostile_snapshots_are_rejected() {
        let mut request =
            input("document.title = document.querySelector('#canonical').textContent;");
        request.dom = Some(DomDocument::parse("<p id='canonical'>Canonical input</p>").unwrap());
        let output = execute(request).unwrap();
        assert_eq!(output.title.as_deref(), Some("Canonical input"));
        let mut request = input("");
        let mut document = DomDocument::default();
        document.nodes[document.root.0].children.push(document.root);
        request.dom = Some(document);
        assert!(ScriptSession::new(request).is_err());
    }

    #[test]
    fn template_contents_are_inert_detached_fragments_that_can_be_cloned() {
        let output = execute(input(r#"
            const template = document.createElement('template');
            template.innerHTML = '<p id="inside-template">cloned</p><script>throw Error("inert")</script>';
            document.body.appendChild(template);
            if (document.getElementById('inside-template') !== null) throw Error('template leaked into document tree');
            if (template.content.parentNode !== null || template.content.isConnected) throw Error('template fragment parent');
            if (template.childNodes.length !== 0 || template.textContent !== '') throw Error('template child nodes');
            const fragment = template.content.cloneNode(true);
            fragment.querySelector('p').textContent = 'Live clone';
            document.body.appendChild(fragment);
            document.title = document.querySelector('#inside-template').textContent;
        "#)).unwrap();
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert_eq!(output.title.as_deref(), Some("Live clone"));
    }

    #[test]
    fn promise_budget_resets_between_requests_without_recreating_the_realm() {
        let request = input("globalThis.counter = 0;");
        let scripts = request.scripts.clone();
        let mut session = ScriptSession::new(request).unwrap();
        session.evaluate(&scripts).unwrap();
        for _ in 0..3 {
            let output = session.evaluate(&["for(let i=0;i<300;i++) Promise.resolve().then(() => counter++); document.title=String(counter);".into()]).unwrap();
            assert!(output.errors.is_empty(), "{:?}", output.errors);
        }
        let output = session
            .evaluate(&["document.title=String(counter);".into()])
            .unwrap();
        assert_eq!(output.title.as_deref(), Some("900"));
    }

    #[test]
    fn loop_and_promise_limits_terminate_with_diagnostics() {
        let result = execute(input("while (true) {}")).unwrap();
        assert!(!result.errors.is_empty());
        let result = execute(input(
            "const again = () => Promise.resolve().then(again); again();",
        ))
        .unwrap();
        assert!(result
            .errors
            .iter()
            .any(|error| error.contains("microtâches")));
    }

    #[test]
    fn protocol_limits_and_private_origin_are_rejected() {
        let mut request = input("");
        request.html = "x".repeat(MAX_PROTOCOL_BYTES + 1);
        assert!(execute(request).is_err());
        let mut request = input("");
        request.url = "file:///etc/passwd".into();
        assert!(execute(request).is_err());
    }

    #[test]
    fn discovers_inline_external_and_module_scripts_in_order_without_data_scripts() {
        let declarations = extract_scripts(
            "<script>const x=1;</script><script src='/app.js'></script><script type='module'>import 'x';</script><script type='application/ld+json'>{}</script><template><script>bad()</script></template>",
            &Url::parse("https://example.test/a").unwrap(),
        );
        assert_eq!(declarations.len(), 3);
        assert_eq!(declarations[0].source.as_deref(), Some("const x=1;"));
        assert_eq!(
            declarations[1].url.as_deref(),
            Some("https://example.test/app.js")
        );
        assert!(declarations[2].module);
    }

    #[test]
    fn csp_after_many_metadata_entries_and_script_integrity_remain_detectable() {
        let mut html = "<meta name='example' content='test'>".repeat(100);
        html.push_str("<meta http-equiv='Content-Security-Policy' content=\"script-src 'none'\"><script src='/app.js' integrity='sha256-test'></script>");
        assert!(has_csp_meta(&html));
        let scripts = extract_scripts(&html, &Url::parse("https://example.test/").unwrap());
        assert_eq!(scripts[0].integrity.as_deref(), Some("sha256-test"));
    }
}
