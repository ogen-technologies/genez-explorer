//! Native launcher window contracts exercised through the real startup drawing.
use super::*;

fn commands(output: &egui::FullOutput) -> &[egui::ViewportCommand] {
    &output.viewport_output[&egui::ViewportId::ROOT].commands
}

#[test]
fn launcher_creation_and_profile_restart_both_keep_system_decorations_disabled() {
    let viewport = crate::startup::launcher_viewport();
    assert_eq!(viewport.app_id.as_deref(), Some("genez-explorer"));
    assert_eq!(viewport.decorations, Some(false));
    assert_eq!(viewport.resizable, Some(true));
    assert_eq!(viewport.transparent, Some(true));
    assert_eq!(viewport.inner_size, Some(egui::vec2(363.0, 684.0)));
    assert_eq!(viewport.min_inner_size, Some(egui::vec2(340.0, 560.0)));
    let ctx = egui::Context::default();
    let output = ctx.run(Default::default(), crate::startup::restore_launcher_window);
    let restored = commands(&output);
    for expected in [
        egui::ViewportCommand::Decorations(false),
        egui::ViewportCommand::Transparent(true),
        egui::ViewportCommand::Fullscreen(false),
        egui::ViewportCommand::Maximized(false),
        egui::ViewportCommand::MinInnerSize(egui::vec2(340.0, 560.0)),
        egui::ViewportCommand::InnerSize(egui::vec2(363.0, 684.0)),
        egui::ViewportCommand::Title("genez-explorer".into()),
    ] {
        assert!(restored.contains(&expected), "Missing {expected:?}");
    }
    let browser = ctx.run(Default::default(), |ctx| {
        crate::startup::restore_browser_window(ctx, "Personnel")
    });
    for expected in [
        egui::ViewportCommand::Transparent(false),
        egui::ViewportCommand::Decorations(false),
        egui::ViewportCommand::MinInnerSize(egui::vec2(900.0, 620.0)),
        egui::ViewportCommand::Title("genez-explorer · Personnel".into()),
    ] {
        assert!(
            commands(&browser).contains(&expected),
            "Missing {expected:?}"
        );
    }
}

#[test]
fn launcher_brand_and_profile_heading_remain_visible_beside_accessible_window_controls() {
    use crate::branding::tests::{assert_stacked, painted_marks};
    for size in LAUNCHER_TEST_SIZES {
        for scale in [1.0, 1.25, 2.0] {
            for (mut launcher, title) in [
                (Launcher::new(size), "Bonjour"),
                (Launcher::locked(size), "Profil protégé"),
            ] {
                launcher.viewport.native_pixels_per_point = Some(scale);
                let output = launcher.settle();
                let screen = launcher.ctx.screen_rect();
                let heading = painted_text_rect(&output, title);
                let marks = painted_marks(&output, egui::Color32::WHITE);
                assert_stacked(&marks, screen.center().x, scale);
                let logo = marks[0].union(marks[1]);
                assert!(screen.contains_rect(logo));
                assert!(logo.height() >= 44.0);
                assert!(logo.bottom() <= heading.top());
                for id in ["genez_minimize", "genez_maximize", "genez_close"] {
                    let response = launcher.ctx.read_response(egui::Id::new(id)).unwrap();
                    assert_eq!(response.rect.size(), egui::Vec2::splat(44.0));
                    assert!(screen.contains_rect(response.rect));
                    assert!(marks.iter().all(|rect| !response.rect.intersects(*rect)));
                    assert!(!response.rect.intersects(heading));
                }
            }
        }
    }
}

#[test]
fn launcher_brand_is_centered_on_selection_and_unlock_in_both_palettes() {
    use crate::branding::tests::{assert_stacked, capture_dir, painted_marks, palettes};
    let size = [363, 684];
    let captures = capture_dir("GENEZ_PROFILES_CAPTURE_DIR");
    for (state, mut launcher) in [
        ("profiles", Launcher::new(size)),
        ("locked", Launcher::locked(size)),
        ("locked-min", Launcher::locked([340, 560])),
    ] {
        for (name, palette, ink) in palettes() {
            theme::set_colors(&launcher.ctx, palette).unwrap();
            launcher.settle();
            let path = captures
                .as_ref()
                .map(|dir| dir.join(format!("{state}-{name}.png")));
            let output = launcher.draw_to(Vec::new(), path.as_deref());
            let marks = painted_marks(&output, ink);
            assert_stacked(&marks, launcher.ctx.screen_rect().center().x, 1.0);
            let minimize = launcher
                .ctx
                .read_response(egui::Id::new("genez_minimize"))
                .unwrap();
            assert!(marks[1].top() > minimize.rect.bottom());
            if launcher.manager.launcher_is_unlocking() {
                assert_whole_pattern_visible(&launcher.ctx, &output);
            }
        }
    }
}

#[test]
fn local_mode_fits_the_existing_title_row_without_moving_profile_or_unlock_controls() {
    use crate::branding::tests::{assert_stacked, capture_dir, painted_marks, palettes};
    use genez_infrastructure::worker_launcher::Protection;
    let captures = capture_dir("GENEZ_STATUS_CAPTURE_DIR");
    let id = egui::Id::new(crate::protection_ui::TRIGGER);
    for size in [[340, 560], [363, 684]] {
        for (name, palette, ink) in palettes() {
            let mut launcher = Launcher::new(size);
            launcher.manager.set_catalog(locked_catalog());
            theme::set_colors(&launcher.ctx, palette).unwrap();
            let shot = |stage: &str| {
                captures
                    .as_ref()
                    .map(|directory| directory.join(format!("{stage}-{}-{name}.png", size[0])))
            };
            let normal = launcher.settle();
            let positions = |out: &egui::FullOutput| {
                (
                    painted_text_rect(out, "Bonjour"),
                    button_surface_rect(out, "Déverrouiller"),
                    painted_marks(out, ink),
                )
            };
            launcher.status.update(Protection::Checking, false);
            let checking = launcher.settle();
            assert_eq!(positions(&normal), positions(&checking));
            assert!(launcher.ctx.read_response(id).is_none());
            launcher.status.update(Protection::Unavailable, true);
            launcher.settle();
            let blocked = launcher.draw_to(vec![], shot("local").as_deref());
            assert_eq!(positions(&normal), positions(&blocked));
            let badge = launcher.ctx.read_response(id).unwrap().rect;
            let controls = launcher
                .ctx
                .read_response(egui::Id::new("genez_minimize"))
                .unwrap()
                .rect;
            assert_eq!(badge.center().y, controls.center().y);
            assert!(badge.right() + 44. <= controls.left());
            assert!(badge.contains_rect(painted_text_rect(&blocked, "Mode local")));
            assert!(!has_painted_label(&blocked, "Réessayer"));
            assert!(!has_painted_label(&blocked, "Navigation suspendue"));
            let down = launcher.draw(vec![
                egui::Event::PointerMoved(badge.center()),
                pointer(badge.center(), true),
            ]);
            assert!(!commands(&down).contains(&egui::ViewportCommand::StartDrag));
            launcher.draw(vec![pointer(badge.center(), false)]);
            launcher.settle();
            let detail = launcher.draw_to(vec![], shot("diagnostic").as_deref());
            painted_text_rect(&detail, "Navigation suspendue");
            assert!(!has_painted_label(&detail, "Déverrouiller"));
            for action in ["Réessayer", "Retour"] {
                assert!(launcher
                    .ctx
                    .screen_rect()
                    .contains_rect(button_surface_rect(&detail, action)));
            }
            launcher.click_label("Détails techniques");
            let expanded = launcher.settle();
            for label in ["Retour", "Réessayer"] {
                assert_eq!(
                    button_surface_rect(&detail, label),
                    button_surface_rect(&expanded, label)
                );
            }
            launcher.click_label("Réessayer");
            assert!(launcher.status.take_retry());
            assert!(!launcher.status.take_retry());
            launcher.status.update(Protection::Checking, true);
            launcher.click_label("Vérification…");
            assert!(!launcher.status.take_retry());
            launcher.status.update(Protection::Failed, true);
            // The profile action shares the footer slot. Remove the pointer so
            // both surfaces are measured in their resting state.
            launcher.draw(vec![egui::Event::PointerGone]);
            launcher.draw(key_events(egui::Key::Escape));
            assert_eq!(positions(&normal), positions(&launcher.settle()));
            assert!(launcher.manager.action.is_none());
            launcher.click_label("Déverrouiller");
            launcher.settle();
            let unlocking = launcher.draw_to(vec![], shot("unlock").as_deref());
            let grid = assert_whole_pattern_visible(&launcher.ctx, &unlocking);
            let marks = painted_marks(&unlocking, ink);
            assert_stacked(&marks, launcher.ctx.screen_rect().center().x, 1.);
            assert!(marks.iter().all(|rect| !badge.intersects(*rect)));
            launcher.status.update(Protection::Active, false);
            let restored = launcher.settle();
            assert_eq!(grid, assert_whole_pattern_visible(&launcher.ctx, &restored));
            assert!(launcher.ctx.read_response(id).is_none());
        }
    }
}

#[test]
fn local_mode_diagnostic_is_keyboard_accessible_and_clears_the_pattern_when_opened() {
    use genez_infrastructure::worker_launcher::Protection;
    let mut launcher = Launcher::locked([363, 684]);
    launcher.status.update(Protection::Unavailable, true);
    let out = launcher.settle();
    let bounds = assert_whole_pattern_visible(&launcher.ctx, &out);
    let first = pattern_node(bounds, 0);
    launcher.click(first);
    launcher.activate_with_keyboard(
        egui::Id::new(crate::protection_ui::TRIGGER),
        egui::Key::Enter,
    );
    let out = launcher.settle();
    painted_text_rect(&out, "Navigation suspendue");
    launcher.click_label("Retour");
    let out = launcher.settle();
    assert_whole_pattern_visible(&launcher.ctx, &out);
    painted_text_rect(&out, "0/6 points sélectionnés");
    assert!(launcher.manager.action.is_none());
}

#[test]
fn launcher_window_commands_work_while_profiles_are_loading_without_dragging() {
    for size in LAUNCHER_TEST_SIZES {
        for operation in PendingLauncherAction::ALL {
            for (id, expected) in [
                ("genez_minimize", egui::ViewportCommand::Minimized(true)),
                ("genez_maximize", egui::ViewportCommand::Maximized(true)),
                ("genez_close", egui::ViewportCommand::Close),
            ] {
                let mut launcher = operation.submit(size);
                let output = launcher.settle();
                assert_centered_launcher_loader(&launcher, &output, operation.status());
                let response = launcher.ctx.read_response(egui::Id::new(id)).unwrap();
                assert!(response.enabled());
                let output = launcher.click(response.rect.center());
                assert!(commands(&output).contains(&expected), "{id}: {size:?}");
                assert!(!commands(&output).contains(&egui::ViewportCommand::StartDrag));
                assert!(launcher.manager.action.is_none());
            }
        }
    }
    let mut launcher = Launcher::new([660, 760]);
    launcher.viewport.maximized = Some(true);
    launcher.settle();
    let rect = launcher
        .ctx
        .read_response(egui::Id::new("genez_maximize"))
        .unwrap()
        .rect;
    assert!(
        commands(&launcher.click(rect.center())).contains(&egui::ViewportCommand::Maximized(false))
    );
}

#[test]
fn launcher_header_issues_native_drag_on_the_current_press_only() {
    for size in LAUNCHER_TEST_SIZES {
        let mut launcher = Launcher::new(size);
        launcher.settle();
        let minimize = launcher
            .ctx
            .read_response(egui::Id::new("genez_minimize"))
            .unwrap()
            .rect;
        let point = egui::pos2(minimize.left() - 24.0, minimize.center().y);
        let output = launcher.draw(vec![egui::Event::PointerMoved(point), pointer(point, true)]);
        assert!(commands(&output).contains(&egui::ViewportCommand::StartDrag));
        for events in [Vec::new(), vec![pointer(point, false)]] {
            let output = launcher.draw(events);
            assert!(!commands(&output).contains(&egui::ViewportCommand::StartDrag));
        }
        // A complete click arriving in one frame no longer owns a native press serial.
        let mut launcher = Launcher::new(size);
        launcher.settle();
        let output = launcher.draw(vec![pointer(point, true), pointer(point, false)]);
        assert!(!commands(&output).contains(&egui::ViewportCommand::StartDrag));
    }
}

#[test]
fn rounded_launcher_has_real_transparent_corners_and_maximized_window_is_opaque() {
    struct CaptureDirectory(std::path::PathBuf);
    impl Drop for CaptureDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!(
        "genez-launcher-alpha-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&path).unwrap();
    let directory = CaptureDirectory(path);
    for size in LAUNCHER_TEST_SIZES {
        for maximized in [false, true] {
            let mut launcher = Launcher::new(size);
            launcher.viewport.maximized = Some(maximized);
            launcher.settle();
            let path = directory
                .0
                .join(format!("{}x{}-{maximized}.png", size[0], size[1]));
            launcher.draw_to(Vec::new(), Some(&path));
            let image = image::open(path).unwrap().into_rgba8();
            for (x, y) in [
                (0, 0),
                (size[0] - 1, 0),
                (0, size[1] - 1),
                (size[0] - 1, size[1] - 1),
            ] {
                assert_eq!(
                    image.get_pixel(x, y)[3],
                    if maximized { 255 } else { 0 },
                    "The real window surface must match its rounded/rectangular state: {size:?}, maximized={maximized}"
                );
            }
            assert_eq!(image.get_pixel(size[0] / 2, size[1] / 2)[3], 255);
        }
    }
}

#[test]
fn launcher_resizing_owns_all_eight_edges_and_never_launches_a_profile_on_release() {
    use egui::ResizeDirection as D;
    for size in LAUNCHER_TEST_SIZES {
        let [w, h] = size.map(|v| v as f32);
        for (point, direction) in [
            (egui::pos2(3.0, 3.0), D::NorthWest),
            (egui::pos2(w - 3.0, 3.0), D::NorthEast),
            (egui::pos2(3.0, h - 3.0), D::SouthWest),
            (egui::pos2(w - 3.0, h - 3.0), D::SouthEast),
            (egui::pos2(w * 0.5, 3.0), D::North),
            (egui::pos2(w * 0.5, h - 3.0), D::South),
            (egui::pos2(3.0, h * 0.5), D::West),
            (egui::pos2(w - 3.0, h * 0.5), D::East),
        ] {
            let mut launcher = Launcher::new(size);
            let output = launcher.settle();
            let launch = painted_text_rect(&output, "Démarrer").center();
            let output =
                launcher.draw(vec![egui::Event::PointerMoved(point), pointer(point, true)]);
            assert!(commands(&output).contains(&egui::ViewportCommand::BeginResize(direction)));
            assert!(!commands(&output).contains(&egui::ViewportCommand::StartDrag));
            let output = launcher.draw(vec![
                egui::Event::PointerMoved(launch),
                pointer(launch, false),
            ]);
            assert!(!clicked(&output, "Démarrer"));
            assert!(launcher.manager.action.is_none());
            assert!(clicked(&launcher.click(launch), "Démarrer"));
        }
    }
}

#[test]
fn interrupted_launcher_resize_does_not_swallow_the_next_profile_or_window_click() {
    for size in LAUNCHER_TEST_SIZES {
        for interruption in [egui::Event::PointerGone, egui::Event::WindowFocused(false)] {
            for window_button in [false, true] {
                let mut launcher = Launcher::new(size);
                let output = launcher.settle();
                let next = if window_button {
                    launcher
                        .ctx
                        .read_response(egui::Id::new("genez_close"))
                        .unwrap()
                        .rect
                        .center()
                } else {
                    painted_text_rect(&output, "Démarrer").center()
                };
                let edge = egui::pos2(3.0, size[1] as f32 * 0.5);
                launcher.draw(vec![egui::Event::PointerMoved(edge), pointer(edge, true)]);
                let interrupted = launcher.draw(vec![interruption.clone()]);
                assert!(!commands(&interrupted).contains(&egui::ViewportCommand::Close));
                assert!(launcher.manager.action.is_none());
                // A native compositor may consume button-up entirely.
                let output = launcher.click(next);
                if window_button {
                    assert!(commands(&output).contains(&egui::ViewportCommand::Close));
                } else {
                    assert!(clicked(&output, "Démarrer"));
                }
            }
        }
    }
}
