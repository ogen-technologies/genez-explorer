//! wp_presentation feedback on winit's connection. Never read or round-trip
//! the display here. winit owns that responsibility and all window events.
use crate::GlowFrameStage;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{sync::Arc, time::Duration};
use wayland_client::{
    backend::{Backend, ObjectId},
    protocol::{wl_registry, wl_surface::WlSurface},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};
use winit::window::Window;

#[derive(Default)]
struct State {
    presentation: Option<wp_presentation::WpPresentation>,
    pending: usize,
    events: Vec<GlowFrameStage>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            if interface == "wp_presentation" && state.presentation.is_none() {
                state.presentation = Some(registry.bind(name, 1, qh, ()));
            }
        }
    }
}

wayland_client::delegate_noop!(State: ignore wp_presentation::WpPresentation);

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, u64> for State {
    fn event(
        state: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        serial: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (timestamp, period_ns) = match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                ..
            } if tv_nsec < 1_000_000_000 => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                (Some(Duration::new(seconds, tv_nsec)), refresh)
            }
            wp_presentation_feedback::Event::Discarded => (None, 0),
            _ => return,
        };
        state.pending = state.pending.saturating_sub(1);
        state
            .events
            .push(GlowFrameStage::Feedback(*serial, timestamp, period_ns));
    }
}

pub(super) struct Presentation {
    queue: EventQueue<State>,
    state: State,
    surface: WlSurface,
    serial: u64,
    // Drop the guest backend and borrowed surface before the owning window.
    _owner: Arc<Window>,
}

impl Presentation {
    #[allow(unsafe_code)]
    pub(super) fn new(window: &Arc<Window>) -> Option<Self> {
        let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: both handles belong to this window on the event-loop
        // thread. _owner outlives every proxy. Neither handle is destroyed
        // by the guest connection, which owns only its private event queue.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&conn, id).ok()?;
        let queue = conn.new_event_queue::<State>();
        conn.display().get_registry(&queue.handle(), ());
        Some(Self {
            queue,
            state: State::default(),
            surface,
            serial: 0,
            _owner: window.clone(),
        })
    }

    pub(super) fn dispatch(&mut self, mut notify: impl FnMut(GlowFrameStage)) -> bool {
        if self.queue.dispatch_pending(&mut self.state).is_err() {
            return false;
        }
        for event in self.state.events.drain(..) {
            notify(event);
        }
        true
    }

    pub(super) fn before_swap(&mut self, mut notify: impl FnMut(GlowFrameStage)) {
        if !self.dispatch(&mut notify) {
            return;
        }
        if let Some(presentation) = &self.state.presentation {
            if self.state.pending < 8 {
                self.serial = self.serial.wrapping_add(1);
                presentation.feedback(&self.surface, &self.queue.handle(), self.serial);
                self.state.pending += 1;
                notify(GlowFrameStage::Queued(self.serial));
            }
        }
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        if let Some(presentation) = self.state.presentation.take() {
            presentation.destroy();
        }
    }
}
