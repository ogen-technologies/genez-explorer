use genez_css::{Color, Length, Viewport};
use genez_dom::DomDocument;
use genez_engine::{
    Block, BrowserEngine, DocumentSource, ExternalStylesheet, PageRequest, ResourceKind, WebEngine,
};
use genez_layout::{MonospaceMeasurer, PaintCommand};
use url::Url;

fn origin() -> Url {
    Url::parse("https://fixture.test/path/").unwrap()
}

#[test]
fn typed_page_request_applies_the_actual_viewport_before_the_initial_snapshot() {
    let html = "<style>#target{width:300px} @media(max-width:500px){#target{width:120px}}</style><main id=target></main>";
    let dom = DomDocument::parse(html).unwrap();
    let url = origin();
    let viewport = Viewport {
        width: 400.0,
        height: 600.0,
    };
    let engine = BrowserEngine::new();
    for source in [DocumentSource::Html(html), DocumentSource::Dom(&dom)] {
        let page = engine
            .render(PageRequest {
                url: &url,
                source,
                external_styles: &[],
                viewport,
            })
            .unwrap()
            .page
            .unwrap();
        let target = page.dom.query_selector("#target").unwrap().unwrap();
        assert_eq!(page.viewport, viewport);
        assert_eq!(page.styled.styles[target.0].width, Length::Px(120.0));
        assert_eq!(
            page.layout(viewport, &MonospaceMeasurer)
                .unwrap()
                .box_for(target)
                .unwrap()
                .border_box
                .width,
            120.0
        );
    }
}

#[test]
fn canonical_dom_mutations_keep_ids_in_styles_layout_and_paint_snapshots() {
    let mut dom = DomDocument::parse("<main><p id=target>Initial</p></main>").unwrap();
    let target = dom.query_selector("#target").unwrap().unwrap();
    let detached = dom.create_element("aside").unwrap();
    dom.set_attribute(detached, "id", "detached").unwrap();
    dom.set_attribute(target, "style", "width:123px; color:#123456")
        .unwrap();
    dom.set_inner_html(target, "<strong id=added>Updated</strong>")
        .unwrap();
    let added = dom.query_selector("#added").unwrap().unwrap();
    let document = BrowserEngine::new()
        .interpret_dom(&origin(), &dom, &[])
        .unwrap();
    let page = document.page.unwrap();
    assert_eq!(page.dom.nodes, dom.nodes);
    assert_eq!(page.dom.revision, dom.revision);
    assert!(page.dom.get(detached).is_some());
    assert!(page.dom.query_selector("#detached").unwrap().is_none());
    assert_eq!(page.dom.query_selector("#target").unwrap(), Some(target));
    assert_eq!(page.dom.query_selector("#added").unwrap(), Some(added));
    assert_eq!(page.styled.styles[target.0].width, Length::Px(123.0));
    let layout = page.layout(page.viewport, &MonospaceMeasurer).unwrap();
    assert!((layout.box_for(target).unwrap().border_box.width - 123.0).abs() < 0.05);
    assert!(layout.commands.iter().any(|command| matches!(command, PaintCommand::Text { node, text, color, .. } if *node == added && text == "Updated" && *color == Color {r:0x12,g:0x34,b:0x56,a:255})));
    // The immutable page owns its snapshot; a subsequent worker DOM mutation
    // must not modify an already displayed page or invalidate its identifiers.
    dom.set_text_content(target, "New navigation state")
        .unwrap();
    assert_eq!(page.dom.text_content(target), "Updated");
    assert_eq!(page.dom.query_selector("#added").unwrap(), Some(added));
}

#[test]
fn stylesheet_owner_order_follows_the_dom_even_when_fetch_results_arrive_reversed() {
    let dom = DomDocument::parse("<style>p{color:red;width:10px}</style><link id=early rel=stylesheet href='/early.css'><style>p{color:blue;width:20px}</style><link id=late rel=stylesheet href='/late.css'><p id=target>Text</p>").unwrap();
    let early = dom.query_selector("#early").unwrap().unwrap();
    let late = dom.query_selector("#late").unwrap().unwrap();
    let target = dom.query_selector("#target").unwrap().unwrap();
    let external = [
        ExternalStylesheet {
            owner: late,
            url: "https://fixture.test/late.css".into(),
            css: "p{color:#112233;width:140px}".into(),
            source_url: None,
        },
        ExternalStylesheet {
            owner: early,
            url: "https://fixture.test/early.css".into(),
            css: "p{color:yellow;width:90px}".into(),
            source_url: None,
        },
        ExternalStylesheet {
            owner: target,
            url: "https://fixture.test/rogue.css".into(),
            css: "p{width:999px!important}".into(),
            source_url: None,
        },
    ];
    let document = BrowserEngine::new()
        .interpret_dom(&origin(), &dom, &external)
        .unwrap();
    let page = document.page.unwrap();
    assert_eq!(page.stylesheets.len(), 4);
    assert_eq!(page.styled.styles[target.0].width, Length::Px(140.0));
    assert_eq!(
        page.styled.styles[target.0].color,
        Color {
            r: 0x11,
            g: 0x22,
            b: 0x33,
            a: 255
        }
    );
    assert_eq!(page.dom.query_selector("#target").unwrap(), Some(target));
}

#[test]
fn stale_or_detached_stylesheet_owners_cannot_apply_fetched_css() {
    let mut dom = DomDocument::parse(
        "<link id=theme rel=stylesheet href='/old.css'><p id=target style='width:40px'>Text</p>",
    )
    .unwrap();
    let theme = dom.query_selector("#theme").unwrap().unwrap();
    let target = dom.query_selector("#target").unwrap().unwrap();
    let fetched = [ExternalStylesheet {
        owner: theme,
        url: "https://fixture.test/old.css".into(),
        css: "p{width:999px!important}".into(),
        source_url: None,
    }];
    dom.set_attribute(theme, "href", "/new.css").unwrap();
    let page = BrowserEngine::new()
        .interpret_dom(&origin(), &dom, &fetched)
        .unwrap()
        .page
        .unwrap();
    assert_eq!(page.styled.styles[target.0].width, Length::Px(40.0));
    let parent = dom.get(theme).unwrap().parent.unwrap();
    dom.remove_child(parent, theme).unwrap();
    dom.set_attribute(theme, "href", "/old.css").unwrap();
    let page = BrowserEngine::new()
        .interpret_dom(&origin(), &dom, &fetched)
        .unwrap()
        .page
        .unwrap();
    assert_eq!(page.styled.styles[target.0].width, Length::Px(40.0));
    assert_eq!(page.dom.get(theme).unwrap().parent, None);
}

#[test]
fn redirected_stylesheet_base_does_not_replace_document_or_owner_identity() {
    let dom = DomDocument::parse("<link id=theme rel=stylesheet href='/theme.css'><main id=external></main><p id=inline style='background-image:url(inline.png)'>Text</p>").unwrap();
    let theme = dom.query_selector("#theme").unwrap().unwrap();
    let external = dom.query_selector("#external").unwrap().unwrap();
    let inline = dom.query_selector("#inline").unwrap().unwrap();
    let fetched = [ExternalStylesheet {
        owner: theme,
        url: "https://fixture.test/theme.css".into(),
        source_url: Some("https://cdn.fixture.test/assets/theme.css".into()),
        css: "#external {background-image:url(icons/card.png)}".into(),
    }];
    let page = BrowserEngine::new()
        .interpret_dom(&origin(), &dom, &fetched)
        .unwrap()
        .page
        .unwrap();
    assert_eq!(
        page.styled.styles[external.0].background_image.as_deref(),
        Some("https://cdn.fixture.test/assets/icons/card.png")
    );
    assert_eq!(
        page.styled.styles[inline.0].background_image.as_deref(),
        Some("https://fixture.test/path/inline.png")
    );
    assert_eq!(page.dom.query_selector("#theme").unwrap(), Some(theme));
    assert_eq!(page.url, origin());
}

#[test]
fn page_layout_recomputes_media_queries_and_reuses_the_canonical_snapshot() {
    let document = BrowserEngine::new().interpret(&origin(), "<style>body{margin:0} #target{width:300px;height:20px} @media(max-width:500px){#target{width:120px}}</style><main id=target>Text</main>").unwrap();
    let page = document.page.unwrap();
    let target = page.dom.query_selector("#target").unwrap().unwrap();
    let revision = page.dom.revision;
    let initial = page.layout(page.viewport, &MonospaceMeasurer).unwrap();
    let narrow = page
        .layout(
            Viewport {
                width: 400.0,
                height: 600.0,
            },
            &MonospaceMeasurer,
        )
        .unwrap();
    let restored = page.layout(page.viewport, &MonospaceMeasurer).unwrap();
    assert_eq!(initial.box_for(target).unwrap().border_box.width, 300.0);
    assert_eq!(narrow.box_for(target).unwrap().border_box.width, 120.0);
    assert_eq!(restored.box_for(target), initial.box_for(target));
    assert_eq!(page.styled.styles[target.0].width, Length::Px(300.0));
    assert_eq!(page.dom.revision, revision);
    assert_eq!(page.dom.query_selector("#target").unwrap(), Some(target));
}

#[test]
fn resource_inventory_and_reading_and_visual_views_use_one_css_state() {
    let dom = DomDocument::parse("<title>Fixture</title><link id=theme rel=stylesheet href='theme.css'><p id=hidden>Secret</p><main>Visible</main><script src='app.js'></script>").unwrap();
    let owner = dom.query_selector("#theme").unwrap().unwrap();
    let hidden = dom.query_selector("#hidden").unwrap().unwrap();
    let document = BrowserEngine::new()
        .interpret_dom(
            &origin(),
            &dom,
            &[ExternalStylesheet {
                owner,
                url: "https://fixture.test/path/theme.css".into(),
                css: "#hidden{display:none}".into(),
                source_url: None,
            }],
        )
        .unwrap();
    assert_eq!(document.title, "Fixture");
    assert!(!document
        .blocks
        .iter()
        .any(|block| matches!(block, Block::Paragraph(text) if text.contains("Secret"))));
    assert!(document
        .resources
        .iter()
        .any(|resource| resource.kind == ResourceKind::Script
            && resource.url == "https://fixture.test/path/app.js"));
    assert!(document
        .resources
        .iter()
        .any(|resource| resource.kind == ResourceKind::Stylesheet
            && resource.url == "https://fixture.test/path/theme.css"));
    let page = document.page.unwrap();
    let layout = page.layout(page.viewport, &MonospaceMeasurer).unwrap();
    assert!(layout.box_for(hidden).is_none());
    assert!(!layout
        .commands
        .iter()
        .any(|command| matches!(command, PaintCommand::Text {text,..} if text.contains("Secret"))));
    assert!(layout
        .commands
        .iter()
        .any(|command| matches!(command, PaintCommand::Text {text,..} if text == "Visible")));
}
