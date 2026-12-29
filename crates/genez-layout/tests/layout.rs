use genez_css::{Color, Origin, StyleEngine, StyledDocument, Stylesheet, Viewport};
use genez_dom::{DomDocument, NodeId};
use genez_layout::{LayoutEngine, LayoutOutput, MonospaceMeasurer, PaintCommand, Rect};

fn compute(
    html: &str,
    css: &str,
    viewport: Viewport,
) -> (DomDocument, StyledDocument, LayoutOutput) {
    let dom = DomDocument::parse(html).unwrap();
    let sheet = Stylesheet::parse(
        &format!("html, body {{ margin: 0; padding: 0; }} {css}"),
        Origin::Author,
        &"https://fixture.test/".parse().unwrap(),
    )
    .unwrap();
    let styled = StyleEngine::new().compute(&dom, &[sheet], viewport);
    let layout = LayoutEngine
        .layout(&dom, &styled, viewport, &MonospaceMeasurer)
        .unwrap();
    (dom, styled, layout)
}

fn viewport() -> Viewport {
    Viewport {
        width: 800.0,
        height: 600.0,
    }
}

fn node(dom: &DomDocument, selector: &str) -> NodeId {
    dom.query_selector(selector).unwrap().unwrap()
}

fn bounds(dom: &DomDocument, layout: &LayoutOutput, selector: &str) -> Rect {
    layout.box_for(node(dom, selector)).unwrap().border_box
}

fn close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.05,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn content_and_border_box_sizes_include_the_correct_padding_and_borders() {
    let (dom, _, layout) = compute(
        "<div id=content></div><div id=border></div>",
        "div {width:100px; height:40px; padding:10px; border:2px solid red} #content {box-sizing:content-box} #border {box-sizing:border-box}",
        viewport(),
    );
    let content = layout.box_for(node(&dom, "#content")).unwrap();
    close(content.border_box.width, 124.0);
    close(content.border_box.height, 64.0);
    close(content.content_box.width, 100.0);
    close(content.content_box.height, 40.0);
    close(content.content_box.x - content.border_box.x, 12.0);
    close(content.content_box.y - content.border_box.y, 12.0);
    let border = layout.box_for(node(&dom, "#border")).unwrap();
    close(border.border_box.width, 100.0);
    close(border.border_box.height, 40.0);
    close(border.content_box.width, 76.0);
    close(border.content_box.height, 16.0);
}

#[test]
fn display_none_removes_its_subtree_from_layout_paint_and_flow() {
    let (dom, _, layout) = compute(
        "<div id=hidden><p id=child>secret</p></div><div id=visible>shown</div>",
        "#hidden {display:none; height:200px} #visible {height:20px}",
        viewport(),
    );
    assert!(layout.box_for(node(&dom, "#hidden")).is_none());
    assert!(layout.box_for(node(&dom, "#child")).is_none());
    close(bounds(&dom, &layout, "#visible").y, 0.0);
    assert!(!layout.commands.iter().any(
        |command| matches!(command, PaintCommand::Text { text, .. } if text.contains("secret"))
    ));
}

#[test]
fn flex_growth_distributes_remaining_space_after_the_gap() {
    let (dom, _, layout) = compute(
        "<main><div id=a></div><div id=b></div></main>",
        "main {display:flex; width:300px; gap:20px} main > div {height:30px; min-width:0; flex-basis:0px} #a {flex-grow:1} #b {flex-grow:3}",
        viewport(),
    );
    let a = bounds(&dom, &layout, "#a");
    let b = bounds(&dom, &layout, "#b");
    close(a.width, 70.0);
    close(b.width, 210.0);
    close(b.x - (a.x + a.width), 20.0);
}

#[test]
fn flex_shrink_respects_available_width_and_keeps_the_gap() {
    let (dom, _, layout) = compute(
        "<main><div id=a></div><div id=b></div></main>",
        "main {display:flex; width:200px; gap:20px} main > div {width:150px; height:20px; min-width:0; flex-shrink:1}",
        viewport(),
    );
    let a = bounds(&dom, &layout, "#a");
    let b = bounds(&dom, &layout, "#b");
    close(a.width, 90.0);
    close(b.width, 90.0);
    close(b.x - (a.x + a.width), 20.0);
    close(b.x + b.width, bounds(&dom, &layout, "main").x + 200.0);
}

#[test]
fn grid_fraction_tracks_share_space_after_the_column_gap() {
    let (dom, _, layout) = compute(
        "<main><div id=a></div><div id=b></div></main>",
        "main {display:grid; width:330px; grid-template-columns:1fr 2fr; column-gap:30px} main > div {height:25px}",
        viewport(),
    );
    let a = bounds(&dom, &layout, "#a");
    let b = bounds(&dom, &layout, "#b");
    close(a.width, 100.0);
    close(b.width, 200.0);
    close(b.x - (a.x + a.width), 30.0);
    close(a.y, b.y);
}

#[test]
fn indented_grid_markup_does_not_create_empty_anonymous_items() {
    let (dom, _, layout) = compute(
        "<main>\n  <article id=a>First card</article>\n  <article id=b>Second card</article>\n</main>",
        "main {display:grid;width:330px;grid-template-columns:1fr 2fr;gap:30px} article {height:40px;min-width:0}",
        viewport(),
    );
    let a = bounds(&dom, &layout, "#a");
    let b = bounds(&dom, &layout, "#b");
    close(a.width, 100.0);
    close(b.width, 200.0);
    close(b.x - a.x, 130.0);
    close(a.y, b.y);
    close(bounds(&dom, &layout, "main").height, 40.0);
}

#[test]
fn inline_flex_children_keep_their_own_padding_background_and_hit_box() {
    let (dom, _, layout)=compute(
        "<main>\n <span id=a>A</span>\n <span id=b>B</span>\n</main>",
        "main {display:flex;width:300px;gap:10px;font-size:10px;line-height:10px} span {padding:10px;background:#123456}",
        viewport(),
    );
    let a = bounds(&dom, &layout, "#a");
    let b = bounds(&dom, &layout, "#b");
    close(a.width, 26.0);
    close(a.height, 30.0);
    close(b.x - a.x, 36.0);
    assert!(layout.commands.iter().any(|command|matches!(command,PaintCommand::Fill {node:target,color,..} if *target==node(&dom,"#a")&&*color==Color{r:0x12,g:0x34,b:0x56,a:255})));
}

#[test]
fn nonbreaking_space_is_retained_instead_of_collapsed_like_ascii_whitespace() {
    let (_, _, layout) = compute(
        "<p>A&nbsp;&nbsp;B</p>",
        "p{margin:0;width:200px}",
        viewport(),
    );
    let fragments: Vec<_> = layout
        .commands
        .iter()
        .filter_map(|command| match command {
            PaintCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(fragments, ["A\u{a0}\u{a0}B"]);
}

#[test]
fn absolute_insets_position_a_box_without_consuming_normal_flow() {
    let (dom, _, layout) = compute(
        "<main><div id=absolute></div><div id=flow></div></main>",
        "main {position:relative; width:200px; height:100px} #absolute {position:absolute; inset:10px 20px 30px 40px} #flow {height:15px}",
        viewport(),
    );
    let parent = bounds(&dom, &layout, "main");
    let absolute = bounds(&dom, &layout, "#absolute");
    close(absolute.x - parent.x, 40.0);
    close(absolute.y - parent.y, 10.0);
    close(absolute.width, 140.0);
    close(absolute.height, 60.0);
    close(bounds(&dom, &layout, "#flow").y, parent.y);
}

#[test]
fn auto_margins_center_a_fixed_width_block() {
    let (dom, _, layout) = compute(
        "<main><div id=centered></div></main>",
        "main {width:300px} #centered {width:100px; height:20px; margin-left:auto; margin-right:auto}",
        viewport(),
    );
    close(
        bounds(&dom, &layout, "#centered").x - bounds(&dom, &layout, "main").x,
        100.0,
    );
}

#[test]
fn inherited_text_styles_and_collapsed_spaces_preserve_inline_dom_order() {
    let (dom, _, layout) = compute(
        "<main>A  <span id=middle>B</span> \n C</main>",
        "main {width:200px; font-size:20px; line-height:24px; color:#123456} #middle {font-weight:700}",
        viewport(),
    );
    let fragments: Vec<_> = layout
        .commands
        .iter()
        .filter_map(|command| match command {
            PaintCommand::Text {
                node,
                rect,
                text,
                color,
                font_size,
                font_weight,
                ..
            } => Some((
                *node,
                *rect,
                text.as_str(),
                *color,
                *font_size,
                *font_weight,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        fragments
            .iter()
            .map(|fragment| fragment.2)
            .collect::<Vec<_>>(),
        ["A", "B", "C"]
    );
    assert_eq!(fragments[1].0, node(&dom, "#middle"));
    for fragment in &fragments {
        assert_eq!(
            fragment.3,
            Color {
                r: 0x12,
                g: 0x34,
                b: 0x56,
                a: 255
            }
        );
        close(fragment.4, 20.0);
        close(fragment.1.height, 24.0);
    }
    assert_eq!(fragments[1].5, 700);
    close(fragments[1].1.x - fragments[0].1.x, 24.0);
    close(fragments[2].1.x - fragments[1].1.x, 24.0);
}

#[test]
fn preformatted_newlines_advance_lines_without_losing_text() {
    let (_, _, layout) = compute(
        "<pre>A\nB</pre>",
        "pre {margin:0; font-size:10px; line-height:20px; white-space:pre}",
        viewport(),
    );
    let fragments: Vec<_> = layout
        .commands
        .iter()
        .filter_map(|command| match command {
            PaintCommand::Text { rect, text, .. } => Some((*rect, text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        fragments
            .iter()
            .map(|fragment| fragment.1)
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
    close(fragments[1].0.y - fragments[0].0.y, 20.0);
    close(fragments[0].0.x, fragments[1].0.x);
}

#[test]
fn clipping_limits_hit_testing_to_the_visible_part_of_a_child() {
    let (dom, _, layout) = compute(
        "<main><div id=wide></div></main>",
        "main {width:100px; height:40px; overflow:hidden} #wide {width:200px; height:20px; background:red}",
        viewport(),
    );
    let child = node(&dom, "#wide");
    let parent = bounds(&dom, &layout, "main");
    assert_eq!(layout.box_for(child).unwrap().clip, Some(parent));
    assert_eq!(
        layout.hit_test(parent.x + 50.0, parent.y + 10.0),
        Some(child)
    );
    assert_ne!(
        layout.hit_test(parent.x + 150.0, parent.y + 10.0),
        Some(child)
    );
    assert!(layout
        .commands
        .iter()
        .any(|command| matches!(command, PaintCommand::PushClip(rect) if *rect == parent)));
}

#[test]
fn resizing_recomputes_media_rules_without_changing_dom_identifiers() {
    let html = "<main id=target></main>";
    let css = "#target {width:300px; height:20px} @media (max-width:500px) {#target {width:120px}}";
    let (dom, _, wide) = compute(html, css, viewport());
    let target = node(&dom, "#target");
    let sheet = Stylesheet::parse(
        css,
        Origin::Author,
        &"https://fixture.test/".parse().unwrap(),
    )
    .unwrap();
    let small_viewport = Viewport {
        width: 400.0,
        height: 600.0,
    };
    let styled = StyleEngine::new().compute(&dom, &[sheet], small_viewport);
    let narrow = LayoutEngine
        .layout(&dom, &styled, small_viewport, &MonospaceMeasurer)
        .unwrap();
    close(wide.box_for(target).unwrap().border_box.width, 300.0);
    close(narrow.box_for(target).unwrap().border_box.width, 120.0);
    assert_eq!(node(&dom, "#target"), target);
}
