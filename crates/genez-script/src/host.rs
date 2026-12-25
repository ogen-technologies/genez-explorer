//! Private native DOM authority for one JavaScript realm. No JS object is stored
//! in this state: the GC ignore annotation covers Rust-owned document data only.

use std::cell::RefCell;

use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue};
use genez_css::{Origin, StyleEngine, StyledDocument, Stylesheet, Viewport};
use genez_dom::{CompiledSelector, DomDocument, NodeId, NodeKind};
use serde_json::{json, Value};
use url::Url;

use crate::MAX_PROTOCOL_BYTES;

#[derive(boa_gc::Trace, boa_gc::Finalize, boa_engine::JsData)]
pub(crate) struct HostState {
    #[unsafe_ignore_trace]
    pub page: RefCell<HostPage>,
}

pub(crate) struct HostPage {
    pub document: DomDocument,
    pub url: Url,
    pub stylesheets: Vec<String>,
    pub external_styles: Vec<genez_css::ExternalStylesheet>,
    pub viewport: Viewport,
    pub style_engine: StyleEngine,
    pub computed: Option<(u64, StyledDocument)>,
}

impl HostPage {
    fn computed_style(&mut self, id: NodeId) -> Result<Value, String> {
        if self.document.element(id).is_none() {
            return Err("getComputedStyle requires an Element".into());
        }
        let revision = self.document.revision;
        if self
            .computed
            .as_ref()
            .is_none_or(|(cached, _)| *cached != revision)
        {
            let mut sheets = genez_css::stylesheets_with_external(
                &self.document,
                &self.url,
                &self.external_styles,
            )
            .map_err(|error| error.to_string())?;
            for source in &self.stylesheets {
                if let Ok(sheet) = Stylesheet::parse(source, Origin::Author, &self.url) {
                    sheets.push(sheet);
                }
            }
            self.computed = Some((
                revision,
                self.style_engine
                    .compute(&self.document, &sheets, self.viewport),
            ));
        }
        let computed = self
            .computed
            .as_ref()
            .and_then(|(_, styles)| styles.get(id))
            .ok_or("Computed style unavailable")?;
        serde_json::to_value(computed.css_properties()).map_err(|error| error.to_string())
    }
}

/// One private callable captured by the DOM bootstrap and removed from globals.
/// Arguments and result are data, and every ID is checked against this realm.
pub(crate) fn dom_native(
    _: &JsValue,
    arguments: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let source = arguments
        .first()
        .cloned()
        .unwrap_or_default()
        .to_string(context)?
        .to_std_string_escaped();
    if source.len() > MAX_PROTOCOL_BYTES {
        return Err(JsNativeError::range()
            .with_message("DOM request exceeds 2 MiB")
            .into());
    }
    let request: Value = serde_json::from_str(&source)
        .map_err(|error| JsNativeError::typ().with_message(error.to_string()))?;
    let host = context
        .get_data::<HostState>()
        .ok_or_else(|| JsNativeError::error().with_message("DOM host unavailable"))?;
    let result = operation(&mut host.page.borrow_mut(), &request)
        .map_err(|error| JsNativeError::typ().with_message(error))?;
    let serialized = serde_json::to_string(&result)
        .map_err(|error| JsNativeError::error().with_message(error.to_string()))?;
    if serialized.len() > MAX_PROTOCOL_BYTES {
        return Err(JsNativeError::range()
            .with_message("DOM response exceeds 2 MiB")
            .into());
    }
    Ok(JsString::from(serialized.as_str()).into())
}

fn node_id(request: &Value, field: &str) -> Result<NodeId, String> {
    let id = request[field]
        .as_u64()
        .ok_or_else(|| format!("Invalid DOM identifier: {field}"))?;
    usize::try_from(id)
        .map(NodeId)
        .map_err(|_| "DOM identifier overflow".into())
}

fn string<'a>(request: &'a Value, field: &str) -> Result<&'a str, String> {
    request[field]
        .as_str()
        .ok_or_else(|| format!("Invalid DOM string: {field}"))
}

fn operation(page: &mut HostPage, request: &Value) -> Result<Value, String> {
    let operation = string(request, "op")?;
    if operation == "viewport" {
        return Ok(json!({"width":page.viewport.width,"height":page.viewport.height}));
    }
    if operation == "create" {
        let value = request["value"].as_str().unwrap_or("");
        let id = match request["kind"].as_u64() {
            Some(1) => page.document.create_element_ns(
                request["namespace"]
                    .as_str()
                    .unwrap_or(genez_dom::HTML_NAMESPACE),
                value,
            ),
            Some(3) => page.document.create_text(value),
            Some(8) => page.document.create_comment(value),
            Some(11) => page.document.create_fragment(),
            _ => return Err("Unsupported DOM node type".into()),
        }
        .map_err(|error| error.to_string())?;
        return Ok(json!(id));
    }
    let id = node_id(request, "id")?;
    page.document.get(id).ok_or("Unknown DOM node")?;
    match operation {
        "inspect" => {
            let node = page.document.get(id).ok_or("Unknown DOM node")?;
            let (kind, tag, text, namespace) = match &node.kind {
                NodeKind::Document => (9, "#document", "", ""),
                NodeKind::DocumentFragment => (11, "#document-fragment", "", ""),
                NodeKind::Doctype(name) => (10, name.as_str(), "", ""),
                NodeKind::Element(element) => {
                    (1, element.tag.as_str(), "", element.namespace.as_str())
                }
                NodeKind::Text(text) => (3, "#text", text.as_str(), ""),
                NodeKind::Comment(text) => (8, "#comment", text.as_str(), ""),
            };
            let children: Vec<_> = node
                .children
                .iter()
                .filter(|child| {
                    !(tag == "template"
                        && namespace == genez_dom::HTML_NAMESPACE
                        && matches!(
                            page.document.get(**child).map(|node| &node.kind),
                            Some(NodeKind::DocumentFragment)
                        ))
                })
                .copied()
                .collect();
            let parent = if kind == 11
                && node
                    .parent
                    .and_then(|parent| page.document.element(parent))
                    .is_some_and(|element| element.is_html("template"))
            {
                None
            } else {
                node.parent
            };
            Ok(
                json!({"id":id,"kind":kind,"tag":tag,"text":text,"namespace":namespace,"parent":parent,"children":children,"attrs":page.document.element(id).map(|element| &element.attributes)}),
            )
        }
        "text" => Ok(json!(page.document.text_content(id))),
        "set_text" => {
            page.document
                .set_text_content(id, string(request, "value")?)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        "append" => {
            let child = node_id(request, "child")?;
            let before = if request["before"].is_null() {
                None
            } else {
                Some(node_id(request, "before")?)
            };
            page.document
                .insert_before(id, child, before)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        "remove" => {
            page.document
                .remove_child(id, node_id(request, "child")?)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        "attribute" => Ok(json!(page
            .document
            .element(id)
            .ok_or("Attributes require an element")?
            .attr(string(request, "name")?))),
        "set_attribute" => {
            page.document
                .set_attribute(id, string(request, "name")?, string(request, "value")?)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        "remove_attribute" => {
            page.document
                .remove_attribute(id, string(request, "name")?)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        "query" => {
            let selector = CompiledSelector::parse(string(request, "selector")?)
                .map_err(|error| error.to_string())?;
            let scope = page.document.element(id).map(|_| id);
            let matches: Vec<_> = page
                .document
                .descendants_inclusive(id)
                .skip(1)
                .filter(|candidate| {
                    if !selector.matches_with_scope(&page.document, *candidate, scope) {
                        return false;
                    }
                    // Template content is a separate DOM tree and is not traversed
                    // by a query on an ancestor outside that fragment.
                    let mut ancestor = page.document.get(*candidate).and_then(|node| node.parent);
                    while let Some(parent) = ancestor {
                        if parent == id {
                            return true;
                        }
                        if matches!(
                            page.document.get(parent).map(|node| &node.kind),
                            Some(NodeKind::DocumentFragment)
                        ) {
                            return false;
                        }
                        ancestor = page.document.get(parent).and_then(|node| node.parent);
                    }
                    false
                })
                .collect();
            Ok(json!(matches))
        }
        "find_id" => Ok(json!(page.document.document_order().skip(1).find(
            |candidate| page
                .document
                .element(*candidate)
                .is_some_and(|element| element.attr("id") == request["value"].as_str())
        ))),
        "matches" => Ok(json!(CompiledSelector::parse(string(request, "selector")?)
            .map_err(|error| error.to_string())?
            .matches_with_scope(&page.document, id, Some(id)))),
        "serialize" => Ok(json!(if request["inner"].as_bool().unwrap_or(false) {
            page.document.inner_html(id)
        } else {
            page.document.outer_html(id)
        }
        .map_err(|error| error.to_string())?)),
        "set_inner_html" => {
            page.document
                .set_inner_html(id, string(request, "value")?)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        "computed_style" => page.computed_style(id),
        "template_content" => Ok(json!(page
            .document
            .template_content(id)
            .map_err(|error| error.to_string())?)),
        _ => Err("Unsupported DOM operation".into()),
    }
}
