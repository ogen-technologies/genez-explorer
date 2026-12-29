//! Exercise the real frame, chrome, focus and page port without network access.
use super::*;
use egui::{Event, Modifiers, MouseWheelUnit, PointerButton};
use genez_application::{MouseButton, TabLayoutPreferences, TabPlacement};
use genez_domain::interaction::{Action, Notice};

const SIZE: [u32; 2] = [1100, 768];
const COMMAND: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

fn with_history(ctx: &egui::Context, placement: TabPlacement) -> (GenezApp, Arc<PageRecorder>) {
    let (mut app, recorder) = fixture_app(ctx, SIZE, None);
    crate::theme::set_reduced_motion(ctx, true);
    app.tab_ui.set_layout(TabLayoutPreferences {
        placement,
        collapsed: placement != TabPlacement::Top,
        ..Default::default()
    });
    let pixels = app.browser.tabs[0].frame.take();
    app.browser.navigate(FIXTURE_URL).unwrap();
    app.browser.tabs[0].frame = pixels;
    app.browser.tabs[0].loading = false;
    recorder.1.lock().unwrap().push(PageEvent::History {
        key: app.browser.current_session_key().unwrap(),
        entries: vec![
            "https://example.test/a".into(),
            FIXTURE_URL.into(),
            "https://example.test/b".into(),
        ],
        current: 1,
    });
    settle(&mut app, ctx, SIZE, 1.);
    recorder.take();
    (app, recorder)
}

fn side_button(app: &mut GenezApp, ctx: &egui::Context, button: PointerButton) {
    let p = egui::pos2(480., 420.);
    for down in [true, false] {
        frame(
            app,
            ctx,
            SIZE,
            1.,
            vec![Event::PointerMoved(p), pointer_button(p, button, down)],
        );
    }
}

fn check_history(recorder: &PageRecorder, expected: &[i32]) {
    let commands = recorder
        .take()
        .into_iter()
        .filter_map(|input| match input {
            PageInput::Back => Some(-1),
            PageInput::Forward => Some(1),
            PageInput::Mouse {
                button: MouseButton::Back | MouseButton::Forward,
                ..
            } => panic!("browser button reached the page"),
            PageInput::Key { .. } | PageInput::KeyWithModifiers { .. } => {
                panic!("history key reached the page")
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(commands, expected);
}

#[test]
fn mouse_keyboard_and_toolbar_share_one_history_command_in_each_layout() {
    for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = with_history(&ctx, placement);
        click(&mut app, &ctx, SIZE, 1., egui::pos2(480., 420.));
        recorder.take();
        side_button(&mut app, &ctx, PointerButton::Extra1);
        side_button(&mut app, &ctx, PointerButton::Extra2);
        check_history(&recorder, &[-1, 1]);
        key(&mut app, &ctx, SIZE, 1., Key::ArrowLeft, Modifiers::ALT);
        key(&mut app, &ctx, SIZE, 1., Key::ArrowRight, Modifiers::ALT);
        check_history(&recorder, &[-1, 1]);
        click_id(&mut app, &ctx, SIZE, 1., "genez_back");
        click_id(&mut app, &ctx, SIZE, 1., "genez_forward");
        check_history(&recorder, &[-1, 1]);
        assert_eq!(app.browser.tabs.len(), 1);
    }
}

#[test]
fn side_buttons_do_not_bypass_history_policy_dialogs_or_overlays() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = with_history(&ctx, TabPlacement::Left);
    app.toggle_panel(&ctx, Panel::History);
    settle(&mut app, &ctx, SIZE, 1.);
    side_button(&mut app, &ctx, PointerButton::Extra1);
    assert!(app.panel == Some(Panel::History));
    app.close_panel(&ctx);
    app.confirm_clear = true;
    side_button(&mut app, &ctx, PointerButton::Extra2);
    key(&mut app, &ctx, SIZE, 1., Key::W, COMMAND);
    assert!(app.confirm_clear);
    app.confirm_clear = false;
    app.browser.settings.history_disabled = true;
    side_button(&mut app, &ctx, PointerButton::Extra1);
    key(&mut app, &ctx, SIZE, 1., Key::ArrowRight, Modifiers::ALT);
    app.browser.settings.history_disabled = false;
    recorder.1.lock().unwrap().push(PageEvent::Tool {
        key: app.browser.current_session_key().unwrap(),
        notice: Notice::Select {
            request: 1,
            selected: None,
            options: vec![(0, "Test".into())],
        },
    });
    settle(&mut app, &ctx, SIZE, 1.);
    assert!(app.tools.prompt_open());
    side_button(&mut app, &ctx, PointerButton::Extra1);
    key(&mut app, &ctx, SIZE, 1., Key::T, COMMAND);
    assert_eq!(app.browser.tabs.len(), 1);
    check_history(&recorder, &[]);
}

#[test]
fn tab_selection_respects_positions_shortcuts_and_key_repeat() {
    let ctx = egui::Context::default();
    let (mut app, _) = fixture_app(&ctx, SIZE, None);
    let first = app.browser.active_tab;
    let second = app.browser.new_tab();
    let last = app.browser.new_tab();
    settle(&mut app, &ctx, SIZE, 1.);
    for (binding, target) in [
        (Key::Num1, first),
        (Key::Num8, first),
        (Key::PageUp, last),
        (Key::PageDown, first),
        (Key::Num9, last),
        (Key::Num2, second),
    ] {
        key(&mut app, &ctx, SIZE, 1., binding, COMMAND);
        assert_eq!(app.browser.active_tab, target);
    }
    key(&mut app, &ctx, SIZE, 1., Key::W, COMMAND | Modifiers::SHIFT);
    key(&mut app, &ctx, SIZE, 1., Key::W, COMMAND | Modifiers::ALT);
    assert_eq!(app.browser.tabs.len(), 3);
    let press = || Event::Key {
        key: Key::F4,
        physical_key: Some(Key::F4),
        pressed: true,
        repeat: false,
        modifiers: COMMAND,
    };
    frame(&mut app, &ctx, SIZE, 1., vec![press()]);
    frame(&mut app, &ctx, SIZE, 1., vec![press()]);
    assert_eq!(app.browser.tabs.len(), 2);
    key(&mut app, &ctx, SIZE, 1., Key::Home, Modifiers::ALT);
    assert_eq!(app.view, View::Home);
    assert_eq!(app.browser.tabs.len(), 2);
}

#[test]
fn wheel_zoom_is_scoped_to_the_page_and_never_also_scrolls_it() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = with_history(&ctx, TabPlacement::Top);
    let point = egui::pos2(480., 420.);
    let wheel = |y, modifiers| Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: egui::vec2(0., y),
        modifiers,
    };
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.,
        vec![
            Event::PointerMoved(point),
            wheel(1., COMMAND),
            wheel(1., COMMAND),
        ],
    );
    assert_eq!(app.browser.active().unwrap().zoom, 120);
    let sent = recorder.take();
    assert_eq!(
        sent.iter()
            .filter(|v| matches!(v, PageInput::Tool(Action::Zoom { percent: 120 })))
            .count(),
        1
    );
    assert!(!sent.iter().any(|v| matches!(v, PageInput::Wheel { .. })));
    frame(&mut app, &ctx, SIZE, 1., vec![wheel(-1., Modifiers::SHIFT)]);
    assert!(recorder
        .take()
        .iter()
        .any(|v| matches!(v,PageInput::Wheel{dx,dy,..} if *dx == 32. && *dy == 0.)));
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.,
        vec![
            Event::PointerMoved(egui::pos2(260., 12.)),
            wheel(-1., COMMAND),
        ],
    );
    app.toggle_panel(&ctx, Panel::History);
    frame(
        &mut app,
        &ctx,
        SIZE,
        1.,
        vec![Event::PointerMoved(point), wheel(-1., COMMAND)],
    );
    assert_eq!(app.browser.active().unwrap().zoom, 120);
    app.close_panel(&ctx);
    key(&mut app, &ctx, SIZE, 1., Key::Num0, COMMAND);
    assert_eq!(app.browser.active().unwrap().zoom, 100);
}

#[test]
fn address_shortcuts_select_without_overwriting_or_capturing_altgr() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = with_history(&ctx, TabPlacement::Top);
    let id = egui::Id::new("address_input");
    let original = app.address.clone();
    for (binding, modifiers) in [
        (Key::D, Modifiers::ALT),
        (Key::F6, Modifiers::NONE),
        (Key::K, COMMAND),
        (Key::E, COMMAND),
    ] {
        let mut events = vec![Event::Key {
            key: binding,
            physical_key: Some(binding),
            pressed: true,
            repeat: false,
            modifiers,
        }];
        if binding == Key::D {
            events.push(Event::Text("d".into()));
        }
        frame(&mut app, &ctx, SIZE, 1., events);
        assert!(ctx.memory(|m| m.has_focus(id)));
        assert_eq!(app.address, original);
        let cursor = egui::TextEdit::load_state(&ctx, id)
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!(
            cursor.primary.index.abs_diff(cursor.secondary.index),
            original.chars().count()
        );
        key(&mut app, &ctx, SIZE, 1., Key::Escape, Modifiers::NONE);
    }
    key(&mut app, &ctx, SIZE, 1., Key::L, COMMAND | Modifiers::ALT);
    assert!(!ctx.memory(|m| m.has_focus(id)));
    assert!(!has_page_activation(&recorder.take()));
}

#[test]
fn find_shortcuts_cycle_the_live_query_and_escape_closes_only_search() {
    let ctx = egui::Context::default();
    let (mut app, recorder) = with_history(&ctx, TabPlacement::Top);
    key(&mut app, &ctx, SIZE, 1., Key::F3, Modifiers::NONE);
    settle(&mut app, &ctx, SIZE, 1.);
    assert!(app.tools.blocks());
    frame(&mut app, &ctx, SIZE, 1., vec![Event::Text("café".into())]);
    for (binding, modifiers, expected) in [
        (Key::G, COMMAND, 0),
        (Key::F3, Modifiers::SHIFT, 2),
        (Key::F3, Modifiers::NONE, 0),
        (Key::G, COMMAND | Modifiers::SHIFT, 2),
    ] {
        key(&mut app, &ctx, SIZE, 1., binding, modifiers);
        let (request, index, query) = recorder
            .take()
            .into_iter()
            .find_map(|input| match input {
                PageInput::Tool(Action::Find {
                    request,
                    index,
                    query,
                }) => Some((request, index, query)),
                _ => None,
            })
            .expect("one find command");
        assert_eq!(query, "café");
        assert_eq!(index, expected);
        recorder.1.lock().unwrap().push(PageEvent::Tool {
            key: app.browser.current_session_key().unwrap(),
            notice: Notice::Found { request, count: 3 },
        });
    }
    key(&mut app, &ctx, SIZE, 1., Key::Escape, Modifiers::NONE);
    assert!(!app.tools.blocks());
    assert!(recorder
        .take()
        .iter()
        .any(|input| matches!(input,PageInput::Tool(Action::Find {query,..}) if query.is_empty())));
}

#[test]
fn modified_link_click_respects_tab_disposition_and_the_url_policy() {
    for foreground in [false, true] {
        let ctx = egui::Context::default();
        let (mut app, recorder) = with_history(&ctx, TabPlacement::Top);
        let source = app.browser.active_tab;
        app.open_link_tab("javascript:void(0)", false);
        app.open_link_tab("https://user@example.test/", true);
        assert_eq!(app.browser.tabs.len(), 1);
        let url = "https://example.test/next";
        recorder.1.lock().unwrap().push(PageEvent::Tool {
            key: app.browser.current_session_key().unwrap(),
            notice: Notice::Link {
                url: Some(url.into()),
            },
        });
        let pos = egui::pos2(350., 340.);
        for pressed in [true, false] {
            let modifiers = if pressed {
                Modifiers {
                    shift: foreground,
                    ..COMMAND
                }
            } else {
                Modifiers::NONE
            };
            frame(
                &mut app,
                &ctx,
                SIZE,
                1.,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers,
                    },
                ],
            );
        }
        assert_eq!(app.browser.tabs.len(), 2);
        assert_eq!(app.browser.tabs[1].address, url);
        assert_eq!(app.browser.active_tab != source, foreground);
        assert!(!recorder.take().iter().any(|e| matches!(
            e,
            PageInput::Pointer {
                action: PointerAction::Down | PointerAction::Up,
                ..
            } | PageInput::Mouse {
                action: PointerAction::Down | PointerAction::Up,
                ..
            }
        )));
    }
}
