/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use dom_struct::dom_struct;
use html5ever::{local_name, ns};
use js::context::{JSContext, NoGC};
use rustc_hash::FxHashSet;
use script_bindings::reflector::{Reflector, reflect_dom_object};
use stylo_atoms::Atom;

use crate::dom::bindings::codegen::Bindings::HTMLAllCollectionBinding::HTMLAllCollectionMethods;
use crate::dom::bindings::codegen::Bindings::HTMLCollectionBinding::HTMLCollectionMethods;
use crate::dom::bindings::codegen::UnionTypes::HTMLCollectionOrElement;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::bindings::str::DOMString;
use crate::dom::document::Document;
use crate::dom::element::Element;
use crate::dom::html::htmlcollection::{CollectionFilter, HTMLCollection};
use crate::dom::node::Node;

/// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface>
#[dom_struct]
pub(crate) struct HTMLAllCollection {
    reflector: Reflector,
    document: Dom<Document>,
    elements: Dom<HTMLCollection>,
}

impl HTMLAllCollection {
    pub(crate) fn new(cx: &mut JSContext, document: &Document) -> DomRoot<Self> {
        // Reuse the live collection's cursor, length and mutation invalidation.
        let window = document.window();
        let elements =
            HTMLCollection::new_with_filter_fn(cx, window, document.upcast(), |_, _| true);
        reflect_dom_object(
            cx,
            Box::new(Self {
                reflector: Reflector::new(),
                document: Dom::from_ref(document),
                elements: Dom::from_ref(&elements),
            }),
            window,
        )
    }

    fn eligible_name(element: &Element) -> Option<Atom> {
        if element.namespace() == &ns!(html)
            && matches!(
                element.local_name(),
                &local_name!("a")
                    | &local_name!("button")
                    | &local_name!("embed")
                    | &local_name!("form")
                    | &local_name!("frame")
                    | &local_name!("frameset")
                    | &local_name!("iframe")
                    | &local_name!("img")
                    | &local_name!("input")
                    | &local_name!("map")
                    | &local_name!("meta")
                    | &local_name!("object")
                    | &local_name!("select")
                    | &local_name!("textarea")
            )
        {
            element.get_name()
        } else {
            None
        }
    }
}

#[derive(JSTraceable)]
struct ByName(#[no_trace] Atom);

impl CollectionFilter for ByName {
    fn filter(&self, element: &Element, _: &Node) -> bool {
        element.get_id().as_ref() == Some(&self.0)
            || HTMLAllCollection::eligible_name(element).as_ref() == Some(&self.0)
    }
}

impl HTMLAllCollectionMethods<crate::DomTypeHolder> for HTMLAllCollection {
    fn Length(&self, cx: &JSContext) -> u32 {
        self.elements.Length(cx)
    }

    fn IndexedGetter(&self, cx: &JSContext, index: u32) -> Option<DomRoot<Element>> {
        self.elements.Item(cx, index)
    }

    fn Item(&self, cx: &mut JSContext, key: Option<DOMString>) -> Option<HTMLCollectionOrElement> {
        let key = key?;
        let text = key.str();
        // Only canonical array indices select by position. "01" is a name.
        if (text == "0"
            || text
                .as_bytes()
                .first()
                .is_some_and(|b| matches!(b, b'1'..=b'9')))
            && let Ok(index) = text.parse::<u32>()
            && index != u32::MAX
        {
            return self
                .IndexedGetter(cx, index)
                .map(HTMLCollectionOrElement::Element);
        }
        drop(text);
        self.NamedItem(cx, key)
    }

    fn NamedItem(&self, cx: &mut JSContext, name: DOMString) -> Option<HTMLCollectionOrElement> {
        if name.is_empty() {
            return None;
        }
        let filter = ByName(Atom::from(name));
        let root = self.document.upcast::<Node>();
        {
            let mut matching = self
                .elements
                .elements_iter(cx.no_gc())
                .filter(|element| filter.filter(element, root));
            let first = matching.next()?;
            if matching.next().is_none() {
                return Some(HTMLCollectionOrElement::Element(first.as_rooted()));
            }
        }
        Some(HTMLCollectionOrElement::HTMLCollection(
            HTMLCollection::new(cx, self.document.window(), root, Box::new(filter)),
        ))
    }

    fn NamedGetter(&self, cx: &mut JSContext, name: DOMString) -> Option<HTMLCollectionOrElement> {
        self.NamedItem(cx, name)
    }

    fn SupportedPropertyNames(&self, no_gc: &NoGC) -> Vec<DOMString> {
        let mut seen = FxHashSet::default();
        let mut names = Vec::new();
        for element in self.elements.elements_iter(no_gc) {
            for name in [element.get_id(), Self::eligible_name(&element)]
                .into_iter()
                .flatten()
            {
                if !name.is_empty() && seen.insert(name.clone()) {
                    names.push(DOMString::from(&*name));
                }
            }
        }
        names
    }
}
