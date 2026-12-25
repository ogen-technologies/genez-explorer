/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::Cell;
use std::sync::Arc;

use dom_struct::dom_struct;
use genez_media_gstreamer::mse;
use js::context::{JSContext, NoGC};
use script_bindings::reflector::reflect_dom_object;
use stylo_atoms::Atom;

use crate::dom::bindings::codegen::Bindings::SourceBufferBinding::{
    AppendMode, SourceBufferMethods,
};
use crate::dom::bindings::codegen::UnionTypes::ArrayBufferViewOrArrayBuffer;
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::num::Finite;
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::eventtarget::EventTarget;
use crate::dom::globalscope::GlobalScope;
use crate::dom::mediasource::{MediaSource, media_source_error};
use crate::dom::timeranges::{TimeRanges, TimeRangesContainer};

#[dom_struct]
pub(crate) struct SourceBuffer {
    eventtarget: EventTarget,
    source: Dom<MediaSource>,
    #[no_trace]
    #[ignore_malloc_size_of = "Native MSE buffers have their own bounded admission budget"]
    backend: Arc<mse::Buffer>,
    // Native parsing may finish before its DOM task runs. Keep the observable
    // operation state here until the completion task, not in the decoder thread.
    updating: Cell<bool>,
    removed: Cell<bool>,
    operation_generation: Cell<u64>,
}

impl SourceBuffer {
    pub(crate) fn new(
        cx: &mut JSContext,
        global: &GlobalScope,
        source: &MediaSource,
        backend: Arc<mse::Buffer>,
    ) -> DomRoot<Self> {
        reflect_dom_object(
            cx,
            Box::new(Self {
                eventtarget: EventTarget::new_inherited(),
                source: Dom::from_ref(source),
                backend,
                updating: Cell::new(false),
                removed: Cell::new(false),
                operation_generation: Cell::new(0),
            }),
            global,
        )
    }

    pub(crate) fn backend(&self) -> &Arc<mse::Buffer> {
        &self.backend
    }
    pub(crate) fn is_updating(&self) -> bool {
        self.updating.get()
    }

    fn ensure_attached(&self) -> ErrorResult {
        if self.removed.get() || !self.source.contains_buffer(self) {
            return Err(Error::InvalidState(None));
        }
        Ok(())
    }

    fn ensure_idle(&self) -> ErrorResult {
        self.ensure_attached()?;
        if self.updating.get() {
            return Err(Error::InvalidState(None));
        }
        Ok(())
    }

    pub(crate) fn detach(&self) {
        self.removed.set(true);
        self.cancel_operation();
    }

    fn cancel_operation(&self) {
        self.operation_generation
            .set(self.operation_generation.get().wrapping_add(1));
        if self.updating.replace(false) {
            self.queue_event(atom!("abort"));
            self.queue_event(Atom::from("updateend"));
        }
    }

    fn queue_event(&self, name: Atom) {
        let this = Trusted::new(self);
        self.global()
            .task_manager()
            .media_element_task_source()
            .queue(task!(mse_buffer_event: move |cx| {
                this.root().upcast::<EventTarget>().fire_event(cx, name);
            }));
    }

    fn begin_operation(&self) -> (u64, mse::Completion) {
        let generation = self.operation_generation.get().wrapping_add(1);
        self.operation_generation.set(generation);
        self.updating.set(true);
        let this = Trusted::new(self);
        self.global()
            .task_manager()
            .media_element_task_source()
            .queue(task!(mse_buffer_start: move |cx| {
                let this = this.root();
                if this.operation_generation.get() == generation {
                    this.upcast::<EventTarget>().fire_event(cx, Atom::from("updatestart"));
                }
            }));

        let this = Trusted::new(self);
        let task_source = self
            .global()
            .task_manager()
            .media_element_task_source()
            .to_sendable();
        let completion: mse::Completion = Box::new(move |result| {
            task_source.queue(task!(mse_buffer_complete: move |cx| {
                let this = this.root();
                if this.operation_generation.get() != generation || this.removed.get() || !this.updating.replace(false) {
                    return;
                }
                this.source.sync_active_buffers();
                this.source.refresh_element_state(cx);
                this.queue_event(if result.is_ok() { Atom::from("update") } else { atom!("error") });
                this.queue_event(Atom::from("updateend"));
            }));
        });
        (generation, completion)
    }

    fn reject_operation(&self, generation: u64, error: mse::Error) -> Error {
        if self.operation_generation.get() == generation {
            self.operation_generation.set(generation.wrapping_add(1));
            self.updating.set(false);
        }
        media_source_error(error)
    }
}

impl SourceBufferMethods<crate::DomTypeHolder> for SourceBuffer {
    fn Mode(&self) -> AppendMode {
        match self.backend.mode() {
            mse::AppendMode::Segments => AppendMode::Segments,
            mse::AppendMode::Sequence => AppendMode::Sequence,
        }
    }

    fn SetMode(&self, mode: AppendMode) -> ErrorResult {
        self.ensure_idle()?;
        self.source.ensure_open()?;
        self.backend
            .set_mode(match mode {
                AppendMode::Segments => mse::AppendMode::Segments,
                AppendMode::Sequence => mse::AppendMode::Sequence,
            })
            .map_err(media_source_error)
    }

    fn Updating(&self) -> bool {
        self.updating.get()
    }

    fn GetBuffered(&self, cx: &mut JSContext) -> Fallible<DomRoot<TimeRanges>> {
        self.ensure_attached()?;
        let mut ranges = TimeRangesContainer::default();
        for range in self.backend.buffered() {
            ranges
                .add(range.start, range.end)
                .map_err(|_| Error::Operation(None))?;
        }
        Ok(TimeRanges::new(cx, self.global().as_window(), ranges))
    }

    fn TimestampOffset(&self) -> Finite<f64> {
        Finite::wrap(self.backend.timestamp_offset())
    }
    fn SetTimestampOffset(&self, value: Finite<f64>) -> ErrorResult {
        self.ensure_idle()?;
        self.source.ensure_open()?;
        self.backend
            .set_timestamp_offset(*value)
            .map_err(media_source_error)
    }

    fn AppendWindowStart(&self) -> Finite<f64> {
        Finite::wrap(self.backend.append_window_start())
    }
    fn SetAppendWindowStart(&self, value: Finite<f64>) -> ErrorResult {
        self.ensure_idle()?;
        if *value < 0.0 || *value >= self.backend.append_window_end() {
            return Err(Error::Type(c"Invalid append window start".into()));
        }
        self.backend
            .set_append_window_start(*value)
            .map_err(media_source_error)
    }

    fn AppendWindowEnd(&self) -> f64 {
        self.backend.append_window_end()
    }
    fn SetAppendWindowEnd(&self, value: f64) -> ErrorResult {
        self.ensure_idle()?;
        if value.is_nan() || value <= self.backend.append_window_start() {
            return Err(Error::Type(c"Invalid append window end".into()));
        }
        self.backend
            .set_append_window_end(value)
            .map_err(media_source_error)
    }

    fn AppendBuffer(&self, no_gc: &NoGC, data: ArrayBufferViewOrArrayBuffer) -> ErrorResult {
        self.ensure_idle()?;
        self.source.ensure_open()?;
        // Copy exactly the typed-array view before returning to JavaScript. The
        // worker never holds a GC-managed or detachable ArrayBuffer allocation.
        let bytes = match &data {
            ArrayBufferViewOrArrayBuffer::ArrayBufferView(view) => view.as_slice_safe(no_gc),
            ArrayBufferViewOrArrayBuffer::ArrayBuffer(buffer) => buffer.as_slice_safe(no_gc),
        }
        // WebIDL's get-buffer-source-copy returns an empty byte sequence for
        // detached buffers. The mozjs helpers can return either None (buffer)
        // or an empty slice (view); both must produce the same MSE operation.
        .unwrap_or(&[]);
        if bytes.len() > mse::MAX_APPEND_BYTES {
            return Err(Error::QuotaExceeded {
                quota: None,
                requested: None,
            });
        }
        let bytes = bytes.to_vec();
        let (generation, completion) = self.begin_operation();
        self.backend
            .append(bytes, completion)
            .map_err(|error| self.reject_operation(generation, error))
    }

    fn Abort(&self) -> ErrorResult {
        self.ensure_attached()?;
        self.source.require_open()?;
        self.backend.abort().map_err(media_source_error)?;
        self.cancel_operation();
        Ok(())
    }

    fn Remove(&self, start: Finite<f64>, end: f64) -> ErrorResult {
        self.ensure_idle()?;
        let duration = self.source.backend().duration();
        if *start < 0.0 || duration.is_nan() || *start > duration || end.is_nan() || end <= *start {
            return Err(Error::Type(c"Invalid removal range".into()));
        }
        self.source.ensure_open()?;
        let (generation, completion) = self.begin_operation();
        self.backend
            .remove(*start, end, completion)
            .map_err(|error| self.reject_operation(generation, error))
    }

    event_handler!(updatestart, GetOnupdatestart, SetOnupdatestart);
    event_handler!(update, GetOnupdate, SetOnupdate);
    event_handler!(updateend, GetOnupdateend, SetOnupdateend);
    event_handler!(error, GetOnerror, SetOnerror);
    event_handler!(abort, GetOnabort, SetOnabort);
}
