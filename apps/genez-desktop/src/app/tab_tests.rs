//! Real egui input against the local, network-free shell fixture.
use super::*;
use crate::profiles_ui_tests::painted_text_rect;
use egui::{Id, PointerButton, Pos2, Rect};
use genez_application::{TabLayoutPreferences, TabPlacement};

const SIZE: [u32; 2] = [1100, 768];
const MODES: [TabPlacement; 3] = [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right];

fn tab(ctx: &egui::Context, id: u64) -> Rect {
    ctx.read_response(Id::new(("browser_tab", id)))
        .expect("visible tab")
        .rect
}
fn named(ctx: &egui::Context, id: &str) -> Rect {
    ctx.read_response(Id::new(id))
        .unwrap_or_else(|| panic!("Missing {id}"))
        .rect
}
fn switch(app: &mut GenezApp, placement: TabPlacement) {
    app.tab_ui.set_layout(TabLayoutPreferences {
        placement,
        ..Default::default()
    });
}
fn press(app: &mut GenezApp, ctx: &egui::Context, p: Pos2, b: PointerButton, down: bool) {
    frame(
        app,
        ctx,
        SIZE,
        1.,
        vec![egui::Event::PointerMoved(p), pointer_button(p, b, down)],
    );
}
fn drag(app: &mut GenezApp, ctx: &egui::Context, from: Pos2, to: Pos2) {
    press(app, ctx, from, PointerButton::Primary, true);
    frame(app, ctx, SIZE, 1., vec![egui::Event::PointerMoved(to)]);
    assert!(app.tab_ui.blocked());
    press(app, ctx, to, PointerButton::Primary, false);
    settle(app, ctx, SIZE, 1.);
}

#[test]
fn module_backdrop_matches_its_outline_on_home_and_web_pages() {
    let captures = crate::branding::tests::capture_dir("GENEZ_TABS_CAPTURE_DIR");
    for placement in MODES {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        crate::theme::set_reduced_motion(&ctx, true);
        app.tab_ui.set_layout(TabLayoutPreferences {
            placement,
            collapsed: placement != TabPlacement::Top,
            ..Default::default()
        });
        let mut preview = crate::preview::PreviewRenderer::default();
        for (view, performance) in [
            (View::Browser, false),
            (View::Browser, true),
            (View::Home, false),
        ] {
            if view == View::Home {
                app.open_home_tab();
            }
            crate::theme::set_performance_mode(&ctx, performance);
            if app.panel.is_none() {
                app.toggle_panel(&ctx, Panel::Extensions);
            }
            for _ in 0..2 {
                let out = frame(&mut app, &ctx, SIZE, 1., vec![]);
                if captures.is_some() {
                    preview.write(&ctx, out, SIZE, None).unwrap();
                }
            }
            let out = frame(&mut app, &ctx, SIZE, 1., vec![]);
            let (bounds, expected) = if placement == TabPlacement::Top {
                (
                    navigation_rect(&ctx),
                    egui::CornerRadius {
                        nw: 0,
                        ne: 12,
                        sw: 0,
                        se: 12,
                    },
                )
            } else {
                (tool_rect(&ctx), egui::CornerRadius::same(12))
            };
            let mut filled = false;
            let mut textured = false;
            for clipped in &out.shapes {
                let egui::Shape::Rect(rect) = &clipped.shape else {
                    continue;
                };
                if rect.rect == bounds {
                    assert_eq!(rect.corner_radius, expected, "{placement:?} {view:?}");
                    filled |= rect.brush.is_none() && rect.fill.a() > 0;
                    textured |= rect.brush.is_some();
                }
            }
            assert!(filled, "missing backdrop for {placement:?} {view:?}");
            assert_eq!(
                textured,
                view == View::Browser && !performance,
                "{placement:?} {view:?}"
            );
            if let Some(dir) = &captures {
                let path = dir.join(format!("tools-{placement:?}-{view:?}-{performance}.png"));
                preview.write(&ctx, out, SIZE, Some(&path)).unwrap();
            }
        }
    }
}

#[test]
fn floating_glass_follows_panel_opacity_until_the_last_frame_on_both_sides() {
    let capture = crate::branding::tests::capture_dir("GENEZ_GLASS_CAPTURE_DIR");
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        // High-contrast edges reveal any residual blur after the panel is gone.
        let pixels = Arc::get_mut(app.browser.tabs[0].frame.as_mut().unwrap()).unwrap();
        for (i, pixel) in pixels.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i % pixels.width as usize;
            let y = i / pixels.width as usize;
            if (x / 20 + y / 20).is_multiple_of(2) {
                pixel.copy_from_slice(&[31, 59, 83, 255]);
            }
        }
        switch(&mut app, placement);
        crate::theme::set_reduced_motion(&ctx, false);
        crate::theme::set_performance_mode(&ctx, false);
        let mut preview = crate::preview::PreviewRenderer::default();
        let mut draw = |app: &mut GenezApp, name: Option<&str>| {
            let out = frame(app, &ctx, SIZE, 1., vec![]);
            if let Some(dir) = &capture {
                let path = name.map(|n| dir.join(format!("{placement:?}-{n}.png")));
                preview
                    .write(&ctx, out.clone(), SIZE, path.as_deref())
                    .unwrap();
            }
            out
        };
        for _ in 0..3 {
            draw(&mut app, None);
        }
        app.toggle_panel(&ctx, Panel::History);
        for _ in 0..28 {
            draw(&mut app, None);
        }
        draw(&mut app, Some("open"));
        let rect = tool_rect(&ctx);
        let uploads = app.live_renderer.upload_count();
        app.close_panel(&ctx);
        let mut previous = 1.;
        let mut fading = false;
        for tick in 0..20 {
            let out = draw(
                &mut app,
                match tick {
                    2 => Some("fading"),
                    19 => Some("closed"),
                    _ => None,
                },
            );
            let opacity = ctx
                .data(|d| d.get_temp::<f32>(Id::new("minimal_tool_opacity")))
                .unwrap_or(0.);
            let alpha = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect == rect && r.brush.is_some() => Some(r.fill.a()),
                _ => None,
            });
            assert!(opacity <= previous);
            previous = opacity;
            if opacity == 0. {
                assert!(alpha.is_none(), "frosted region survived the panel");
            } else {
                fading |= opacity < 1.;
                let tint = out
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Rect(r)
                            if r.rect == rect && r.brush.is_none() && r.fill.a() > 0 =>
                        {
                            Some(r.fill.a())
                        }
                        _ => None,
                    })
                    .unwrap_or(0);
                let tint = f32::from(tint) / 255.;
                let blur = f32::from(alpha.unwrap_or(0)) / 255.;
                // The tint covers the blur. Matching each alpha independently
                // would make the composite more opaque than its contents.
                let visible_blur = (1. - tint) * blur;
                assert!(
                    (tint + visible_blur - opacity).abs() <= 2. / 255.,
                    "{placement:?} frame {tick}: combined opacity {}, panel {opacity}",
                    tint + visible_blur,
                );
                assert!((visible_blur - 0.14 * opacity).abs() <= 2. / 255.);
            }
        }
        assert!(fading && previous == 0. && app.closing_panel.is_none());
        // A second close interrupted before the end of the fade reverses
        // continuously. Reduced motion must then clear the glass immediately.
        app.toggle_panel(&ctx, Panel::History);
        for _ in 0..15 {
            draw(&mut app, None);
        }
        let opacity = || {
            ctx.data(|d| d.get_temp::<f32>(Id::new("minimal_tool_opacity")))
                .unwrap_or(0.)
        };
        app.close_panel(&ctx);
        for _ in 0..4 {
            draw(&mut app, None);
        }
        let partial = opacity();
        assert!(partial > 0. && partial < 1.);
        app.toggle_panel(&ctx, Panel::History);
        draw(&mut app, None);
        assert!(opacity() > 0. && opacity() <= partial);
        for _ in 0..8 {
            draw(&mut app, None);
        }
        assert!(opacity() > partial);
        crate::theme::set_reduced_motion(&ctx, true);
        app.close_panel(&ctx);
        let out = draw(&mut app, None);
        assert!(app.closing_panel.is_none());
        assert!(!out.shapes.iter().any(
            |s| matches!(&s.shape, egui::Shape::Rect(r) if r.rect == rect && r.brush.is_some())
        ));
        assert_eq!(uploads, app.live_renderer.upload_count());
    }
}

#[test]
fn placements_keep_live_page_and_anchor_tools_at_all_scales() {
    for size in [[900, 620], [1519, 902]] {
        for scale in SCALES {
            let ctx = egui::Context::default();
            let (mut app, recorder) = fixture_app(&ctx, size, None);
            crate::theme::set_reduced_motion(&ctx, true);
            let original = app.browser.active().unwrap().frame.clone().unwrap();
            let session = app.browser.current_session_key();
            for placement in [TabPlacement::Left, TabPlacement::Right] {
                switch(&mut app, placement);
                let out = settle(&mut app, &ctx, size, scale);
                let page = page_rect(&out);
                assert!(
                    (page.width() - (size[0] as f32 - 240.)).abs() <= 1.,
                    "{placement:?} {size:?} {scale:?} {page:?} row={:?}",
                    tab(&ctx, app.browser.active_tab)
                );
                assert!((page.top() - PAGE_TOP as f32).abs() <= 1.);
                let row = tab(&ctx, app.browser.active_tab);
                if placement == TabPlacement::Left {
                    assert!(row.right() < page.left());
                } else {
                    assert!(row.left() > page.right());
                }
                let history = named(&ctx, "rail_history");
                assert!(history.bottom() <= crate::shell::TABS_HEIGHT);
                assert!(
                    named(&ctx, "rail_profiles").right() < named(&ctx, "genez_minimize").left()
                );
                recorder.take();
                click_id(&mut app, &ctx, size, scale, "rail_history");
                let out = settle(&mut app, &ctx, size, scale);
                assert!(app.panel == Some(Panel::History));
                let layer = egui::LayerId::new(
                    egui::Order::Foreground,
                    Id::new("genez_navigation_surface"),
                );
                assert!(
                    ctx.layer_transform_to_global(layer).is_none(),
                    "reopened tool backdrop must be visible"
                );
                let panel = tool_rect(&ctx);
                assert!(page.expand(1.).contains_rect(panel), "{page:?} {panel:?}");
                assert!(panel.left() <= history.center().x && panel.right() >= history.center().x);
                assert_same_rect(page, page_rect(&out), 1.);
                assert!(!has_page_activation(&recorder.take()));
                key(
                    &mut app,
                    &ctx,
                    size,
                    scale,
                    Key::Escape,
                    egui::Modifiers::NONE,
                );
                settle(&mut app, &ctx, size, scale);
                click_id(&mut app, &ctx, size, scale, "tab_sidebar_toggle");
                let out = settle(&mut app, &ctx, size, scale);
                assert!(app.tab_ui.layout.collapsed);
                assert!((page_rect(&out).width() - (size[0] as f32 - 56.)).abs() <= 1.);
                assert_eq!(app.browser.current_session_key(), session);
                assert!(Arc::ptr_eq(
                    &original,
                    app.browser.active().unwrap().frame.as_ref().unwrap()
                ));
            }
        }
    }
}

#[test]
fn address_field_keeps_its_bounds_and_full_url_when_editing() {
    for scale in SCALES {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        settle(&mut app, &ctx, SIZE, scale);
        let surface = named(&ctx, "address_surface");
        let text = named(&ctx, "address_display");
        let lock = named(&ctx, "address_lock");
        let star = named(&ctx, "address_favorite");
        assert!(surface.contains_rect(text));
        assert!(lock.right() < text.left() && text.right() < star.left());
        click(&mut app, &ctx, SIZE, scale, text.center());
        settle(&mut app, &ctx, SIZE, scale);
        let edit = named(&ctx, "address_input");
        assert!(app.address_has_focus);
        assert_eq!(app.address, FIXTURE_URL);
        assert_same_rect(text, edit, 1. / scale);
        assert_eq!(named(&ctx, "address_favorite"), star);
        assert_eq!(named(&ctx, "address_surface"), surface);
    }
}

#[test]
fn side_tabs_keep_compact_spacing_and_separate_close_targets() {
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        for collapsed in [false, true] {
            for scale in SCALES {
                let ctx = egui::Context::default();
                let (mut app, _) = fixture_app(&ctx, SIZE, None);
                let a = app.browser.active_tab;
                let b = app.browser.new_tab();
                app.tab_ui.set_layout(TabLayoutPreferences {
                    placement,
                    collapsed,
                    ..Default::default()
                });
                settle(&mut app, &ctx, SIZE, scale);
                let first = tab(&ctx, a);
                let second = tab(&ctx, b);
                assert!((first.height() - 35.2).abs() < 0.01);
                assert!((second.top() - first.bottom() - 3.2).abs() < 0.01);
                let close = ctx.read_response(Id::new(("close_tab", a)));
                if collapsed {
                    assert!(close.is_none());
                    assert_eq!(first.width(), 44.);
                } else {
                    let close = close.unwrap().rect;
                    assert_eq!(close.center().y, first.center().y);
                    assert!((close.left() - first.right()).abs() < 0.01);
                    assert!(close.bottom() < second.top());
                }
            }
        }
    }
}

#[test]
fn horizontal_tabs_follow_group_names_and_live_titles_without_stretching() {
    for scale in SCALES {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        let a = app.browser.active_tab;
        let b = app.browser.new_tab();
        app.browser.tabs[0].title = "A".into();
        app.browser.tabs[1].title = "Documentation".into();
        let group = app.browser.create_group(a, Some(b), "UI", [51; 3]).unwrap();
        let header = || {
            ctx.read_response(Id::new(("tab_group", group)))
                .unwrap()
                .rect
        };
        let first = settle(&mut app, &ctx, SIZE, scale);
        let short = tab(&ctx, a);
        let small_group = header();
        assert_eq!(short.height(), 30.);
        assert!(short.width() < 54. && short.width() < tab(&ctx, b).width());
        assert!(small_group.width() < 115.);
        assert!(small_group.contains_rect(painted_text_rect(&first, "UI")));
        assert!(short.contains_rect(painted_text_rect(&first, "A")));
        let plus = named(&ctx, "genez_new_tab");
        let revision = app.browser.tab_revision();
        app.browser.tabs[0].title = "Interface web".into();
        let wider = settle(&mut app, &ctx, SIZE, scale);
        assert_eq!(app.browser.tab_revision(), revision);
        assert!(tab(&ctx, a).width() > short.width() + 40.);
        assert!(tab(&ctx, a).contains_rect(painted_text_rect(&wider, "Interface web")));
        assert!(named(&ctx, "genez_new_tab").left() > plus.left());
        assert_same_rect(header(), small_group, 0.01);
        app.browser
            .edit_group(group, "Travail en équipe", [51; 3])
            .unwrap();
        let renamed = settle(&mut app, &ctx, SIZE, scale);
        assert!(header().width() > small_group.width() + 40.);
        assert!(header().contains_rect(painted_text_rect(&renamed, "Travail en équipe")));
        app.browser.tabs[0].title = "W".repeat(200);
        settle(&mut app, &ctx, SIZE, scale);
        let close = ctx.read_response(Id::new(("close_tab", a))).unwrap().rect;
        assert!(close.right() - tab(&ctx, a).left() <= 228.01);
        assert!(close.right() < tab(&ctx, b).left());
    }
}

#[test]
fn drag_reorders_without_selecting_and_escape_or_outside_cancels() {
    for placement in MODES {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        let a = app.browser.active_tab;
        let b = app.browser.new_tab();
        let c = app.browser.new_tab();
        app.browser.select_tab(a);
        settle(&mut app, &ctx, SIZE, 1.);
        let ids = |app: &GenezApp| app.browser.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        let target = tab(&ctx, c);
        let end = if placement == TabPlacement::Top {
            target.right_center() - egui::vec2(4., 0.)
        } else {
            target.center_bottom() - egui::vec2(0., 3.)
        };
        recorder.take();
        drag(&mut app, &ctx, tab(&ctx, b).center(), end);
        assert_eq!(ids(&app), [a, c, b], "{placement:?}");
        assert_eq!(app.browser.active_tab, a);
        let outside = egui::pos2(550., 500.);
        drag(&mut app, &ctx, tab(&ctx, b).center(), outside);
        assert_eq!(ids(&app), [a, c, b]);
        let dest = tab(&ctx, a).left_top() + egui::vec2(6., 6.);
        press(
            &mut app,
            &ctx,
            tab(&ctx, b).center(),
            PointerButton::Primary,
            true,
        );
        frame(
            &mut app,
            &ctx,
            SIZE,
            1.,
            vec![egui::Event::PointerMoved(dest)],
        );
        key(&mut app, &ctx, SIZE, 1., Key::Escape, egui::Modifiers::NONE);
        press(&mut app, &ctx, dest, PointerButton::Primary, false);
        assert_eq!(ids(&app), [a, c, b]);
        assert!(!has_page_activation(&recorder.take()));
        key(
            &mut app,
            &ctx,
            SIZE,
            1.,
            Key::PageDown,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        );
        assert_eq!(ids(&app), [c, a, b]);
        assert_eq!(app.browser.active_tab, a);
    }
}

#[test]
fn real_menu_creates_group_keeps_selection_visible_and_supports_ungroup() {
    for placement in MODES {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        let a = app.browser.active_tab;
        let b = app.browser.new_tab();
        app.browser.select_tab(a);
        settle(&mut app, &ctx, SIZE, 1.);
        let p = tab(&ctx, a).center();
        press(&mut app, &ctx, p, PointerButton::Secondary, true);
        press(&mut app, &ctx, p, PointerButton::Secondary, false);
        let out = settle(&mut app, &ctx, SIZE, 1.);
        let button = painted_text_rect(&out, "Créer un groupe…");
        click(&mut app, &ctx, SIZE, 1., button.center());
        let out = settle(&mut app, &ctx, SIZE, 1.);
        let save = painted_text_rect(&out, "Créer le groupe");
        click(&mut app, &ctx, SIZE, 1., save.center());
        settle(&mut app, &ctx, SIZE, 1.);
        let group = app
            .browser
            .active()
            .unwrap()
            .group()
            .expect("group from dialog");
        let header = || {
            ctx.read_response(Id::new(("tab_group", group)))
                .unwrap()
                .rect
        };
        let center = header().center();
        drag(&mut app, &ctx, tab(&ctx, b).center(), center);
        assert_eq!(app.browser.tabs[1].group(), Some(group));
        click(&mut app, &ctx, SIZE, 1., header().center());
        settle(&mut app, &ctx, SIZE, 1.);
        assert!(app.browser.tab_group(group).unwrap().collapsed);
        assert!(ctx.read_response(Id::new(("browser_tab", b))).is_none());
        assert!(tab(&ctx, a).is_positive());
        key(&mut app, &ctx, SIZE, 1., Key::Tab, egui::Modifiers::CTRL);
        settle(&mut app, &ctx, SIZE, 1.);
        assert_eq!(app.browser.active_tab, b);
        assert!(tab(&ctx, b).is_positive());
        ctx.memory_mut(|m| m.request_focus(Id::new(("tab_group", group))));
        key(&mut app, &ctx, SIZE, 1., Key::F10, egui::Modifiers::SHIFT);
        let out = settle(&mut app, &ctx, SIZE, 1.);
        let button = painted_text_rect(&out, "Dissocier les onglets");
        click(&mut app, &ctx, SIZE, 1., button.center());
        assert!(app.browser.tab_groups().is_empty());
        assert_eq!(app.browser.tabs.len(), 2);
    }
}

fn choose_menu(app: &mut GenezApp, ctx: &egui::Context, target: Rect, label: &str) {
    for pressed in [true, false] {
        press(app, ctx, target.center(), PointerButton::Secondary, pressed);
    }
    let out = settle(app, ctx, SIZE, 1.);
    let action = painted_text_rect(&out, label);
    click(app, ctx, SIZE, 1., action.center());
    settle(app, ctx, SIZE, 1.);
}

#[test]
fn compact_menu_edits_groups_and_adds_or_removes_members_without_closing_them() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
    app.tab_ui.set_layout(TabLayoutPreferences {
        placement: TabPlacement::Right,
        collapsed: true,
        ..Default::default()
    });
    let group = app
        .browser
        .create_group(app.browser.active_tab, None, "Groupe", [67, 32, 1])
        .unwrap();
    settle(&mut app, &ctx, SIZE, 1.);
    let header = || {
        ctx.read_response(Id::new(("tab_group", group)))
            .unwrap()
            .rect
    };
    recorder.take();
    choose_menu(&mut app, &ctx, header(), "Modifier le groupe…");
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.,
        vec![egui::Event::Text("Abandonner".into())],
    );
    key(&mut app, &ctx, SIZE, 1., Key::Escape, egui::Modifiers::NONE);
    settle(&mut app, &ctx, SIZE, 1.);
    assert_eq!(app.browser.tab_group(group).unwrap().name, "Groupe");
    assert_eq!(
        ctx.memory(|m| m.focused()),
        Some(Id::new(("tab_group", group)))
    );
    assert!(egui::text_edit::TextEditState::load(&ctx, Id::new("tab_group_name")).is_none());
    choose_menu(&mut app, &ctx, header(), "Modifier le groupe…");
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.,
        vec![egui::Event::Text("À lire".into())],
    );
    key(&mut app, &ctx, SIZE, 1., Key::Enter, egui::Modifiers::NONE);
    settle(&mut app, &ctx, SIZE, 1.);
    assert_eq!(app.browser.tab_group(group).unwrap().name, "À lire");
    assert!(!has_page_activation(&recorder.take()));
    choose_menu(&mut app, &ctx, header(), "Nouvel onglet dans le groupe");
    let child = app.browser.active_tab;
    assert_eq!(app.browser.tabs.len(), 2);
    assert_eq!(app.browser.active().unwrap().group(), Some(group));
    choose_menu(&mut app, &ctx, tab(&ctx, child), "Retirer du groupe");
    assert_eq!(app.browser.active().unwrap().group(), None);
    choose_menu(&mut app, &ctx, tab(&ctx, child), "À lire");
    assert_eq!(app.browser.active().unwrap().group(), Some(group));
    assert_eq!(app.browser.tabs.len(), 2);
    let at = tab(&ctx, child).center();
    press(&mut app, &ctx, at, PointerButton::Middle, true);
    press(&mut app, &ctx, at, PointerButton::Middle, false);
    assert_eq!(app.browser.tabs.len(), 1);
    assert!(app.browser.tab_group(group).is_some());
}

#[test]
fn sidebar_divider_commits_on_release_respects_limits_and_preserves_groups() {
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        let g = app
            .browser
            .create_group(app.browser.active_tab, None, "Groupe", [3; 3])
            .unwrap();
        for width in [310, 390, 135] {
            app.tab_ui.layout_dirty = false;
            settle(&mut app, &ctx, SIZE, 1.);
            let start = named(&ctx, "tab_sidebar_resize").center();
            let end = egui::pos2(
                if placement == TabPlacement::Right {
                    (SIZE[0] - width) as f32
                } else {
                    width as f32
                },
                start.y,
            );
            press(&mut app, &ctx, start, PointerButton::Primary, true);
            frame(
                &mut app,
                &ctx,
                SIZE,
                1.,
                vec![egui::Event::PointerMoved(end)],
            );
            assert!(!app.tab_ui.layout_dirty);
            press(&mut app, &ctx, end, PointerButton::Primary, false);
            assert!(app.tab_ui.layout_dirty);
            assert_eq!(app.tab_ui.layout.width, width.clamp(180, 360) as u16);
        }
        key(&mut app, &ctx, SIZE, 1., Key::T, egui::Modifiers::COMMAND);
        assert!(app.browser.active().unwrap().group().is_none());
        assert!(app.browser.tab_group(g).is_some());
    }
}

#[test]
fn navigation_settings_swap_tools_and_tabs_in_place() {
    for size in [[900, 620], SIZE] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, size, None);
        let id = app.browser.active_tab;
        let key = app.browser.current_session_key();
        crate::theme::set_reduced_motion(&ctx, true);
        let _ = settle(&mut app, &ctx, size, 1.);
        if size[1] < 700 {
            // The profile command is below the fold on a short rail.
            app.toggle_panel(&ctx, Panel::Profiles);
        } else {
            click_id(&mut app, &ctx, size, 1., "rail_profiles");
        }
        for placement in [TabPlacement::Left, TabPlacement::Right, TabPlacement::Top] {
            let _ = settle(&mut app, &ctx, size, 1.);
            assert!(app.panel == Some(Panel::Profiles));
            let button = ctx
                .read_response(Id::new(("tab_placement", placement as u8)))
                .unwrap();
            assert_same_rect(button.rect, button.interact_rect, 1.);
            recorder.take();
            app.tab_ui.layout_dirty = false;
            click(&mut app, &ctx, size, 1., button.rect.center());
            settle(&mut app, &ctx, size, 1.);
            assert_eq!(app.tab_ui.layout.placement, placement);
            assert!(app.tab_ui.layout_dirty);
            assert_eq!(app.browser.current_session_key(), key);
            assert!(!has_page_activation(&recorder.take()));
            let top = placement == TabPlacement::Top;
            assert_eq!(tab(&ctx, id).bottom() <= crate::shell::TABS_HEIGHT, top);
            assert_eq!(
                named(&ctx, "rail_history").bottom() <= crate::shell::TABS_HEIGHT,
                !top
            );
        }
    }
}

#[test]
fn drag_dwell_creates_a_named_group_and_moves_it_as_one_block() {
    for placement in MODES {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        app.browser.tabs[0].title = "i".into();
        let a = app.browser.active_tab;
        let b = app.browser.new_tab();
        let c = app.browser.new_tab();
        app.browser.select_tab(a);
        settle(&mut app, &ctx, SIZE, 1.);
        let from = tab(&ctx, b).center();
        let to = tab(&ctx, a).center();
        recorder.take();
        press(&mut app, &ctx, from, PointerButton::Primary, true);
        // RawInput's deterministic clock advances by 1/60 s per pass.
        for _ in 0..25 {
            frame(
                &mut app,
                &ctx,
                SIZE,
                1.,
                vec![egui::Event::PointerMoved(to)],
            );
        }
        press(&mut app, &ctx, to, PointerButton::Primary, false);
        let out = settle(&mut app, &ctx, SIZE, 1.);
        assert!(
            rendered_text(&out).contains("Créer le groupe"),
            "{placement:?}"
        );
        assert!(app.browser.tab_groups().is_empty());
        frame(
            &mut app,
            &ctx,
            SIZE,
            1.,
            vec![egui::Event::Text("Équipe".into())],
        );
        click_id(&mut app, &ctx, SIZE, 1., "tab_group_hex");
        key(&mut app, &ctx, SIZE, 1., Key::A, egui::Modifiers::COMMAND);
        let out = frame(
            &mut app,
            &ctx,
            SIZE,
            1.,
            vec![egui::Event::Text("#bc7031".into())],
        );
        let save = painted_text_rect(&out, "Créer le groupe");
        click(&mut app, &ctx, SIZE, 1., save.center());
        settle(&mut app, &ctx, SIZE, 1.);
        let g = app.browser.tab_groups().first().unwrap();
        assert_eq!(g.name, "Équipe");
        assert_eq!(g.color, [188, 112, 49]);
        assert!(egui::text_edit::TextEditState::load(&ctx, Id::new("tab_group_name")).is_none());
        let header = ctx
            .read_response(Id::new(("tab_group", g.id)))
            .unwrap()
            .rect;
        let target = tab(&ctx, c);
        let dest = if placement == TabPlacement::Top {
            target.right_center() - egui::vec2(4., 0.)
        } else {
            target.center_bottom() - egui::vec2(0., 2.)
        };
        drag(&mut app, &ctx, header.center(), dest);
        assert_eq!(
            app.browser.tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [c, a, b]
        );
        assert_eq!(app.browser.active_tab, a);
        assert!(!has_page_activation(&recorder.take()));
    }
}

#[test]
fn side_tabs_use_home_and_keep_the_new_tab_button_exclusive_to_the_top_layout() {
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        crate::theme::set_reduced_motion(&ctx, true);
        let website = app.browser.active_tab;
        switch(&mut app, placement);
        for collapsed in [false, true] {
            if collapsed {
                click_id(&mut app, &ctx, SIZE, 1., "tab_sidebar_toggle");
            }
            let out = settle(&mut app, &ctx, SIZE, 1.);
            assert_eq!(app.tab_ui.layout.collapsed, collapsed);
            assert!(ctx.read_response(Id::new("genez_new_tab")).is_none());
            assert!(!rendered_text(&out).contains("Nouvel onglet"));
            let toggle = named(&ctx, "tab_sidebar_toggle");
            let gap = tab(&ctx, website).top() - toggle.bottom();
            assert!((0.0..=4.0).contains(&gap), "Unexpected gap: {gap}");
        }
        click_id(&mut app, &ctx, SIZE, 1., "genez_menu");
        let menu = rendered_text(&settle(&mut app, &ctx, SIZE, 1.));
        assert!(menu.contains("Accueil"));
        assert!(!menu.contains("Ctrl+T"));
        key(&mut app, &ctx, SIZE, 1., Key::Escape, egui::Modifiers::NONE);
        settle(&mut app, &ctx, SIZE, 1.);

        click_id(&mut app, &ctx, SIZE, 1., "rail_home");
        assert_eq!(app.browser.tabs.len(), 2);
        let home = app.browser.active_tab;
        assert_ne!(home, website);
        assert!(app.browser.active().unwrap().address.is_empty());
        click_id(&mut app, &ctx, SIZE, 1., "rail_home");
        assert_eq!(app.browser.active_tab, home);
        assert_eq!(app.browser.tabs.len(), 2);
        key(&mut app, &ctx, SIZE, 1., Key::T, egui::Modifiers::COMMAND);
        assert_eq!(app.browser.tabs.len(), 3);

        switch(&mut app, TabPlacement::Top);
        settle(&mut app, &ctx, SIZE, 1.);
        click_id(&mut app, &ctx, SIZE, 1., "genez_new_tab");
        assert_eq!(app.browser.tabs.len(), 4);
        click_id(&mut app, &ctx, SIZE, 1., "genez_menu");
        let menu = rendered_text(&settle(&mut app, &ctx, SIZE, 1.));
        assert!(menu.contains("Nouvel onglet") && menu.contains("Ctrl+T"));
    }
}

#[test]
fn vertical_overflow_reveals_active_and_compact_focus_shows_the_title() {
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, _) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        let first = app.browser.active_tab;
        while app.browser.tabs.len() < genez_application::MAX_TABS {
            app.new_tab();
        }
        let last = app.browser.active_tab;
        settle(&mut app, &ctx, SIZE, 1.);
        assert!(tab(&ctx, last).bottom() <= SIZE[1] as f32);
        assert!(ctx.read_response(Id::new(("browser_tab", first))).is_none());
        click_id(&mut app, &ctx, SIZE, 1., "tab_sidebar_toggle");
        key(&mut app, &ctx, SIZE, 1., Key::Tab, egui::Modifiers::CTRL);
        settle(&mut app, &ctx, SIZE, 1.);
        assert_eq!(app.browser.active_tab, first);
        assert_eq!(tab(&ctx, first).width(), 44.);
        assert_eq!(app.browser.active().unwrap().domain_initial(), Some('E'));
        ctx.memory_mut(|m| m.request_focus(Id::new(("browser_tab", first))));
        let out = settle(&mut app, &ctx, SIZE, 1.);
        assert!(rendered_text(&out).contains("Local UI fixture"));
        let toggle = named(&ctx, "tab_sidebar_toggle");
        frame(
            &mut app,
            &ctx,
            SIZE,
            1.,
            vec![
                egui::Event::PointerMoved(tab(&ctx, first).center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -1800.),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        settle(&mut app, &ctx, SIZE, 1.);
        assert!(tab(&ctx, last).bottom() <= SIZE[1] as f32);
        assert_same_rect(named(&ctx, "tab_sidebar_toggle"), toggle, 0.1);
    }
}

#[test]
fn dragging_at_the_edge_scrolls_the_strip_and_cancel_keeps_the_order() {
    for placement in MODES {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        let first = app.browser.active_tab;
        while app.browser.tabs.len() < genez_application::MAX_TABS {
            app.browser.new_tab();
        }
        app.browser.select_tab(first);
        let ids = |app: &GenezApp| app.browser.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        let original = ids(&app);
        settle(&mut app, &ctx, SIZE, 1.);
        let from = tab(&ctx, first).center();
        let edge = if placement == TabPlacement::Top {
            egui::pos2(named(&ctx, "genez_new_tab").left() - 6., from.y)
        } else {
            egui::pos2(from.x, SIZE[1] as f32 - 9.)
        };
        recorder.take();
        press(&mut app, &ctx, from, PointerButton::Primary, true);
        for _ in 0..33 {
            frame(
                &mut app,
                &ctx,
                SIZE,
                1.,
                vec![egui::Event::PointerMoved(edge)],
            );
        }
        assert!(ctx.read_response(Id::new(("browser_tab", first))).is_none());
        assert!(app.tab_ui.blocked());
        key(&mut app, &ctx, SIZE, 1., Key::Escape, egui::Modifiers::NONE);
        press(&mut app, &ctx, edge, PointerButton::Primary, false);
        assert_eq!(ids(&app), original);
        assert!(!has_page_activation(&recorder.take()));
    }
}

#[test]
fn grouped_layout_captures() {
    use crate::{branding::tests::capture_dir, i18n::Language};
    if let Some(directory) = capture_dir("GENEZ_TABS_CAPTURE_DIR") {
        capture_layouts(&directory, Language::French);
    }
    if let Some(directory) = capture_dir("GENEZ_LANGUAGE_CAPTURE_DIR") {
        let directory = directory.join("tabs");
        std::fs::create_dir_all(&directory).unwrap();
        capture_layouts(&directory, Language::English);
    }
}

fn capture_layouts(directory: &std::path::Path, language: crate::i18n::Language) {
    // Use sample content in each language. Real titles and group names come from the user.
    let [rust, calendar, travel, work, personal] = match language {
        crate::i18n::Language::French => [
            "Documentation Rust",
            "Calendrier",
            "Voyages",
            "Travail",
            "Personnel",
        ],
        crate::i18n::Language::English => [
            "Rust documentation",
            "Calendar",
            "Travel",
            "Work",
            "Personal",
        ],
    };
    for (name, placement, collapsed) in [
        ("top", TabPlacement::Top, false),
        ("menu", TabPlacement::Top, false),
        ("left", TabPlacement::Left, false),
        ("right", TabPlacement::Right, false),
        ("compact", TabPlacement::Left, true),
        ("settings", TabPlacement::Right, false),
    ] {
        let ctx = egui::Context::default();
        let size = [1280, 800];
        let (mut app, _) = fixture_app(&ctx, size, None);
        crate::theme::set_reduced_motion(&ctx, true);
        crate::theme::set_language(&ctx, language);
        let mut ids = Vec::new();
        for (i, (title, host)) in [
            (rust, "rust"),
            ("Interface", "design"),
            (calendar, "agenda"),
            (travel, "voyages"),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                app.browser.new_tab();
            }
            let tab = app.browser.tabs.last_mut().unwrap();
            tab.address = format!("https://{host}.example.test/");
            tab.title = title.into();
            ids.push(tab.id);
        }
        app.browser
            .create_group(ids[0], Some(ids[1]), work, [79, 171, 250])
            .unwrap();
        let folded = app
            .browser
            .create_group(ids[2], Some(ids[3]), personal, [63, 197, 157])
            .unwrap();
        app.browser.toggle_group(folded);
        app.open_home_tab();
        app.tab_ui.set_layout(TabLayoutPreferences {
            placement,
            collapsed,
            ..Default::default()
        });
        if name == "settings" {
            app.toggle_panel(&ctx, Panel::Profiles);
        }
        let mut preview = crate::preview::PreviewRenderer::default();
        if name == "menu" {
            for _ in 0..3 {
                let out = frame(&mut app, &ctx, size, 1., vec![]);
                preview.write(&ctx, out, size, None).unwrap();
            }
            let at = tab(&ctx, ids[0]).left_center() + egui::vec2(16., 0.);
            for pressed in [true, false] {
                let out = frame(
                    &mut app,
                    &ctx,
                    size,
                    1.,
                    vec![
                        egui::Event::PointerMoved(at),
                        pointer_button(at, PointerButton::Secondary, pressed),
                    ],
                );
                preview.write(&ctx, out, size, None).unwrap();
            }
            assert!(app.tab_ui.blocked());
        }
        for (theme, palette, _) in crate::branding::tests::palettes() {
            crate::theme::set_colors(&ctx, palette).unwrap();
            let path = directory.join(format!("{name}-{theme}.png"));
            for tick in 0..3 {
                let out = frame(&mut app, &ctx, size, 1., vec![]);
                preview
                    .write(&ctx, out, size, (tick == 2).then_some(path.as_path()))
                    .unwrap();
            }
        }
    }
}

// Input is delivered through the same egui passes as the native window.
fn open_menu_at(app: &mut GenezApp, ctx: &egui::Context, point: Pos2) -> egui::FullOutput {
    for down in [true, false] {
        press(app, ctx, point, PointerButton::Secondary, down);
    }
    let output = settle(app, ctx, SIZE, 1.);
    assert!(app.tab_ui.blocked(), "No menu at {point:?}");
    output
}

#[test]
fn context_menu_blocks_outside_clicks_and_restores_keyboard_focus() {
    for placement in MODES {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
        switch(&mut app, placement);
        let id = app.browser.active_tab;
        let output = settle(&mut app, &ctx, SIZE, 1.);
        let page = page_rect(&output);
        recorder.take();
        for outside in [page.center(), named(&ctx, "genez_menu").center()] {
            open_menu_at(&mut app, &ctx, tab(&ctx, id).center());
            click(&mut app, &ctx, SIZE, 1., outside);
            settle(&mut app, &ctx, SIZE, 1.);
            assert!(app.panel.is_none() && !app.tab_ui.blocked());
        }
        let target = Id::new(("browser_tab", id));
        ctx.memory_mut(|m| m.request_focus(target));
        key(&mut app, &ctx, SIZE, 1., Key::F10, egui::Modifiers::SHIFT);
        settle(&mut app, &ctx, SIZE, 1.);
        assert!(app.tab_ui.blocked());
        key(&mut app, &ctx, SIZE, 1., Key::Escape, egui::Modifiers::NONE);
        settle(&mut app, &ctx, SIZE, 1.);
        assert_eq!(ctx.memory(|m| m.focused()), Some(target));
        assert!(!has_page_activation(&recorder.take()));
    }
}

#[test]
fn menu_navigation_skips_sections_wraps_and_closes_only_the_target_tab() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
    let active = app.browser.active_tab;
    let background = app.browser.new_tab();
    app.browser.select_tab(active);
    settle(&mut app, &ctx, SIZE, 1.);
    recorder.take();
    ctx.memory_mut(|m| m.request_focus(Id::new(("browser_tab", background))));
    key(&mut app, &ctx, SIZE, 1., Key::F10, egui::Modifiers::SHIFT);
    let menu = settle(&mut app, &ctx, SIZE, 1.);
    let commands = rendered_text(&menu);
    assert!(!commands.contains("Ctrl+W"));
    assert!(!commands.contains("Actualiser"));
    let first = ctx.memory(|m| m.focused()).unwrap();
    let mut go = |k| {
        key(&mut app, &ctx, SIZE, 1., k, egui::Modifiers::NONE);
        settle(&mut app, &ctx, SIZE, 1.);
        ctx.memory(|m| m.focused())
    };
    let last = go(Key::End).unwrap();
    assert_ne!(first, last);
    assert_eq!(go(Key::ArrowDown), Some(first));
    assert_ne!(go(Key::Tab), Some(first));
    assert_eq!(go(Key::Home), Some(first));
    assert_eq!(go(Key::ArrowUp), Some(last));
    go(Key::Enter);
    assert_eq!(app.browser.tabs.len(), 1);
    assert_eq!(app.browser.active_tab, active);
    assert!(!app.tab_ui.blocked());
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn title_and_plus_menus_change_placement_and_keep_the_same_session() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
    let session = app.browser.current_session_key();
    settle(&mut app, &ctx, SIZE, 1.);
    recorder.take();
    let gap = egui::pos2(830., crate::shell::TABS_HEIGHT * 0.5);
    for (point, label, expected) in [
        (
            named(&ctx, "genez_new_tab").center(),
            "À droite",
            TabPlacement::Right,
        ),
        (gap, "À gauche", TabPlacement::Left),
        (gap, "En haut", TabPlacement::Top),
    ] {
        let output = open_menu_at(&mut app, &ctx, point);
        let row = painted_text_rect(&output, label);
        click(&mut app, &ctx, SIZE, 1., row.center());
        settle(&mut app, &ctx, SIZE, 1.);
        assert_eq!(app.tab_ui.layout.placement, expected);
        assert!(app.tab_ui.layout_dirty);
        assert_eq!(app.browser.current_session_key(), session);
        assert_eq!(app.browser.tabs.len(), 1);
    }
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn checked_network_option_preserves_the_document_and_its_session() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
    let id = app.browser.active_tab;
    app.browser.tabs[0].route = Some(genez_domain::network::DIRECT.into());
    let session = app.browser.current_session_key();
    settle(&mut app, &ctx, SIZE, 1.);
    recorder.take();
    let menu = open_menu_at(&mut app, &ctx, tab(&ctx, id).center());
    assert!(rendered_text(&menu).contains("Changer d’accès ferme"));
    let row = painted_text_rect(&menu, "Connexion directe");
    click(&mut app, &ctx, SIZE, 1., row.center());
    settle(&mut app, &ctx, SIZE, 1.);
    assert!(!app.tab_ui.blocked());
    assert_eq!(app.browser.current_session_key(), session);
    assert_eq!(app.browser.tabs[0].address, FIXTURE_URL);
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn secondary_click_on_close_and_disabled_reopen_leave_the_tab_intact() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
    let id = app.browser.active_tab;
    settle(&mut app, &ctx, SIZE, 1.);
    let close = ctx.read_response(Id::new(("close_tab", id))).unwrap().rect;
    assert!(!tab(&ctx, id).shrink(0.1).intersects(close));
    recorder.take();
    assert!(!app.browser.has_closed_tab());
    let menu = open_menu_at(&mut app, &ctx, close.center());
    let reopen = painted_text_rect(&menu, "Rouvrir l’onglet fermé");
    click(&mut app, &ctx, SIZE, 1., reopen.center());
    let menu = settle(&mut app, &ctx, SIZE, 1.);
    assert!(app.tab_ui.blocked() && app.notice.is_none());
    let action = painted_text_rect(&menu, "Fermer l’onglet");
    click(&mut app, &ctx, SIZE, 1., action.center());
    settle(&mut app, &ctx, SIZE, 1.);
    assert_ne!(app.browser.active_tab, id);
    assert!(app.browser.has_closed_tab());
    let next = app.browser.active_tab;
    choose_menu(&mut app, &ctx, tab(&ctx, next), "Rouvrir l’onglet fermé");
    assert!(!app.browser.has_closed_tab());
    assert_eq!(app.browser.active().unwrap().address, FIXTURE_URL);
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn long_group_lists_scroll_to_keyboard_focus_and_stay_inside_the_screen() {
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, SIZE, None);
    crate::theme::set_reduced_motion(&ctx, true);
    switch(&mut app, TabPlacement::Right);
    for n in 0..15 {
        let id = app.browser.new_tab();
        app.browser
            .create_group(
                id,
                None,
                &format!("Groupe {n} avec un nom très long pour le menu"),
                [45, 80, 145],
            )
            .unwrap();
        app.browser
            .toggle_group(app.browser.active().unwrap().group().unwrap());
    }
    let id = app.browser.new_tab();
    // Distinguish the tab label from the "Nouvel onglet" command.
    app.browser.tabs.last_mut().unwrap().title = "Document".into();
    settle(&mut app, &ctx, SIZE, 1.);
    open_menu_at(&mut app, &ctx, tab(&ctx, id).center());
    for (command, label) in [(Key::End, "Fermer l’onglet"), (Key::Home, "Nouvel onglet")] {
        key(&mut app, &ctx, SIZE, 1., command, egui::Modifiers::NONE);
        let menu = settle(&mut app, &ctx, SIZE, 1.);
        let focus = ctx.memory(|m| m.focused()).unwrap();
        let row = ctx.read_response(focus).expect("focused menu row");
        assert_same_rect(row.rect, row.interact_rect, 1.);
        assert!(ctx.screen_rect().contains_rect(row.rect));
        let text = painted_text_rect(&menu, label);
        assert!(
            row.rect.contains_rect(text),
            "{command:?} {label}: {text:?} outside {:?}",
            row.rect
        );
    }
}

#[test]
fn non_default_zoom_has_an_inline_reset_without_moving_address_actions() {
    for scale in SCALES {
        let ctx = egui::Context::default();
        let (mut app, recorder) = fixture_app(&ctx, SIZE, None);
        settle(&mut app, &ctx, SIZE, scale);
        let star = named(&ctx, "address_favorite");
        let zoom_id = Id::new("address_zoom");
        assert!(ctx.read_response(zoom_id).is_none());
        key(
            &mut app,
            &ctx,
            SIZE,
            scale,
            Key::Plus,
            egui::Modifiers::COMMAND,
        );
        settle(&mut app, &ctx, SIZE, scale);
        let reset = named(&ctx, "address_zoom");
        assert_eq!(app.browser.active().unwrap().zoom, 110);
        assert!(reset.height() >= 24. && reset.right() < star.left());
        assert!(reset.left() > named(&ctx, "address_display").right());
        assert_same_rect(star, named(&ctx, "address_favorite"), 0.1);
        recorder.take();
        click(&mut app, &ctx, SIZE, scale, reset.center());
        settle(&mut app, &ctx, SIZE, scale);
        assert_eq!(app.browser.active().unwrap().zoom, 100);
        assert!(ctx.read_response(zoom_id).is_none());
        assert!(recorder.take().iter().any(|e| matches!(
            e,
            PageInput::Tool(genez_domain::interaction::Action::Zoom { percent: 100 })
        )));
    }
}
