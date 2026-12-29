use crate::{
    cookies::SessionCookies,
    ports::{FetchRequest, NetworkPort, ScriptPort},
};
use genez_domain::{
    analysis::{AnalysisEvent, EventKind, EventOutcome},
    security::{RequestKind, SecuritySettings},
};
use genez_engine::{Document, ResourceKind, WebEngine};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use url::Url;

const MAX_REDIRECTS: usize = 8;
const NAVIGATION_DEADLINE: Duration = Duration::from_secs(30);

pub struct NavigationReport {
    pub url: String,
    pub document: Option<Document>,
    pub events: Vec<AnalysisEvent>,
    pub error: Option<String>,
    pub session_active: bool,
    pub page_session: bool,
    pub default_navigation: Option<String>,
}

pub fn normalize_address(input: &str) -> Result<Url, String> {
    normalize_address_for_navigation(input, false)
}

pub(crate) fn normalize_address_for_navigation(
    input: &str,
    preserve_fragment: bool,
) -> Result<Url, String> {
    let input = input.trim();
    if input.is_empty() || input.len() > 8192 || input.chars().any(char::is_control) {
        return Err("Saisissez une adresse ou une recherche (8 192 octets maximum).".into());
    }
    if input
        .split(['/', '?', '#'])
        .next()
        .and_then(|authority| authority.split_once('@'))
        .is_some_and(|(credentials, _)| credentials.contains(':'))
    {
        return Err("Les identifiants dans une URL sont refusés.".into());
    }
    // Distinguish a host:port from an explicit scheme before considering a
    // search. Unsupported schemes must never leak their payload to a search
    // provider, especially file names and embedded credentials.
    let explicit_scheme = input.split_once(':').is_some_and(|(scheme, rest)| {
        let valid_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        let port = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host_port = !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
            && !matches!(
                scheme.to_ascii_lowercase().as_str(),
                "http"
                    | "https"
                    | "javascript"
                    | "data"
                    | "file"
                    | "ftp"
                    | "mailto"
                    | "about"
                    | "blob"
                    | "ws"
                    | "wss"
                    | "ssh"
                    | "ipfs"
                    | "ipns"
                    | "chrome"
            );
        valid_scheme && !host_port
    });
    let address = if explicit_scheme || input.contains("://") {
        if !(input
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            || input
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case("https://")))
        {
            return Err("Seules les adresses HTTP et HTTPS sont prises en charge.".into());
        }
        input.to_owned()
    } else if input.chars().any(char::is_whitespace) || !looks_like_address(input) {
        let mut search =
            Url::parse("https://duckduckgo.com/").expect("The fixed search provider URL is valid");
        search.query_pairs_mut().append_pair("q", input);
        if search.as_str().len() > 8192 {
            return Err("La recherche encodée dépasse 8 192 octets.".into());
        }
        return Ok(search);
    } else {
        format!("https://{input}")
    };
    if address.contains('\\') {
        return Err("Adresse web invalide.".into());
    }
    let mut url = Url::parse(&address).map_err(|_| "Adresse web invalide.".to_string())?;
    if url.as_str().len() > 8192 {
        return Err("L’adresse encodée dépasse 8 192 octets.".into());
    }
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err("Seules les adresses HTTP et HTTPS sont prises en charge.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Les identifiants dans une URL sont refusés.".into());
    }
    if !preserve_fragment {
        url.set_fragment(None);
    }
    Ok(url)
}

fn looks_like_address(input: &str) -> bool {
    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    authority.eq_ignore_ascii_case("localhost")
        || authority.contains(['.', ':', '[', ']', '@'])
        || input.contains('/')
}

pub(crate) struct NavigationJob {
    pub tab_id: u64,
    pub generation: u64,
    pub epoch: u64,
    pub url: Url,
    pub settings: SecuritySettings,
    pub cancelled: Arc<AtomicBool>,
    pub local_html: Option<String>,
    pub viewport: genez_css::Viewport,
}

pub(crate) fn run_navigation(
    job: &NavigationJob,
    network: &dyn NetworkPort,
    engine: &dyn WebEngine,
    scripts: &dyn ScriptPort,
    cookies: &Mutex<SessionCookies>,
) -> NavigationReport {
    run_navigation_with_page(job, network, engine, scripts, cookies, None)
}

pub(crate) fn run_navigation_with_page(
    job: &NavigationJob,
    network: &dyn NetworkPort,
    engine: &dyn WebEngine,
    scripts: &dyn ScriptPort,
    cookies: &Mutex<SessionCookies>,
    page: Option<&dyn crate::PagePort>,
) -> NavigationReport {
    let mut report = NavigationReport {
        url: job.url.to_string(),
        document: None,
        events: Vec::new(),
        error: None,
        session_active: false,
        page_session: false,
        default_navigation: None,
    };
    let started = Instant::now();
    if let Some(html) = &job.local_html {
        finish_document(
            job,
            &job.url,
            html,
            &[],
            None,
            network,
            engine,
            scripts,
            cookies,
            started,
            &mut report,
            page,
        );
        return report;
    }
    let mut current = job.url.clone();
    let mut visited = std::collections::HashSet::new();
    for hop in 0..=MAX_REDIRECTS {
        if job.cancelled.load(Ordering::Acquire) {
            report.error = Some("Navigation arrêtée.".into());
            return report;
        }
        if started.elapsed() > NAVIGATION_DEADLINE {
            report.error = Some("Délai global de navigation dépassé.".into());
            return report;
        }
        let decision = job
            .settings
            .evaluate(&job.url, &current, RequestKind::Document);
        if !decision.allowed {
            report.events.push(event(
                job.tab_id,
                &current,
                EventKind::Security,
                EventOutcome::Blocked,
                &decision.reason,
                0,
            ));
            report.error = Some(decision.reason);
            return report;
        }
        if !visited.insert(current.to_string()) {
            report.error = Some("Boucle de redirection refusée.".into());
            return report;
        }
        let cookie_header = cookies.lock().ok().and_then(|mut jar| {
            if jar.epoch != job.epoch {
                return None;
            }
            if job.settings.cookies == genez_domain::security::CookiePolicy::SessionFirstParty {
                return jar.header(job.tab_id, job.epoch, &current, job.settings.cookies);
            }
            jar.sites
                .lock()
                .ok()?
                .header(&crate::site_cookies::Access::resource(
                    &job.settings,
                    &current,
                    &job.url,
                    true,
                ))
        });
        let request = FetchRequest {
            url: current.clone(),
            settings: job.settings.clone(),
            cookie_header,
            cancelled: job.cancelled.clone(),
        };
        let crate::DocumentResponse { response, original } = match network.fetch_document(&request)
        {
            Ok(response) => response,
            Err(error) => {
                report.events.push(event(
                    job.tab_id,
                    &current,
                    EventKind::Request,
                    EventOutcome::Failed,
                    &error,
                    0,
                ));
                report.error = Some(error);
                return report;
            }
        };
        if job.cancelled.load(Ordering::Acquire) {
            report.error = Some("Navigation arrêtée.".into());
            return report;
        }
        if started.elapsed() > NAVIGATION_DEADLINE {
            report.error = Some("Délai global de navigation dépassé.".into());
            return report;
        }
        report.events.push(event(
            job.tab_id,
            &current,
            EventKind::Request,
            if response.status >= 400 {
                EventOutcome::Failed
            } else {
                EventOutcome::Allowed
            },
            &format!("HTTP {} · document principal", response.status),
            response.bytes,
        ));
        for (key, value) in &response.headers {
            if key.eq_ignore_ascii_case("set-cookie") {
                if let Ok(mut jar) = cookies.lock() {
                    let (name, accepted) = if job.settings.cookies
                        == genez_domain::security::CookiePolicy::SessionFirstParty
                    {
                        jar.ingest(job.tab_id, job.epoch, &current, job.settings.cookies, value)
                    } else {
                        let accepted = jar.epoch == job.epoch
                            && !job.cancelled.load(Ordering::Acquire)
                            && jar.sites.lock().is_ok_and(|mut store| {
                                store.set(
                                    &crate::site_cookies::Access::resource(
                                        &job.settings,
                                        &current,
                                        &job.url,
                                        true,
                                    ),
                                    value,
                                )
                            });
                        ("cookie".to_owned(), accepted)
                    };
                    let mut entry = event(
                        job.tab_id,
                        &current,
                        EventKind::Cookie,
                        if accepted {
                            EventOutcome::Allowed
                        } else {
                            EventOutcome::Blocked
                        },
                        "Valeur exclue du journal",
                        0,
                    );
                    entry.resource = name;
                    report.events.push(entry);
                }
            } else if matches!(
                key.to_ascii_lowercase().as_str(),
                "content-security-policy"
                    | "referrer-policy"
                    | "permissions-policy"
                    | "x-content-type-options"
                    | "strict-transport-security"
                    | "content-type"
                    | "server"
            ) {
                let detail = format!("{key} · présent, valeur non journalisée");
                report.events.push(event(
                    job.tab_id,
                    &current,
                    EventKind::Metadata,
                    EventOutcome::Observed,
                    &detail,
                    0,
                ));
            }
        }
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                report.error = Some("Limite de 8 redirections atteinte.".into());
                return report;
            }
            let Some(location) = response.header("location") else {
                report.error = Some("Redirection sans destination.".into());
                return report;
            };
            current = match current.join(location) {
                Ok(next) => next,
                Err(_) => {
                    report.error = Some("Destination de redirection invalide.".into());
                    return report;
                }
            };
            current.set_fragment(None);
            continue;
        }
        // Error responses often contain a useful HTML page (404, consent or
        // rate limiting). Keep the failed request in the audit, and present
        // supported response bodies through the same protected page pipeline.
        if !(200..600).contains(&response.status) || response.status == 304 {
            report.error = Some(format!("Le serveur a répondu HTTP {}.", response.status));
            return report;
        }
        let content_type = response
            .header("content-type")
            .unwrap_or("text/html")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            content_type.as_str(),
            "text/html" | "application/xhtml+xml" | "text/plain"
        ) {
            report.error = Some("Ce type de document n’est pas encore pris en charge.".into());
            return report;
        }
        let html = if content_type == "text/plain" {
            format!(
                "<html><body><pre>{}</pre></body></html>",
                escape_text(&response.body)
            )
        } else {
            response.body
        };
        finish_document(
            job,
            &current,
            &html,
            &response.headers,
            original.filter(|_| content_type != "text/plain"),
            network,
            engine,
            scripts,
            cookies,
            started,
            &mut report,
            page,
        );
        return report;
    }
    report
}

#[allow(clippy::too_many_arguments)]
fn finish_document(
    job: &NavigationJob,
    origin: &Url,
    html: &str,
    headers: &[(String, String)],
    original: Option<crate::BytesResponse>,
    network: &dyn NetworkPort,
    engine: &dyn WebEngine,
    scripts: &dyn ScriptPort,
    cookies: &Mutex<SessionCookies>,
    started: Instant,
    report: &mut NavigationReport,
    page: Option<&dyn crate::PagePort>,
) {
    // The renderer, address bar and history must share the final document URL,
    // including when a live page returns before the legacy script pipeline.
    report.url = origin.to_string();
    let mut document = match engine.render(genez_engine::PageRequest {
        url: origin,
        source: genez_engine::DocumentSource::Html(html),
        external_styles: &[],
        viewport: job.viewport,
    }) {
        Ok(document) => document,
        Err(error) => {
            report.error = Some(error);
            return;
        }
    };
    if let Some(page) = page {
        if job.cancelled.load(Ordering::Acquire) {
            report.error = Some("Navigation arrêtée.".into());
            return;
        }
        // This snapshot is an initial inventory only. Servo owns the live DOM,
        // CSS/JS execution and pixels; Boa must never execute the page as well.
        report.events.extend(inspect_document(
            job.tab_id,
            origin,
            &document,
            &job.settings,
        ));
        document.warnings.clear();
        document.warnings.push("Rendu et JavaScript Servo/SpiderMonkey. L’inventaire et l’estimation DOM concernent le HTML initial ; les téléchargements réels sont journalisés séparément.".into());
        // Preserve the wire representation for native charset/form semantics.
        // Text-only adapters and escaped plain text instead need an explicit
        // UTF-8 header because their String is already decoded Unicode.
        let (original_html, mut page_headers) = match original {
            Some(original) => (Some(original.body), original.headers),
            None => (None, headers.to_vec()),
        };
        let page_mime = if headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type")
                && value
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/xhtml+xml"))
        }) {
            "application/xhtml+xml; charset=utf-8"
        } else {
            // Plain text was escaped into an HTML <pre> representation above.
            "text/html; charset=utf-8"
        };
        if original_html.is_none() {
            page_headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
            page_headers.push(("content-type".into(), page_mime.into()));
        }
        let request = crate::PageOpen {
            key: crate::SessionKey {
                tab: job.tab_id,
                generation: job.generation,
            },
            url: origin.clone(),
            html: html.into(),
            native_navigation: false,
            original_html,
            headers: page_headers,
            settings: job.settings.clone(),
            width: job.viewport.width.round().clamp(1.0, 4096.0) as u32,
            height: job.viewport.height.round().clamp(1.0, 2048.0) as u32,
            local: job.local_html.is_some(),
            cancelled: job.cancelled.clone(),
        };
        match page.open(request) {
            Ok(()) => {
                report.page_session = true;
                document.refresh_estimate();
                report.document = Some(document);
            }
            Err(error) => report.error = Some(error),
        }
        return;
    }
    let csp = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-security-policy"))
        || document.page.as_ref().map_or_else(
            || genez_script::has_csp_meta(html),
            |page| {
                page.dom
                    .document_order()
                    .filter_map(|id| page.dom.element(id))
                    .any(|element| {
                        element.is_html("meta")
                            && element.attr("http-equiv").is_some_and(|value| {
                                value.eq_ignore_ascii_case("content-security-policy")
                            })
                    })
            },
        );
    let mut external_styles = Vec::new();
    if let Some(page) = document.page.clone() {
        let mut css_bytes = 0;
        let mut css_downloads = 0;
        for owner in page.dom.document_order() {
            let Some(element) = page.dom.element(owner) else {
                continue;
            };
            if !element.is_html("link")
                || !element.attr("rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|word| word.eq_ignore_ascii_case("stylesheet"))
                })
            {
                continue;
            }
            let Some(target) = element.attr("href").and_then(|href| origin.join(href).ok()) else {
                continue;
            };
            if job.local_html.is_some() || csp || element.attr("integrity").is_some() {
                report.events.push(event(
                    job.tab_id,
                    &target,
                    EventKind::Security,
                    EventOutcome::Blocked,
                    "Feuille externe refusée : document local, CSP ou SRI non interprétée.",
                    0,
                ));
                continue;
            }
            if css_downloads >= 8 {
                document
                    .warnings
                    .push("Budget de 8 feuilles CSS externes atteint.".into());
                break;
            }
            // A rejected MIME or failed response still consumes the attempt
            // budget; otherwise a document can trigger thousands of fetches.
            css_downloads += 1;
            match fetch_asset(
                job,
                origin,
                target.as_str(),
                RequestKind::Stylesheet,
                network,
                cookies,
                started,
                &mut report.events,
            ) {
                Ok(asset) => {
                    css_bytes += asset.body.len();
                    if css_bytes > 1024 * 1024 {
                        document
                            .warnings
                            .push("Budget CSS externe de 1 Mio atteint.".into());
                        break;
                    }
                    external_styles.push(genez_engine::ExternalStylesheet {
                        owner,
                        url: target.to_string(),
                        css: asset.body,
                        source_url: Some(asset.url.to_string()),
                    });
                }
                Err(error) => document.warnings.push(error),
            }
        }
        if !external_styles.is_empty() {
            match engine.render(genez_engine::PageRequest {
                url: origin,
                source: genez_engine::DocumentSource::Dom(&page.dom),
                external_styles: &external_styles,
                viewport: job.viewport,
            }) {
                Ok(mut restyled) => {
                    restyled.warnings.extend(document.warnings);
                    document = restyled;
                }
                Err(error) => document.warnings.push(error),
            }
        }
    }
    report.events.extend(inspect_document(
        job.tab_id,
        origin,
        &document,
        &job.settings,
    ));
    let declarations = script_declarations(&document, html, origin);
    let mut sources = Vec::new();
    let mut source_bytes = 0;
    let mut downloads = 0;
    for declaration in declarations {
        let declared_target = declaration
            .url
            .as_deref()
            .and_then(|address| origin.join(address).ok())
            .unwrap_or_else(|| origin.clone());
        if job.cancelled.load(Ordering::Acquire) {
            report.error = Some("Navigation arrêtée.".into());
            return;
        }
        if started.elapsed() > NAVIGATION_DEADLINE {
            document
                .warnings
                .push("Budget global dépassé : scripts restants ignorés.".into());
            break;
        }
        if !job.settings.javascript || csp || declaration.module || declaration.integrity.is_some()
        {
            let reason = if !job.settings.javascript {
                "JavaScript désactivé par le profil."
            } else if csp {
                "CSP présente : exécution refusée tant que son interprétation complète n’est pas implémentée."
            } else if declaration.integrity.is_some() {
                "Intégrité SRI déclarée : script refusé tant que sa vérification n’est pas implémentée."
            } else {
                "Modules JavaScript non encore pris en charge."
            };
            report.events.push(event(
                job.tab_id,
                &declared_target,
                EventKind::Script,
                EventOutcome::Blocked,
                reason,
                0,
            ));
            continue;
        }
        let source = if let Some(address) = declaration.url {
            if job.local_html.is_some() {
                report.events.push(event(
                    job.tab_id,
                    &declared_target,
                    EventKind::Script,
                    EventOutcome::Blocked,
                    "Démonstration hors ligne : aucun script externe téléchargé.",
                    0,
                ));
                continue;
            }
            if downloads >= 8 {
                document
                    .warnings
                    .push("Limite de 8 scripts externes téléchargés atteinte.".into());
                break;
            }
            downloads += 1;
            match fetch_script(
                job,
                origin,
                &address,
                network,
                cookies,
                started,
                &mut report.events,
            ) {
                Ok(source) => source,
                Err(reason) => {
                    document.warnings.push(reason);
                    continue;
                }
            }
        } else {
            declaration.source.unwrap_or_default()
        };
        source_bytes += source.len();
        if source_bytes > 1024 * 1024 {
            document
                .warnings
                .push("Budget de scripts limité à 1 Mio par document.".into());
            break;
        }
        sources.push(source);
    }
    if !sources.is_empty() {
        let input = genez_script::ScriptInput {
            url: origin.to_string(),
            html: html.to_string(),
            scripts: sources,
            user_agent: job.settings.user_agent.clone(),
            dom: document.page.as_ref().map(|page| page.dom.clone()),
            external_styles: external_styles.clone(),
            viewport_width: job.viewport.width,
            viewport_height: job.viewport.height,
            ..genez_script::ScriptInput::default()
        };
        match scripts.open_session(
            crate::SessionKey {
                tab: job.tab_id,
                generation: job.generation,
            },
            &input,
            &job.cancelled,
        ) {
            Ok(output) => {
                report.session_active = scripts.supports_sessions();
                let interpretation = match &output.dom {
                    Some(dom) => engine.render(genez_engine::PageRequest {
                        url: origin,
                        source: genez_engine::DocumentSource::Dom(dom),
                        external_styles: &external_styles,
                        viewport: job.viewport,
                    }),
                    None => engine.render(genez_engine::PageRequest {
                        url: origin,
                        source: genez_engine::DocumentSource::Html(&output.html),
                        external_styles: &external_styles,
                        viewport: job.viewport,
                    }),
                };
                if let Ok(mut rendered) = interpretation {
                    let known: std::collections::HashSet<_> = document
                        .resources
                        .iter()
                        .map(|resource| (resource.kind, resource.url.as_str()))
                        .collect();
                    let added: Vec<_> = rendered
                        .resources
                        .iter()
                        .filter(|resource| !known.contains(&(resource.kind, resource.url.as_str())))
                        .cloned()
                        .collect();
                    if !added.is_empty() {
                        let discovered = Document {
                            resources: added.clone(),
                            ..Document::default()
                        };
                        report.events.extend(inspect_document(
                            job.tab_id,
                            origin,
                            &discovered,
                            &job.settings,
                        ));
                    }
                    let remaining =
                        genez_engine::MAX_RESOURCES.saturating_sub(document.resources.len());
                    document.resources.extend(added.into_iter().take(remaining));
                    rendered.resources = document.resources;
                    // Keep original metadata inventory; scripts do not rewrite retained audit history.
                    rendered.metadata = document.metadata;
                    rendered
                        .warnings
                        .extend(document.warnings.into_iter().filter(|warning| {
                            !warning.contains("aucune exécution")
                                && !warning.contains("JavaScript et CSS ne sont pas exécutés")
                        }));
                    rendered.warnings.retain(|warning| {
                        !warning.contains("aucune exécution")
                            && !warning.contains("JavaScript et CSS ne sont pas exécutés")
                    });
                    rendered.warnings.push("HTML5, cascade CSS et mise en page natives. Images, cadres et médias non chargés dans ce moteur interne.".into());
                    rendered.warnings.push(format!("JavaScript : {} script(s) exécuté(s), {} erreur(s), {} entrée(s) console non journalisée(s). DOM et API Web partiels.",output.executed,output.errors.len(),output.console.len()));
                    if let Some(title) = output.title {
                        rendered.title = title.chars().take(512).collect();
                    }
                    rendered.refresh_estimate();
                    document = rendered;
                } else {
                    document
                        .warnings
                        .push("Le DOM généré dépasse les capacités du moteur de rendu.".into());
                }
                report.events.push(event(
                    job.tab_id,
                    origin,
                    EventKind::Script,
                    if output.errors.is_empty() {
                        EventOutcome::Allowed
                    } else {
                        EventOutcome::Failed
                    },
                    &format!(
                        "Boa : {} script(s) exécuté(s), {} erreur(s).",
                        output.executed,
                        output.errors.len()
                    ),
                    0,
                ));
            }
            Err(reason) => {
                report.events.push(event(
                    job.tab_id,
                    origin,
                    EventKind::Script,
                    EventOutcome::Failed,
                    &reason,
                    0,
                ));
                document.warnings.push(reason);
            }
        }
    }
    document.refresh_estimate();
    report.url = origin.to_string();
    report.document = Some(document);
}

fn script_declarations(
    document: &Document,
    html: &str,
    origin: &Url,
) -> Vec<genez_script::ScriptDeclaration> {
    let Some(page) = &document.page else {
        return genez_script::extract_scripts(html, origin);
    };
    page.dom
        .document_order()
        .filter_map(|id| {
            let element = page.dom.element(id)?;
            if !element.is_html("script") {
                return None;
            }
            let mut parent = page.dom.get(id)?.parent;
            while let Some(id) = parent {
                if page
                    .dom
                    .element(id)
                    .is_some_and(|element| matches!(element.tag.as_str(), "template" | "noscript"))
                {
                    return None;
                }
                parent = page.dom.get(id).and_then(|node| node.parent);
            }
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
            let url = element.attr("src").map(|source| {
                origin
                    .join(source)
                    .map(String::from)
                    .unwrap_or_else(|_| source.to_string())
            });
            Some(genez_script::ScriptDeclaration {
                source: url.is_none().then(|| page.dom.text_content(id)),
                url,
                module,
                integrity: element.attr("integrity").map(str::to_string),
            })
        })
        .take(genez_script::MAX_SCRIPTS)
        .collect()
}

struct FetchedAsset {
    body: String,
    url: Url,
}
fn fetch_script(
    job: &NavigationJob,
    origin: &Url,
    address: &str,
    network: &dyn NetworkPort,
    cookies: &Mutex<SessionCookies>,
    started: Instant,
    events: &mut Vec<AnalysisEvent>,
) -> Result<String, String> {
    fetch_asset(
        job,
        origin,
        address,
        RequestKind::Script,
        network,
        cookies,
        started,
        events,
    )
    .map(|asset| asset.body)
}

#[allow(clippy::too_many_arguments)]
fn fetch_asset(
    job: &NavigationJob,
    origin: &Url,
    address: &str,
    kind: RequestKind,
    network: &dyn NetworkPort,
    cookies: &Mutex<SessionCookies>,
    started: Instant,
    events: &mut Vec<AnalysisEvent>,
) -> Result<FetchedAsset, String> {
    let audit_kind = if kind == RequestKind::Script {
        EventKind::Script
    } else {
        EventKind::Security
    };
    let policy = job.settings.compile()?;
    let mut target = origin
        .join(address)
        .map_err(|_| "Adresse de ressource invalide.".to_string())?;
    let mut visited = std::collections::HashSet::new();
    for hop in 0..=4 {
        if job.cancelled.load(Ordering::Acquire) || started.elapsed() > NAVIGATION_DEADLINE {
            return Err("Budget de téléchargement de ressource épuisé.".into());
        }
        let decision = policy.evaluate(origin, &target, kind);
        if !decision.allowed {
            events.push(event(
                job.tab_id,
                &target,
                audit_kind,
                EventOutcome::Blocked,
                &decision.reason,
                0,
            ));
            return Err(decision.reason);
        }
        if !visited.insert(target.to_string()) {
            return Err("Boucle de redirection de ressource refusée.".into());
        }
        let cookie_header = cookies.lock().ok().and_then(|mut jar| {
            if jar.epoch != job.epoch {
                return None;
            }
            if job.settings.cookies == genez_domain::security::CookiePolicy::SessionFirstParty {
                if target.host_str() != origin.host_str() {
                    return None;
                }
                return jar.header(job.tab_id, job.epoch, &target, job.settings.cookies);
            }
            jar.sites
                .lock()
                .ok()?
                .header(&crate::site_cookies::Access::resource(
                    &job.settings,
                    &target,
                    origin,
                    false,
                ))
        });
        let response = network.fetch(&FetchRequest {
            url: target.clone(),
            settings: job.settings.clone(),
            cookie_header,
            cancelled: job.cancelled.clone(),
        })?;
        if started.elapsed() > NAVIGATION_DEADLINE {
            return Err("Budget global de navigation dépassé.".into());
        }
        events.push(event(
            job.tab_id,
            &target,
            EventKind::Request,
            if response.status < 400 {
                EventOutcome::Allowed
            } else {
                EventOutcome::Failed
            },
            &format!(
                "Ressource externe HTTP {} · téléchargement contrôlé",
                response.status
            ),
            response.bytes,
        ));
        for (key, value) in &response.headers {
            if key.eq_ignore_ascii_case("set-cookie") {
                let accepted = cookies.lock().is_ok_and(|jar| {
                    jar.epoch == job.epoch
                        && !job.cancelled.load(Ordering::Acquire)
                        && jar.sites.lock().is_ok_and(|mut store| {
                            store.set(
                                &crate::site_cookies::Access::resource(
                                    &job.settings,
                                    &target,
                                    origin,
                                    false,
                                ),
                                value,
                            )
                        })
                });
                events.push(event(
                    job.tab_id,
                    &target,
                    EventKind::Cookie,
                    if accepted {
                        EventOutcome::Allowed
                    } else {
                        EventOutcome::Blocked
                    },
                    "Cookie de sous-ressource, valeur exclue.",
                    0,
                ));
            }
        }
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if hop == 4 {
                return Err("Limite de redirections de ressource atteinte.".into());
            }
            target = target
                .join(
                    response
                        .header("location")
                        .ok_or_else(|| "Redirection de ressource sans destination.".to_string())?,
                )
                .map_err(|_| "Redirection de ressource invalide.".to_string())?;
            continue;
        }
        if !(200..300).contains(&response.status) {
            return Err(format!(
                "Ressource non disponible : HTTP {}.",
                response.status
            ));
        }
        let mime = response
            .header("content-type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let valid_mime = if kind == RequestKind::Script {
            matches!(
                mime.as_str(),
                "application/javascript"
                    | "text/javascript"
                    | "application/ecmascript"
                    | "text/ecmascript"
            )
        } else {
            mime == "text/css"
        };
        if !valid_mime {
            events.push(event(
                job.tab_id,
                &target,
                audit_kind,
                EventOutcome::Blocked,
                "Type MIME incompatible avec la ressource.",
                0,
            ));
            return Err("Ressource refusée : type MIME incompatible.".into());
        }
        if response.body.len() > 512 * 1024 {
            events.push(event(
                job.tab_id,
                &target,
                audit_kind,
                EventOutcome::Blocked,
                "Ressource supérieure à 512 Kio.",
                0,
            ));
            return Err("Ressource externe supérieure à 512 Kio refusée.".into());
        }
        return Ok(FetchedAsset {
            body: response.body,
            url: target,
        });
    }
    Err("Téléchargement de ressource interrompu.".into())
}

pub(crate) fn inspect_document(
    tab: u64,
    origin: &Url,
    document: &Document,
    settings: &SecuritySettings,
) -> Vec<AnalysisEvent> {
    let policy = settings.compile();
    let mut events = Vec::with_capacity(document.resources.len() + document.metadata.len() + 1);
    for resource in &document.resources {
        let kind = match resource.kind {
            ResourceKind::Script => RequestKind::Script,
            ResourceKind::Stylesheet => RequestKind::Stylesheet,
            ResourceKind::Image => RequestKind::Image,
            ResourceKind::Frame => RequestKind::Frame,
            ResourceKind::Media => RequestKind::Media,
            _ => RequestKind::Other,
        };
        if let Ok(target) = origin.join(&resource.url) {
            let decision = match &policy {
                Ok(policy) => policy.evaluate(origin, &target, kind),
                Err(_) => continue,
            };
            events.push(event(
                tab,
                &target,
                if matches!(kind, RequestKind::Script) {
                    EventKind::Script
                } else {
                    EventKind::Request
                },
                if decision.allowed {
                    EventOutcome::Observed
                } else {
                    EventOutcome::Blocked
                },
                &format!(
                    "{:?} · {}",
                    resource.kind,
                    if decision.allowed {
                        "déclaration DOM ; téléchargements journalisés séparément"
                    } else {
                        &decision.reason
                    }
                ),
                0,
            ));
        }
    }
    for (key, _) in &document.metadata {
        events.push(event(
            tab,
            origin,
            EventKind::Metadata,
            EventOutcome::Observed,
            &format!("{key} · métadonnée déclarée, valeur non journalisée"),
            0,
        ));
    }
    if document.node_count > 0 {
        events.push(event(
            tab,
            origin,
            EventKind::Storage,
            EventOutcome::Observed,
            &format!(
                "Document : {} nœuds, ~{} octets estimés. localStorage/IndexedDB non implémentés.",
                document.node_count, document.estimated_bytes
            ),
            0,
        ));
    }
    events
}

fn event(
    tab: u64,
    url: &Url,
    kind: EventKind,
    outcome: EventOutcome,
    detail: &str,
    bytes: u64,
) -> AnalysisEvent {
    let mut redacted = url.clone();
    let _ = redacted.set_username("");
    let _ = redacted.set_password(None);
    redacted.set_query(None);
    redacted.set_fragment(None);
    AnalysisEvent {
        sequence: 0,
        tab_id: tab,
        domain: url.host_str().unwrap_or("local").to_string(),
        kind,
        outcome,
        resource: redacted.to_string(),
        detail: detail.chars().take(1024).collect(),
        bytes,
    }
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FetchResponse;
    use genez_engine::StaticHtmlEngine;
    use std::sync::atomic::AtomicUsize;

    struct NoScripts;
    impl ScriptPort for NoScripts {
        fn execute(
            &self,
            _: &genez_script::ScriptInput,
            _: &AtomicBool,
        ) -> Result<genez_script::ScriptOutput, String> {
            Err("Aucun script attendu dans ce test.".into())
        }
    }

    struct RedirectNetwork(AtomicUsize);
    impl NetworkPort for RedirectNetwork {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(FetchResponse {
                status: 302,
                headers: vec![(
                    "location".into(),
                    "http://unsafe.example/path?secret=token".into(),
                )],
                body: String::new(),
                bytes: 0,
            })
        }
    }
    fn job() -> NavigationJob {
        NavigationJob {
            tab_id: 1,
            generation: 1,
            epoch: 0,
            url: Url::parse("https://example.com/?private=token").unwrap(),
            settings: genez_domain::security::SecuritySettings::for_profile(
                genez_domain::security::SecurityProfile::Strict,
            ),
            cancelled: Arc::new(AtomicBool::new(false)),
            local_html: None,
            viewport: genez_css::Viewport {
                width: 800.0,
                height: 600.0,
            },
        }
    }
    #[test]
    fn redirect_is_checked_before_second_network_request() {
        let network = RedirectNetwork(AtomicUsize::new(0));
        let report = run_navigation(
            &job(),
            &network,
            &StaticHtmlEngine,
            &NoScripts,
            &Mutex::new(SessionCookies::default()),
        );
        assert!(report.error.is_some());
        assert_eq!(network.0.load(Ordering::SeqCst), 1);
        assert!(report
            .events
            .iter()
            .any(|event| matches!(event.outcome, EventOutcome::Blocked)));
        assert!(report
            .events
            .iter()
            .all(|event| !event.resource.contains("token")));
    }
    #[test]
    fn cancellation_performs_no_network_request() {
        let mut request = job();
        request.cancelled = Arc::new(AtomicBool::new(true));
        let network = RedirectNetwork(AtomicUsize::new(0));
        assert!(run_navigation(
            &request,
            &network,
            &StaticHtmlEngine,
            &NoScripts,
            &Mutex::new(SessionCookies::default())
        )
        .error
        .is_some());
        assert_eq!(network.0.load(Ordering::SeqCst), 0);
    }

    struct PageNetwork {
        html: String,
        requested: Mutex<Vec<String>>,
        redirect_script: bool,
        script_mime: &'static str,
    }
    impl NetworkPort for PageNetwork {
        fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
            self.requested.lock().unwrap().push(request.url.to_string());
            if request.url.path().ends_with(".js") {
                if self.redirect_script {
                    return Ok(FetchResponse {
                        status: 302,
                        headers: vec![("location".into(), "http://unsafe.test/code.js".into())],
                        body: String::new(),
                        bytes: 0,
                    });
                }
                Ok(FetchResponse {
                    status: 200,
                    headers: vec![("content-type".into(), self.script_mime.into())],
                    body: "document.title = 'JavaScript';".into(),
                    bytes: 35,
                })
            } else {
                Ok(FetchResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "text/html".into())],
                    body: self.html.clone(),
                    bytes: self.html.len() as u64,
                })
            }
        }
    }
    #[derive(Default)]
    struct RecordingScripts(Mutex<Vec<genez_script::ScriptInput>>);
    impl ScriptPort for RecordingScripts {
        fn execute(
            &self,
            input: &genez_script::ScriptInput,
            _: &AtomicBool,
        ) -> Result<genez_script::ScriptOutput, String> {
            self.0.lock().unwrap().push(input.clone());
            Ok(genez_script::ScriptOutput {
                html: "<h1>DOM modifié</h1><img src='https://dynamic.test/pixel.png'>".into(),
                title: Some("JavaScript".into()),
                executed: input.scripts.len(),
                errors: vec![],
                console: vec!["private-console-token".into()],
                dom: None,
                default_prevented: false,
            })
        }
    }
    fn page_network(html: &str) -> PageNetwork {
        PageNetwork {
            html: html.to_string(),
            requested: Mutex::new(Vec::new()),
            redirect_script: false,
            script_mime: "text/javascript",
        }
    }
    #[test]
    fn approved_scripts_execute_in_order_and_console_values_are_not_journaled() {
        let network=page_network("<p>Avant</p><script>let first = 1;</script><script src='/code.js'></script><script>first += 2;</script>");
        let scripts = RecordingScripts::default();
        let report = run_navigation(
            &job(),
            &network,
            &StaticHtmlEngine,
            &scripts,
            &Mutex::new(SessionCookies::default()),
        );
        assert!(report.error.is_none());
        let inputs = scripts.0.lock().unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            inputs[0].scripts,
            vec![
                "let first = 1;",
                "document.title = 'JavaScript';",
                "first += 2;"
            ]
        );
        assert_eq!(report.document.as_ref().unwrap().title, "JavaScript");
        assert!(report
            .events
            .iter()
            .any(|entry| entry.domain == "dynamic.test" && entry.resource.ends_with("/pixel.png")));
        assert_eq!(
            network.requested.lock().unwrap().len(),
            2,
            "DOM-declared images must never trigger a fetch"
        );
        assert!(report
            .document
            .unwrap()
            .blocks
            .contains(&genez_engine::Block::Heading {
                level: 1,
                text: "DOM modifié".into()
            }));
        assert!(report
            .events
            .iter()
            .all(|entry| !entry.detail.contains("private-console-token")
                && !entry.resource.contains("token")));
    }
    #[test]
    fn csp_after_inventory_cap_and_sri_prevent_download_and_execution() {
        let metadata = "<meta name='description' content='value'>".repeat(100);
        for html in [format!("{metadata}<meta http-equiv='Content-Security-Policy' content=\"script-src 'none'\"><script src='/code.js'></script><script>throw 1;</script>"),"<script src='/code.js' integrity='sha256-unknown'></script>".into()] {
            let network=page_network(&html);
            let scripts=RecordingScripts::default();
            let report=run_navigation(&job(),&network,&StaticHtmlEngine,&scripts,&Mutex::new(SessionCookies::default()));
            assert!(report.error.is_none());
            assert_eq!(network.requested.lock().unwrap().len(),1);
            assert!(scripts.0.lock().unwrap().is_empty());
            assert!(report.events.iter().any(|entry|entry.kind==EventKind::Script && entry.outcome==EventOutcome::Blocked));
        }
    }
    #[test]
    fn external_scripts_and_their_redirects_pass_through_policy() {
        for redirect in [false, true] {
            let mut network = page_network(if redirect {
                "<script src='/code.js'></script>"
            } else {
                "<script src='https://third.test/code.js'></script>"
            });
            network.redirect_script = redirect;
            let scripts = RecordingScripts::default();
            let report = run_navigation(
                &job(),
                &network,
                &StaticHtmlEngine,
                &scripts,
                &Mutex::new(SessionCookies::default()),
            );
            assert!(report.document.is_some());
            assert_eq!(
                network.requested.lock().unwrap().len(),
                if redirect { 2 } else { 1 }
            );
            assert!(scripts.0.lock().unwrap().is_empty());
        }
    }
    #[test]
    fn wrong_script_mime_is_logged_as_blocked_after_the_download() {
        let mut network = page_network("<script src='/code.js'></script>");
        network.script_mime = "text/html";
        let scripts = RecordingScripts::default();
        let report = run_navigation(
            &job(),
            &network,
            &StaticHtmlEngine,
            &scripts,
            &Mutex::new(SessionCookies::default()),
        );
        assert!(report.document.is_some());
        assert!(scripts.0.lock().unwrap().is_empty());
        assert!(report
            .events
            .iter()
            .any(|entry| entry.kind == EventKind::Request
                && entry.outcome == EventOutcome::Allowed
                && entry.resource.ends_with("code.js")));
        assert!(report
            .events
            .iter()
            .any(|entry| entry.kind == EventKind::Script
                && entry.outcome == EventOutcome::Blocked
                && entry.detail.contains("MIME")));
    }
    #[test]
    fn normalizes_domain_and_rejects_active_urls() {
        assert_eq!(
            normalize_address("example.com").unwrap().as_str(),
            "https://example.com/"
        );
        for uri in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,test",
            "https://me:secret@example.com/",
            "example.com\n",
        ] {
            // Outer whitespace is deliberately accepted; embedded controls are refused.
            if uri == "example.com\n" {
                continue;
            }
            assert!(normalize_address(uri).is_err(), "{uri}");
        }
        assert!(normalize_address("exa\nmple.com").is_err());
    }

    #[test]
    fn address_bar_routes_domains_hosts_and_ports_without_searching() {
        for (input, expected) in [
            ("  google.Fr  ", "https://google.fr/"),
            ("HTTP://example.com/a?q=one", "http://example.com/a?q=one"),
            ("localhost", "https://localhost/"),
            ("localhost:3000/path", "https://localhost:3000/path"),
            ("dev:8080", "https://dev:8080/"),
            ("127.0.0.1:8080/a", "https://127.0.0.1:8080/a"),
            ("[::1]:8443/a", "https://[::1]:8443/a"),
            ("example.com:8443/", "https://example.com:8443/"),
            ("intranet/dashboard", "https://intranet/dashboard"),
        ] {
            assert_eq!(
                normalize_address(input).unwrap().as_str(),
                expected,
                "{input}"
            );
        }
    }

    #[test]
    fn address_bar_search_preserves_unicode_and_query_delimiters_as_one_value() {
        for input in ["rust", "café en France", "rust & web #3 ?", "100% + sûr"] {
            let url = normalize_address(input).unwrap();
            assert_eq!(url.origin().ascii_serialization(), "https://duckduckgo.com");
            assert_eq!(
                url.query_pairs().collect::<Vec<_>>(),
                vec![("q".into(), input.into())]
            );
            assert!(url.fragment().is_none());
        }
    }

    #[test]
    fn malformed_addresses_and_credentials_never_become_searches() {
        for input in [
            "",
            "   ",
            "https://",
            "https://exa mple.com/",
            "example.com:bad",
            "example.com:70000",
            "[::invalid]",
            "http:example.com",
            "ftp://example.com",
            "FTP:123",
            "JaVaScRiPt:123",
            "mailto:person@example.com",
            "data:text/plain,secret",
            "file:private.txt",
            "ipfs:123",
            "me:secret@example.com",
            "user name:secret@example.com",
            "user:secret@example.com some text",
            "https://me:secret@example.com",
            "https://me@example.com",
            "user@example.com",
            "https://example.com\\@other.test",
            "a\0b",
            "a\nb",
            "example.com\t/path",
        ] {
            assert!(normalize_address(input).is_err(), "{input:?}");
        }
        assert!(normalize_address(&"a".repeat(8193)).is_err());
        assert!(
            normalize_address(&"é".repeat(3000)).is_err(),
            "Encoded URLs remain bounded"
        );
    }

    struct CssNetwork {
        html: String,
        mime: &'static str,
        redirect: Option<&'static str>,
        requested: Mutex<Vec<String>>,
    }
    impl NetworkPort for CssNetwork {
        fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
            self.requested.lock().unwrap().push(request.url.to_string());
            let (status, headers, body) = if request.url.path() == "/theme.css" {
                if let Some(destination) = self.redirect {
                    (
                        302,
                        vec![("location".into(), destination.into())],
                        String::new(),
                    )
                } else {
                    (
                        200,
                        vec![("content-type".into(), self.mime.into())],
                        "#target { width:123px }".into(),
                    )
                }
            } else if request.url.path() == "/cdn/theme.css" {
                (
                    200,
                    vec![("content-type".into(), self.mime.into())],
                    "#target { width:123px; background-image:url(pixel.svg) }".into(),
                )
            } else {
                (
                    200,
                    vec![("content-type".into(), "text/html".into())],
                    self.html.clone(),
                )
            };
            Ok(FetchResponse {
                status,
                headers,
                bytes: body.len() as u64,
                body,
            })
        }
    }
    fn css_network(html: &str) -> CssNetwork {
        CssNetwork {
            html: html.into(),
            mime: "text/css",
            redirect: None,
            requested: Mutex::new(Vec::new()),
        }
    }
    fn css_report(network: &CssNetwork) -> NavigationReport {
        run_navigation(
            &job(),
            network,
            &genez_engine::BrowserEngine::new(),
            &NoScripts,
            &Mutex::new(SessionCookies::default()),
        )
    }
    #[test]
    fn redirected_stylesheet_preserves_owner_and_final_relative_url_without_fetching_images() {
        let mut network =
            css_network("<link rel=stylesheet href='/theme.css'><p id=target>Styled</p>");
        network.redirect = Some("/cdn/theme.css");
        let report = css_report(&network);
        assert!(report.error.is_none(), "{:?}", report.error);
        let page = report.document.unwrap().page.unwrap();
        let target = page.dom.query_selector("#target").unwrap().unwrap();
        let owner = page.dom.query_selector("link").unwrap().unwrap();
        let style = page.styled.get(target).unwrap();
        assert_eq!(style.width, genez_css::Length::Px(123.0));
        assert_eq!(
            style.background_image.as_deref(),
            Some("https://example.com/cdn/pixel.svg")
        );
        assert_eq!(page.external_styles.len(), 1);
        assert_eq!(page.external_styles[0].owner, owner);
        assert_eq!(page.external_styles[0].url, "https://example.com/theme.css");
        assert_eq!(
            page.external_styles[0].source_url.as_deref(),
            Some("https://example.com/cdn/theme.css")
        );
        assert_eq!(network.requested.lock().unwrap().len(), 3);
    }
    #[test]
    fn css_mime_and_redirect_policy_fail_closed() {
        for (mime, redirect) in [
            ("text/html", None),
            ("text/css", Some("https://third.test/theme.css")),
            ("text/css", Some("http://example.com/cdn/theme.css")),
        ] {
            let mut network =
                css_network("<link rel=stylesheet href='/theme.css'><p id=target>Styled</p>");
            network.mime = mime;
            network.redirect = redirect;
            let report = css_report(&network);
            assert!(report.error.is_none());
            let page = report.document.unwrap().page.unwrap();
            assert!(page.external_styles.is_empty());
            assert_eq!(network.requested.lock().unwrap().len(), 2);
            assert!(report
                .events
                .iter()
                .any(|entry| entry.kind == EventKind::Security
                    && entry.outcome == EventOutcome::Blocked));
        }
    }
    #[test]
    fn csp_sri_and_third_party_styles_are_never_downloaded() {
        for html in ["<meta http-equiv=Content-Security-Policy content=\"style-src 'none'\"><link rel=stylesheet href='/theme.css'>","<link rel=stylesheet href='/theme.css' integrity=sha256-unknown>","<link rel=stylesheet href='https://third.test/theme.css'>"] {
            let network=css_network(html);
            let report=css_report(&network);
            assert!(report.error.is_none());
            assert!(report.document.unwrap().page.unwrap().external_styles.is_empty());
            assert_eq!(network.requested.lock().unwrap().len(),1);
            assert!(report.events.iter().any(|entry|entry.kind==EventKind::Security&&entry.outcome==EventOutcome::Blocked));
        }
    }

    #[test]
    fn rejected_css_responses_still_consume_the_download_budget() {
        let mut network = css_network(&"<link rel=stylesheet href='/theme.css'>".repeat(20));
        network.mime = "text/html";
        let report = css_report(&network);
        assert!(report.error.is_none());
        assert_eq!(
            network.requested.lock().unwrap().len(),
            9,
            "one document plus eight bounded CSS attempts"
        );
        let document = report.document.unwrap();
        assert!(document.page.unwrap().external_styles.is_empty());
        assert!(document
            .warnings
            .iter()
            .any(|warning| warning.contains("8 feuilles")));
    }
}
