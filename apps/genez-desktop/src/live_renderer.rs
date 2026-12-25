//! Displays Servo's actual compositor output and forwards input in CSS pixels.
use std::sync::Arc;

#[path = "frame_preparation.rs"]
mod frame_preparation;
#[path = "page_scrollbar.rs"]
mod page_scrollbar;

use eframe::egui::{self, Event, Key, PointerButton};
use genez_application::{
    InputModifiers, MouseButton, PageCursor, PageExternalFrame, PageFrame, PageInput, PageSurface,
    PointerAction,
};

/// Present a circular texture in at most two quads, with a shared edge.
fn paint_cpu_texture(
    painter: &egui::Painter,
    rect: egui::Rect,
    texture: &egui::TextureHandle,
    surface: &PageSurface,
) {
    let painter = painter.with_clip_rect(rect);
    let height = surface.height();
    let origin = surface.texture_origin();
    let width = surface.width() as f32;
    let mut y = rect.top();
    for (first, end) in [(origin, height), (0, origin)] {
        if first == end {
            continue;
        }
        let size = egui::vec2(width, (end - first) as f32);
        let target = egui::Rect::from_min_size(egui::pos2(rect.left(), y), size);
        let uv = egui::Rect::from_min_max(
            egui::pos2(0., first as f32 / height as f32),
            egui::pos2(1., end as f32 / height as f32),
        );
        painter.image(texture.id(), target, uv, egui::Color32::WHITE);
        y = target.bottom();
    }
}

/// Normalise vertical wheel notches and accumulate fine touchpad motion.
/// No catch-up timer: releasing the gesture causes no trailing zoom.
#[derive(Default)]
struct WheelZoom {
    fraction: f32,
    last: f64,
}

impl WheelZoom {
    fn steps(&mut self, unit: egui::MouseWheelUnit, delta: f32, now: f64) -> i16 {
        if delta == 0. || !delta.is_finite() {
            return 0;
        }
        let ticks = match unit {
            egui::MouseWheelUnit::Line => delta,
            egui::MouseWheelUnit::Point => delta / 64.,
            egui::MouseWheelUnit::Page => delta.signum(),
        };
        if !(0.0..=0.25).contains(&(now - self.last)) || self.fraction.signum() != ticks.signum() {
            self.fraction = 0.;
        }
        self.last = now;
        let sum = self.fraction + ticks;
        self.fraction = sum.fract();
        sum.trunc().clamp(-5., 5.) as i16
    }
}

#[derive(Default)]
pub struct LiveRenderer {
    texture: Option<egui::TextureHandle>,
    preparation: Option<frame_preparation::PreparationWorker>,
    submitted: Option<(u64, PageSurface)>,
    active_tab: Option<u64>,
    generation: u64,
    document_epoch: u64,
    scrollbar: page_scrollbar::Scrollbar,
    wheel_zoom: WheelZoom,
    signalled: Option<u64>,
    external_frame: Option<(u64, Arc<PageExternalFrame>)>,
    // Keep one predecessor, never a frame queue. Its straight RGBA pixels let
    // us skip unchanged captures and upload only the damaged rectangle.
    cached_frame: Option<PageSurface>,
    cached_key: Option<(u64, u64, u32, u32)>,
    buttons: u8,
    keys: Vec<(Key, String)>,
    cursor: PageCursor,
    pointer_inside: bool,
    focused: bool,
    composing: bool,
    input_blocked: bool,
    uploads: usize,
    uploaded_bytes: u64,
    verified_damage_frames: usize,
}

pub struct LiveInteraction {
    pub width: u32,
    pub height: u32,
    pub inputs: Vec<PageInput>,
    pub zoom_steps: i16,
    pub error: Option<String>,
}

impl Drop for LiveRenderer {
    fn drop(&mut self) {
        self.suspend_external();
    }
}

impl LiveRenderer {
    pub fn set_generation(&mut self, generation: u64) {
        if self.generation != generation {
            self.invalidate();
            self.generation = generation;
        }
    }

    pub fn set_document(
        &mut self,
        tab: u64,
        epoch: u64,
        scroll: Option<genez_domain::interaction::RootScroll>,
    ) {
        if self.active_tab != Some(tab) || self.document_epoch != epoch {
            self.invalidate();
            self.active_tab = Some(tab);
            self.document_epoch = epoch;
        }
        self.scrollbar.metrics = scroll;
    }

    fn allocate_page(
        &self,
        ui: &mut egui::Ui,
        available: egui::Vec2,
    ) -> (egui::Rect, egui::Response) {
        let (_, rect) = ui.allocate_space(available);
        // Browser chrome can add or remove widgets between the press and the
        // next keystroke. Keep focus tied to the document, not the widget index.
        let id = ui.make_persistent_id((
            "web_page",
            self.active_tab,
            self.generation,
            self.document_epoch,
        ));
        let sense = if self.input_blocked {
            egui::Sense::hover()
        } else {
            egui::Sense::click_and_drag()
        };
        (rect, ui.interact(rect, id, sense))
    }

    pub fn track_presentation(
        &mut self,
        key: genez_application::SessionKey,
        port: std::sync::Weak<dyn genez_application::PagePort>,
    ) {
        if self.active_tab != Some(key.tab) || self.generation != key.generation {
            return;
        }
        if let Some(surface) = self.presented_surface() {
            if self.signalled != Some(surface.revision()) {
                self.signalled = Some(surface.revision());
                crate::gpu::track_submission(key, port, &surface);
            }
        }
    }

    pub fn suspend(&mut self) {
        if self.active_tab.is_some() {
            self.invalidate();
        }
    }

    /// Retire pending native resources when changing the presentation path.
    pub fn suspend_external(&mut self) {
        if let Some(tab) = self.active_tab {
            crate::gpu::suspend_pending(tab);
        }
        if let Some((tab, frame)) = self.external_frame.take() {
            crate::gpu::retire(tab, frame);
        }
    }

    pub fn invalidate(&mut self) {
        self.suspend_external();
        self.texture = None;
        self.scrollbar = Default::default();
        self.wheel_zoom = Default::default();
        if let Some(worker) = &self.preparation {
            worker.invalidate();
        }
        self.submitted = None;
        self.active_tab = None;
        self.signalled = None;
        self.cached_frame = None;
        self.cached_key = None;
        self.buttons = 0;
        self.keys.clear();
        self.pointer_inside = false;
        self.composing = false;
        self.focused = false;
    }

    pub fn upload_count(&self) -> usize {
        self.uploads
    }

    #[cfg(test)]
    pub fn has_pending_upload(&self) -> bool {
        self.submitted.as_ref().is_some_and(|(_, submitted)| {
            !self
                .cached_frame
                .as_ref()
                .is_some_and(|shown| shown.same_image(submitted))
        })
    }

    /// The backdrop samples this surface, not an unready incoming image.
    pub fn presented_surface(&self) -> Option<PageSurface> {
        self.external_frame
            .as_ref()
            .map(|(_, frame)| PageSurface::External(frame.clone()))
            .or_else(|| self.cached_frame.clone())
    }

    #[cfg(test)]
    pub(crate) fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture.as_ref().map(egui::TextureHandle::id)
    }

    #[cfg(test)]
    pub fn uploaded_bytes(&self) -> u64 {
        self.uploaded_bytes
    }

    #[cfg(test)]
    pub fn verified_damage_frames(&self) -> usize {
        self.verified_damage_frames
    }

    #[cfg(test)]
    pub fn release_pointer(&mut self) -> bool {
        std::mem::take(&mut self.buttons) != 0
    }

    pub fn set_cursor(&mut self, cursor: PageCursor) {
        self.cursor = cursor;
    }

    fn release_pointer_inputs(&mut self) -> Vec<PageInput> {
        self.scrollbar.cancel();
        let held = std::mem::take(&mut self.buttons);
        let mut inputs = Vec::new();
        for button in [
            MouseButton::Primary,
            MouseButton::Secondary,
            MouseButton::Middle,
            MouseButton::Back,
            MouseButton::Forward,
        ] {
            if held & button.mask() != 0 {
                inputs.push(mouse_input(
                    -1.0,
                    -1.0,
                    PointerAction::Up,
                    button,
                    InputModifiers::default(),
                ));
            }
        }
        if std::mem::take(&mut self.pointer_inside) || held != 0 {
            inputs.push(PageInput::PointerLeave);
        }
        inputs
    }

    // egui-winit sends Disabled after Commit and for empty preedit notices.
    // Servo's ImeEvent::Dismissed explicitly blurs the focused DOM element.
    // Only close a real composition here. Focus is managed separately.
    fn finish_composition(&mut self, inputs: &mut Vec<PageInput>) {
        if std::mem::take(&mut self.composing) {
            inputs.push(ime_input(
                genez_domain::interaction::Composition::End,
                String::new(),
            ));
        }
    }

    fn ime(
        &mut self,
        event: egui::ImeEvent,
        inputs: &mut Vec<PageInput>,
        error: &mut Option<String>,
    ) {
        use egui::ImeEvent;
        use genez_domain::interaction::Composition;
        let (phase, text) = match event {
            ImeEvent::Enabled => return,
            ImeEvent::Disabled => return self.finish_composition(inputs),
            ImeEvent::Preedit(text) => (Composition::Update, text),
            ImeEvent::Commit(text) => (Composition::End, text),
        };
        if text.is_empty() || text.len() > 4096 {
            self.finish_composition(inputs);
            if !text.is_empty() {
                *error = Some("Le texte composé dépasse 4 096 octets.".into());
            }
            return;
        }
        if !self.composing {
            inputs.push(ime_input(Composition::Start, String::new()));
        }
        self.composing = matches!(phase, Composition::Update);
        inputs.push(ime_input(phase, text));
    }

    pub fn release_inputs(&mut self) -> Vec<PageInput> {
        self.wheel_zoom = Default::default();
        let mut inputs = self.release_pointer_inputs();
        self.finish_composition(&mut inputs);
        for (_, key) in self.keys.drain(..) {
            inputs.push(key_input(key, false, false, InputModifiers::default()));
        }
        inputs
    }

    pub fn release_focus(&mut self) -> bool {
        std::mem::take(&mut self.focused)
    }

    /// Keep presenting the page while a browser panel owns input. The caller
    /// releases any held page pointer and focus before enabling this guard.
    pub fn set_input_blocked(&mut self, blocked: bool) {
        self.input_blocked = blocked;
    }

    #[cfg(test)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        tab: u64,
        frame: &Arc<PageFrame>,
    ) -> Result<LiveInteraction, String> {
        self.show_with_input(ui, tab, frame, |_| {})
    }

    /// Dispatch input before CPU pixel preparation and GPU upload scheduling.
    /// The callback runs once, including when a browser panel owns page input.
    #[cfg(test)]
    pub fn show_with_input(
        &mut self,
        ui: &mut egui::Ui,
        tab: u64,
        frame: &Arc<PageFrame>,
        dispatch: impl FnOnce(&mut LiveInteraction),
    ) -> Result<LiveInteraction, String> {
        self.show_cpu(ui, tab, &PageSurface::Cpu(frame.clone()), dispatch)
    }

    fn show_cpu(
        &mut self,
        ui: &mut egui::Ui,
        tab: u64,
        frame: &PageSurface,
        dispatch: impl FnOnce(&mut LiveInteraction),
    ) -> Result<LiveInteraction, String> {
        if !frame.is_valid() {
            return Err("Le moteur a fourni une image RGBA invalide.".into());
        }
        if self.active_tab != Some(tab) {
            self.invalidate();
            self.active_tab = Some(tab);
        }
        // Entering the CPU path also ends pending native acquires and cached
        // pool imports, including when the first external image never drew.
        self.suspend_external();
        let requested = ui.available_size().floor().max(egui::vec2(1.0, 1.0));
        let (width, height) = PageFrame::bounded_dimensions(requested.x as u32, requested.y as u32);
        let available = egui::vec2(width as f32, height as f32);
        let (rect, response) = self.allocate_page(ui, available);
        let presented = self.cached_frame.as_ref().unwrap_or(frame);
        let mut interaction = self.interact(
            ui,
            rect,
            response,
            available,
            [presented.width(), presented.height()],
            self.texture.is_some(),
        );
        dispatch(&mut interaction);
        self.upload(ui.ctx(), tab, frame)?;
        let mut painter = ui.painter().clone();
        if self.input_blocked {
            painter.set_fade_to_color(None);
        }
        if let (Some(texture), Some(presented)) = (&self.texture, &self.cached_frame) {
            paint_cpu_texture(&painter, rect, texture, presented);
            self.scrollbar.paint(ui);
        }
        Ok(interaction)
    }

    pub fn show_surface_with_input(
        &mut self,
        ui: &mut egui::Ui,
        tab: u64,
        surface: &PageSurface,
        dispatch: impl FnOnce(&mut LiveInteraction),
    ) -> Result<LiveInteraction, String> {
        let PageSurface::External(frame) = surface else {
            return self.show_cpu(ui, tab, surface, dispatch);
        };
        if let Err(message) = crate::gpu::validate(frame) {
            genez_infrastructure::gpu_presentation::fail_external(
                tab,
                frame.epoch,
                message.clone(),
            );
            return Err(message);
        }
        if self.active_tab != Some(tab) {
            self.invalidate();
            self.active_tab = Some(tab);
        }
        if self.external_frame.is_none() {
            if let Some(worker) = &self.preparation {
                worker.invalidate();
            }
            self.submitted = None;
        }
        let requested = ui.available_size().floor().max(egui::vec2(1.0, 1.0));
        let (width, height) = PageFrame::bounded_dimensions(requested.x as u32, requested.y as u32);
        let available = egui::vec2(width as f32, height as f32);
        let (rect, response) = self.allocate_page(ui, available);
        let (shown_size, shown) = match &self.external_frame {
            Some((old_tab, previous)) => (
                [previous.width, previous.height],
                crate::gpu::was_drawn(*old_tab, previous),
            ),
            None => match &self.cached_frame {
                Some(previous) => (
                    [previous.width(), previous.height()],
                    self.texture.is_some(),
                ),
                None => ([frame.width, frame.height], false),
            },
        };
        let mut interaction = self.interact(ui, rect, response, available, shown_size, shown);
        dispatch(&mut interaction);
        let ready = match crate::gpu::select_ready(tab, frame) {
            Ok(ready) => ready,
            Err(message) => {
                genez_infrastructure::gpu_presentation::fail_external(
                    tab,
                    frame.epoch,
                    message.clone(),
                );
                return Err(message);
            }
        };
        if let Some(frame) = ready.as_ref().filter(|frame| {
            self.external_frame.as_ref().is_none_or(|(_, shown)| {
                shown.epoch != frame.epoch || shown.frame_id < frame.frame_id
            })
        }) {
            crate::gpu::record_acquire(
                genez_application::SessionKey {
                    tab,
                    generation: self.generation,
                },
                frame,
            );
            self.cached_frame = None;
            self.cached_key = None;
            self.texture = None;
            if let Some((old_tab, previous)) = self.external_frame.replace((tab, frame.clone())) {
                crate::gpu::retire(old_tab, previous);
            }
        }
        let Some((_, selected)) = self.external_frame.as_ref() else {
            if let (Some(texture), Some(previous)) = (&self.texture, &self.cached_frame) {
                paint_cpu_texture(ui.painter(), rect, texture, previous);
                self.scrollbar.paint(ui);
            }
            return Ok(interaction);
        };
        let page = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(selected.width as f32, selected.height as f32),
        );
        crate::gpu::paint(
            ui.painter(),
            tab,
            selected.clone(),
            page,
            rect,
            0.0,
            egui::CornerRadius::ZERO,
        )?;
        self.scrollbar.paint(ui);
        Ok(interaction)
    }

    fn upload(&mut self, ctx: &egui::Context, tab: u64, frame: &PageSurface) -> Result<(), String> {
        if self.preparation.is_none() {
            self.preparation = Some(frame_preparation::PreparationWorker::new(ctx.clone())?);
        }
        let worker = self.preparation.as_ref().expect("initialized above");
        if let Some(prepared) = worker.take() {
            let base_matches = match (&prepared.base, &self.cached_frame) {
                (None, None) => true,
                (Some(base), Some(presented)) => base.same_image(presented),
                _ => false,
            };
            if prepared.epoch == worker.epoch() && prepared.tab == tab && base_matches {
                let upload = prepared.upload?;
                if upload.verified_damage {
                    self.verified_damage_frames += 1;
                }
                let same_size = self.cached_frame.as_ref().is_some_and(|base| {
                    base.width() == prepared.frame.width()
                        && base.height() == prepared.frame.height()
                });
                for patch in upload.patches {
                    let bytes = patch.image.size[0] * patch.image.size[1] * 4;
                    let image = egui::ImageData::Color(patch.image);
                    if let Some(texture) = &mut self.texture {
                        if same_size {
                            texture.set_partial(
                                patch.position,
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                        } else {
                            texture.set(image, egui::TextureOptions::LINEAR);
                        }
                    } else {
                        self.texture = Some(ctx.load_texture(
                            "servo-compositor",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                    self.uploads += 1;
                    self.uploaded_bytes += bytes as u64;
                }
                self.cached_key = Some((
                    tab,
                    prepared.frame.revision(),
                    prepared.frame.width(),
                    prepared.frame.height(),
                ));
                self.cached_frame = Some(prepared.frame);
            } else {
                // A newer image may have reached the texture while this job
                // scanned its predecessor. Rebase the newest request instead
                // of applying damage against pixels that are no longer shown.
                self.submitted = None;
            }
        }
        if self
            .cached_frame
            .as_ref()
            .is_some_and(|cached| cached.same_image(frame))
        {
            return Ok(());
        }
        if !self
            .submitted
            .as_ref()
            .is_some_and(|(last_tab, last)| *last_tab == tab && last.same_image(frame))
        {
            worker.submit_generation(
                tab,
                self.generation,
                self.cached_frame.clone(),
                frame.clone(),
            );
            self.submitted = Some((tab, frame.clone()));
        }
        Ok(())
    }

    fn interact(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        response: egui::Response,
        available: egui::Vec2,
        frame_size: [u32; 2],
        pixels_presented: bool,
    ) -> LiveInteraction {
        if self.input_blocked {
            self.scrollbar.layout(rect, false);
            // A dismissing click and keyboard events must remain owned by the
            // panel for this entire frame, even after the panel disappears.
            ui.memory_mut(|memory| memory.surrender_focus(response.id));
            return LiveInteraction {
                width: available.x as u32,
                height: available.y as u32,
                inputs: Vec::new(),
                zoom_steps: 0,
                error: None,
            };
        }
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        let mut inputs = Vec::new();
        let mut error = None;
        let mut zoom_steps: i16 = 0;
        let viewport_matches = frame_size == [available.x as u32, available.y as u32];
        let viewport_ready = pixels_presented && viewport_matches;
        // The first upload can finish later in this same pass. Paint the
        // overlay with it, but wait for presentation before accepting clicks.
        let scroll_bounds = if self.scrollbar.metrics.is_some() && viewport_matches {
            crate::window_chrome::scrollbar_bounds(ui.ctx(), rect)
        } else {
            rect
        };
        self.scrollbar.layout(scroll_bounds, viewport_matches);
        let accepts_pointer = |position: egui::Pos2| {
            viewport_ready
                && ui.is_enabled()
                && rect.intersect(ui.clip_rect()).contains(position)
                && ui
                    .ctx()
                    .layer_id_at(position)
                    .is_none_or(|layer| layer == ui.layer_id())
        };
        if self.buttons != 0 && !viewport_ready {
            inputs.extend(self.release_inputs());
        }
        if self.focused && (!response.has_focus() || !ui.input(|input| input.focused)) {
            self.focused = false;
            inputs.extend(self.release_inputs());
            inputs.push(PageInput::Focus { focused: false });
        }
        let (events, modifiers_now) =
            ui.input(|input| (page_events(&input.events), input.modifiers));
        let mut consumed_text = vec![false; events.len()];
        for (index, event) in events.iter().cloned().enumerate() {
            if self.buttons == 0 && self.scrollbar.consume(&event, accepts_pointer, &mut inputs) {
                if std::mem::take(&mut self.pointer_inside) {
                    inputs.push(PageInput::PointerLeave);
                }
                continue;
            }
            match event {
                Event::PointerMoved(position)
                    if valid_position(position)
                        && (accepts_pointer(position) || self.buttons != 0) =>
                {
                    let point = position - rect.min;
                    self.pointer_inside = accepts_pointer(position);
                    inputs.push(mouse_input(
                        point.x,
                        point.y,
                        PointerAction::Move,
                        MouseButton::Primary,
                        input_modifiers(modifiers_now),
                    ));
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if valid_position(pos)
                    && ((pressed && accepts_pointer(pos))
                        || (!pressed && self.buttons & mouse_button(button).mask() != 0)) =>
                {
                    let point = pos - rect.min;
                    let button = mouse_button(button);
                    if pressed {
                        self.finish_composition(&mut inputs);
                        self.buttons |= button.mask();
                        self.pointer_inside = true;
                        response.request_focus();
                        if !self.focused {
                            self.focused = true;
                            inputs.push(PageInput::Focus { focused: true });
                        }
                    } else {
                        self.buttons &= !button.mask();
                    }
                    inputs.push(mouse_input(
                        point.x,
                        point.y,
                        if pressed {
                            PointerAction::Down
                        } else {
                            PointerAction::Up
                        },
                        button,
                        input_modifiers(modifiers),
                    ));
                    if !pressed && self.buttons == 0 && !accepts_pointer(pos) {
                        self.pointer_inside = false;
                        inputs.push(PageInput::PointerLeave);
                    }
                }
                // Touch release and leaving a Wayland surface can both send
                // PointerGone. Neither transfers keyboard focus to a new owner.
                Event::PointerGone => inputs.extend(self.release_pointer_inputs()),
                Event::WindowFocused(true) if response.has_focus() && !self.focused => {
                    self.focused = true;
                    inputs.push(PageInput::Focus { focused: true });
                }
                Event::WindowFocused(false) => {
                    inputs.extend(self.release_inputs());
                    if self.focused {
                        self.focused = false;
                        inputs.push(PageInput::Focus { focused: false });
                    }
                }
                Event::PointerMoved(_) if self.pointer_inside && self.buttons == 0 => {
                    self.pointer_inside = false;
                    inputs.push(PageInput::PointerLeave);
                }
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } if response.hovered() && viewport_ready => {
                    if !delta.is_finite() {
                        continue;
                    }
                    if (modifiers.command || modifiers.ctrl || modifiers.mac_cmd)
                        && !modifiers.alt
                        && !modifiers.shift
                    {
                        if self.buttons == 0 && ui.input(|input| input.focused) {
                            let steps = self.wheel_zoom.steps(unit, delta.y, ui.input(|i| i.time));
                            zoom_steps = zoom_steps.saturating_add(steps);
                        }
                        continue;
                    }
                    self.wheel_zoom = Default::default();
                    // A device reporting its own horizontal axis has already
                    // chosen the direction. Only remap purely vertical events.
                    let delta = if modifiers.shift_only() && delta.x == 0. {
                        egui::vec2(delta.y, 0.)
                    } else {
                        delta
                    };
                    let point = ui
                        .input(|input| input.pointer.hover_pos())
                        .unwrap_or(rect.center())
                        - rect.min;
                    let scale = match unit {
                        egui::MouseWheelUnit::Point => egui::vec2(1.0, 1.0),
                        egui::MouseWheelUnit::Line => egui::vec2(32.0, 32.0),
                        egui::MouseWheelUnit::Page => available,
                    };
                    inputs.push(PageInput::Wheel {
                        x: point.x,
                        y: point.y,
                        dx: -delta.x * scale.x,
                        dy: -delta.y * scale.y,
                        // Precision touchpads already supply a continuous stream.
                        // Preserve the original pixels for DOM wheel handlers.
                        smooth: unit == egui::MouseWheelUnit::Line
                            && (delta.x == 0.0 || delta.y == 0.0)
                            && delta.x.fract() == 0.0
                            && delta.y.fract() == 0.0
                            && !crate::theme::reduced_motion(ui.ctx())
                            && !crate::theme::performance_mode(ui.ctx()),
                    });
                }
                Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } if self.focused && response.has_focus() => {
                    if let Some(mut name) = key_value(key, modifiers) {
                        // Native keyboard events insert their character once.
                        // Pair egui's accompanying Text event so it is not sent
                        // a second time; retain the actual keyboard-layout text.
                        if pressed
                            && dom_key(key).is_none()
                            && !modifiers.ctrl
                            && !modifiers.mac_cmd
                            && !modifiers.alt
                        {
                            if let Some((text_index, text)) = events
                                .iter()
                                .enumerate()
                                .skip(index + 1)
                                .take_while(|(_, event)| {
                                    !matches!(event, Event::Key { pressed: true, .. })
                                })
                                .find_map(|(text_index, event)| match event {
                                    Event::Text(text)
                                        if !consumed_text[text_index] && !text.is_empty() =>
                                    {
                                        Some((text_index, text))
                                    }
                                    _ => None,
                                })
                            {
                                if text.len() <= 128 {
                                    name = text.clone();
                                    consumed_text[text_index] = true;
                                } else {
                                    name = "Unidentified".into();
                                }
                            }
                        }
                        if pressed {
                            if let Some((_, old)) =
                                self.keys.iter_mut().find(|(old, _)| *old == key)
                            {
                                *old = name.clone();
                            } else {
                                self.keys.push((key, name.clone()));
                            }
                        } else if let Some(position) =
                            self.keys.iter().position(|(old, _)| *old == key)
                        {
                            name = self.keys.remove(position).1;
                        } else {
                            // Chrome consumed the press, or the document changed.
                            // The page must not receive an orphan key release.
                            continue;
                        }
                        inputs.push(key_input(name, pressed, repeat, input_modifiers(modifiers)));
                    }
                }
                Event::Text(text)
                    if self.focused && response.has_focus() && !consumed_text[index] =>
                {
                    append_text(&mut inputs, &mut error, text);
                }
                Event::Copy | Event::Cut if self.focused && response.has_focus() => {
                    inputs.push(PageInput::Tool(genez_domain::interaction::Action::Copy {
                        request: 0,
                        cut: matches!(event, Event::Cut),
                    }));
                }
                Event::Ime(ime) if self.focused && response.has_focus() => {
                    self.ime(ime, &mut inputs, &mut error);
                }
                Event::Paste(text) if self.focused && response.has_focus() => {
                    append_text(&mut inputs, &mut error, text);
                }
                _ => {}
            }
        }
        if self.focused && response.has_focus() && viewport_ready {
            let position = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|p| rect.contains(*p))
                .unwrap_or(rect.center());
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    rect,
                    cursor_rect: egui::Rect::from_center_size(position, egui::vec2(2., 16.)),
                })
            });
        }
        let hover = ui
            .input(|input| input.pointer.hover_pos())
            .filter(|pos| accepts_pointer(*pos));
        if let Some(icon) = self.scrollbar.cursor(hover.filter(|_| self.buttons == 0)) {
            ui.ctx().set_cursor_icon(icon);
        } else if hover.is_some() {
            ui.ctx().set_cursor_icon(cursor_icon(self.cursor));
        }
        LiveInteraction {
            width: available.x as u32,
            height: available.y as u32,
            inputs,
            zoom_steps: zoom_steps.clamp(-5, 5),
            error,
        }
    }
}

fn ime_input(phase: genez_domain::interaction::Composition, text: String) -> PageInput {
    PageInput::Tool(genez_domain::interaction::Action::Ime { phase, text })
}

/// Only the last absolute pointer position in a contiguous burst can reach
/// the page during a repaint. Button, wheel, leave and keyboard events are
/// ordering barriers. Raw relative motion is not forwarded to Servo.
fn page_events(events: &[Event]) -> Vec<Event> {
    let mut result = Vec::with_capacity(events.len().min(16));
    for event in events {
        match event {
            Event::MouseMoved(_) => continue,
            Event::PointerMoved(position) if valid_position(*position) => {
                if let Some(Event::PointerMoved(last)) = result.last_mut() {
                    if valid_position(*last) {
                        *last = *position;
                        continue;
                    }
                }
            }
            _ => {}
        }
        result.push(event.clone());
    }
    result
}

fn valid_position(position: egui::Pos2) -> bool {
    position.x.is_finite()
        && position.y.is_finite()
        && position.x.abs() <= 1_000_000.0
        && position.y.abs() <= 1_000_000.0
}
fn input_modifiers(value: egui::Modifiers) -> InputModifiers {
    InputModifiers {
        ctrl: value.ctrl,
        alt: value.alt,
        shift: value.shift,
        meta: value.mac_cmd,
    }
}
fn mouse_button(button: PointerButton) -> MouseButton {
    match button {
        PointerButton::Primary => MouseButton::Primary,
        PointerButton::Secondary => MouseButton::Secondary,
        PointerButton::Middle => MouseButton::Middle,
        PointerButton::Extra1 => MouseButton::Back,
        PointerButton::Extra2 => MouseButton::Forward,
    }
}
fn mouse_input(
    x: f32,
    y: f32,
    action: PointerAction,
    button: MouseButton,
    modifiers: InputModifiers,
) -> PageInput {
    if button == MouseButton::Primary && modifiers == InputModifiers::default() {
        PageInput::Pointer { x, y, action }
    } else {
        PageInput::Mouse {
            x,
            y,
            action,
            button,
            modifiers,
        }
    }
}
fn key_input(key: String, down: bool, repeat: bool, modifiers: InputModifiers) -> PageInput {
    if modifiers == InputModifiers::default() && !repeat {
        PageInput::Key { key, down }
    } else {
        PageInput::KeyWithModifiers {
            key,
            down,
            repeat,
            modifiers,
        }
    }
}
fn append_text(inputs: &mut Vec<PageInput>, error: &mut Option<String>, text: String) {
    if text.len() > 8192 || text.chars().count() > 4096 {
        *error = Some("La saisie est limitée à 4 096 caractères et 8 Kio par envoi.".into());
    } else if !text.is_empty() {
        inputs.push(PageInput::Text { text });
    }
}
fn key_value(key: Key, modifiers: egui::Modifiers) -> Option<String> {
    if let Some(name) = dom_key(key) {
        return Some(name.into());
    }
    if key == Key::Space {
        return Some(" ".into());
    }
    let name = key.name();
    if name.chars().count() == 1 {
        return Some(if modifiers.shift {
            name.to_uppercase()
        } else {
            name.to_lowercase()
        });
    }
    if name.strip_prefix('F').is_some_and(|number| {
        number
            .parse::<u8>()
            .is_ok_and(|value| (1..=35).contains(&value))
    }) {
        return Some(name.into());
    }
    None
}
fn cursor_icon(cursor: PageCursor) -> egui::CursorIcon {
    match cursor {
        PageCursor::Default => egui::CursorIcon::Default,
        PageCursor::None => egui::CursorIcon::None,
        PageCursor::Pointer => egui::CursorIcon::PointingHand,
        PageCursor::ContextMenu => egui::CursorIcon::ContextMenu,
        PageCursor::Help => egui::CursorIcon::Help,
        PageCursor::Progress => egui::CursorIcon::Progress,
        PageCursor::Wait => egui::CursorIcon::Wait,
        PageCursor::Cell => egui::CursorIcon::Cell,
        PageCursor::Crosshair => egui::CursorIcon::Crosshair,
        PageCursor::Text => egui::CursorIcon::Text,
        PageCursor::VerticalText => egui::CursorIcon::VerticalText,
        PageCursor::Alias => egui::CursorIcon::Alias,
        PageCursor::Copy => egui::CursorIcon::Copy,
        PageCursor::Move => egui::CursorIcon::Move,
        PageCursor::NoDrop => egui::CursorIcon::NoDrop,
        PageCursor::NotAllowed => egui::CursorIcon::NotAllowed,
        PageCursor::Grab => egui::CursorIcon::Grab,
        PageCursor::Grabbing => egui::CursorIcon::Grabbing,
        PageCursor::EResize => egui::CursorIcon::ResizeEast,
        PageCursor::NResize => egui::CursorIcon::ResizeNorth,
        PageCursor::NeResize => egui::CursorIcon::ResizeNorthEast,
        PageCursor::NwResize => egui::CursorIcon::ResizeNorthWest,
        PageCursor::SResize => egui::CursorIcon::ResizeSouth,
        PageCursor::SeResize => egui::CursorIcon::ResizeSouthEast,
        PageCursor::SwResize => egui::CursorIcon::ResizeSouthWest,
        PageCursor::WResize => egui::CursorIcon::ResizeWest,
        PageCursor::EwResize => egui::CursorIcon::ResizeHorizontal,
        PageCursor::NsResize => egui::CursorIcon::ResizeVertical,
        PageCursor::NeswResize => egui::CursorIcon::ResizeNeSw,
        PageCursor::NwseResize => egui::CursorIcon::ResizeNwSe,
        PageCursor::ColResize => egui::CursorIcon::ResizeColumn,
        PageCursor::RowResize => egui::CursorIcon::ResizeRow,
        PageCursor::AllScroll => egui::CursorIcon::AllScroll,
        PageCursor::ZoomIn => egui::CursorIcon::ZoomIn,
        PageCursor::ZoomOut => egui::CursorIcon::ZoomOut,
    }
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
struct FrameDamage {
    position: [usize; 2],
    size: [usize; 2],
}

/// Find exact damage without a second pixel buffer. Slice comparisons take the
/// fast contiguous path. Horizontal bounds only expand: unchanged row prefixes
/// and suffixes never need per-pixel conversion or scanning again.
#[cfg(test)]
fn frame_damage(previous: &PageFrame, next: &PageFrame) -> Option<FrameDamage> {
    let width = next.width as usize;
    let stride = width * 4;
    let mut rows = previous
        .rgba
        .chunks_exact(stride)
        .zip(next.rgba.chunks_exact(stride));
    let top = rows.position(|(old, new)| old != new)?;
    let remaining = rows.len();
    let bottom = rows
        .rposition(|(old, new)| old != new)
        .map_or(top, |row| top + 1 + row);
    debug_assert!(bottom <= top + remaining);

    let mut left = width;
    let mut right = 0;
    for row in top..=bottom {
        let old = &previous.rgba[row * stride..(row + 1) * stride];
        let new = &next.rgba[row * stride..(row + 1) * stride];
        if left > 0 && old[..left * 4] != new[..left * 4] {
            left = old[..left * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new[..left * 4].as_chunks::<4>().0.iter())
                .position(|(old, new)| old != new)
                .expect("different prefixes contain a changed pixel");
        }
        if right < width && old[right * 4..] != new[right * 4..] {
            right += old[right * 4..]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new[right * 4..].as_chunks::<4>().0.iter())
                .rposition(|(old, new)| old != new)
                .expect("different suffixes contain a changed pixel")
                + 1;
        }
        if left == 0 && right == width {
            break;
        }
    }
    Some(FrameDamage {
        position: [left, top],
        size: [right - left, bottom - top + 1],
    })
}

fn dom_key(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::ArrowDown => "ArrowDown",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        Key::ArrowUp => "ArrowUp",
        Key::Escape => "Escape",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Enter => "Enter",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(revision: u64) -> Arc<PageFrame> {
        Arc::new(PageFrame {
            damage: None,
            width: 800,
            height: 600,
            rgba: vec![255; 800 * 600 * 4],
            revision,
        })
    }

    fn draw(
        ctx: &egui::Context,
        renderer: &mut LiveRenderer,
        frame: &Arc<PageFrame>,
        events: Vec<Event>,
    ) -> LiveInteraction {
        draw_output(ctx, renderer, frame, events).0
    }

    fn draw_output(
        ctx: &egui::Context,
        renderer: &mut LiveRenderer,
        frame: &Arc<PageFrame>,
        events: Vec<Event>,
    ) -> (LiveInteraction, egui::FullOutput) {
        draw_output_for_tab(ctx, renderer, frame, 1, events)
    }

    fn draw_output_for_tab(
        ctx: &egui::Context,
        renderer: &mut LiveRenderer,
        frame: &Arc<PageFrame>,
        tab: u64,
        events: Vec<Event>,
    ) -> (LiveInteraction, egui::FullOutput) {
        draw_output_sized(ctx, renderer, frame, tab, events, egui::vec2(800.0, 600.0))
    }

    fn draw_output_sized(
        ctx: &egui::Context,
        renderer: &mut LiveRenderer,
        frame: &Arc<PageFrame>,
        tab: u64,
        events: Vec<Event>,
        size: egui::Vec2,
    ) -> (LiveInteraction, egui::FullOutput) {
        let mut interaction = None;
        let mut events = Some(events);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut accumulated: Option<egui::FullOutput> = None;
        loop {
            let output = ctx.run(
                egui::RawInput {
                    max_texture_side: Some(4096),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events: events.take().unwrap_or_default(),
                    focused: true,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let current = renderer.show(ui, tab, frame).unwrap();
                            if interaction.is_none() {
                                interaction = Some(current);
                            }
                        });
                },
            );
            if let Some(accumulated) = &mut accumulated {
                accumulated.append(output);
            } else {
                accumulated = Some(output);
            }
            if renderer
                .cached_frame
                .as_ref()
                .and_then(PageSurface::cpu)
                .is_some_and(|presented| Arc::ptr_eq(presented, frame))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "The real asynchronous frame preparation must finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        (interaction.unwrap(), accumulated.unwrap())
    }

    fn pointer(pressed: bool, x: f32, y: f32) -> Event {
        Event::PointerButton {
            pos: egui::pos2(x, y),
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn first_frame_has_a_rounded_thumb_and_tab_switching_does_not_transfer_it() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        renderer.set_document(
            1,
            1,
            Some(genez_domain::interaction::RootScroll {
                position: 0.,
                visible: 0.25,
            }),
        );
        let has_thumb = |output: &egui::FullOutput| {
            output.shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Rect(r)
                if r.rect.width()==6. && r.rect.height()>32. && r.corner_radius.nw>=3 && r.corner_radius.se>=3))
        };
        let (_, first) = draw_output_for_tab(&ctx, &mut renderer, &page, 1, vec![]);
        assert!(has_thumb(&first));
        let (_, second) = draw_output_for_tab(&ctx, &mut renderer, &page, 2, vec![]);
        assert!(!has_thumb(&second));
    }

    #[test]
    fn root_scrollbar_drag_is_exclusive_clamped_and_cancelled_with_the_document() {
        use genez_domain::interaction::RootScroll;
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        renderer.set_document(
            1,
            1,
            Some(RootScroll {
                position: 0.,
                visible: 0.25,
            }),
        );
        draw(&ctx, &mut renderer, &page, vec![]);
        let hover = Event::PointerMoved(egui::pos2(786., 42.));
        let (press, output) = draw_output(
            &ctx,
            &mut renderer,
            &page,
            vec![hover, pointer(true, 786., 42.)],
        );
        assert!(press.inputs.is_empty());
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Grabbing
        );
        let drag = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![Event::PointerMoved(egui::pos2(310., 300.))],
        );
        assert!(
            matches!(drag.inputs.as_slice(), [PageInput::SeekRoot { position }] if (0.5..0.7).contains(position))
        );
        let drag = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![Event::PointerMoved(egui::pos2(10., 900.))],
        );
        assert!(matches!(
            drag.inputs.as_slice(),
            [PageInput::SeekRoot { position: 1.0 }]
        ));
        let up = draw(&ctx, &mut renderer, &page, vec![pointer(false, 10., 900.)]);
        assert!(up.inputs.is_empty());
        let down = draw(&ctx, &mut renderer, &page, vec![pointer(true, 786., 420.)]);
        assert!(matches!(
            down.inputs.as_slice(),
            [PageInput::SeekRoot { .. }]
        ));
        renderer.set_document(1, 2, None);
        assert!(renderer.presented_surface().is_none());
        let up = draw(&ctx, &mut renderer, &page, vec![pointer(false, 786., 420.)]);
        assert!(up.inputs.is_empty());
        let press = draw(&ctx, &mut renderer, &page, vec![pointer(true, 786., 420.)]);
        assert!(press.inputs.iter().any(|e| matches!(
            e,
            PageInput::Pointer {
                action: PointerAction::Down,
                ..
            }
        )));
    }

    #[test]
    fn root_scrollbar_does_not_take_a_web_drag_or_a_panel_press() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        renderer.set_document(
            1,
            1,
            Some(genez_domain::interaction::RootScroll {
                position: 0.,
                visible: 0.25,
            }),
        );
        draw(&ctx, &mut renderer, &page, vec![]);
        draw(&ctx, &mut renderer, &page, vec![pointer(true, 320., 42.)]);
        let release = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![
                Event::PointerMoved(egui::pos2(786., 420.)),
                pointer(false, 786., 420.),
            ],
        );
        assert!(release.inputs.iter().any(|e| matches!(
            e,
            PageInput::Pointer {
                action: PointerAction::Up,
                ..
            }
        )));
        assert!(!release
            .inputs
            .iter()
            .any(|e| matches!(e, PageInput::SeekRoot { .. })));
        renderer.set_input_blocked(true);
        assert!(
            draw(&ctx, &mut renderer, &page, vec![pointer(true, 786., 420.)])
                .inputs
                .is_empty()
        );
    }

    #[test]
    fn ime_disabled_neither_dismisses_the_editor_nor_drops_following_keys() {
        use egui::{
            Event::Ime,
            ImeEvent::{Commit, Disabled, Enabled, Preedit},
        };
        use genez_domain::interaction::{Action, Composition};
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        draw(&ctx, &mut renderer, &page, vec![]);
        draw(
            &ctx,
            &mut renderer,
            &page,
            vec![pointer(true, 42., 42.), pointer(false, 42., 42.)],
        );
        let typed = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![
                Ime(Disabled),
                Ime(Enabled),
                Ime(Preedit("e".into())),
                Ime(Commit("é".into())),
                Ime(Disabled),
                Event::Text("x".into()),
            ],
        );
        assert!(matches!(typed.inputs.as_slice(),[
            PageInput::Tool(Action::Ime{phase:Composition::Start,..}),
            PageInput::Tool(Action::Ime{phase:Composition::Update,..}),
            PageInput::Tool(Action::Ime{phase:Composition::End,text:accent}),
            PageInput::Text{text},
        ] if accent=="é" && text=="x"));
        let cancelled = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![Ime(Preedit("e".into())), Ime(Disabled), Ime(Disabled)],
        );
        assert!(matches!(cancelled.inputs.as_slice(),[
            PageInput::Tool(Action::Ime{phase:Composition::Start,..}),
            PageInput::Tool(Action::Ime{phase:Composition::Update,..}),
            PageInput::Tool(Action::Ime{phase:Composition::End,text}),
        ] if text.is_empty()));
    }

    #[test]
    fn secondary_middle_and_extra_buttons_keep_their_identity_and_capture_release() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        draw(&ctx, &mut renderer, &page, Vec::new());
        for (native, expected) in [
            (PointerButton::Secondary, MouseButton::Secondary),
            (PointerButton::Middle, MouseButton::Middle),
            (PointerButton::Extra1, MouseButton::Back),
            (PointerButton::Extra2, MouseButton::Forward),
        ] {
            let modifiers = egui::Modifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            };
            let down = draw(
                &ctx,
                &mut renderer,
                &page,
                vec![Event::PointerButton {
                    pos: egui::pos2(40.0, 50.0),
                    button: native,
                    pressed: true,
                    modifiers,
                }],
            );
            assert!(down.inputs.iter().any(|input| matches!(input,
                PageInput::Mouse { button, action: PointerAction::Down, modifiers, .. }
                    if *button == expected && modifiers.ctrl && modifiers.shift)));
            let up = draw(
                &ctx,
                &mut renderer,
                &page,
                vec![Event::PointerButton {
                    pos: egui::pos2(850.0, 50.0),
                    button: native,
                    pressed: false,
                    modifiers,
                }],
            );
            assert!(up.inputs.iter().any(|input| matches!(input,
                PageInput::Mouse { button, x: 850.0, action: PointerAction::Up, .. }
                    if *button == expected)));
            assert!(up
                .inputs
                .iter()
                .any(|input| matches!(input, PageInput::PointerLeave)));
        }
        assert!(renderer.release_inputs().is_empty());
    }

    #[test]
    fn losing_the_pointer_releases_every_held_button_once() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        draw(&ctx, &mut renderer, &page, Vec::new());
        let held = [
            PointerButton::Primary,
            PointerButton::Secondary,
            PointerButton::Middle,
        ];
        draw(
            &ctx,
            &mut renderer,
            &page,
            held.into_iter()
                .map(|button| Event::PointerButton {
                    pos: egui::pos2(40.0, 50.0),
                    button,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                })
                .collect(),
        );
        let lost = draw(&ctx, &mut renderer, &page, vec![Event::PointerGone]);
        assert_eq!(
            lost.inputs
                .iter()
                .filter(|input| matches!(
                    input,
                    PageInput::Pointer {
                        action: PointerAction::Up,
                        ..
                    } | PageInput::Mouse {
                        action: PointerAction::Up,
                        ..
                    }
                ))
                .count(),
            3
        );
        assert!(lost
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::PointerLeave)));
        assert!(!lost
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { .. })));
        let typed = draw(&ctx, &mut renderer, &page, vec![Event::Text("é".into())]);
        assert!(typed
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Text { text } if text == "é")));
        let blurred = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![Event::WindowFocused(false)],
        );
        assert!(blurred
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { focused: false })));
        assert!(renderer.release_inputs().is_empty());
    }

    #[test]
    fn css_cursor_is_mapped_only_while_the_page_owns_hover() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        draw(&ctx, &mut renderer, &page, Vec::new());
        for (cursor, expected) in [
            (PageCursor::Pointer, egui::CursorIcon::PointingHand),
            (PageCursor::Text, egui::CursorIcon::Text),
            (PageCursor::NwseResize, egui::CursorIcon::ResizeNwSe),
            (PageCursor::Grabbing, egui::CursorIcon::Grabbing),
            (PageCursor::None, egui::CursorIcon::None),
        ] {
            renderer.set_cursor(cursor);
            let (_, output) = draw_output(
                &ctx,
                &mut renderer,
                &page,
                vec![Event::PointerMoved(egui::pos2(40.0, 50.0))],
            );
            assert_eq!(output.platform_output.cursor_icon, expected);
        }
        renderer.set_input_blocked(true);
        ctx.set_cursor_icon(egui::CursorIcon::Default);
        let (_, output) = draw_output(&ctx, &mut renderer, &page, Vec::new());
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Default
        );
    }

    #[test]
    fn keyboard_layout_text_is_inserted_once_with_real_keyup_and_repeat_modifiers() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let page = frame(1);
        draw(&ctx, &mut renderer, &page, Vec::new());
        draw(&ctx, &mut renderer, &page, vec![pointer(true, 40.0, 50.0)]);
        let typed = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![
                Event::Key {
                    key: Key::E,
                    physical_key: Some(Key::E),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                Event::Text("é".into()),
            ],
        );
        assert_eq!(
            typed
                .inputs
                .iter()
                .filter(|input| matches!(input,
            PageInput::Key { key, down: true } if key == "é"))
                .count(),
            1
        );
        assert!(!typed
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Text { .. })));
        let released = draw(
            &ctx,
            &mut renderer,
            &page,
            vec![Event::Key {
                key: Key::E,
                physical_key: Some(Key::E),
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(released.inputs.iter().any(|input| matches!(input,
            PageInput::Key { key, down: false } if key == "é")));
        let modified_key = |repeat| Event::Key {
            key: Key::ArrowLeft,
            physical_key: Some(Key::ArrowLeft),
            pressed: true,
            repeat,
            modifiers: egui::Modifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            },
        };
        // egui derives repeat from its held-key set, overriding RawInput's
        // supplied flag. Exercise a real initial press, then a held repeat.
        let first = draw(&ctx, &mut renderer, &page, vec![modified_key(false)]);
        assert!(first.inputs.iter().any(|input| matches!(input,
            PageInput::KeyWithModifiers { repeat: false, modifiers, .. }
                if modifiers.ctrl && modifiers.shift)));
        let modified = draw(&ctx, &mut renderer, &page, vec![modified_key(true)]);
        assert!(modified.inputs.iter().any(|input| matches!(input,
            PageInput::KeyWithModifiers { repeat: true, modifiers, .. }
                if modifiers.ctrl && modifiers.shift)));
    }

    #[test]
    fn motion_coalescing_preserves_both_sides_of_a_click_and_leave() {
        let at = |x| Event::PointerMoved(egui::pos2(x, 10.));
        let input = [
            at(1.),
            Event::MouseMoved(egui::vec2(4., 0.)),
            at(5.),
            pointer(true, 5., 10.),
            at(6.),
            at(7.),
            pointer(false, 7., 10.),
            Event::PointerGone,
            at(9.),
        ];
        assert_eq!(
            page_events(&input),
            [
                at(5.),
                pointer(true, 5., 10.),
                at(7.),
                pointer(false, 7., 10.),
                Event::PointerGone,
                at(9.)
            ]
        );
    }

    #[test]
    fn malformed_pointer_positions_are_rejected_before_dispatch() {
        assert!(valid_position(egui::pos2(0.0, 0.0)));
        assert!(valid_position(egui::pos2(-1.0, 1_000_000.0)));
        for coordinate in [f32::NAN, f32::INFINITY, 1_000_001.0] {
            assert!(!valid_position(egui::pos2(coordinate, 50.0)));
            assert!(!valid_position(egui::pos2(50.0, coordinate)));
        }
    }

    #[test]
    fn stale_resize_frame_cannot_click_a_different_dom_position() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let stale = Arc::new(PageFrame {
            damage: None,
            width: 640,
            height: 480,
            rgba: vec![255; 640 * 480 * 4],
            revision: 1,
        });
        draw(&ctx, &mut renderer, &stale, Vec::new());
        let blocked = draw(&ctx, &mut renderer, &stale, vec![pointer(true, 40.0, 50.0)]);
        assert!(!blocked.inputs.iter().any(|input| matches!(
            input,
            PageInput::Pointer {
                action: PointerAction::Down,
                ..
            }
        )));
        let ready = frame(2);
        draw(
            &ctx,
            &mut renderer,
            &ready,
            vec![pointer(false, 40.0, 50.0)],
        );
        let clicked = draw(&ctx, &mut renderer, &ready, vec![pointer(true, 40.0, 50.0)]);
        assert!(clicked.inputs.iter().any(|input| matches!(
            input,
            PageInput::Pointer {
                x: 40.0,
                y: 50.0,
                action: PointerAction::Down
            }
        )));
        assert!(clicked
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { focused: true })));
    }

    #[test]
    fn pointer_departure_clears_hover_and_focus_transfer_blurs_the_page() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                Event::PointerMoved(egui::pos2(40.0, 50.0)),
                pointer(true, 40.0, 50.0),
            ],
        );
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![pointer(false, 40.0, 50.0)],
        );
        let left = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::PointerMoved(egui::pos2(-5.0, 50.0))],
        );
        assert!(left
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::PointerLeave)));
        let focused = ctx.memory(|memory| memory.focused()).unwrap();
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
        let blurred = draw(&ctx, &mut renderer, &frame, Vec::new());
        assert!(blurred
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { focused: false })));
        assert!(!renderer.release_focus());
    }

    #[test]
    fn foreground_controls_do_not_forward_clicks_through_to_the_page() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        let mut last = None;
        for events in [Vec::new(), Vec::new(), vec![pointer(true, 40.0, 50.0)]] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::Area::new(egui::Id::new("foreground-controls"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(egui::pos2(10.0, 10.0))
                        .show(ctx, |ui| {
                            ui.add_sized([100.0, 100.0], egui::Button::new("Menu"));
                        });
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            last = Some(renderer.show(ui, 1, &frame).unwrap());
                        });
                },
            );
        }
        assert!(!last.unwrap().inputs.iter().any(|input| matches!(
            input,
            PageInput::Pointer {
                action: PointerAction::Down,
                ..
            }
        )));
    }

    #[test]
    fn browser_panel_blocks_dismissal_clicks_and_typing_without_changing_the_page() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        let (focused, before) =
            draw_output(&ctx, &mut renderer, &frame, vec![pointer(true, 40.0, 50.0)]);
        assert!(focused
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { focused: true })));
        // The application sends the corresponding Up/Focus(false) before
        // opening its panel. Retain egui focus here to exercise its release.
        assert!(renderer.release_pointer());
        assert!(renderer.release_focus());
        let texture = renderer.texture.as_ref().unwrap().id();
        let uploads = renderer.upload_count();
        let uploaded_bytes = renderer.uploaded_bytes();
        let page_mesh = |output: egui::FullOutput| {
            ctx.tessellate(output.shapes, output.pixels_per_point)
                .into_iter()
                .find_map(|primitive| match primitive.primitive {
                    egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == texture => Some((
                        primitive.clip_rect,
                        mesh.indices,
                        mesh.vertices
                            .into_iter()
                            .map(|vertex| (vertex.pos, vertex.uv, vertex.color))
                            .collect::<Vec<_>>(),
                    )),
                    _ => None,
                })
                .expect("The page image remains present")
        };
        let original_mesh = page_mesh(before);

        renderer.set_input_blocked(true);
        let (blocked, output) = draw_output(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                pointer(false, 40.0, 50.0),
                Event::PointerMoved(egui::pos2(200.0, 150.0)),
                pointer(true, 200.0, 150.0),
                pointer(false, 200.0, 150.0),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -120.0),
                    modifiers: egui::Modifiers::NONE,
                },
                Event::Key {
                    key: Key::A,
                    physical_key: Some(Key::A),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                Event::Text("private panel query".into()),
                Event::Paste("x".repeat(9000)),
            ],
        );
        assert!(blocked.inputs.is_empty());
        assert!(blocked.error.is_none());
        assert_eq!((blocked.width, blocked.height), (800, 600));
        assert_eq!(renderer.upload_count(), uploads);
        assert_eq!(renderer.uploaded_bytes(), uploaded_bytes);
        assert_eq!(renderer.texture.as_ref().unwrap().id(), texture);
        assert!(Arc::ptr_eq(
            renderer
                .cached_frame
                .as_ref()
                .and_then(PageSurface::cpu)
                .unwrap(),
            &frame
        ));
        assert!(!output
            .textures_delta
            .set
            .iter()
            .any(|(id, _)| *id == texture));
        assert_eq!(page_mesh(output), original_mesh);
        assert!(ctx.memory(|memory| memory.focused()).is_none());

        renderer.set_input_blocked(false);
        let resumed = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![pointer(true, 200.0, 150.0)],
        );
        assert!(resumed.inputs.iter().any(|input| matches!(
            input,
            PageInput::Pointer {
                x: 200.0,
                y: 150.0,
                action: PointerAction::Down
            }
        )));
        assert!(resumed
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Focus { focused: true })));
    }

    #[test]
    fn redraw_reuses_texture_and_pointer_coordinates_remain_css_pixels() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let initial = frame(1);
        draw(&ctx, &mut renderer, &initial, Vec::new());
        let interaction = draw(
            &ctx,
            &mut renderer,
            &initial,
            vec![Event::PointerButton {
                pos: egui::pos2(40.0, 50.0),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(renderer.upload_count(), 1);
        assert_eq!((interaction.width, interaction.height), (800, 600));
        assert!(interaction.inputs.iter().any(|input| matches!(input,
            PageInput::Pointer { x, y, action: PointerAction::Down } if *x == 40.0 && *y == 50.0
        )));
        draw(&ctx, &mut renderer, &frame(2), Vec::new());
        assert_eq!(
            renderer.upload_count(),
            1,
            "identical pixels need no upload"
        );
    }

    #[test]
    fn caret_damage_uploads_only_the_changed_pixels_with_straight_alpha_preserved() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let initial = frame(1);
        draw(&ctx, &mut renderer, &initial, Vec::new());
        let before = renderer.uploaded_bytes();
        let mut rgba = initial.rgba.to_vec();
        let caret = [120, 80, 40, 128];
        for y in 30..50 {
            for x in 40..42 {
                let start = (y * 800 + x) * 4;
                rgba[start..start + 4].copy_from_slice(&caret);
            }
        }
        let changed = Arc::new(PageFrame {
            damage: None,
            width: 800,
            height: 600,
            rgba,
            revision: 2,
        });
        let (_, output) = draw_output(&ctx, &mut renderer, &changed, Vec::new());
        let texture = renderer.texture.as_ref().unwrap().id();
        let delta = &output
            .textures_delta
            .set
            .iter()
            .find(|(id, _)| *id == texture)
            .unwrap()
            .1;
        assert_eq!(delta.pos, Some([40, 30]));
        assert_eq!(delta.image.size(), [2, 20]);
        let egui::ImageData::Color(image) = &delta.image else {
            panic!("page textures contain RGBA colors");
        };
        assert!(image
            .pixels
            .iter()
            .all(|pixel| *pixel == egui::Color32::from_rgba_unmultiplied(120, 80, 40, 128)));
        assert_eq!(renderer.uploaded_bytes() - before, 160);
        assert_eq!(renderer.upload_count(), 2);
    }

    #[test]
    fn validated_host_damage_uploads_only_its_two_exact_pixels() {
        use genez_application::{PageDamage, PageRect};
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let initial = frame(1);
        draw_output(&ctx, &mut renderer, &initial, vec![]);
        let before = renderer.uploaded_bytes();
        let mut rgba = initial.rgba.clone();
        rgba[..4].copy_from_slice(&[20, 60, 100, 127]);
        let last = rgba.len() - 4;
        rgba[last..].copy_from_slice(&[100, 60, 20, 255]);
        let next = Arc::new(PageFrame {
            width: initial.width,
            height: initial.height,
            rgba,
            revision: 2,
            damage: Some(PageDamage {
                base_revision: 1,
                base: Arc::downgrade(&initial),
                rects: vec![
                    PageRect {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    },
                    PageRect {
                        x: 799,
                        y: 599,
                        width: 1,
                        height: 1,
                    },
                ],
            }),
        });
        let (_, output) = draw_output(&ctx, &mut renderer, &next, vec![]);
        let texture = renderer.texture_id().unwrap();
        let patches = output
            .textures_delta
            .set
            .iter()
            .filter(|(id, _)| *id == texture)
            .map(|(_, delta)| delta)
            .collect::<Vec<_>>();
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].pos, Some([0, 0]));
        assert_eq!(patches[1].pos, Some([799, 599]));
        assert!(patches.iter().all(|patch| patch.image.size() == [1, 1]));
        assert_eq!(renderer.uploaded_bytes() - before, 8);
    }

    #[test]
    fn other_tabs_and_replacement_generations_cannot_reuse_equal_revision_damage() {
        use genez_application::{PageDamage, PageRect};
        for tab in [1, 2] {
            let ctx = egui::Context::default();
            let mut renderer = LiveRenderer::default();
            let visible = frame(1);
            draw_output(&ctx, &mut renderer, &visible, vec![]);
            let other_base = Arc::new(PageFrame {
                width: 800,
                height: 600,
                rgba: [0, 0, 0, 255].repeat(800 * 600),
                revision: 1,
                damage: None,
            });
            let mut rgba = other_base.rgba.clone();
            rgba[..4].copy_from_slice(&[10, 20, 30, 255]);
            let next = Arc::new(PageFrame {
                width: 800,
                height: 600,
                rgba,
                revision: 2,
                damage: Some(PageDamage {
                    base_revision: 1,
                    base: Arc::downgrade(&other_base),
                    rects: vec![PageRect {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    }],
                }),
            });
            let (_, output) = draw_output_for_tab(&ctx, &mut renderer, &next, tab, vec![]);
            let texture = renderer.texture_id().unwrap();
            let (_, delta) = output
                .textures_delta
                .set
                .iter()
                .find(|(id, _)| *id == texture)
                .unwrap();
            assert_eq!(
                delta.image.size(),
                [800, 600],
                "An unrelated allocation must use the actual texture as predecessor"
            );
            let egui::ImageData::Color(image) = &delta.image else {
                panic!("Expected RGBA pixels")
            };
            assert_eq!(
                image.pixels,
                egui::ColorImage::from_rgba_unmultiplied([800, 600], &next.rgba).pixels
            );
        }
    }

    #[test]
    fn landscape_4k_and_portrait_viewports_remain_interactive_within_the_pixel_budget() {
        for (size, expected) in [
            (egui::vec2(3840.0, 2160.0), (3840, 2160)),
            (egui::vec2(1080.0, 3840.0), (1080, 3840)),
            (egui::vec2(4096.0, 4096.0), (4096, 2048)),
        ] {
            let ctx = egui::Context::default();
            let mut renderer = LiveRenderer::default();
            let frame = Arc::new(PageFrame {
                width: expected.0,
                height: expected.1,
                rgba: [10, 20, 30, 255].repeat(expected.0 as usize * expected.1 as usize),
                revision: 1,
                damage: None,
            });
            draw_output_sized(&ctx, &mut renderer, &frame, 1, vec![], size);
            let (interaction, _) = draw_output_sized(
                &ctx,
                &mut renderer,
                &frame,
                1,
                vec![pointer(true, 80.0, 48.0)],
                size,
            );
            assert_eq!((interaction.width, interaction.height), expected);
            assert!(interaction.inputs.iter().any(|input|matches!(input,PageInput::Pointer{x,y,action:PointerAction::Down} if *x==80.0 && *y==48.0)),"A valid high or portrait viewport must admit pointer input");
            assert_eq!(renderer.upload_count(), 1);
            assert_eq!(
                renderer.uploaded_bytes(),
                u64::from(expected.0) * u64::from(expected.1) * 4
            );
            assert!(renderer.uploaded_bytes() <= 32 * 1024 * 1024);
        }
    }

    #[test]
    fn unchanged_revisions_never_upload_and_resized_frames_reallocate_once() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        draw(&ctx, &mut renderer, &frame(1), Vec::new());
        let bytes = renderer.uploaded_bytes();
        let (_, output) = draw_output(&ctx, &mut renderer, &frame(2), Vec::new());
        let texture = renderer.texture.as_ref().unwrap().id();
        assert!(output
            .textures_delta
            .set
            .iter()
            .all(|(id, _)| *id != texture));
        assert_eq!(renderer.uploaded_bytes(), bytes);

        let resized = Arc::new(PageFrame {
            damage: None,
            width: 320,
            height: 200,
            rgba: vec![0; 320 * 200 * 4],
            revision: 3,
        });
        let (_, output) = draw_output(&ctx, &mut renderer, &resized, Vec::new());
        let delta = &output
            .textures_delta
            .set
            .iter()
            .find(|(id, _)| *id == texture)
            .unwrap()
            .1;
        assert_eq!(delta.pos, None, "new dimensions require GPU allocation");
        assert_eq!(delta.image.size(), [320, 200]);
        assert_eq!(renderer.upload_count(), 2);

        let changed = Arc::new(PageFrame {
            damage: None,
            width: 320,
            height: 200,
            rgba: vec![255; 320 * 200 * 4],
            revision: 1, // A replacement page may restart its revision counter.
        });
        let (_, output) = draw_output(&ctx, &mut renderer, &changed, Vec::new());
        let delta = &output
            .textures_delta
            .set
            .iter()
            .find(|(id, _)| *id == texture)
            .unwrap()
            .1;
        assert_eq!(
            delta.pos,
            Some([0, 0]),
            "storage must be reused even for full damage"
        );
        assert_eq!(delta.image.size(), [320, 200]);
        assert_eq!(renderer.upload_count(), 3);
    }

    #[test]
    fn input_dispatch_precedes_texture_preparation_even_when_the_whole_frame_changes() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let initial = frame(1);
        draw(&ctx, &mut renderer, &initial, Vec::new());
        let texture = renderer.texture.as_ref().unwrap().id();
        let changed = Arc::new(PageFrame {
            damage: None,
            width: initial.width,
            height: initial.height,
            rgba: vec![127; initial.rgba.len()],
            revision: 2,
        });
        let mut dispatched = false;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(initial.width as f32, initial.height as f32),
                )),
                events: vec![pointer(true, 40.0, 50.0)],
                focused: true,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        renderer
                            .show_with_input(ui, 1, &changed, |interaction| {
                                assert!(interaction.inputs.iter().any(|input| matches!(
                                    input,
                                    PageInput::Pointer {
                                        action: PointerAction::Down,
                                        ..
                                    }
                                )));
                                assert!(
                                    !ctx.tex_manager()
                                        .write()
                                        .take_delta()
                                        .set
                                        .iter()
                                        .any(|(id, _)| *id == texture),
                                    "texture scheduled before dispatch"
                                );
                                dispatched = true;
                            })
                            .unwrap();
                    });
            },
        );
        assert!(dispatched);
        assert!(!output
            .textures_delta
            .set
            .iter()
            .any(|(id, _)| *id == texture));
        assert!(renderer.has_pending_upload());
        let (_, ready) = draw_output(&ctx, &mut renderer, &changed, Vec::new());
        assert!(
            ready
                .textures_delta
                .set
                .iter()
                .any(|(id, _)| *id == texture),
            "A real worker completion must wake and publish the texture without another native frame"
        );
    }

    #[test]
    fn an_async_result_based_on_an_unpresented_predecessor_is_rebased_before_upload() {
        use std::{
            sync::mpsc,
            time::{Duration, Instant},
        };
        fn once(ctx: &egui::Context, renderer: &mut LiveRenderer, frame: &Arc<PageFrame>) {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            renderer.show(ui, 1, frame).unwrap();
                        });
                },
            );
        }
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let base = frame(1);
        draw(&ctx, &mut renderer, &base, Vec::new());
        let mut first_rgba = base.rgba.clone();
        first_rgba[..4].copy_from_slice(&[0, 0, 0, 255]);
        let first = Arc::new(PageFrame {
            rgba: first_rgba,
            revision: 2,
            width: 800,
            height: 600,
            damage: None,
        });
        let mut final_rgba = base.rgba.clone();
        let end = final_rgba.len() - 4;
        final_rgba[end..].copy_from_slice(&[0, 0, 0, 255]);
        let latest = Arc::new(PageFrame {
            rgba: final_rgba,
            revision: 3,
            width: 800,
            height: 600,
            damage: None,
        });
        let (entered, active) = mpsc::channel();
        let (allow, gate) = mpsc::channel();
        renderer.preparation = Some(
            frame_preparation::PreparationWorker::spawn(ctx.clone(), move |_, revision| {
                entered.send(revision).unwrap();
                gate.recv().unwrap();
            })
            .unwrap(),
        );
        once(&ctx, &mut renderer, &first);
        assert_eq!(active.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
        once(&ctx, &mut renderer, &latest);
        allow.send(()).unwrap();
        assert_eq!(active.recv_timeout(Duration::from_secs(2)).unwrap(), 3);
        once(&ctx, &mut renderer, &latest);
        assert!(Arc::ptr_eq(
            renderer
                .cached_frame
                .as_ref()
                .and_then(PageSurface::cpu)
                .unwrap(),
            &first
        ));
        allow.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !renderer.preparation.as_ref().unwrap().has_result() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        once(&ctx, &mut renderer, &latest);
        assert!(
            Arc::ptr_eq(
                renderer
                    .cached_frame
                    .as_ref()
                    .and_then(PageSurface::cpu)
                    .unwrap(),
                &first
            ),
            "The completed result depends on the original base, not the current texture"
        );
        assert_eq!(active.recv_timeout(Duration::from_secs(2)).unwrap(), 3);
        allow.send(()).unwrap();
        let (_, output) = draw_output(&ctx, &mut renderer, &latest, Vec::new());
        let texture = renderer.texture_id().unwrap();
        let mut pixels = egui::ColorImage::from_rgba_unmultiplied([800, 600], &first.rgba).pixels;
        for (id, delta) in output.textures_delta.set {
            if id != texture {
                continue;
            }
            let egui::ImageData::Color(image) = delta.image else {
                panic!("RGBA expected")
            };
            let [x, y] = delta.pos.unwrap_or([0, 0]);
            for row in 0..image.size[1] {
                let start = (y + row) * 800 + x;
                pixels[start..start + image.size[0]]
                    .copy_from_slice(&image.pixels[row * image.size[0]..(row + 1) * image.size[0]]);
            }
        }
        assert_eq!(
            pixels,
            egui::ColorImage::from_rgba_unmultiplied([800, 600], &latest.rgba).pixels
        );
    }

    #[test]
    fn damage_bounds_include_separate_changes_and_all_image_edges() {
        let initial = PageFrame {
            damage: None,
            width: 8,
            height: 6,
            rgba: vec![255; 8 * 6 * 4],
            revision: 1,
        };
        for (points, position, size) in [
            (vec![(0, 0)], [0, 0], [1, 1]),
            (vec![(7, 5)], [7, 5], [1, 1]),
            (vec![(0, 5), (7, 0)], [0, 0], [8, 6]),
            (vec![(4, 1), (2, 4), (6, 3)], [2, 1], [5, 4]),
        ] {
            let mut pixels = initial.rgba.to_vec();
            for (x, y) in points {
                pixels[(y * 8 + x) * 4] = 0;
            }
            let changed = PageFrame {
                damage: None,
                width: 8,
                height: 6,
                rgba: pixels,
                revision: 2,
            };
            assert_eq!(
                frame_damage(&initial, &changed),
                Some(FrameDamage { position, size })
            );
        }
        assert_eq!(frame_damage(&initial, &initial), None);
    }

    /// CPU/UI microbenchmark only: no display, Servo, IPC or GPU driver timing.
    /// Run with `cargo test -p genez-desktop presentation_microbenchmark -- --ignored --nocapture`.
    #[test]
    #[ignore = "explicit CPU presentation benchmark; not a correctness test"]
    fn presentation_microbenchmark() {
        const WIDTH: usize = 1920;
        const HEIGHT: usize = 1080;
        let white = vec![255; WIDTH * HEIGHT * 4];
        let mut caret = white.clone();
        for y in 300..320 {
            for x in 400..402 {
                caret[(y * WIDTH + x) * 4..(y * WIDTH + x) * 4 + 4]
                    .copy_from_slice(&[20, 40, 80, 255]);
            }
        }
        let mut full = white.clone();
        for pixel in full.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&[20, 40, 80, 255]);
        }
        let mut cases = Vec::new();
        for (name, changed) in [("idle", white.clone()), ("caret", caret), ("full", full)] {
            // Distinct allocations model independent compositor captures, even
            // in the idle case. Frames alternate so every sample changes its
            // revision/identity; the idle fast path must compare actual pixels.
            let frames = [
                Arc::new(PageFrame {
                    damage: None,
                    width: WIDTH as u32,
                    height: HEIGHT as u32,
                    rgba: white.clone(),
                    revision: 1,
                }),
                Arc::new(PageFrame {
                    damage: None,
                    width: WIDTH as u32,
                    height: HEIGHT as u32,
                    rgba: changed,
                    revision: 2,
                }),
            ];
            cases.push(serde_json::json!({
                "case": name,
                "legacy": presentation_samples(&frames, true),
                "current": presentation_samples(&frames, false),
            }));
        }
        let report = serde_json::json!({
            "benchmark": "genez-presentation-cpu-v2-async",
            "dimensions": [WIDTH, HEIGHT],
            "iterations_per_case": 32,
            "warmup_iterations": 6,
            "measurement": "UI-thread egui draw/tessellation summed across real async preparation completion; ready_to_texture_wall additionally includes worker execution/scheduling and polling wait; texture deltas counted; excludes Servo, IPC, GPU upload and display",
            "debug_assertions": cfg!(debug_assertions),
            "cases": cases,
        });
        println!("{report}");
        if let Ok(path) = std::env::var("GENEZ_PRESENTATION_BENCH_JSON") {
            std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        }
    }

    fn presentation_samples(frames: &[Arc<PageFrame>; 2], legacy: bool) -> serde_json::Value {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let mut legacy_texture = None;
        let mut times = Vec::new();
        let mut wall_times = Vec::new();
        let mut texture_bytes = 0_usize;
        let mut texture_updates = 0_usize;
        let mut texture_allocations = 0_usize;
        for iteration in 0..38 {
            let frame = &frames[iteration % 2];
            let started = std::time::Instant::now();
            let deadline = started + std::time::Duration::from_secs(3);
            let mut elapsed = 0.0;
            let mut texture_deltas = Vec::new();
            loop {
                let draw_started = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1920.0, 1080.0),
                        )),
                        time: Some(iteration as f64 / 60.0),
                        focused: true,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                if legacy {
                                    legacy_presentation(ui, &mut legacy_texture, frame);
                                } else {
                                    std::hint::black_box(renderer.show(ui, 1, frame).unwrap());
                                }
                            });
                    },
                );
                std::hint::black_box(ctx.tessellate(output.shapes, output.pixels_per_point));
                elapsed += draw_started.elapsed().as_secs_f64() * 1000.0;
                texture_deltas.extend(output.textures_delta.set);
                if legacy
                    || renderer
                        .cached_frame
                        .as_ref()
                        .and_then(PageSurface::cpu)
                        .is_some_and(|shown| Arc::ptr_eq(shown, frame))
                {
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let wall_elapsed = started.elapsed().as_secs_f64() * 1000.0;
            if iteration < 6 {
                continue;
            }
            times.push(elapsed);
            wall_times.push(wall_elapsed);
            let texture = if legacy {
                legacy_texture.as_ref().unwrap().id()
            } else {
                renderer.texture.as_ref().unwrap().id()
            };
            for (id, delta) in texture_deltas {
                if id == texture {
                    let [width, height] = delta.image.size();
                    texture_bytes += width * height * 4;
                    texture_updates += 1;
                    texture_allocations += usize::from(delta.pos.is_none());
                }
            }
        }
        times.sort_by(f64::total_cmp);
        wall_times.sort_by(f64::total_cmp);
        serde_json::json!({
            "ready_to_texture_wall_p50_ms": wall_times[wall_times.len() / 2],
            "ready_to_texture_wall_p95_ms": wall_times[(wall_times.len() - 1) * 95 / 100],
            "cpu_p50_ms": times[times.len() / 2],
            "cpu_p95_ms": times[(times.len() - 1) * 95 / 100],
            "texture_delta_bytes": texture_bytes,
            "texture_updates": texture_updates,
            "texture_allocations": texture_allocations,
        })
    }

    /// The previous presentation path, kept only inside this microbenchmark:
    /// each distinct revision converted the complete RGBA image and called
    /// TextureHandle::set, which emits a complete allocation delta. The image
    /// geometry and focus/input bookkeeping match LiveRenderer::show.
    fn legacy_presentation(
        ui: &mut egui::Ui,
        texture: &mut Option<egui::TextureHandle>,
        frame: &PageFrame,
    ) {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.rgba,
        );
        if let Some(texture) = texture {
            texture.set(image, egui::TextureOptions::LINEAR);
        } else {
            *texture = Some(ui.ctx().load_texture(
                "servo-compositor",
                image,
                egui::TextureOptions::LINEAR,
            ));
        }
        let available = ui
            .available_size()
            .floor()
            .max(egui::vec2(1.0, 1.0))
            .min(egui::vec2(4096.0, 2048.0));
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        ui.painter().with_clip_rect(rect).image(
            texture.as_ref().unwrap().id(),
            egui::Rect::from_min_size(
                rect.min,
                egui::vec2(frame.width as f32, frame.height as f32),
            ),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        std::hint::black_box(ui.input(|input| input.events.clone()));
    }

    #[test]
    fn wheel_zoom_accumulates_only_a_continuous_gesture_and_bounds_bursts() {
        use egui::MouseWheelUnit::{Line, Point};
        let mut zoom = WheelZoom::default();
        assert_eq!(zoom.steps(Point, 31., 0.), 0);
        assert_eq!(zoom.steps(Point, 32., 0.01), 0);
        assert_eq!(zoom.steps(Point, 1., 0.02), 1);
        assert_eq!(zoom.steps(Point, -63., 0.03), 0);
        assert_eq!(zoom.steps(Point, -1., 1.), 0);
        assert_eq!(zoom.steps(Point, 64., 1.01), 1);
        assert_eq!(zoom.steps(Line, -1000., 1.02), -5);
        assert_eq!(zoom.steps(Line, f32::NAN, 1.03), 0);
        assert_eq!(zoom.steps(Line, 0.5, 1.04), 0);
        assert_eq!(zoom.steps(Line, 0.5, 1.05), 1);
    }

    #[test]
    fn wheel_reaches_servo_and_drag_release_outside_is_preserved() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                Event::PointerMoved(egui::pos2(40.0, 50.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -3.0),
                    modifiers: egui::Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: egui::pos2(40.0, 50.0),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(interaction.inputs.iter().any(|input| matches!(input,
            PageInput::Wheel { x, y, dx, dy, .. } if *x == 40.0 && *y == 50.0 && *dx == 0.0 && *dy == 96.0
        )));
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::PointerButton {
                pos: egui::pos2(850.0, 50.0),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(interaction.inputs.iter().any(|input| matches!(input,
            PageInput::Pointer { x, y, action: PointerAction::Up } if *x == 850.0 && *y == 50.0
        )));
    }

    #[test]
    fn wheel_units_and_both_axes_use_servo_scroll_offset_direction() {
        let ctx = egui::Context::default();
        crate::theme::set_reduced_motion(&ctx, false);
        crate::theme::set_performance_mode(&ctx, false);
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        for (unit, delta, expected, interpolate) in [
            (
                egui::MouseWheelUnit::Point,
                egui::vec2(-11.5, -23.0),
                egui::vec2(11.5, 23.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Point,
                egui::vec2(11.5, 23.0),
                egui::vec2(-11.5, -23.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Point,
                egui::vec2(-27.0, 0.0),
                egui::vec2(27.0, 0.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Point,
                egui::vec2(0.0, -96.0),
                egui::vec2(0.0, 96.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Line,
                egui::vec2(-2.0, 1.5),
                egui::vec2(64.0, -48.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Line,
                egui::vec2(0.0, -0.75),
                egui::vec2(0.0, 24.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Line,
                egui::vec2(0.0, -3.0),
                egui::vec2(0.0, 96.0),
                true,
            ),
            (
                egui::MouseWheelUnit::Page,
                egui::vec2(-1.0, -1.0),
                egui::vec2(800.0, 600.0),
                false,
            ),
            (
                egui::MouseWheelUnit::Page,
                egui::vec2(0.5, 1.0),
                egui::vec2(-400.0, -600.0),
                false,
            ),
        ] {
            let interaction = draw(
                &ctx,
                &mut renderer,
                &frame,
                vec![
                    Event::PointerMoved(egui::pos2(40.0, 50.0)),
                    Event::MouseWheel {
                        unit,
                        delta,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            let scrolls: Vec<_> = interaction
                .inputs
                .iter()
                .filter_map(|input| match input {
                    PageInput::Wheel {
                        x,
                        y,
                        dx,
                        dy,
                        smooth,
                    } => Some((*x, *y, *dx, *dy, *smooth)),
                    _ => None,
                })
                .collect();
            assert_eq!(scrolls, [(40.0, 50.0, expected.x, expected.y, interpolate)]);
        }
    }

    #[test]
    fn reduced_motion_and_performance_mode_keep_wheel_scrolling_immediate() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        for reduced in [true, false] {
            crate::theme::set_reduced_motion(&ctx, reduced);
            crate::theme::set_performance_mode(&ctx, !reduced);
            let interaction = draw(
                &ctx,
                &mut renderer,
                &frame,
                vec![
                    Event::PointerMoved(egui::pos2(40.0, 50.0)),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(0., -3.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert!(interaction.inputs.iter().any(|input| matches!(
                input,
                PageInput::Wheel {
                    smooth: false,
                    dy: 96.,
                    ..
                }
            )));
        }
    }

    #[test]
    fn wheel_outside_the_page_is_ignored_even_when_the_page_has_keyboard_focus() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        let wheel = || Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -3.0),
            modifiers: egui::Modifiers::NONE,
        };
        let interaction = draw(&ctx, &mut renderer, &frame, vec![wheel()]);
        assert!(!interaction
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Wheel { .. })));
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                Event::PointerButton {
                    pos: egui::pos2(40.0, 50.0),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: egui::pos2(40.0, 50.0),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                Event::PointerMoved(egui::pos2(850.0, 50.0)),
                wheel(),
                Event::Key {
                    key: Key::PageDown,
                    physical_key: Some(Key::PageDown),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(!interaction
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Wheel { .. })));
        assert!(interaction.inputs.iter().any(|input| matches!(input,
            PageInput::Key { key, down: true } if key == "PageDown"
        )));
    }

    #[test]
    fn page_ime_and_clipboard_require_focus_and_follow_native_order() {
        use genez_domain::interaction::{Action, Composition};
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        let events = vec![
            Event::Ime(egui::ImeEvent::Enabled),
            Event::Ime(egui::ImeEvent::Preedit("か".into())),
            Event::Ime(egui::ImeEvent::Commit("仮".into())),
            Event::Ime(egui::ImeEvent::Disabled),
            Event::Copy,
        ];
        let unfocused = draw(&ctx, &mut renderer, &frame, events.clone());
        assert!(!unfocused
            .inputs
            .iter()
            .any(|e| matches!(e, PageInput::Tool(_))));
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::PointerButton {
                pos: egui::pos2(40., 50.),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let focused = draw(&ctx, &mut renderer, &frame, events);
        assert!(matches!(focused.inputs.as_slice(),[
            PageInput::Tool(Action::Ime{phase:Composition::Start,..}),
            PageInput::Tool(Action::Ime{phase:Composition::Update,..}),
            PageInput::Tool(Action::Ime{phase:Composition::End,text}),
            PageInput::Tool(Action::Copy{cut:false,..})] if text=="仮"));
    }

    #[test]
    fn page_keyboard_input_requires_preview_focus() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                Event::Text("é".into()),
                Event::Paste("private query".into()),
            ],
        );
        assert!(!interaction
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Key { .. } | PageInput::Text { .. })));
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::PointerButton {
                pos: egui::pos2(40.0, 50.0),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let interaction = draw(&ctx, &mut renderer, &frame, vec![Event::Text("é".into())]);
        assert_eq!(interaction.inputs.len(), 1);
        assert!(matches!(&interaction.inputs[0], PageInput::Text { text } if text == "é"));
    }

    #[test]
    fn pasted_unicode_queries_are_one_bounded_message_and_escape_stays_with_the_page() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::PointerButton {
                pos: egui::pos2(40.0, 50.0),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let query = "café et navigateur moderne ".repeat(50);
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::Paste(query.clone())],
        );
        assert_eq!(interaction.inputs.len(), 1);
        assert!(matches!(&interaction.inputs[0], PageInput::Text { text } if text == &query));
        assert!(interaction.error.is_none());
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(interaction.inputs.iter().any(|input| matches!(input,
            PageInput::Key { key, down: true } if key == "Escape"
        )));
    }

    #[test]
    fn oversized_paste_is_reported_without_dropping_pointer_release_or_future_text() {
        let ctx = egui::Context::default();
        let mut renderer = LiveRenderer::default();
        let frame = frame(1);
        draw(&ctx, &mut renderer, &frame, Vec::new());
        draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::PointerButton {
                pos: egui::pos2(40.0, 50.0),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![
                Event::Paste("x".repeat(4097)),
                Event::PointerButton {
                    pos: egui::pos2(40.0, 50.0),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(interaction.error.is_some());
        assert!(!interaction
            .inputs
            .iter()
            .any(|input| matches!(input, PageInput::Text { .. })));
        assert!(interaction.inputs.iter().any(|input| matches!(
            input,
            PageInput::Pointer {
                action: PointerAction::Up,
                ..
            }
        )));
        let interaction = draw(
            &ctx,
            &mut renderer,
            &frame,
            vec![Event::Text("still usable".into())],
        );
        assert!(interaction.inputs.iter().any(|input| matches!(input,
            PageInput::Text { text } if text == "still usable"
        )));
    }
}
