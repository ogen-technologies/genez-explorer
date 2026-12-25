/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::Cell;
use std::sync::Arc;

use dom_struct::dom_struct;
use genez_media_gstreamer::mse;
use js::context::JSContext;
use js::rust::HandleObject;
use script_bindings::reflector::reflect_dom_object_with_proto;
use stylo_atoms::Atom;

use crate::dom::bindings::codegen::Bindings::MediaSourceBinding::{
    EndOfStreamError, MediaSourceMethods, MediaSourceReadyState,
};
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::num::Finite;
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::{DomRoot, MutNullableDom};
use crate::dom::bindings::str::DOMString;
use crate::dom::eventtarget::EventTarget;
use crate::dom::html::htmlmediaelement::HTMLMediaElement;
use crate::dom::sourcebuffer::SourceBuffer;
use crate::dom::sourcebufferlist::SourceBufferList;
use crate::dom::window::Window;

pub(crate) fn media_source_error(error: mse::Error) -> Error {
    match error {
        mse::Error::InvalidState => Error::InvalidState(None),
        mse::Error::NotSupported | mse::Error::Unavailable => Error::NotSupported(None),
        mse::Error::QuotaExceeded => Error::QuotaExceeded {
            quota: None,
            requested: None,
        },
        mse::Error::Type => Error::Type(c"Invalid Media Source argument".into()),
        mse::Error::Decode => Error::Encoding(None),
        mse::Error::Network => Error::Network(None),
        mse::Error::Aborted => Error::Abort(None),
    }
}

#[dom_struct]
pub(crate) struct MediaSource {
    eventtarget: EventTarget,
    #[no_trace]
    #[ignore_malloc_size_of = "Native MSE buffers have their own bounded admission budget"]
    backend: Arc<mse::Source>,
    source_buffers: MutNullableDom<SourceBufferList>,
    active_buffers: MutNullableDom<SourceBufferList>,
    attached_element: MutNullableDom<HTMLMediaElement>,
    ready_state: Cell<MediaSourceReadyState>,
    generation: Cell<u64>,
}

impl MediaSource {
    pub(crate) fn backend(&self) -> &Arc<mse::Source> {
        &self.backend
    }

    /// The DOM owns the attachment, while decoding remains entirely on the media worker.
    pub(crate) fn attach(&self, element: &HTMLMediaElement) -> Fallible<()> {
        if self.attached_element.get().is_some()
            || self.ready_state.get() != MediaSourceReadyState::Closed
        {
            return Err(Error::InvalidState(None));
        }
        self.attached_element.set(Some(element));
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        let this = Trusted::new(self);
        let task_source = self
            .global()
            .task_manager()
            .media_element_task_source()
            .to_sendable();
        if let Err(error) = self.backend.when_open(Box::new(move |result| {
            task_source.queue(task!(mse_source_open: move |cx| {
                let this = this.root();
                if this.generation.get() != generation || this.attached_element.get().is_none() { return; }
                if result.is_ok() {
                    this.ready_state.set(MediaSourceReadyState::Open);
                    this.upcast::<EventTarget>().fire_event(cx, Atom::from("sourceopen"));
                }
            }));
        })) {
            self.attached_element.set(None);
            return Err(media_source_error(error));
        }
        Ok(())
    }

    pub(crate) fn detach(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.backend.detach();
        self.attached_element.set(None);
        if let Some(list) = self.source_buffers.get() {
            for buffer in list.items() {
                buffer.detach();
            }
            list.clear();
        }
        if let Some(list) = self.active_buffers.get() {
            list.clear();
        }
        if self.ready_state.replace(MediaSourceReadyState::Closed) != MediaSourceReadyState::Closed
        {
            self.queue_event(Atom::from("sourceclose"));
        }
    }

    pub(crate) fn ensure_open(&self) -> ErrorResult {
        match self.ready_state.get() {
            MediaSourceReadyState::Closed => Err(Error::InvalidState(None)),
            MediaSourceReadyState::Open => Ok(()),
            MediaSourceReadyState::Ended => {
                self.backend.reopen().map_err(media_source_error)?;
                self.ready_state.set(MediaSourceReadyState::Open);
                self.queue_event(Atom::from("sourceopen"));
                Ok(())
            }
        }
    }

    fn require_idle_open(&self) -> ErrorResult {
        self.require_open()?;
        if self.any_updating() {
            return Err(Error::InvalidState(None));
        }
        Ok(())
    }

    pub(crate) fn require_open(&self) -> ErrorResult {
        if self.ready_state.get() != MediaSourceReadyState::Open {
            return Err(Error::InvalidState(None));
        }
        Ok(())
    }

    fn any_updating(&self) -> bool {
        self.source_buffers
            .get()
            .is_some_and(|list| list.items().iter().any(|buffer| buffer.is_updating()))
    }

    pub(crate) fn sync_active_buffers(&self) {
        let (Some(all), Some(active)) = (self.source_buffers.get(), self.active_buffers.get())
        else {
            return;
        };
        for buffer in all.items() {
            if buffer.backend().active() {
                active.add(&buffer);
            } else {
                active.remove(&buffer);
            }
        }
    }

    pub(crate) fn contains_buffer(&self, buffer: &SourceBuffer) -> bool {
        self.source_buffers
            .get()
            .is_some_and(|list| list.contains(buffer))
    }

    pub(crate) fn refresh_element_state(&self, cx: &mut JSContext) {
        if let Some(element) = self.attached_element.get() {
            element.refresh_media_source_state(cx);
        }
    }

    fn queue_event(&self, name: Atom) {
        let this = Trusted::new(self);
        self.global()
            .task_manager()
            .media_element_task_source()
            .queue(task!(mse_source_event: move |cx| {
                this.root().upcast::<EventTarget>().fire_event(cx, name);
            }));
    }
}

impl MediaSourceMethods<crate::DomTypeHolder> for MediaSource {
    fn Constructor(
        cx: &mut JSContext,
        window: &Window,
        proto: Option<HandleObject>,
    ) -> Fallible<DomRoot<Self>> {
        let backend = mse::Source::new().map_err(media_source_error)?;
        Ok(reflect_dom_object_with_proto(
            cx,
            Box::new(Self {
                eventtarget: EventTarget::new_inherited(),
                backend,
                source_buffers: Default::default(),
                active_buffers: Default::default(),
                attached_element: Default::default(),
                ready_state: Cell::new(MediaSourceReadyState::Closed),
                generation: Cell::new(0),
            }),
            window,
            proto,
        ))
    }

    fn SourceBuffers(&self, cx: &mut JSContext) -> DomRoot<SourceBufferList> {
        self.source_buffers
            .or_init(|| SourceBufferList::new(cx, &self.global()))
    }

    fn ActiveSourceBuffers(&self, cx: &mut JSContext) -> DomRoot<SourceBufferList> {
        let list = self
            .active_buffers
            .or_init(|| SourceBufferList::new(cx, &self.global()));
        self.sync_active_buffers();
        list
    }

    fn ReadyState(&self) -> MediaSourceReadyState {
        self.ready_state.get()
    }
    fn Duration(&self) -> f64 {
        self.backend.duration()
    }

    fn SetDuration(&self, duration: f64) -> ErrorResult {
        if duration.is_nan() || duration < 0.0 {
            return Err(Error::Type(c"Invalid media duration".into()));
        }
        self.require_idle_open()?;
        self.backend
            .set_duration(duration)
            .map_err(media_source_error)
    }

    fn AddSourceBuffer(
        &self,
        cx: &mut JSContext,
        type_: DOMString,
    ) -> Fallible<DomRoot<SourceBuffer>> {
        if type_.is_empty() {
            return Err(Error::Type(c"Empty media type".into()));
        }
        if self.ready_state.get() != MediaSourceReadyState::Open {
            return Err(Error::InvalidState(None));
        }
        let backend = self
            .backend
            .add_buffer(&type_.str())
            .map_err(media_source_error)?;
        let buffer = SourceBuffer::new(cx, &self.global(), self, backend);
        self.SourceBuffers(cx).add(&buffer);
        Ok(buffer)
    }

    fn RemoveSourceBuffer(&self, _cx: &mut JSContext, buffer: &SourceBuffer) -> ErrorResult {
        if !self.contains_buffer(buffer) {
            return Err(Error::NotFound(None));
        }
        self.backend
            .remove_buffer(buffer.backend())
            .map_err(media_source_error)?;
        buffer.detach();
        if let Some(list) = self.active_buffers.get() {
            list.remove(buffer);
        }
        if let Some(list) = self.source_buffers.get() {
            list.remove(buffer);
        }
        Ok(())
    }

    fn EndOfStream(&self, error: Option<EndOfStreamError>) -> ErrorResult {
        self.require_idle_open()?;
        let error = error.map(|error| match error {
            EndOfStreamError::Network => mse::EosError::Network,
            EndOfStreamError::Decode => mse::EosError::Decode,
        });
        self.backend
            .end_of_stream(error)
            .map_err(media_source_error)?;
        self.ready_state.set(MediaSourceReadyState::Ended);
        self.queue_event(Atom::from("sourceended"));
        Ok(())
    }

    fn SetLiveSeekableRange(&self, start: Finite<f64>, end: Finite<f64>) -> ErrorResult {
        self.require_open()?;
        if *start < 0.0 || *start > *end {
            return Err(Error::Type(c"Invalid live seekable range".into()));
        }
        self.backend
            .set_live_seekable_range(*start, *end)
            .map_err(media_source_error)
    }

    fn ClearLiveSeekableRange(&self) -> ErrorResult {
        self.require_open()?;
        self.backend
            .clear_live_seekable_range()
            .map_err(media_source_error)
    }

    fn IsTypeSupported(_window: &Window, type_: DOMString) -> bool {
        mse::is_type_supported(&type_.str())
    }

    event_handler!(sourceopen, GetOnsourceopen, SetOnsourceopen);
    event_handler!(sourceended, GetOnsourceended, SetOnsourceended);
    event_handler!(sourceclose, GetOnsourceclose, SetOnsourceclose);
}
