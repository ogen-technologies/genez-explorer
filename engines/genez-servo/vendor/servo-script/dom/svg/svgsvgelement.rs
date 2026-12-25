/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use atomic_refcell::AtomicRefCell;
use base64::Engine as _;
use cssparser::Parser;
use dom_struct::dom_struct;
use html5ever::{LocalName, Prefix, local_name, ns};
use js::context::{JSContext, NoGC};
use js::rust::HandleObject;
use layout_api::SVGElementData;
use servo_url::ServoUrl;
use style::attr::AttrValue;
use style::color::{AbsoluteColor, ColorSpace};
use style::parser::ParserContext;
use style::properties::{ComputedValues, LonghandId, PropertyId};
use style::stylesheets::Origin;
use style::values::computed::font::FontFamily;
use style::values::computed::{Color, SVGPaintKind};
use style::values::specified::LengthPercentage;
use style_traits::ParsingMode;
use style_traits::values::ToCss;
use uuid::Uuid;
use xml5ever::serialize::TraversalScope;

use crate::dom::bindings::codegen::Bindings::DocumentBinding::DocumentMethods;
use crate::dom::bindings::codegen::Bindings::NodeBinding::NodeMethods;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::{DomRoot, LayoutDom};
use crate::dom::bindings::str::DOMString;
use crate::dom::document::Document;
use crate::dom::element::attributes::storage::AttrRef;
use crate::dom::element::{AttributeMutation, Element};
use crate::dom::iterators::ShadowIncluding;
use crate::dom::node::virtualmethods::VirtualMethods;
use crate::dom::node::{
    ChildrenMutation, CloneChildrenFlag, Node, NodeDamage, NodeTraits, UnbindContext,
};
use crate::dom::svg::svggraphicselement::SVGGraphicsElement;

/// An inline SVG is rasterized as a standalone image. Its surrounding style
/// sheet is absent there, so carry the root's unvisited paint values over to
/// the private clone. Keep currentColor symbolic for descendants that set color.
#[derive(Clone, Copy, MallocSizeOf, PartialEq)]
enum SVGRootPaint {
    None,
    CurrentColor,
    Solid(u32),
    Original,
}

/// Inline declarations outrank presentation attributes. On the private
/// clone, discard only declarations replaced by resolved values. Otherwise
/// e.g. color:var(--brand) is parsed again outside its CSS environment.
/// Cloning a node deep-copies its declaration block (see AttributeStorage).
fn remove_inline_overrides(
    cx: &mut JSContext,
    element: &Element,
    properties: impl Iterator<Item = LonghandId>,
) {
    let Some(block) = element.style_attribute().borrow().clone() else {
        return;
    };
    let document = element.owner_document();
    let lock = document.style_shared_author_lock();
    let mut changed = false;
    {
        let mut guard = lock.write();
        let declarations = block.write_with(&mut guard);
        for property in properties {
            let id = PropertyId::NonCustom(property.into());
            if let Some(first) = declarations.first_declaration_to_remove(&id) {
                declarations.remove_property(&id, first);
                changed = true;
            }
        }
    }
    if changed {
        element.set_attribute(cx, &local_name!("style"), AttrValue::from_declaration(block, lock.clone()));
    }
}

impl SVGRootPaint {
    fn from_kind(kind: &SVGPaintKind, color: &AbsoluteColor) -> Self {
        match kind {
            SVGPaintKind::None => Self::None,
            SVGPaintKind::Color(Color::CurrentColor) => Self::CurrentColor,
            SVGPaintKind::Color(value) => Self::solid(value.resolve_to_absolute(color)),
            // Leave local paint servers, fallback colors and context paint alone.
            _ => Self::Original,
        }
    }

    fn solid(color: AbsoluteColor) -> Self {
        let rgba = color.to_color_space(ColorSpace::Srgb);
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self::Solid(u32::from_be_bytes([
            byte(rgba.components.0),
            byte(rgba.components.1),
            byte(rgba.components.2),
            byte(rgba.alpha),
        ]))
    }

    fn apply(self, cx: &mut JSContext, element: &Element, name: &LocalName) {
        let value = match self {
            Self::None => String::from("none"),
            Self::CurrentColor => String::from("currentColor"),
            Self::Solid(rgba) => format!("#{rgba:08x}"),
            Self::Original => return,
        };
        element.set_attribute(cx, name, value.into());
    }
}

#[derive(Clone, Copy, MallocSizeOf, PartialEq)]
struct SVGRootColors {
    color: SVGRootPaint,
    fill: SVGRootPaint,
    stroke: SVGRootPaint,
}

impl SVGRootColors {
    fn from_style(style: &ComputedValues) -> Self {
        let color = &style.get_inherited_text().color;
        let svg = style.get_inherited_svg();
        Self {
            color: SVGRootPaint::solid(*color),
            fill: SVGRootPaint::from_kind(&svg.fill.kind, color),
            stroke: SVGRootPaint::from_kind(&svg.stroke.kind, color),
        }
    }

    // A standalone SVG already inherits through its own tree. Materialize
    // only differences introduced at a descendant, so inherited paints
    // (notably gradients and symbols instantiated via <use>) stay symbolic.
    fn overrides(style: &ComputedValues, parent: &ComputedValues) -> Option<Self> {
        let paints = style.get_inherited_svg();
        let inherited = parent.get_inherited_svg();
        let color = &style.get_inherited_text().color;
        if color == &parent.get_inherited_text().color &&
            paints.fill == inherited.fill &&
            paints.stroke == inherited.stroke
        {
            return None;
        }
        let mut result = Self::from_style(style);
        if color == &parent.get_inherited_text().color {
            result.color = SVGRootPaint::Original;
        }
        if paints.fill == inherited.fill {
            result.fill = SVGRootPaint::Original;
        }
        if paints.stroke == inherited.stroke {
            result.stroke = SVGRootPaint::Original;
        }
        Some(result)
    }

    fn apply(self, cx: &mut JSContext, element: &Element) {
        let resolved = [
            (LonghandId::Color, self.color),
            (LonghandId::Fill, self.fill),
            (LonghandId::Stroke, self.stroke),
        ];
        remove_inline_overrides(cx, element, resolved.into_iter().filter_map(|(id, paint)| {
            (paint != SVGRootPaint::Original).then_some(id)
        }));
        self.color.apply(cx, element, &local_name!("color"));
        self.fill.apply(cx, element, &local_name!("fill"));
        self.stroke.apply(cx, element, &local_name!("stroke"));
    }

    fn is_opaque_current_color(self) -> bool {
        matches!(self.color, SVGRootPaint::Solid(rgba) if rgba & 0xff == 0xff) &&
            matches!(self.fill, SVGRootPaint::CurrentColor | SVGRootPaint::None) &&
            matches!(self.stroke, SVGRootPaint::CurrentColor | SVGRootPaint::None) &&
            (self.fill == SVGRootPaint::CurrentColor || self.stroke == SVGRootPaint::CurrentColor)
    }
}

/// Text is shaped in the standalone SVG tree. Pass its CSS font at the
/// beginning of each text run, and again only where a span overrides it.
#[derive(Clone, MallocSizeOf, PartialEq)]
struct SVGTextStyle {
    #[ignore_malloc_size_of = "Family list shared with Stylo"]
    family: FontFamily,
    size: f32,
    weight: f32,
}

#[derive(Clone, MallocSizeOf, PartialEq)]
struct SVGDescendantStyle {
    paint: Option<SVGRootColors>,
    text: Option<SVGTextStyle>,
}

impl SVGDescendantStyle {
    fn from_style(
        name: &LocalName,
        style: &ComputedValues,
        parent: &ComputedValues,
    ) -> Option<Self> {
        let paint = SVGRootColors::overrides(style, parent);
        let text = if matches!(name, &local_name!("text") | &local_name!("tspan") | &local_name!("textPath")) {
            let font = style.get_font();
            let inherited = parent.get_font();
            (name == &local_name!("text") ||
                font.font_family != inherited.font_family ||
                font.font_size.computed_size() != inherited.font_size.computed_size() ||
                font.font_weight != inherited.font_weight)
                .then(|| SVGTextStyle {
                    family: font.font_family.clone(),
                    size: font.font_size.computed_size().px(),
                    weight: font.font_weight.value(),
                })
        } else {
            None
        };
        (paint.is_some() || text.is_some()).then_some(Self { paint, text })
    }

    fn apply(&self, cx: &mut JSContext, element: &Element) {
        if let Some(paint) = self.paint {
            paint.apply(cx, element);
        }
        if let Some(font) = &self.text {
            remove_inline_overrides(cx, element, [
                LonghandId::FontFamily, LonghandId::FontSize, LonghandId::FontWeight,
            ].into_iter());
            element.set_attribute(cx, &local_name!("font-family"), font.family.to_css_string().into());
            element.set_attribute(cx, &local_name!("font-size"), font.size.to_string().into());
            element.set_attribute(cx, &local_name!("font-weight"), font.weight.to_string().into());
        }
    }
}

#[derive(MallocSizeOf)]
struct SerializedSVG {
    colors: Option<SVGRootColors>,
    // Preorder offsets into the private clone. Never hold a DOM reference.
    descendant_styles: Vec<(usize, SVGDescendantStyle)>,
    tint_with_current_color: bool,
    url: Result<ServoUrl, ()>,
}

impl SerializedSVG {
    fn matches(&self, colors: Option<SVGRootColors>) -> bool {
        if self.colors == colors {
            return true;
        }
        // Only the foreground RGB may vary without a new raster. Translucent
        // paints must still blend independently where SVG shapes overlap.
        self.tint_with_current_color &&
            self.colors.zip(colors).is_some_and(|(cached, new)| {
                new.is_opaque_current_color() && new.fill == cached.fill && new.stroke == cached.stroke
            })
    }
}

#[dom_struct]
pub(crate) struct SVGSVGElement {
    svggraphicselement: SVGGraphicsElement,
    #[no_trace]
    uuid: Uuid,
    // The XML source of subtree rooted at this SVG element, serialized into
    // a base64 encoded `data:` url. This is cached to avoid recomputation
    // on each layout and must be invalidated when the subtree changes.
    #[no_trace]
    cached_serialization: AtomicRefCell<Option<SerializedSVG>>,
}

impl SVGSVGElement {
    fn new_inherited(
        local_name: LocalName,
        prefix: Option<Prefix>,
        document: &Document,
    ) -> SVGSVGElement {
        SVGSVGElement {
            svggraphicselement: SVGGraphicsElement::new_inherited(local_name, prefix, document),
            uuid: Uuid::new_v4(),
            cached_serialization: Default::default(),
        }
    }

    #[cfg_attr(crown, allow(crown::unrooted_must_root))]
    pub(crate) fn new(
        cx: &mut js::context::JSContext,
        local_name: LocalName,
        prefix: Option<Prefix>,
        document: &Document,
        proto: Option<HandleObject>,
    ) -> DomRoot<SVGSVGElement> {
        Node::reflect_node_with_proto(
            cx,
            Box::new(SVGSVGElement::new_inherited(local_name, prefix, document)),
            document,
            proto,
        )
    }

    pub(crate) fn serialize_and_cache_subtree(&self, cx: &mut js::context::JSContext) {
        let colors = self
            .upcast::<Element>()
            .style_without_reflow()
            .as_deref()
            .map(SVGRootColors::from_style);
        let descendant_styles: Vec<_> = self.upcast::<Node>()
            .traverse_preorder(ShadowIncluding::No)
            .enumerate()
            .skip(1)
            .filter_map(|(index, node)| {
                let element = node.downcast::<Element>()?;
                if element.namespace() != &ns!(svg) {
                    return None;
                }
                let parent = node.ancestors().next()?;
                let parent_style = parent.downcast::<Element>()?.style_without_reflow()?;
                let style = element.style_without_reflow()?;
                SVGDescendantStyle::from_style(element.local_name(), &style, &parent_style)
                    .map(|style| (index, style))
            })
            .collect();
        if self.cached_serialization.borrow().as_ref().is_some_and(|cache| {
            cache.matches(colors) && cache.descendant_styles == descendant_styles
        }) {
            return;
        }
        self.evict_cached_serialization();
        let tint_with_current_color = colors.is_some_and(SVGRootColors::is_opaque_current_color) &&
            descendant_styles.is_empty() && self.has_only_inherited_shapes();
        let mut raster_colors = colors;
        if tint_with_current_color && let Some(colors) = &mut raster_colors {
            colors.color = SVGRootPaint::Solid(u32::MAX);
        }
        let url = self.serialize_subtree(cx, raster_colors, &descendant_styles);
        *self.cached_serialization.borrow_mut() = Some(SerializedSVG {
            colors,
            descendant_styles,
            tint_with_current_color,
            url,
        });
    }

    /// Only tint pure geometry with no independent paint. Reject nested SVGs,
    /// use, images, text, filters, paint servers and embedded style sheets.
    /// Inspect DOM nodes once at serialization, never strings at paint time.
    fn has_only_inherited_shapes(&self) -> bool {
        let root = self.upcast::<Element>();
        if root.attrs().borrow().iter().any(|attr| {
            matches!(&**attr.local_name(), "style" | "filter")
        }) {
            return false;
        }
        self.upcast::<Node>()
            .traverse_preorder(ShadowIncluding::No)
            .skip(1)
            .all(|node| {
                let Some(element) = node.downcast::<Element>() else {
                    return true;
                };
                element.namespace() == &ns!(svg) &&
                    matches!(
                        &**element.local_name(),
                        "g" | "path" | "line" | "polyline" | "polygon" | "circle" | "ellipse" | "rect"
                    ) &&
                    !element.attrs().borrow().iter().any(|attr| {
                        matches!(&**attr.local_name(), "color" | "fill" | "stroke" | "filter" | "style")
                    })
            })
    }

    fn serialize_subtree(
        &self,
        cx: &mut JSContext,
        colors: Option<SVGRootColors>,
        descendant_styles: &[(usize, SVGDescendantStyle)],
    ) -> Result<ServoUrl, ()> {
        let document_fragment = self.owner_document().CreateDocumentFragment(cx);
        let cloned_node = Node::clone(
            cx,
            self.upcast(),
            None,
            CloneChildrenFlag::CloneChildren,
            None,
        );
        if document_fragment
            .upcast::<Node>()
            .AppendChild(cx, &cloned_node)
            .is_err()
        {
            error!("Unable to clone SVG tree");
            return Err(());
        }

        if let Some(colors) = colors &&
            let Some(root) = cloned_node.downcast::<Element>()
        {
            colors.apply(cx, root);
        }
        if !descendant_styles.is_empty() {
            let mut nodes = cloned_node.traverse_preorder(ShadowIncluding::No);
            let mut cursor = 0;
            for &(index, ref style) in descendant_styles {
                if let Some(node) = nodes.nth(index - cursor) &&
                    let Some(element) = node.downcast::<Element>()
                {
                    style.apply(cx, element);
                }
                cursor = index + 1;
            }
        }
        // usvg applies textLength per text chunk. A bare tspan must not
        // restart the length adjustment on every piece of one text run.
        // Never merge positioned, styled, identified or nested spans.
        if descendant_styles.iter().any(|(_, style)| style.text.is_some()) {
            Self::merge_plain_text_spans(cx, &cloned_node);
        }
        self.process_use_elements(cx, &cloned_node);

        let xml_source = cloned_node
            .xml_serialize(TraversalScope::IncludeNode)
            .map_err(|_| ())?;

        let xml_source: String = xml_source.into();
        let base64_encoded_source = base64::engine::general_purpose::STANDARD.encode(xml_source);
        let data_url = format!("data:image/svg+xml;base64,{base64_encoded_source}");
        ServoUrl::parse(&data_url).map_err(|error| {
            error!("Unable to parse serialized SVG data url: {error}");
        })
    }

    fn merge_plain_text_spans(cx: &mut JSContext, root: &Node) {
        let mut runs = Vec::new();
        for node in root.traverse_preorder(ShadowIncluding::No) {
            let Some(element) = node.downcast::<Element>() else {
                continue;
            };
            if element.namespace() != &ns!(svg) ||
                !matches!(element.local_name(), &local_name!("text") | &local_name!("textPath")) ||
                !element.has_attribute(&local_name!("textLength"))
            {
                continue;
            }
            let mut children = node.child_elements().peekable();
            if children.peek().is_some() && children.all(|child| {
                child.namespace() == &ns!(svg) &&
                    child.local_name() == &local_name!("tspan") &&
                    child.attrs().borrow().is_empty() &&
                    child.upcast::<Node>().child_elements().next().is_none()
            }) {
                runs.push(node);
            }
        }
        for node in runs {
            let _ = node.SetTextContent(cx, node.GetTextContent());
        }
    }

    fn process_use_elements(&self, cx: &mut JSContext, root_node: &Node) {
        for node in root_node.traverse_preorder(ShadowIncluding::No) {
            if let Some(element) = node.downcast::<Element>() &&
                element.local_name() == &local_name!("use")
            {
                self.process_single_use_element(cx, element, root_node)
            }
        }
    }

    fn process_single_use_element(
        &self,
        cx: &mut JSContext,
        use_element: &Element,
        root_node: &Node,
    ) {
        let href = use_element.get_string_attribute(&local_name!("href"));
        let Some(id_string) = href.str().strip_prefix("#").map(DOMString::from) else {
            return;
        };

        let document = self.upcast::<Node>().owner_doc();
        let Some(referenced_element) = document.GetElementById(cx, id_string) else {
            return;
        };
        let referenced_node = referenced_element.upcast::<Node>();

        // Don't use this node if it doesn't have an `<svg>` ancestor.
        if !referenced_node
            .inclusive_ancestors_unrooted(cx.no_gc(), ShadowIncluding::No)
            .any(|ancestor| ancestor.is::<SVGSVGElement>())
        {
            return;
        };

        // Don't use this node if it already exists within the same `<svg>` element.
        if referenced_node
            .inclusive_ancestors_unrooted(cx.no_gc(), ShadowIncluding::No)
            .any(|ancestor| *ancestor == self.upcast())
        {
            return;
        };

        let cloned_node = Node::clone(
            cx,
            referenced_node,
            None,
            CloneChildrenFlag::CloneChildren,
            None,
        );
        let _ = root_node.AppendChild(cx, &cloned_node);
    }

    pub(super) fn invalidate_descendant_content(&self, no_gc: &NoGC) {
        // During parsing or a burst of mutations there is no second image
        // to evict, and the first mutation has already marked the root dirty.
        if self.cached_serialization.borrow().is_some() {
            self.invalidate_cached_serialized_subtree_and_rasterization_result(no_gc);
        }
    }

    fn invalidate_cached_serialized_subtree_and_rasterization_result(&self, no_gc: &NoGC) {
        self.evict_cached_serialization();
        self.upcast::<Node>().dirty(no_gc, NodeDamage::Other);
    }

    fn evict_cached_serialization(&self) {
        let Some(cached) = self.cached_serialization.borrow_mut().take() else {
            return;
        };
        let owner_window = self.owner_window();
        owner_window
            .image_cache()
            .evict_rasterized_image(&self.uuid);
        if let Ok(url) = &cached.url {
            owner_window.layout_mut().remove_cached_image(url);
            owner_window.image_cache().evict_completed_image(
                url,
                owner_window.origin().immutable(),
                &None,
            );
        }
    }
}

impl<'dom> LayoutDom<'dom, SVGSVGElement> {
    pub(crate) fn tint_with_current_color(self) -> bool {
        self.unsafe_get()
            .cached_serialization
            .borrow()
            .as_ref()
            .is_some_and(|cache| cache.tint_with_current_color)
    }

    /// Revalidate only when rebuilding replaced content, not on each
    /// composited frame. Read unvisited styles in tree order without allocating
    /// or crossing into script. A stylesheet can change without DOM mutation.
    fn descendant_styles(self) -> impl Iterator<Item = (usize, SVGDescendantStyle)> + 'dom {
        let root = self.upcast::<Node>();
        std::iter::successors(Some(root), move |node| {
            if let Some(child) = node.first_child_ref() {
                return Some(child);
            }
            let mut current = *node;
            while current != root {
                if let Some(sibling) = current.next_sibling_ref() {
                    return Some(sibling);
                }
                current = current.parent_node_ref()?;
            }
            None
        })
        .enumerate()
        .skip(1)
        .filter_map(|(index, node)| {
            let element = node.downcast::<Element>()?;
            if element.namespace() != &ns!(svg) {
                return None;
            }
            let parent = node.parent_node_ref()?.downcast::<Element>()?;
            let style = element.style_data()?.element_data.borrow();
            let parent_style = parent.style_data()?.element_data.borrow();
            SVGDescendantStyle::from_style(
                element.local_name(),
                style.styles.get_primary()?,
                parent_style.styles.get_primary()?,
            ).map(|style| (index, style))
        })
    }

    pub(crate) fn data(self) -> SVGElementData<'dom> {
        let svg_id = self.unsafe_get().uuid;
        let element = self.upcast::<Element>();
        let width = element.get_attr_for_layout(&ns!(), &local_name!("width"));
        let height = element.get_attr_for_layout(&ns!(), &local_name!("height"));
        let view_box = element.get_attr_for_layout(&ns!(), &local_name!("viewBox"));
        let colors = element.style_data().and_then(|data| {
            let data = data.element_data.borrow();
            data.styles.get_primary().map(|style| SVGRootColors::from_style(style))
        });
        SVGElementData {
            source: self
                .unsafe_get()
                .cached_serialization
                .borrow()
                .as_ref()
                .filter(|cached| {
                    cached.matches(colors) &&
                        self.descendant_styles().eq(cached.descendant_styles.iter().cloned())
                })
                .map(|cached| cached.url.clone()),
            width,
            height,
            view_box,
            svg_id,
        }
    }
}

impl VirtualMethods for SVGSVGElement {
    fn super_type(&self) -> Option<&dyn VirtualMethods> {
        Some(self.upcast::<SVGGraphicsElement>() as &dyn VirtualMethods)
    }

    fn attribute_mutated(
        &self,
        cx: &mut js::context::JSContext,
        attr: AttrRef<'_>,
        mutation: AttributeMutation,
    ) {
        self.super_type()
            .unwrap()
            .attribute_mutated(cx, attr, mutation);

        self.invalidate_cached_serialized_subtree_and_rasterization_result(cx.no_gc());
    }

    fn attribute_affects_presentational_hints(&self, attr: AttrRef<'_>) -> bool {
        match attr.local_name() {
            &local_name!("width") | &local_name!("height") => true,
            _ => self
                .super_type()
                .unwrap()
                .attribute_affects_presentational_hints(attr),
        }
    }

    fn parse_plain_attribute(&self, name: &LocalName, value: DOMString) -> AttrValue {
        match *name {
            local_name!("width") | local_name!("height") => {
                let value = &value.str();
                let parser = &mut Parser::new(value);
                let doc = self.owner_document();
                let url = doc.url().into_url().into();
                let context = ParserContext::new(
                    Origin::Author,
                    &url,
                    None,
                    ParsingMode::ALLOW_UNITLESS_LENGTH,
                    doc.quirks_mode(),
                    /* namespaces = */ Default::default(),
                    None,
                    None,
                    /* attr_taint = */ Default::default(),
                );
                let val = LengthPercentage::parse_quirky(
                    &context,
                    parser,
                    style::values::specified::AllowQuirks::Always,
                );
                AttrValue::LengthPercentage(value.to_string(), val.ok())
            },
            _ => self
                .super_type()
                .unwrap()
                .parse_plain_attribute(name, value),
        }
    }

    fn children_changed(&self, cx: &mut JSContext, mutation: &ChildrenMutation) {
        if let Some(super_type) = self.super_type() {
            super_type.children_changed(cx, mutation);
        }

        self.invalidate_cached_serialized_subtree_and_rasterization_result(cx.no_gc());
    }

    fn unbind_from_tree(&self, cx: &mut js::context::JSContext, context: &UnbindContext<'_>) {
        if let Some(s) = self.super_type() {
            s.unbind_from_tree(cx, context);
        }

        self.invalidate_cached_serialized_subtree_and_rasterization_result(cx.no_gc());
    }
}
