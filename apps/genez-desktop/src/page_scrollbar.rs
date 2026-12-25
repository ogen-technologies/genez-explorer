//! Native overlay for the document scroller. Works on top of either page
//! surface without changing the CSS viewport or injecting code into the site.
use eframe::egui::{self, Color32, Event, PointerButton, Pos2, Rect};
use genez_application::PageInput;
use genez_domain::interaction::RootScroll;

const HIT_WIDTH: f32 = 16.;
const INSET: f32 = 5.;
const MIN_THUMB: f32 = 32.;

#[derive(Clone, Copy)]
struct Track {
    rect: Rect,
    thumb_height: f32,
    position: f32,
}

impl Track {
    fn new(view: Rect, scroll: RootScroll) -> Option<Self> {
        if !scroll.valid() || view.width() < 2. * HIT_WIDTH || view.height() < 2. * MIN_THUMB {
            return None;
        }
        let rect = Rect::from_min_max(
            egui::pos2(view.right() - HIT_WIDTH, view.top() + INSET),
            egui::pos2(view.right(), view.bottom() - INSET),
        );
        let thumb_height = (rect.height() * scroll.visible).clamp(MIN_THUMB, rect.height() - 1.);
        Some(Self {
            rect,
            thumb_height,
            position: scroll.position,
        })
    }

    fn travel(self) -> f32 {
        self.rect.height() - self.thumb_height
    }

    fn top(self) -> f32 {
        self.rect.top() + self.position * self.travel()
    }
}

struct Grab {
    offset: f32,
    position: f32,
}

#[derive(Default)]
pub(super) struct Scrollbar {
    pub(super) metrics: Option<RootScroll>,
    track: Option<Track>,
    grab: Option<Grab>,
    hover: bool,
}

impl Scrollbar {
    pub(super) fn layout(&mut self, view: Rect, visible: bool) {
        let next = self
            .metrics
            .filter(|_| visible)
            .and_then(|scroll| Track::new(view, scroll));
        if next.map(|t| t.rect) != self.track.map(|t| t.rect) {
            self.cancel();
        }
        self.track = next;
        // A compositor response can lag behind a drag by several frames.
        if let (Some(track), Some(grab)) = (&mut self.track, &self.grab) {
            track.position = grab.position;
        }
    }

    pub(super) fn cancel(&mut self) {
        self.grab = None;
        self.hover = false;
    }

    pub(super) fn cursor(&mut self, pointer: Option<Pos2>) -> Option<egui::CursorIcon> {
        let track = self.track?;
        self.hover = pointer.is_some_and(|p| track.rect.contains(p));
        if self.grab.is_some() {
            Some(egui::CursorIcon::Grabbing)
        } else if self.hover {
            Some(egui::CursorIcon::Grab)
        } else {
            None
        }
    }

    // Only the owner of the press handles the release, even outside the track.
    pub(super) fn consume(
        &mut self,
        event: &Event,
        accepts: impl Fn(Pos2) -> bool,
        inputs: &mut Vec<PageInput>,
    ) -> bool {
        let Some(track) = &mut self.track else {
            return false;
        };
        let (point, release) = match *event {
            Event::PointerMoved(point) => (point, false),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                ..
            } => {
                if pressed && track.rect.contains(pos) && accepts(pos) {
                    let offset = (pos.y - track.top()) / track.thumb_height;
                    if (0.0..=1.0).contains(&offset) {
                        self.grab = Some(Grab {
                            offset,
                            position: track.position,
                        });
                        return true;
                    }
                    self.grab = Some(Grab {
                        offset: 0.5,
                        position: track.position,
                    });
                }
                (pos, !pressed)
            }
            Event::PointerButton { pos, .. } => {
                return self.grab.is_some() || (track.rect.contains(pos) && accepts(pos))
            }
            _ => return false,
        };
        let Some(grab) = &mut self.grab else {
            return track.rect.contains(point) && accepts(point);
        };
        if point.is_finite() {
            let position = ((point.y - track.rect.top() - grab.offset * track.thumb_height)
                / track.travel())
            .clamp(0., 1.);
            if position != track.position {
                grab.position = position;
                track.position = position;
                inputs.push(PageInput::SeekRoot { position });
            }
        }
        if release {
            self.cancel();
        }
        true
    }

    pub(super) fn paint(&self, ui: &egui::Ui) {
        let Some(track) = self.track else {
            return;
        };
        let active = self.hover || self.grab.is_some();
        let width = if active { 9. } else { 6. };
        let center = egui::pos2(
            track.rect.center().x,
            track.top() + track.thumb_height * 0.5,
        );
        let thumb = Rect::from_center_size(center, egui::vec2(width, track.thumb_height));
        let painter = ui.painter();
        if active {
            painter.rect_filled(
                track.rect.shrink2(egui::vec2(1., 0.)),
                7.,
                Color32::from_black_alpha(30),
            );
        }
        // A pale rim keeps the slate thumb readable over dark pictures too.
        painter.rect_filled(
            thumb.expand(1.),
            6.,
            Color32::from_white_alpha(if active { 185 } else { 125 }),
        );
        let fill = if self.grab.is_some() {
            Color32::from_rgb(44, 100, 115)
        } else if self.hover {
            Color32::from_rgb(73, 98, 109)
        } else {
            Color32::from_rgba_unmultiplied(66, 86, 98, 185)
        };
        painter.rect_filled(thumb, 5., fill);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_stays_inside_the_track_even_for_very_tall_or_short_pages() {
        let view = Rect::from_min_size(egui::pos2(56., 88.), egui::vec2(910., 688.));
        for visible in [0.00001, 0.2, 0.98, 0.99999] {
            let at = |position| Track::new(view, RootScroll { position, visible }).unwrap();
            let start = at(0.);
            let end = at(1.);
            assert_eq!(start.top(), view.top() + INSET);
            assert!((end.top() + end.thumb_height - (view.bottom() - INSET)).abs() < 0.001);
            assert!(start.thumb_height >= MIN_THUMB && start.travel() >= 1.);
            assert!((at(0.5).top() - (start.top() + end.top()) * 0.5).abs() < 0.001);
        }
        for visible in [0., 1., f32::NAN] {
            assert!(Track::new(
                view,
                RootScroll {
                    position: 0.,
                    visible
                }
            )
            .is_none());
        }
    }

    #[test]
    fn resizing_or_hiding_the_track_cancels_drag_capture() {
        let view = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        let mut bar = Scrollbar {
            metrics: Some(RootScroll {
                position: 0.,
                visible: 0.2,
            }),
            ..Default::default()
        };
        let mut inputs = Vec::new();
        for visible in [true, false] {
            bar.layout(view, true);
            let held = Event::PointerButton {
                pos: egui::pos2(792., 20.),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            };
            assert!(bar.consume(&held, |_| true, &mut inputs));
            assert_eq!(bar.cursor(None), Some(egui::CursorIcon::Grabbing));
            bar.layout(view.shrink(5.), visible);
            assert!(bar.cursor(None).is_none());
            assert!(!bar.consume(
                &Event::PointerMoved(egui::pos2(400., 400.)),
                |_| true,
                &mut inputs
            ));
            assert!(inputs.is_empty());
        }
    }
}
