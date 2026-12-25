//! Servo's selector matcher over the canonical DOM: no HTML serialization or
//! reparsing, and selector lists report the specificity of the matched member.

use cssparser::{Parser as CssParser, ParserInput};
use scraper::selector::{CssLocalName, CssString, NonTSPseudoClass, Parser, PseudoElement, Simple};
use selectors::{
    attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint},
    bloom::BloomFilter,
    matching::{
        self, ElementSelectorFlags, MatchingContext, MatchingForInvalidation, MatchingMode,
        NeedsSelectorFlags, QuirksMode, SelectorCaches,
    },
    parser::{ParseRelative, SelectorImpl, SelectorList},
    Element, OpaqueElement,
};

use crate::{DomDocument, DomError, ElementData, NodeId, NodeKind, HTML_NAMESPACE};

type Namespace = <Simple as SelectorImpl>::NamespaceUrl;

#[derive(Clone, Debug)]
pub struct CompiledSelector {
    selectors: SelectorList<Simple>,
}

impl CompiledSelector {
    pub fn parse(source: &str) -> Result<Self, DomError> {
        // Bound parser recursion and match cost before entering the third-party
        // parser. Quoted/escaped brackets do not add syntactic nesting.
        if source.len() > 4_096 {
            return Err(DomError::Limit("selector bytes"));
        }
        let mut depth = 0usize;
        let mut quote = None;
        let mut escape = false;
        for ch in source.chars() {
            if escape {
                escape = false;
                continue;
            }
            if ch == '\\' {
                escape = true;
                continue;
            }
            if let Some(current) = quote {
                if ch == current {
                    quote = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => quote = Some(ch),
                '(' | '[' => {
                    depth += 1;
                    if depth > 32 {
                        return Err(DomError::Limit("selector nesting"));
                    }
                }
                ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        let mut input = ParserInput::new(source);
        let mut parser = CssParser::new(&mut input);
        let selectors = SelectorList::parse(&Parser, &mut parser, ParseRelative::No)
            .map_err(|error| DomError::InvalidSelector(format!("{error:?}")))?;
        if selectors.slice().len() > 256 {
            return Err(DomError::Limit("selector list length"));
        }
        Ok(Self { selectors })
    }

    pub fn matches(&self, document: &DomDocument, node: NodeId) -> bool {
        self.matching_specificity(document, node).is_some()
    }

    /// The Servo encoding is `(id_count << 20) | (class_count << 10) |
    /// type_count`; `:where` contributes zero and `:is` uses its argument list.
    pub fn matching_specificity(&self, document: &DomDocument, node: NodeId) -> Option<u32> {
        self.matching_specificity_with_scope(document, node, None)
    }

    pub fn matches_with_scope(
        &self,
        document: &DomDocument,
        node: NodeId,
        scope: Option<NodeId>,
    ) -> bool {
        self.matching_specificity_with_scope(document, node, scope)
            .is_some()
    }

    pub fn matching_specificity_with_scope(
        &self,
        document: &DomDocument,
        node: NodeId,
        scope: Option<NodeId>,
    ) -> Option<u32> {
        let element = DomElement::new(document, node)?;
        let mut caches = SelectorCaches::default();
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut caches,
            QuirksMode::NoQuirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        context.scope_element = scope
            .and_then(|id| DomElement::new(document, id))
            .map(|element| element.opaque());
        self.selectors
            .slice()
            .iter()
            .filter(|selector| {
                matching::matches_selector(selector, 0, None, &element, &mut context)
            })
            .map(|selector| selector.specificity())
            .max()
    }
}

#[derive(Clone, Copy, Debug)]
struct DomElement<'a> {
    document: &'a DomDocument,
    id: NodeId,
    value: &'a ElementData,
}

impl<'a> DomElement<'a> {
    fn new(document: &'a DomDocument, id: NodeId) -> Option<Self> {
        Some(Self {
            document,
            id,
            value: document.element(id)?,
        })
    }

    fn sibling(&self, next: bool) -> Option<Self> {
        let parent = self.document.get(self.id)?.parent?;
        let siblings = self.document.children(parent);
        let position = siblings.iter().position(|id| *id == self.id)?;
        if next {
            siblings[position + 1..]
                .iter()
                .find_map(|id| Self::new(self.document, *id))
        } else {
            siblings[..position]
                .iter()
                .rev()
                .find_map(|id| Self::new(self.document, *id))
        }
    }
}

impl Element for DomElement<'_> {
    type Impl = Simple;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(&self.document.nodes[self.id.0])
    }
    fn parent_element(&self) -> Option<Self> {
        Self::new(self.document, self.document.get(self.id)?.parent?)
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        self.sibling(false)
    }
    fn next_sibling_element(&self) -> Option<Self> {
        self.sibling(true)
    }
    fn first_element_child(&self) -> Option<Self> {
        self.document
            .children(self.id)
            .iter()
            .find_map(|id| Self::new(self.document, *id))
    }
    fn is_html_element_in_html_document(&self) -> bool {
        self.value.namespace == HTML_NAMESPACE
    }
    fn has_local_name(&self, local_name: &CssLocalName) -> bool {
        self.value.tag == local_name.0.as_ref()
    }
    fn has_namespace(&self, ns: &Namespace) -> bool {
        self.value.namespace == ns.as_ref()
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.value.tag == other.value.tag && self.value.namespace == other.value.namespace
    }

    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&Namespace>,
        local_name: &CssLocalName,
        operation: &AttrSelectorOperation<&CssString>,
    ) -> bool {
        // Qualified attribute names are retained as prefix:local; namespace
        // wildcard matches those, while unqualified selectors do not.
        self.value.attributes.iter().any(|(key, value)| {
            let (prefix, local) = key
                .split_once(':')
                .map_or((None, key.as_str()), |(prefix, local)| {
                    (Some(prefix), local)
                });
            let namespace = match prefix {
                Some("xlink") => "http://www.w3.org/1999/xlink",
                Some("xml") => "http://www.w3.org/XML/1998/namespace",
                Some("xmlns") => "http://www.w3.org/2000/xmlns/",
                _ => "",
            };
            !matches!(ns, NamespaceConstraint::Specific(required) if required.as_ref() != namespace)
                && local == local_name.0.as_ref()
                && operation.eval_str(value)
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        _: &NonTSPseudoClass,
        _: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        false
    }
    fn match_pseudo_element(&self, _: &PseudoElement, _: &mut MatchingContext<Self::Impl>) -> bool {
        false
    }
    fn apply_selector_flags(&self, _: ElementSelectorFlags) {}
    fn is_link(&self) -> bool {
        self.value.namespace == HTML_NAMESPACE
            && matches!(self.value.tag.as_str(), "a" | "area" | "link")
            && self.value.attributes.contains_key("href")
    }
    fn is_html_slot_element(&self) -> bool {
        self.value.is_html("slot")
    }
    fn has_id(&self, id: &CssLocalName, sensitivity: CaseSensitivity) -> bool {
        self.value
            .attr("id")
            .is_some_and(|value| sensitivity.eq(id.0.as_bytes(), value.as_bytes()))
    }
    fn has_class(&self, name: &CssLocalName, sensitivity: CaseSensitivity) -> bool {
        self.value.attr("class").is_some_and(|value| {
            value
                .split_ascii_whitespace()
                .any(|class| sensitivity.eq(name.0.as_bytes(), class.as_bytes()))
        })
    }
    fn has_custom_state(&self, _: &CssLocalName) -> bool {
        false
    }
    fn imported_part(&self, _: &CssLocalName) -> Option<CssLocalName> {
        None
    }
    fn is_part(&self, _: &CssLocalName) -> bool {
        false
    }
    fn is_empty(&self) -> bool {
        !self.document.children(self.id).iter().any(|id| {
            match self.document.get(*id).map(|node| &node.kind) {
                Some(NodeKind::Element(_)) => true,
                Some(NodeKind::Text(value)) => !value.is_empty(),
                _ => false,
            }
        })
    }
    fn is_root(&self) -> bool {
        self.document
            .get(self.id)
            .is_some_and(|node| node.parent == Some(self.document.root))
    }
    fn add_element_unique_hashes(&self, _: &mut BloomFilter) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_match_canonical_nodes_with_combinators_and_pseudo_classes() {
        let document = DomDocument::parse("<ul id='list'><li data-x='Alpha'>one</li><!-- gap --><li class='active'>two</li><li>three</li></ul>").unwrap();
        assert_eq!(
            document
                .query_selector_all("#list > li:nth-child(2):is(.active, [hidden])")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            document
                .query_selector_all("li[data-x^='al' i] + li")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            document
                .query_selector_all("ul:has(> .active) > li:not(.active)")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            document
                .query_selector_all("li:first-child ~ li:last-child")
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn specificity_only_counts_matching_list_members_and_where_is_zero() {
        let document = DomDocument::parse("<p class='active'>hello</p>").unwrap();
        let p = document.query_selector("p").unwrap().unwrap();
        let selector = CompiledSelector::parse("#absent, .active").unwrap();
        assert_eq!(selector.matching_specificity(&document, p), Some(1 << 10));
        assert_eq!(
            CompiledSelector::parse(":where(.active)")
                .unwrap()
                .matching_specificity(&document, p),
            Some(0)
        );
        assert_eq!(
            CompiledSelector::parse(":is(#absent, .active)")
                .unwrap()
                .matching_specificity(&document, p),
            Some(1 << 20)
        );
    }

    #[test]
    fn scope_and_empty_handle_comments_and_empty_text_correctly() {
        let mut document = DomDocument::parse("<main><p><!-- comment --></p></main>").unwrap();
        let main = document.query_selector("main").unwrap().unwrap();
        let p = document.query_selector("p").unwrap().unwrap();
        let empty = document.create_text("").unwrap();
        document.append_child(p, empty).unwrap();
        assert!(CompiledSelector::parse(":scope > p:empty")
            .unwrap()
            .matches_with_scope(&document, p, Some(main)));
        assert!(CompiledSelector::parse("[broken=").is_err());
        assert!(
            CompiledSelector::parse(&format!("{}p{}", ":is(".repeat(33), ")".repeat(33))).is_err()
        );
    }
}
