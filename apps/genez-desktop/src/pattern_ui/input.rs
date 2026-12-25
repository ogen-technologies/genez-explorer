use super::{owns_layer, target_rect, PatternPad, Validation, GRID};
use eframe::egui::{self, Event, Key, PointerButton, Pos2, Rect, Response, Sense, TouchPhase, Ui};
use zeroize::Zeroize;

const TAP_SLOP: f32 = 6.0;

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    FirstTap,
    NextTap,
    Drag,
}

#[derive(PartialEq, Eq)]
enum PointerInput {
    None,
    Button,
    CompletedDrag,
}

pub(super) struct Gesture {
    rect: Rect,
    origin: Pos2,
    last: Pos2,
    motion: Motion,
}

impl Gesture {
    pub(super) fn is_drag(&self) -> bool {
        self.motion == Motion::Drag
    }

    pub(super) fn cursor(&self) -> Option<Pos2> {
        (self.motion != Motion::NextTap).then_some(self.last)
    }
}

fn target_at(rect: Rect, centers: &[Pos2; 16], pos: Pos2) -> Option<u8> {
    (0..centers.len())
        .find(|&index| target_rect(rect, centers, index).contains(pos))
        .map(|index| index as u8)
}

fn interrupted(events: &[Event]) -> bool {
    events.iter().enumerate().any(|(index, event)| match event {
        Event::PointerGone => {
            // egui-winit emits all three events together on a normal finger
            // lift. A real window exit or a cancelled touch must still erase.
            !matches!(
                &events[..index],
                [
                    ..,
                    Event::Touch {
                        phase: TouchPhase::End,
                        ..
                    },
                    Event::PointerButton {
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    }
                ]
            )
        }
        Event::Touch {
            phase: TouchPhase::Cancel,
            ..
        }
        | Event::WindowFocused(false)
        | Event::Key {
            key: Key::Escape,
            pressed: true,
            ..
        } => true,
        _ => false,
    })
}

impl PatternPad {
    fn start_stroke(&mut self, pos: Pos2, rect: Rect, centers: &[Pos2; 16]) {
        self.clear();
        if let Some(point) = target_at(rect, centers, pos) {
            self.append(point);
        }
        self.segment(pos, pos, centers);
    }

    fn press(&mut self, pos: Pos2, rect: Rect, centers: &[Pos2; 16]) {
        // Delay a subsequent tap until release. A new drag must always
        // start a fresh stroke, never join the previous draft to its origin.
        let motion = if self.tap_chain && target_at(rect, centers, pos).is_some() {
            Motion::NextTap
        } else {
            self.start_stroke(pos, rect, centers);
            Motion::FirstTap
        };
        self.tap_chain = false;
        self.gesture = Some(Gesture {
            rect,
            origin: pos,
            last: pos,
            motion,
        });
    }

    fn move_or_release(
        &mut self,
        ui: &Ui,
        pos: Pos2,
        centers: &[Pos2; 16],
        release: bool,
    ) -> Option<Motion> {
        let mut gesture = self.gesture.take()?;
        if !pos.is_finite() || !owns_layer(ui, pos) {
            self.clear();
            return None;
        }
        if !gesture.rect.intersect(ui.clip_rect()).contains(pos) {
            // End capture. Never bridge the invisible part of an excursion.
            return None;
        }
        if gesture.motion != Motion::Drag && gesture.origin.distance_sq(pos) > TAP_SLOP * TAP_SLOP {
            if gesture.motion == Motion::NextTap {
                self.start_stroke(gesture.origin, gesture.rect, centers);
            }
            gesture.motion = Motion::Drag;
        }
        if gesture.motion == Motion::NextTap {
            if release {
                if let Some(point) = target_at(gesture.rect, centers, gesture.origin) {
                    self.choose_point(point, centers);
                }
            }
        } else {
            self.segment(gesture.last, pos, centers);
            gesture.last = pos;
        }
        if release {
            self.tap_chain = gesture.motion != Motion::Drag && !self.points.is_empty();
            Some(gesture.motion)
        } else {
            self.gesture = Some(gesture);
            None
        }
    }

    fn undo(&mut self) {
        if let Some(last) = self.points.last_mut() {
            last.zeroize();
            self.points.pop();
            self.reset_input();
            self.tap_chain = !self.points.is_empty();
        }
    }

    fn handle_pointer(
        &mut self,
        ui: &Ui,
        rect: Rect,
        centers: &[Pos2; 16],
        validation: Validation,
    ) -> PointerInput {
        let clip = rect.intersect(ui.clip_rect());
        let mut activity = PointerInput::None;
        // Read one pointer event at a time, releasing the context lock
        // before checking its layer. No buffer of input events or text.
        for index in 0..ui.input(|input| input.events.len()) {
            let event = ui.input(|input| match input.events.get(index)? {
                event @ Event::PointerButton { .. } => Some(event.clone()),
                event @ Event::PointerMoved(_) if self.gesture.is_some() => Some(event.clone()),
                _ => None,
            });
            match event {
                Some(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    ..
                }) => {
                    activity = PointerInput::Button;
                    if !pressed {
                        // The release itself can cross the last points. Only a
                        // captured drag has an unambiguous end, unlike a tap chain.
                        let released = self.move_or_release(ui, pos, centers, true);
                        if validation == Validation::OnDragRelease
                            && released == Some(Motion::Drag)
                            && self.ready()
                        {
                            return PointerInput::CompletedDrag;
                        }
                    } else if pos.is_finite() && clip.contains(pos) && owns_layer(ui, pos) {
                        self.press(pos, rect, centers);
                    }
                }
                Some(Event::PointerMoved(pos)) => {
                    self.move_or_release(ui, pos, centers, false);
                }
                Some(Event::PointerButton { pressed: true, .. }) if self.gesture.is_some() => {
                    self.clear()
                }
                _ => {}
            }
        }
        activity
    }

    pub(super) fn handle_input(
        &mut self,
        ui: &mut Ui,
        salt: &str,
        rect: Rect,
        centers: &[Pos2; 16],
        validation: Validation,
    ) -> ([Response; GRID * GRID], bool) {
        let clip = rect.intersect(ui.clip_rect());
        let layer = ui.layer_id();
        let covered = self.has_sensitive_input()
            && ui.memory(|memory| {
                centers.iter().any(|center| {
                    clip.contains(*center)
                        && memory
                            .layer_id_at(*center)
                            .is_some_and(|owner| owner != layer)
                })
            });
        let enabled = ui.is_enabled()
            && !covered
            && self
                .gesture
                .as_ref()
                .is_none_or(|gesture| gesture.rect == rect)
            && ui.input(|input| {
                input.focused
                    && input.viewport().focused.unwrap_or(true)
                    && !interrupted(&input.events)
            });
        let pointer = if enabled {
            self.handle_pointer(ui, rect, centers, validation)
        } else {
            self.clear();
            PointerInput::None
        };
        let responses = std::array::from_fn(|index| {
            let target = target_rect(rect, centers, index);
            let response =
                ui.interact(target, ui.make_persistent_id((salt, index)), Sense::click());
            if response.gained_focus() {
                response.scroll_to_me(None);
            }
            if enabled
                && pointer == PointerInput::None
                && self.gesture.is_none()
                && response.clicked()
            {
                self.choose_point(index as u8, centers);
                self.tap_chain = true;
            }
            response
        });
        if enabled
            && pointer != PointerInput::CompletedDrag
            && self.gesture.is_none()
            && !self.points.is_empty()
            && (ui.memory(|memory| memory.focused().is_none())
                || responses.iter().any(Response::has_focus))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Backspace))
        {
            self.undo();
        }
        (responses, pointer == PointerInput::CompletedDrag)
    }
}
