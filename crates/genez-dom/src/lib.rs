//! Canonical, owned DOM shared by parsing, styling and JavaScript adapters.
//!
//! Node identifiers are stable arena indices, including after detachment. The
//! parser applies the HTML5 tree-building algorithm through `html5ever` (via
//! scraper); snapshots received across a process boundary must call `validate`.

mod selector;

pub use selector::CompiledSelector;

use std::collections::{BTreeMap, HashMap, HashSet};

use html5ever::{tendril::TendrilSink, QualName};
use scraper::{Html, Node};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_NODES: usize = 30_000;
pub const MAX_DOM_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SERIALIZED_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_TREE_DEPTH: usize = 256;
pub const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub usize);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomDocument {
    pub nodes: Vec<DomNode>,
    pub root: NodeId,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Document,
    DocumentFragment,
    Doctype(String),
    Element(ElementData),
    Text(String),
    Comment(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementData {
    pub tag: String,
    pub namespace: String,
    pub attributes: BTreeMap<String, String>,
}

impl ElementData {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    pub fn is_html(&self, tag: &str) -> bool {
        self.namespace == HTML_NAMESPACE && self.tag == tag
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum DomError {
    #[error("DOM resource limit exceeded: {0}")]
    Limit(&'static str),
    #[error("Unknown DOM node {0:?}")]
    UnknownNode(NodeId),
    #[error("Invalid DOM hierarchy: {0}")]
    Hierarchy(&'static str),
    #[error("Invalid element or attribute name")]
    InvalidName,
    #[error("Invalid CSS selector: {0}")]
    InvalidSelector(String),
}

impl Default for DomDocument {
    fn default() -> Self {
        Self {
            nodes: vec![DomNode {
                id: NodeId(0),
                parent: None,
                children: Vec::new(),
                kind: NodeKind::Document,
            }],
            root: NodeId(0),
            revision: 0,
        }
    }
}

impl DomDocument {
    /// HTML syntax errors are repaired according to HTML5, not treated as fatal.
    pub fn parse(source: &str) -> Result<Self, DomError> {
        if source.len() > MAX_HTML_BYTES {
            return Err(DomError::Limit("HTML input bytes"));
        }
        let parsed = Html::parse_document(source);
        Self::from_parsed(parsed)
    }

    fn from_parsed(parsed: Html) -> Result<Self, DomError> {
        if parsed.tree.nodes().count() > MAX_NODES {
            return Err(DomError::Limit("node count"));
        }
        let mut ids = HashMap::new();
        for (index, node) in parsed.tree.nodes().enumerate() {
            ids.insert(node.id(), NodeId(index));
        }
        let mut nodes = Vec::with_capacity(ids.len());
        for node in parsed.tree.nodes() {
            let kind = match node.value() {
                Node::Document => NodeKind::Document,
                Node::Fragment => NodeKind::DocumentFragment,
                Node::Doctype(value) => NodeKind::Doctype(value.name().into()),
                Node::Comment(value) => NodeKind::Comment(value.to_string()),
                Node::Text(value) => NodeKind::Text(value.to_string()),
                Node::Element(value) => NodeKind::Element(ElementData {
                    tag: value.name.local.to_string(),
                    namespace: value.name.ns.to_string(),
                    attributes: value
                        .attrs
                        .iter()
                        .map(|(key, value)| {
                            let name = key.prefix.as_ref().map_or_else(
                                || key.local.to_string(),
                                |prefix| format!("{prefix}:{}", key.local),
                            );
                            (name, value.to_string())
                        })
                        .collect(),
                }),
                // HTML parsing represents processing instructions as comments.
                Node::ProcessingInstruction(value) => {
                    NodeKind::Comment(format!("?{} {}?", value.target, value.data))
                }
            };
            nodes.push(DomNode {
                id: ids[&node.id()],
                parent: node.parent().map(|parent| ids[&parent.id()]),
                children: node.children().map(|child| ids[&child.id()]).collect(),
                kind,
            });
        }
        let mut document = Self {
            nodes,
            root: ids[&parsed.tree.root().id()],
            revision: 0,
        };
        // A fragment parser has an artificial fragment root. Internally it is
        // represented as a temporary document during graft preparation.
        document.nodes[document.root.0].kind = NodeKind::Document;
        document.validate()?;
        Ok(document)
    }

    pub fn get(&self, id: NodeId) -> Option<&DomNode> {
        self.nodes.get(id.0).filter(|node| node.id == id)
    }

    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        match &self.get(id)?.kind {
            NodeKind::Element(element) => Some(element),
            _ => None,
        }
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.get(id).map_or(&[], |node| node.children.as_slice())
    }

    /// Iterative preorder; detached nodes are deliberately not included.
    pub fn document_order(&self) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![self.root];
        let mut remaining = self.nodes.len();
        std::iter::from_fn(move || {
            if remaining == 0 {
                return None;
            }
            remaining -= 1;
            let id = stack.pop()?;
            if let Some(node) = self.get(id) {
                if !matches!(node.kind, NodeKind::DocumentFragment) {
                    stack.extend(node.children.iter().rev());
                }
            }
            Some(id)
        })
    }

    pub fn descendants_inclusive(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![root];
        let mut remaining = self.nodes.len();
        std::iter::from_fn(move || {
            if remaining == 0 {
                return None;
            }
            remaining -= 1;
            let id = stack.pop()?;
            if let Some(node) = self.get(id) {
                stack.extend(node.children.iter().rev());
            }
            Some(id)
        })
    }

    pub fn query_selector(&self, source: &str) -> Result<Option<NodeId>, DomError> {
        let selector = CompiledSelector::parse(source)?;
        Ok(self.document_order().find(|id| selector.matches(self, *id)))
    }

    pub fn query_selector_all(&self, source: &str) -> Result<Vec<NodeId>, DomError> {
        let selector = CompiledSelector::parse(source)?;
        Ok(self
            .document_order()
            .filter(|id| selector.matches(self, *id))
            .collect())
    }

    pub fn create_element(&mut self, tag: &str) -> Result<NodeId, DomError> {
        self.create_element_ns(HTML_NAMESPACE, tag)
    }

    pub fn create_element_ns(&mut self, namespace: &str, tag: &str) -> Result<NodeId, DomError> {
        if !valid_name(tag) {
            return Err(DomError::InvalidName);
        }
        let tag = if namespace == HTML_NAMESPACE {
            tag.to_ascii_lowercase()
        } else {
            tag.into()
        };
        let template = namespace == HTML_NAMESPACE && tag == "template";
        if template && self.nodes.len().saturating_add(2) > MAX_NODES {
            return Err(DomError::Limit("node count"));
        }
        let id = self.create_node(NodeKind::Element(ElementData {
            tag,
            namespace: namespace.into(),
            attributes: BTreeMap::new(),
        }))?;
        if template {
            self.template_content(id)?;
        }
        Ok(id)
    }

    pub fn template_content(&mut self, id: NodeId) -> Result<NodeId, DomError> {
        if !self
            .element(id)
            .is_some_and(|element| element.is_html("template"))
        {
            return Err(DomError::Hierarchy(
                "template content requires a template element",
            ));
        }
        if let Some(fragment) = self.children(id).iter().find(|child| {
            matches!(
                self.get(**child).map(|node| &node.kind),
                Some(NodeKind::DocumentFragment)
            )
        }) {
            return Ok(*fragment);
        }
        let fragment = self.create_fragment()?;
        self.nodes[id.0].children.push(fragment);
        self.nodes[fragment.0].parent = Some(id);
        Ok(fragment)
    }

    pub fn create_text(&mut self, text: &str) -> Result<NodeId, DomError> {
        self.create_node(NodeKind::Text(text.into()))
    }

    pub fn create_comment(&mut self, text: &str) -> Result<NodeId, DomError> {
        self.create_node(NodeKind::Comment(text.into()))
    }

    pub fn create_fragment(&mut self) -> Result<NodeId, DomError> {
        self.create_node(NodeKind::DocumentFragment)
    }

    fn create_node(&mut self, kind: NodeKind) -> Result<NodeId, DomError> {
        if self.nodes.len() >= MAX_NODES {
            return Err(DomError::Limit("node count"));
        }
        self.check_content_growth(kind_bytes(&kind))?;
        let id = NodeId(self.nodes.len());
        self.nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        self.bump_revision();
        Ok(id)
    }

    /// Reparent a node without changing its identifier. Fragment insertion moves
    /// its children, as required by DOM insertion semantics.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        self.insert_before(parent, child, None)
    }

    pub fn insert_before(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    ) -> Result<(), DomError> {
        let parent_node = self.get(parent).ok_or(DomError::UnknownNode(parent))?;
        if !matches!(
            parent_node.kind,
            NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element(_)
        ) {
            return Err(DomError::Hierarchy("parent cannot have children"));
        }
        let child_node = self.get(child).ok_or(DomError::UnknownNode(child))?;
        if child == self.root || matches!(child_node.kind, NodeKind::Document) {
            return Err(DomError::Hierarchy("document cannot be inserted"));
        }
        if before.is_some_and(|id| !parent_node.children.contains(&id)) {
            return Err(DomError::Hierarchy("reference is not a child"));
        }
        let mut ancestor = Some(parent);
        let mut depth = 0;
        while let Some(id) = ancestor {
            if id == child {
                return Err(DomError::Hierarchy("insertion would form a cycle"));
            }
            depth += 1;
            if depth > MAX_TREE_DEPTH {
                return Err(DomError::Limit("tree depth"));
            }
            ancestor = self.get(id).and_then(|node| node.parent);
        }
        let mut subtree = vec![(child, depth)];
        while let Some((id, level)) = subtree.pop() {
            if level > MAX_TREE_DEPTH {
                return Err(DomError::Limit("tree depth"));
            }
            subtree.extend(self.children(id).iter().map(|id| (*id, level + 1)));
        }
        if matches!(child_node.kind, NodeKind::DocumentFragment) {
            let children = child_node.children.clone();
            for id in children {
                self.insert_before(parent, id, before)?;
            }
            return Ok(());
        }
        if before == Some(child) {
            return Ok(());
        }
        if let Some(previous) = self.nodes[child.0].parent {
            self.nodes[previous.0].children.retain(|id| *id != child);
        }
        let position = before
            .and_then(|id| {
                self.nodes[parent.0]
                    .children
                    .iter()
                    .position(|candidate| *candidate == id)
            })
            .unwrap_or(self.nodes[parent.0].children.len());
        self.nodes[parent.0].children.insert(position, child);
        self.nodes[child.0].parent = Some(parent);
        self.bump_revision();
        Ok(())
    }

    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        self.get(parent).ok_or(DomError::UnknownNode(parent))?;
        if self.get(child).ok_or(DomError::UnknownNode(child))?.parent != Some(parent) {
            return Err(DomError::Hierarchy("node is not a child"));
        }
        self.nodes[parent.0].children.retain(|id| *id != child);
        self.nodes[child.0].parent = None;
        self.bump_revision();
        Ok(())
    }

    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) -> Result<(), DomError> {
        if !valid_name(name) {
            return Err(DomError::InvalidName);
        }
        let element = self
            .element(id)
            .ok_or(DomError::Hierarchy("attributes require an element"))?;
        let name = if element.namespace == HTML_NAMESPACE {
            name.to_ascii_lowercase()
        } else {
            name.into()
        };
        let old = element
            .attributes
            .get(&name)
            .map_or(0, |value| name.len() + value.len());
        self.check_content_growth((name.len() + value.len()).saturating_sub(old))?;
        if let NodeKind::Element(element) = &mut self.nodes[id.0].kind {
            element.attributes.insert(name, value.into());
        }
        self.bump_revision();
        Ok(())
    }

    pub fn remove_attribute(&mut self, id: NodeId, name: &str) -> Result<(), DomError> {
        let element = self
            .element(id)
            .ok_or(DomError::Hierarchy("attributes require an element"))?;
        let name = if element.namespace == HTML_NAMESPACE {
            name.to_ascii_lowercase()
        } else {
            name.into()
        };
        if let NodeKind::Element(element) = &mut self.nodes[id.0].kind {
            if element.attributes.remove(&name).is_some() {
                self.bump_revision();
            }
        }
        Ok(())
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let Some(node) = self.get(id) else {
            return String::new();
        };
        if let NodeKind::Text(value) | NodeKind::Comment(value) = &node.kind {
            return value.clone();
        }
        let mut output = String::new();
        let mut stack = vec![id];
        let mut remaining = self.nodes.len();
        while let Some(current) = stack.pop() {
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            if let Some(node) = self.get(current) {
                if let NodeKind::Text(value) = &node.kind {
                    output.push_str(value);
                }
                if current == id || !matches!(node.kind, NodeKind::DocumentFragment) {
                    stack.extend(node.children.iter().rev());
                }
            }
        }
        output
    }

    pub fn set_text_content(&mut self, id: NodeId, value: &str) -> Result<(), DomError> {
        let node = self.get(id).ok_or(DomError::UnknownNode(id))?;
        if matches!(node.kind, NodeKind::Document | NodeKind::Doctype(_)) {
            return Ok(());
        }
        if let NodeKind::Text(old) | NodeKind::Comment(old) = &node.kind {
            self.check_content_growth(value.len().saturating_sub(old.len()))?;
            match &mut self.nodes[id.0].kind {
                NodeKind::Text(text) | NodeKind::Comment(text) => *text = value.into(),
                _ => {}
            }
        } else {
            // Allocate first: failed budget checks leave the hierarchy intact.
            let text = if value.is_empty() {
                None
            } else {
                Some(self.create_text(value)?)
            };
            let previous = std::mem::take(&mut self.nodes[id.0].children);
            for child in previous {
                self.nodes[child.0].parent = None;
            }
            if let Some(text) = text {
                self.nodes[id.0].children.push(text);
                self.nodes[text.0].parent = Some(id);
            }
        }
        self.bump_revision();
        Ok(())
    }

    pub fn serialize_html(&self) -> Result<String, DomError> {
        self.serialize_nodes(&[self.root])
    }

    pub fn inner_html(&self, id: NodeId) -> Result<String, DomError> {
        let node = self.get(id).ok_or(DomError::UnknownNode(id))?;
        self.serialize_nodes(&node.children)
    }

    pub fn outer_html(&self, id: NodeId) -> Result<String, DomError> {
        self.serialize_nodes(&[id])
    }

    /// Parse an inert HTML fragment and graft its nodes atomically, preserving
    /// all existing arena identifiers. Script elements are never executed here.
    /// The context element controls HTML5 table/select/foreign-content repair.
    pub fn set_inner_html(&mut self, id: NodeId, source: &str) -> Result<(), DomError> {
        if !matches!(
            self.get(id).ok_or(DomError::UnknownNode(id))?.kind,
            NodeKind::Element(_) | NodeKind::DocumentFragment
        ) {
            return Err(DomError::Hierarchy(
                "innerHTML requires an element or fragment",
            ));
        }
        if source.len() > MAX_HTML_BYTES {
            return Err(DomError::Limit("HTML input bytes"));
        }
        let context = self.element(id).map_or_else(
            || QualName::new(None, HTML_NAMESPACE.into(), "body".into()),
            |element| {
                QualName::new(
                    None,
                    element.namespace.as_str().into(),
                    element.tag.as_str().into(),
                )
            },
        );
        let id = if self
            .element(id)
            .is_some_and(|element| element.is_html("template"))
        {
            self.template_content(id)?
        } else {
            id
        };
        let parser = html5ever::parse_fragment(
            scraper::HtmlTreeSink::new(Html::new_fragment()),
            Default::default(),
            context,
            Vec::new(),
            false,
        );
        let parsed = Self::from_parsed(parser.one(source))?;
        let wrapper = parsed
            .children(parsed.root)
            .iter()
            .find(|child| parsed.element(**child).is_some())
            .copied();
        let roots = wrapper.map_or_else(Vec::new, |wrapper| parsed.children(wrapper).to_vec());
        let order: Vec<_> = roots
            .iter()
            .flat_map(|root| parsed.descendants_inclusive(*root))
            .collect();
        if self.nodes.len().saturating_add(order.len()) > MAX_NODES {
            return Err(DomError::Limit("node count"));
        }
        let bytes = order
            .iter()
            .map(|id| kind_bytes(&parsed.nodes[id.0].kind))
            .sum();
        self.check_content_growth(bytes)?;
        let offset = self.nodes.len();
        let ids: HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, NodeId(offset + index)))
            .collect();
        let new_roots: Vec<_> = roots.iter().map(|id| ids[id]).collect();
        let additions: Vec<_> = order
            .iter()
            .map(|old| {
                let node = &parsed.nodes[old.0];
                DomNode {
                    id: ids[old],
                    parent: node
                        .parent
                        .and_then(|parent| ids.get(&parent).copied())
                        .or(Some(id)),
                    children: node.children.iter().map(|child| ids[child]).collect(),
                    kind: node.kind.clone(),
                }
            })
            .collect();
        // Validate depth before committing a fragment under an existing parent.
        let mut ancestor = Some(id);
        let mut parent_depth = 0usize;
        while let Some(current) = ancestor {
            parent_depth += 1;
            ancestor = self.get(current).and_then(|node| node.parent);
            if parent_depth > MAX_TREE_DEPTH {
                return Err(DomError::Limit("tree depth"));
            }
        }
        let mut levels: HashMap<NodeId, usize> = HashMap::new();
        for node in &additions {
            let depth = node
                .parent
                .and_then(|parent| levels.get(&parent).copied())
                .map_or(parent_depth, |depth| depth + 1);
            if depth > MAX_TREE_DEPTH {
                return Err(DomError::Limit("tree depth"));
            }
            levels.insert(node.id, depth);
        }
        let old = std::mem::replace(&mut self.nodes[id.0].children, new_roots);
        for child in old {
            self.nodes[child.0].parent = None;
        }
        self.nodes.extend(additions);
        self.bump_revision();
        Ok(())
    }

    fn serialize_nodes(&self, roots: &[NodeId]) -> Result<String, DomError> {
        enum Step {
            Open(NodeId),
            Close(String),
        }
        let mut stack: Vec<_> = roots.iter().rev().map(|id| Step::Open(*id)).collect();
        let mut output = String::new();
        let mut remaining = self.nodes.len().saturating_mul(2).saturating_add(1);
        while let Some(step) = stack.pop() {
            if remaining == 0 {
                return Err(DomError::Hierarchy("serialization cycle"));
            }
            remaining -= 1;
            match step {
                Step::Close(tag) => {
                    push_bounded(&mut output, "</")?;
                    push_bounded(&mut output, &tag)?;
                    push_bounded(&mut output, ">")?;
                }
                Step::Open(id) => {
                    let node = self.get(id).ok_or(DomError::UnknownNode(id))?;
                    match &node.kind {
                        NodeKind::Element(element) => {
                            if !valid_name(&element.tag) {
                                return Err(DomError::InvalidName);
                            }
                            push_bounded(&mut output, "<")?;
                            push_bounded(&mut output, &element.tag)?;
                            for (name, value) in &element.attributes {
                                if !valid_name(name) {
                                    return Err(DomError::InvalidName);
                                }
                                push_bounded(&mut output, " ")?;
                                push_bounded(&mut output, name)?;
                                push_bounded(&mut output, "=\"")?;
                                escape_bounded(&mut output, value, true)?;
                                push_bounded(&mut output, "\"")?;
                            }
                            push_bounded(&mut output, ">")?;
                            if element.namespace == HTML_NAMESPACE && is_void(&element.tag) {
                                continue;
                            }
                            stack.push(Step::Close(element.tag.clone()));
                        }
                        NodeKind::Text(value) => {
                            let raw = node.parent.and_then(|id| self.element(id)).is_some_and(
                                |element| {
                                    element.namespace == HTML_NAMESPACE && is_raw_text(&element.tag)
                                },
                            );
                            if raw {
                                push_bounded(&mut output, value)?;
                            } else {
                                escape_bounded(&mut output, value, false)?;
                            }
                        }
                        NodeKind::Comment(value) => {
                            push_bounded(&mut output, "<!--")?;
                            push_bounded(&mut output, value)?;
                            push_bounded(&mut output, "-->")?;
                        }
                        NodeKind::Doctype(name) => {
                            push_bounded(&mut output, "<!DOCTYPE ")?;
                            push_bounded(&mut output, name)?;
                            push_bounded(&mut output, ">")?;
                        }
                        NodeKind::Document | NodeKind::DocumentFragment => {}
                    }
                    stack.extend(node.children.iter().rev().map(|id| Step::Open(*id)));
                }
            }
        }
        Ok(output)
    }

    /// Validate hostile IPC snapshots without recursion. Every arena component,
    /// including detached subtrees, must have reciprocal, acyclic parent links.
    pub fn validate(&self) -> Result<(), DomError> {
        if self.nodes.is_empty() || self.nodes.len() > MAX_NODES {
            return Err(DomError::Limit("node count"));
        }
        let root = self
            .get(self.root)
            .ok_or(DomError::UnknownNode(self.root))?;
        if root.parent.is_some() || root.kind != NodeKind::Document {
            return Err(DomError::Hierarchy("invalid document root"));
        }
        if self.content_bytes() > MAX_DOM_BYTES {
            return Err(DomError::Limit("retained content bytes"));
        }
        let mut owner = vec![None; self.nodes.len()];
        for (index, node) in self.nodes.iter().enumerate() {
            if node.id != NodeId(index) {
                return Err(DomError::Hierarchy("arena identifier mismatch"));
            }
            if index != self.root.0 && node.kind == NodeKind::Document {
                return Err(DomError::Hierarchy("multiple documents"));
            }
            if !node.children.is_empty()
                && !matches!(
                    node.kind,
                    NodeKind::Element(_) | NodeKind::Document | NodeKind::DocumentFragment
                )
            {
                return Err(DomError::Hierarchy("leaf has children"));
            }
            if let NodeKind::Element(element) = &node.kind {
                if !valid_name(&element.tag)
                    || element.attributes.keys().any(|name| !valid_name(name))
                {
                    return Err(DomError::InvalidName);
                }
            }
            for child in &node.children {
                let child_node = self.get(*child).ok_or(DomError::UnknownNode(*child))?;
                if child_node.parent != Some(node.id) || owner[child.0].replace(node.id).is_some() {
                    return Err(DomError::Hierarchy("inconsistent child ownership"));
                }
            }
        }
        let mut seen = HashSet::with_capacity(self.nodes.len());
        for node in &self.nodes {
            if node.parent != owner[node.id.0] {
                return Err(DomError::Hierarchy("inconsistent parent ownership"));
            }
            if node.parent.is_none() {
                let mut stack = vec![(node.id, 0)];
                while let Some((id, depth)) = stack.pop() {
                    if !seen.insert(id) {
                        return Err(DomError::Hierarchy("cycle"));
                    }
                    if depth > MAX_TREE_DEPTH {
                        return Err(DomError::Limit("tree depth"));
                    }
                    stack.extend(self.children(id).iter().map(|child| (*child, depth + 1)));
                }
            }
        }
        if seen.len() != self.nodes.len() {
            return Err(DomError::Hierarchy("cycle"));
        }
        Ok(())
    }

    fn content_bytes(&self) -> usize {
        self.nodes.iter().fold(0usize, |total, node| {
            total.saturating_add(kind_bytes(&node.kind))
        })
    }

    fn check_content_growth(&self, growth: usize) -> Result<(), DomError> {
        if self.content_bytes().saturating_add(growth) > MAX_DOM_BYTES {
            Err(DomError::Limit("retained content bytes"))
        } else {
            Ok(())
        }
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
}

fn kind_bytes(kind: &NodeKind) -> usize {
    match kind {
        NodeKind::Document | NodeKind::DocumentFragment => 0,
        NodeKind::Doctype(value) | NodeKind::Text(value) | NodeKind::Comment(value) => value.len(),
        NodeKind::Element(element) => element.attributes.iter().fold(
            element.tag.len() + element.namespace.len(),
            |sum, (key, value)| sum.saturating_add(key.len()).saturating_add(value.len()),
        ),
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && !value.chars().any(|ch| {
            ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, '<' | '>' | '/' | '=' | '\'' | '"')
        })
}

fn is_void(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_raw_text(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"
    )
}

fn push_bounded(output: &mut String, value: &str) -> Result<(), DomError> {
    if output.len().saturating_add(value.len()) > MAX_SERIALIZED_BYTES {
        return Err(DomError::Limit("serialized HTML bytes"));
    }
    output.push_str(value);
    Ok(())
}

fn escape_bounded(output: &mut String, value: &str, attribute: bool) -> Result<(), DomError> {
    let mut buffer = [0u8; 4];
    for ch in value.chars() {
        push_bounded(
            output,
            match ch {
                '&' => "&amp;",
                '\u{00a0}' => "&nbsp;",
                '"' if attribute => "&quot;",
                '<' if !attribute => "&lt;",
                '>' if !attribute => "&gt;",
                _ => ch.encode_utf8(&mut buffer),
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html5_repairs_malformed_table_and_paragraphs() {
        let dom =
            DomDocument::parse("<!doctype html><table><tr><td>é</table><p>one<p>two").unwrap();
        assert_eq!(
            dom.query_selector_all("table > tbody > tr > td")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(dom.query_selector_all("body > p").unwrap().len(), 2);
        assert_eq!(
            dom.text_content(dom.query_selector("td").unwrap().unwrap()),
            "é"
        );
        dom.validate().unwrap();
    }

    #[test]
    fn mutation_keeps_ids_and_revisions_and_rejects_cycles() {
        let mut dom = DomDocument::parse("<main><p>before</p></main>").unwrap();
        let main = dom.query_selector("main").unwrap().unwrap();
        let p = dom.query_selector("p").unwrap().unwrap();
        dom.remove_child(main, p).unwrap();
        assert!(dom.query_selector("p").unwrap().is_none());
        assert_eq!(dom.text_content(p), "before");
        dom.append_child(main, p).unwrap();
        assert!(matches!(
            dom.append_child(p, main),
            Err(DomError::Hierarchy(_))
        ));
        dom.set_text_content(p, "after 🦀").unwrap();
        dom.set_attribute(p, "CLASS", "updated").unwrap();
        assert_eq!(dom.query_selector(".updated").unwrap(), Some(p));
        assert!(dom.revision >= 5);
        dom.validate().unwrap();
    }

    #[test]
    fn serialization_handles_utf8_entities_raw_text_and_void_elements() {
        let dom = DomDocument::parse("<p title='&quot; &amp;'>é &lt; &amp; 🦀<br></p><script>const x = 2 < 3 && 4 > 1;</script>").unwrap();
        let source = dom.serialize_html().unwrap();
        assert!(source.contains("title=\"&quot; &amp;\""));
        assert!(source.contains("é &lt; &amp; 🦀<br>"));
        assert!(source.contains("const x = 2 < 3 && 4 > 1;"));
        assert!(!source.contains("</br>"));
    }

    #[test]
    fn hostile_snapshots_detect_duplicate_children_and_detached_cycles() {
        let mut dom = DomDocument::parse("<p>Hello</p>").unwrap();
        let body = dom.query_selector("body").unwrap().unwrap();
        let p = dom.query_selector("p").unwrap().unwrap();
        dom.nodes[body.0].children.push(p);
        assert!(dom.validate().is_err());
        let mut dom = DomDocument::default();
        let a = dom.create_element("a").unwrap();
        let b = dom.create_element("b").unwrap();
        dom.nodes[a.0].children.push(b);
        dom.nodes[b.0].parent = Some(a);
        dom.nodes[b.0].children.push(a);
        dom.nodes[a.0].parent = Some(b);
        assert!(dom.validate().is_err());
    }

    #[test]
    fn input_node_content_depth_and_serialization_budgets_are_enforced() {
        assert!(matches!(
            DomDocument::parse(&" ".repeat(MAX_HTML_BYTES + 1)),
            Err(DomError::Limit(_))
        ));
        assert!(matches!(
            DomDocument::parse(&"<i></i>".repeat(MAX_NODES)),
            Err(DomError::Limit(_))
        ));
        assert!(matches!(
            DomDocument::parse(&"<div>".repeat(MAX_TREE_DEPTH + 1)),
            Err(DomError::Limit(_))
        ));
        let mut dom = DomDocument::default();
        assert!(matches!(
            dom.create_text(&"a".repeat(MAX_DOM_BYTES + 1)),
            Err(DomError::Limit(_))
        ));
        let text = dom
            .create_text(&"&".repeat(MAX_SERIALIZED_BYTES / 2))
            .unwrap();
        dom.append_child(dom.root, text).unwrap();
        assert!(matches!(dom.serialize_html(), Err(DomError::Limit(_))));
    }

    #[test]
    fn fragment_insertion_moves_children_and_preserves_fragment() {
        let mut dom = DomDocument::parse("<main></main>").unwrap();
        let main = dom.query_selector("main").unwrap().unwrap();
        let fragment = dom.create_fragment().unwrap();
        let a = dom.create_element("a").unwrap();
        dom.append_child(fragment, a).unwrap();
        dom.append_child(main, fragment).unwrap();
        assert_eq!(dom.children(main), &[a]);
        assert!(dom.children(fragment).is_empty());
        dom.validate().unwrap();
    }

    #[test]
    fn inner_html_uses_html5_context_and_keeps_existing_arena_identifiers() {
        let mut dom = DomDocument::parse("<table id='grid'></table><p>stable</p>").unwrap();
        let table = dom.query_selector("table").unwrap().unwrap();
        let paragraph = dom.query_selector("p").unwrap().unwrap();
        dom.set_inner_html(table, "<tr><td>A &amp; 🦀</td></tr>")
            .unwrap();
        let cell = dom
            .query_selector("#grid > tbody > tr > td")
            .unwrap()
            .unwrap();
        assert_eq!(dom.text_content(cell), "A & 🦀");
        assert_eq!(dom.query_selector("p").unwrap(), Some(paragraph));
        assert!(dom.inner_html(table).unwrap().starts_with("<tbody>"));
        assert!(dom
            .set_inner_html(table, &"x".repeat(MAX_HTML_BYTES + 1))
            .is_err());
        assert_eq!(dom.query_selector("td").unwrap(), Some(cell));
        dom.validate().unwrap();
    }
}
