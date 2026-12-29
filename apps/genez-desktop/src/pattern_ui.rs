//! Visible, canonical 4×4 pattern entry. Only point indices become the secret.
use crate::i18n::tr;
mod input;
mod paint;

use eframe::egui::{self, Pos2, Rect, Sense};
use genez_application::profiles::{PatternSecret, ProfilePatternInput};
use input::Gesture;
use zeroize::{Zeroize, Zeroizing};

const GRID: usize = 4;
const MIN_POINTS: usize = 6;
// The original 44px edge target defines the historical 22px centre inset.
// Keep it independent of the larger visible controls and pointer hit targets.
const TARGET: f32 = 44.0;
const POINTER_TARGET: f32 = 52.0;
const NODE_RADIUS: f32 = 8.0;
const NODE_SURFACE: f32 = 12.5;
const LINK_WIDTH: f32 = 3.5;
const LIVE_WIDTH: f32 = 2.5;
const FEEDBACK_TIME: f32 = 0.140;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Validation {
    Manual,
    OnDragRelease,
}

pub(super) struct PatternPad {
    points: Zeroizing<Vec<u8>>,
    gesture: Option<Gesture>,
    tap_chain: bool,
    trace_hidden: bool,
    input_mode: ProfilePatternInput,
    // Only the owned draft knows that a point was added. No selection or
    // trace animation state survives in egui's retained animation memory.
    feedback_pending: bool,
    feedback_started: Option<f64>,
}
impl Default for PatternPad {
    fn default() -> Self {
        Self {
            points: Zeroizing::new(Vec::new()),
            gesture: None,
            tap_chain: false,
            trace_hidden: false,
            // New entries use grid units. An existing protected profile
            // explicitly supplies its authenticated historical input mode.
            input_mode: ProfilePatternInput::NormalizedGrid,
            feedback_pending: false,
            feedback_started: None,
        }
    }
}

impl PatternPad {
    pub fn set_input_mode(&mut self, mode: ProfilePatternInput) {
        if self.input_mode != mode {
            self.clear();
            self.input_mode = mode;
        }
    }
    pub fn clear(&mut self) {
        self.points.zeroize();
        self.reset_input();
    }
    fn reset_input(&mut self) {
        self.gesture = None;
        self.tap_chain = false;
        self.feedback_pending = false;
        self.feedback_started = None;
    }
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
    /// Even a concealed draft is sensitive. Never retain snapshots of
    /// an active entry when leaving its context or switching panels.
    pub fn has_sensitive_input(&self) -> bool {
        !self.points.is_empty() || self.gesture.is_some()
    }
    pub fn trace_hidden(&self) -> bool {
        self.trace_hidden
    }
    pub fn toggle_trace(&mut self) {
        self.trace_hidden = !self.trace_hidden;
        self.feedback_pending = false;
        self.feedback_started = None;
    }
    pub fn ready(&self) -> bool {
        self.points.len() >= MIN_POINTS
    }
    pub fn take_secret(&mut self) -> Result<PatternSecret, String> {
        self.reset_input();
        PatternSecret::new(std::mem::take(&mut *self.points))
    }
    fn append(&mut self, point: u8) {
        if self.points.len() < GRID * GRID && !self.points.contains(&point) {
            // Do not leave copies of a partial pattern in reallocated buffers.
            if self.points.is_empty() {
                self.points.reserve_exact(GRID * GRID);
            }
            self.points.push(point);
            self.feedback_pending = true;
        }
    }
    fn segment(&mut self, start: Pos2, end: Pos2, centers: &[Pos2; 16]) {
        let delta = end - start;
        let length = delta.length_sq();
        // Preserve historical pixel recognition for existing profiles. New
        // schemes normalize the hit radius so resizing cannot change indices.
        // This choice never retries a key or changes the cipher/KDF.
        let step = (centers[1] - centers[0]).length();
        let hit_radius = match self.input_mode {
            ProfilePatternInput::LegacyPixels => 16.0,
            ProfilePatternInput::NormalizedGrid => 16.0 * step / ((256.0 - TARGET) / 3.0),
        };
        let mut crossed = Zeroizing::new([0_u8; GRID * GRID]);
        let mut count = 0;
        for (index, center) in centers.iter().enumerate() {
            let t = if length > 0.0 {
                ((*center - start).dot(delta) / length).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if center.distance_sq(start + delta * t) <= hit_radius * hit_radius {
                crossed[count] = index as u8;
                count += 1;
            }
        }
        let crossed = &mut crossed[..count];
        crossed.sort_by(|left, right| {
            let projection = |point: &u8| (centers[usize::from(*point)] - start).dot(delta);
            projection(left).total_cmp(&projection(right))
        });
        for &point in crossed.iter() {
            self.append(point);
        }
    }
    fn choose_point(&mut self, point: u8, centers: &[Pos2; 16]) {
        if let Some(previous) = self.points.last().copied() {
            self.segment(
                centers[usize::from(previous)],
                centers[usize::from(point)],
                centers,
            );
        } else {
            self.append(point);
        }
    }
    /// Only the square is constrained; status and keyboard help keep the
    /// caller's full width. The 4×4 keyboard targets are never smaller than 44.
    /// Returns a submission request for this frame only, never for a saved draft.
    pub fn ui_with_side_limit(
        &mut self,
        ui: &mut egui::Ui,
        salt: &str,
        limit: f32,
        validation: Validation,
    ) -> bool {
        // ScrollArea expands its paint clip beyond the actual scrolling
        // viewport. Exclude that decoration margin when sizing the gesture.
        let viewport_height =
            (ui.clip_rect().height() - 2.0 * ui.visuals().clip_rect_margin).max(0.0);
        let status_height =
            ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
        let show_status = viewport_height >= TARGET * GRID as f32 + status_height;
        let limit = if limit.is_finite() {
            limit.clamp(TARGET * GRID as f32, 256.0)
        } else {
            256.0
        };
        let side = ui.available_width().min(limit).min(
            (viewport_height - if show_status { status_height } else { 0.0 })
                .max(TARGET * GRID as f32),
        );
        if viewport_height < TARGET * GRID as f32 {
            self.clear();
            ui.label(tr("Agrandissez la fenêtre pour saisir le schéma."));
            return false;
        }
        if side < TARGET * GRID as f32 {
            self.clear();
            ui.label(tr("Élargissez le panneau pour saisir le schéma."));
            return false;
        }
        let (row, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), side), Sense::hover());
        let rect = Rect::from_center_size(row.center(), egui::Vec2::splat(side));
        let surface = ui.interact(
            rect,
            ui.make_persistent_id((salt, "surface")),
            Sense::drag(),
        );
        if ui.is_enabled() {
            surface.on_hover_cursor(egui::CursorIcon::Crosshair);
        }
        let centers = centers(rect);
        ui.ctx()
            .data_mut(|data| data.insert_temp(egui::Id::new(("pattern_bounds", salt)), rect));
        let (responses, submit) = self.handle_input(ui, salt, rect, &centers, validation);
        let duration =
            if crate::theme::reduced_motion(ui.ctx()) || crate::theme::performance_mode(ui.ctx()) {
                0.0
            } else {
                crate::theme::motion_time(ui.ctx()).min(FEEDBACK_TIME)
            };
        let feedback = self.feedback(ui, if self.trace_hidden { 0.0 } else { duration });
        self.paint(ui, rect, &centers, responses, feedback);
        if show_status {
            self.paint_status(ui, salt, validation, submit);
        }
        submit
    }

    fn feedback(&mut self, ui: &egui::Ui, duration: f32) -> f32 {
        if duration <= 0.0 || self.points.is_empty() {
            self.feedback_pending = false;
            self.feedback_started = None;
            return 1.0;
        }
        let now = ui.input(|input| input.time);
        if self.feedback_pending {
            self.feedback_started = Some(now);
            self.feedback_pending = false;
        }
        let Some(started) = self.feedback_started else {
            return 1.0;
        };
        let progress = ((now - started) as f32 / duration).clamp(0.0, 1.0);
        if progress < 1.0 {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        } else {
            self.feedback_started = None;
        }
        // Ease out once per newly selected point, then become completely idle.
        1.0 - (1.0 - progress).powi(3)
    }
}

fn owns_layer(ui: &egui::Ui, position: Pos2) -> bool {
    ui.ctx()
        .layer_id_at(position)
        .is_none_or(|layer| layer == ui.layer_id())
}

fn centers(rect: Rect) -> [Pos2; 16] {
    let step = (rect.width() - TARGET) / (GRID - 1) as f32;
    std::array::from_fn(|index| {
        rect.min
            + egui::vec2(
                TARGET * 0.5 + (index % GRID) as f32 * step,
                TARGET * 0.5 + (index / GRID) as f32 * step,
            )
    })
}

fn target_rect(rect: Rect, centers: &[Pos2; 16], index: usize) -> Rect {
    let step = (centers[1] - centers[0]).length();
    let side = POINTER_TARGET.min(step).max(TARGET);
    Rect::from_center_size(centers[index], egui::Vec2::splat(side)).intersect(rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(side: f32) -> Rect {
        Rect::from_min_size(egui::pos2(12.0, 12.0), egui::Vec2::splat(side))
    }
    #[test]
    fn crossed_points_are_unique_ordered_and_independent_of_pixel_size() {
        for side in [200.0, 256.0] {
            let points = centers(rect(side));
            let mut pad = PatternPad::default();
            pad.segment(points[0], points[3], &points);
            pad.segment(points[3], points[15], &points);
            assert_eq!(
                pad.take_secret().unwrap().as_bytes(),
                &[0, 1, 2, 3, 7, 11, 15]
            );
            assert!(pad.is_empty());
            assert!(pad.take_secret().is_err());
        }
    }
    #[test]
    fn keyboard_selects_the_same_canonical_nodes_and_clear_removes_the_draft() {
        let points = centers(rect(256.0));
        let mut pad = PatternPad::default();
        for point in [0, 3, 15] {
            pad.choose_point(point, &points);
        }
        assert!(pad.ready());
        pad.clear();
        assert!(pad.is_empty() && !pad.ready());
        for point in [0, 3, 15] {
            pad.choose_point(point, &points);
        }
        assert_eq!(
            pad.take_secret().unwrap().as_bytes(),
            &[0, 1, 2, 3, 7, 11, 15]
        );
    }
    struct Entry {
        ctx: egui::Context,
        pad: PatternPad,
        time: f64,
        limit: f32,
        focus: Option<usize>,
        covered: bool,
    }
    impl Entry {
        fn new(limit: f32) -> Self {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let mut entry = Self {
                ctx,
                pad: PatternPad::default(),
                time: 0.0,
                limit,
                focus: None,
                covered: false,
            };
            entry.draw(vec![]);
            entry
        }
        fn draw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 1.0 / 60.0;
            self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 400.0))),
                    time: Some(self.time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if self.covered {
                        let bounds = ctx
                            .data(|data| {
                                data.get_temp::<Rect>(egui::Id::new(("pattern_bounds", "test")))
                            })
                            .unwrap();
                        egui::Area::new(egui::Id::new("pattern_test_cover"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(bounds.min)
                            .fade_in(false)
                            .show(ctx, |ui| {
                                ui.allocate_exact_size(bounds.size(), Sense::click());
                            });
                    }
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if let Some(index) = self.focus.take() {
                            ui.ctx().memory_mut(|memory| {
                                memory.request_focus(ui.make_persistent_id(("test", index)))
                            });
                        }
                        self.pad
                            .ui_with_side_limit(ui, "test", self.limit, Validation::Manual);
                    });
                },
            )
        }
        fn bounds(&self) -> Rect {
            self.ctx
                .data(|data| data.get_temp::<Rect>(egui::Id::new(("pattern_bounds", "test"))))
                .unwrap()
        }
        fn trace(&mut self) -> egui::FullOutput {
            let points = centers(self.bounds());
            self.draw(vec![
                egui::Event::PointerMoved(points[0]),
                button(points[0], true),
            ]);
            self.draw(vec![egui::Event::PointerMoved(points[3])]);
            self.draw(vec![egui::Event::PointerMoved(points[15])]);
            self.draw(vec![button(points[15], false)])
        }
    }
    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }
    fn key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Default::default(),
        }
    }
    fn links(output: &egui::FullOutput) -> Vec<[Pos2; 2]> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.width == LINK_WIDTH => {
                    Some(*points)
                }
                _ => None,
            })
            .collect()
    }
    fn selected_count(output: &egui::FullOutput) -> usize {
        output.shapes.iter().filter(|shape|matches!(&shape.shape,egui::Shape::Circle(circle) if circle.radius==NODE_SURFACE && circle.stroke.width==1.5)).count()
    }
    fn status_is(output: &egui::FullOutput, label: &str) -> bool {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.job.text==label),
        )
    }

    #[test]
    fn visible_links_and_selected_nodes_survive_release_and_erase_immediately() {
        let mut entry = Entry::new(256.0);
        let points = centers(entry.bounds());
        let output = entry.trace();
        let expected = [0, 1, 2, 3, 7, 11, 15];
        let edges = expected
            .windows(2)
            .map(|edge| [points[edge[0]], points[edge[1]]])
            .collect::<Vec<_>>();
        assert_eq!(links(&output), edges);
        assert_eq!(selected_count(&output), 7);
        assert!(entry.pad.has_sensitive_input());
        assert!(status_is(&output, "Schéma prêt à valider."));
        let output = entry.draw(vec![]);
        assert_eq!(
            links(&output),
            edges,
            "Release must not hide a finished entry"
        );
        let secret = entry.pad.take_secret().unwrap();
        assert_eq!(secret.as_bytes(), &[0, 1, 2, 3, 7, 11, 15]);
        let output = entry.draw(vec![]);
        assert!(!entry.pad.has_sensitive_input());
        assert!(links(&output).is_empty());
        assert_eq!(selected_count(&output), 0);
        entry.trace();
        entry.pad.clear();
        let output = entry.draw(vec![]);
        assert!(links(&output).is_empty());
        assert_eq!(selected_count(&output), 0);
    }

    #[test]
    fn normalized_geometry_preserves_all_canonical_center_segments_at_each_size() {
        fn gcd(mut left: i16, mut right: i16) -> i16 {
            while right != 0 {
                let next = left % right;
                left = right;
                right = next;
            }
            left
        }
        for side in [176.0, 200.0, 256.0] {
            let centers = centers(rect(side));
            for from in 0_u8..16 {
                for to in 0_u8..16 {
                    let mut pad = PatternPad::default();
                    pad.choose_point(from, &centers);
                    pad.choose_point(to, &centers);
                    let dx = i16::from(to % 4) - i16::from(from % 4);
                    let dy = i16::from(to / 4) - i16::from(from / 4);
                    let count = gcd(dx.abs(), dy.abs());
                    let expected = if count == 0 {
                        vec![from]
                    } else {
                        (0..=count)
                            .map(|step| {
                                ((i16::from(from / 4) + dy / count * step) * 4
                                    + i16::from(from % 4)
                                    + dx / count * step) as u8
                            })
                            .collect()
                    };
                    assert_eq!(
                        pad.points.as_slice(),
                        expected,
                        "Canonical path {from}→{to} must not depend on {side}px geometry"
                    );
                }
            }
        }
    }

    #[test]
    fn larger_pointer_targets_preserve_historical_centres_and_never_overlap() {
        for side in [176.0, 200.0, 256.0] {
            let bounds = rect(side);
            let points = centers(bounds);
            assert_eq!(points[0], bounds.min + egui::Vec2::splat(22.0));
            assert_eq!(points[15], bounds.max - egui::Vec2::splat(22.0));
            for index in 0..points.len() {
                let target = target_rect(bounds, &points, index);
                assert!(bounds.contains_rect(target));
                assert!(target.width() >= TARGET && target.height() >= TARGET);
                for next in index + 1..points.len() {
                    let overlap = target.intersect(target_rect(bounds, &points, next));
                    assert!(overlap.width() <= 0.0 || overlap.height() <= 0.0);
                }
            }
        }
        let points = centers(rect(256.0));
        assert!(
            (target_rect(rect(256.0), &points, 5).width() - POINTER_TARGET).abs() < 0.001,
            "Translating f32 rectangles must preserve the 52px target within subpixel rounding"
        );
    }

    #[test]
    fn visible_large_nodes_and_gesture_start_accept_the_expanded_target() {
        let mut entry = Entry::new(256.0);
        let points = centers(entry.bounds());
        // This is outside the historical 44px square, while still inside the
        // larger pointer target. Segment recognition itself remains unchanged.
        let position = points[5] + egui::vec2(24.0, 0.0);
        let output = entry.draw(vec![
            egui::Event::PointerMoved(position),
            button(position, true),
        ]);
        assert_eq!(entry.pad.points.as_slice(), &[5]);
        assert_eq!(
            output
                .shapes
                .iter()
                .filter(|shape| matches!(&shape.shape,
                egui::Shape::Circle(circle) if circle.radius == NODE_RADIUS
                    || circle.radius == NODE_RADIUS - 1.0))
                .count(),
            16,
            "All sixteen nodes need an immediately visible 14–16px core"
        );
        entry.draw(vec![button(position, false)]);
        assert_eq!(entry.pad.points.as_slice(), &[5]);
    }

    #[test]
    fn selection_feedback_is_owned_finite_and_erased_with_the_secret() {
        let mut entry = Entry::new(256.0);
        entry.trace();
        assert!(entry.pad.feedback_started.is_some());
        for _ in 0..12 {
            entry.draw(vec![]);
        }
        assert!(entry.pad.feedback_started.is_none());
        entry.trace();
        entry.pad.clear();
        assert!(entry.pad.feedback_started.is_none() && !entry.pad.feedback_pending);
        entry.trace();
        entry.pad.take_secret().unwrap();
        assert!(entry.pad.feedback_started.is_none() && !entry.pad.feedback_pending);
        crate::theme::set_reduced_motion(&entry.ctx, true);
        entry.trace();
        assert!(entry.pad.feedback_started.is_none() && !entry.pad.feedback_pending);
        crate::theme::set_reduced_motion(&entry.ctx, false);
        crate::theme::set_performance_mode(&entry.ctx, true);
        entry.trace();
        assert!(entry.pad.feedback_started.is_none() && !entry.pad.feedback_pending);
    }

    fn touch(pos: Pos2, phase: egui::TouchPhase) -> egui::Event {
        egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos,
            force: None,
        }
    }

    #[test]
    fn finger_lift_commits_taps_but_cancellation_and_window_exit_erase() {
        use egui::{Event::*, TouchPhase::*};
        let mut entry = Entry::new(176.0);
        let points = centers(entry.bounds());
        for pos in [points[0], points[3], points[15]] {
            entry.draw(vec![
                touch(pos, Start),
                PointerMoved(pos),
                button(pos, true),
            ]);
            entry.draw(vec![touch(pos, End), button(pos, false), PointerGone]);
        }
        assert_eq!(entry.pad.points.as_slice(), &[0, 1, 2, 3, 7, 11, 15]);
        entry.draw(vec![touch(points[4], Start), button(points[4], true)]);
        entry.draw(vec![touch(points[4], Cancel), PointerGone]);
        assert!(!entry.pad.has_sensitive_input());

        entry.draw(vec![touch(points[0], Start), button(points[0], true)]);
        entry.draw(vec![touch(points[3], Move), PointerMoved(points[3])]);
        let released = entry.draw(vec![
            touch(points[3], End),
            button(points[3], false),
            PointerGone,
        ]);
        assert_eq!(links(&released).len(), 3);
        entry.draw(vec![PointerGone]);
        assert!(entry.pad.is_empty());
    }

    #[test]
    fn clicks_tolerate_jitter_but_a_new_drag_never_extends_a_tap_sequence() {
        for side in [176.0, 256.0] {
            let mut entry = Entry::new(side);
            let points = centers(entry.bounds());
            for pos in [points[0], points[3]] {
                entry.draw(vec![button(pos, true)]);
                entry.draw(vec![egui::Event::PointerMoved(pos + egui::vec2(2.0, 3.0))]);
                entry.draw(vec![button(pos, false)]);
            }
            assert_eq!(entry.pad.points.as_slice(), &[0, 1, 2, 3]);
            entry.draw(vec![button(points[12], true)]);
            entry.draw(vec![egui::Event::PointerMoved(points[15])]);
            entry.draw(vec![button(points[15], false)]);
            assert_eq!(entry.pad.points.as_slice(), &[12, 13, 14, 15]);
            entry.draw(vec![button(points[8], true), button(points[8], false)]);
            assert_eq!(entry.pad.points.as_slice(), &[8]);
            entry.pad.clear();
            entry.draw(vec![button(points[1], true), button(points[13], false)]);
            assert_eq!(entry.pad.points.as_slice(), &[1, 5, 9, 13]);
        }
    }

    #[test]
    fn backspace_removes_only_the_tail_and_rechecks_the_minimum() {
        let mut entry = Entry::new(256.0);
        entry.trace();
        for count in [6, 5] {
            entry.focus = Some(15);
            let output = entry.draw(vec![key(egui::Key::Backspace, true)]);
            entry.draw(vec![key(egui::Key::Backspace, false)]);
            assert_eq!(selected_count(&output), count);
            assert_eq!(entry.pad.ready(), count >= MIN_POINTS);
        }
        assert_eq!(entry.pad.points.as_slice(), &[0, 1, 2, 3, 7]);
        entry.focus = Some(15);
        entry.draw(vec![key(egui::Key::Space, true)]);
        assert_eq!(
            entry.pad.take_secret().unwrap().as_bytes(),
            &[0, 1, 2, 3, 7, 11, 15]
        );
    }

    #[test]
    fn hidden_draft_has_no_selected_nodes_or_pointer_tail_and_is_still_sensitive() {
        let mut entry = Entry::new(256.0);
        let points = centers(entry.bounds());
        entry.pad.toggle_trace();
        let drawing = entry.draw(vec![
            button(points[0], true),
            egui::Event::PointerMoved(points[3]),
        ]);
        assert_eq!(selected_count(&drawing), 0);
        assert!(!drawing
            .shapes
            .iter()
            .any(|s| matches!(s.shape, egui::Shape::LineSegment { .. })));
        assert!(entry.pad.has_sensitive_input());
        assert!(entry.pad.feedback_started.is_none());
        let released = entry.draw(vec![button(points[15], false)]);
        assert!(status_is(&released, "Schéma prêt · 7 points"));
        assert_eq!(selected_count(&released), 0);
        assert!(links(&released).is_empty());
        entry.covered = true;
        entry.draw(vec![]);
        entry.pad.toggle_trace();
        assert!(!entry.pad.has_sensitive_input());
        assert!(links(&entry.draw(vec![])).is_empty());
    }

    #[test]
    fn interruption_or_foreign_layer_removes_both_secret_and_visible_trace() {
        for event in [
            egui::Event::WindowFocused(false),
            egui::Event::PointerGone,
            key(egui::Key::Escape, true),
        ] {
            let mut entry = Entry::new(256.0);
            entry.trace();
            let output = entry.draw(vec![event]);
            assert!(entry.pad.is_empty() && !entry.pad.has_sensitive_input());
            assert!(links(&output).is_empty());
            assert_eq!(selected_count(&output), 0);
        }
        let mut entry = Entry::new(256.0);
        entry.trace();
        entry.covered = true;
        let output = entry.draw(vec![]);
        assert!(!entry.pad.has_sensitive_input());
        assert!(links(&output).is_empty());
    }

    #[test]
    fn live_segments_stay_clipped_and_an_outside_excursion_never_bridges_nodes() {
        let mut entry = Entry::new(176.0);
        let bounds = entry.bounds();
        let points = centers(bounds);
        let output = entry.draw(vec![
            egui::Event::PointerMoved(points[0]),
            button(points[0], true),
            egui::Event::PointerMoved(points[0] + egui::vec2(11.0, 7.0)),
        ]);
        assert!(output.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::LineSegment{stroke,..} if stroke.width==LIVE_WIDTH)));
        for shape in &output.shapes {
            if let egui::Shape::LineSegment { points, .. } = &shape.shape {
                assert!(bounds.contains(points[0]) && bounds.contains(points[1]));
                assert!(shape.clip_rect.contains(points[0]) && shape.clip_rect.contains(points[1]));
            }
        }
        entry.draw(vec![egui::Event::PointerMoved(
            bounds.min - egui::vec2(2.0, 2.0),
        )]);
        entry.draw(vec![egui::Event::PointerMoved(points[15])]);
        let output = entry.draw(vec![button(points[15], false)]);
        assert_eq!(entry.pad.points.as_slice(), &[0]);
        assert!(links(&output).is_empty());
        entry.draw(vec![
            egui::Event::PointerMoved(points[3]),
            button(points[3], true),
        ]);
        assert_eq!(
            entry.pad.points.as_slice(),
            &[3],
            "A new press starts a fresh entry"
        );
    }

    #[test]
    fn keyboard_entry_and_fixed_geometry_work_with_reduced_motion_and_performance_mode() {
        for performance in [false, true] {
            let mut entry = Entry::new(176.0);
            if performance {
                crate::theme::set_performance_mode(&entry.ctx, true);
            } else {
                crate::theme::set_reduced_motion(&entry.ctx, true);
            }
            let bounds = entry.bounds();
            for index in [0, 3, 15] {
                entry.focus = Some(index);
                entry.draw(vec![key(egui::Key::Enter, true)]);
                entry.draw(vec![key(egui::Key::Enter, false)]);
                assert_eq!(entry.bounds(), bounds);
            }
            assert_eq!(entry.pad.points.as_slice(), &[0, 1, 2, 3, 7, 11, 15]);
            let output = entry.draw(vec![]);
            assert!(status_is(&output, "Schéma prêt à valider."));
            assert_eq!(selected_count(&output), 7);
            entry.pad.clear();
            let output = entry.draw(vec![]);
            assert!(status_is(&output, "0/6 points sélectionnés"));
            assert!(links(&output).is_empty());
            assert_eq!(entry.bounds(), bounds);
        }
        let mut entry = Entry::new(176.0);
        let bounds = entry.bounds();
        for count in [0, 6, 16] {
            entry.pad.clear();
            for point in 0..count {
                entry.pad.append(point);
            }
            entry.draw(vec![]);
            assert_eq!(
                entry.bounds(),
                bounds,
                "Status counts must never resize a compact grid"
            );
        }
    }

    #[test]
    fn only_the_neutral_light_is_reused_and_adapts_to_size_and_palette() {
        let mut entry = Entry::new(256.0);
        let light = |output: egui::FullOutput| {
            output.shapes.into_iter().find_map(|s| match s.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id == egui::TextureId::default() => {
                    Some(mesh)
                }
                _ => None,
            })
        };
        let empty = light(entry.draw(vec![])).unwrap();
        let ready = light(entry.trace()).unwrap();
        assert!(std::sync::Arc::ptr_eq(&empty, &ready));
        entry.pad.clear();
        entry.limit = 176.0;
        let small = light(entry.draw(vec![])).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&ready, &small));
        let mut palette = crate::theme::colors(&entry.ctx);
        palette.input = egui::Color32::WHITE;
        crate::theme::set_colors(&entry.ctx, palette).unwrap();
        let changed = light(entry.draw(vec![])).unwrap();
        assert_ne!(small.vertices[0].color, changed.vertices[0].color);
        crate::theme::set_performance_mode(&entry.ctx, true);
        assert!(light(entry.draw(vec![])).is_none());
    }

    #[test]
    fn completed_trace_does_not_schedule_a_permanent_animation_loop() {
        let mut entry = Entry::new(256.0);
        entry.trace();
        for _ in 0..30 {
            entry.draw(vec![]);
        }
        let output = entry.draw(vec![]);
        assert!(entry.pad.has_sensitive_input());
        assert!(
            output
                .viewport_output
                .values()
                .all(|viewport| !viewport.repaint_delay.is_zero()),
            "A stable trace must not request continuous repainting"
        );
    }
    #[test]
    fn legacy_pixel_input_preserves_historical_compact_indices_without_fallback() {
        let points = centers(rect(176.0));
        let mut legacy = PatternPad::default();
        legacy.set_input_mode(ProfilePatternInput::LegacyPixels);
        legacy.choose_point(0, &points);
        legacy.choose_point(7, &points);
        assert_eq!(legacy.points.as_slice(), &[0, 1, 6, 7]);
        let mut normalized = PatternPad::default();
        normalized.choose_point(0, &points);
        normalized.choose_point(7, &points);
        assert_eq!(normalized.points.as_slice(), &[0, 7]);
    }

    #[test]
    fn changing_input_version_erases_the_draft_but_reusing_the_same_mode_preserves_it() {
        let mut pad = PatternPad::default();
        pad.append(0);
        pad.set_input_mode(ProfilePatternInput::NormalizedGrid);
        assert_eq!(pad.points.as_slice(), &[0]);
        pad.set_input_mode(ProfilePatternInput::LegacyPixels);
        assert!(!pad.has_sensitive_input());
        pad.append(7);
        pad.set_input_mode(ProfilePatternInput::LegacyPixels);
        assert_eq!(pad.points.as_slice(), &[7]);
        pad.set_input_mode(ProfilePatternInput::NormalizedGrid);
        assert!(!pad.has_sensitive_input());
    }
}
