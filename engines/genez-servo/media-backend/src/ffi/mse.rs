//! Opaque, version-checked boundary to Genez's patched GStreamer MSE library.
//! No URI or network source is passed to GStreamer by this module.
use super::*;
use crate::mse::Error;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

type GType = usize;
type SignalId = std::os::raw::c_ulong;

// Public GLib GArray prefix and GstMediaSourceRange from the 1.28 MSE headers.
#[repr(C)]
struct Array {
    data: Ptr,
    length: c_uint,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct TimeRange {
    start: u64,
    end: u64,
}

macro_rules! mse_api {
    ($($name:ident : $ty:ty;)+) => {
        pub struct MseApi {
            pub base: Arc<Api>,
            $($name: $ty,)+
            object_new: unsafe extern "C" fn(GType, *const c_char, ...) -> Ptr,
            object_ref: unsafe extern "C" fn(Ptr) -> Ptr,
            bin_add: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
            request_pad: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
            pad_link: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
            connect: unsafe extern "C" fn(Ptr, *const c_char, unsafe extern "C" fn(), Ptr, Option<unsafe extern "C" fn(Ptr, Ptr)>, c_int) -> SignalId,
            disconnect: unsafe extern "C" fn(Ptr, SignalId),
            array_unref: unsafe extern "C" fn(*mut Array),
            main_iteration: unsafe extern "C" fn(Ptr, c_int) -> c_int,
            _library: Library,
        }
        impl MseApi {
            fn load() -> Result<Arc<Self>, Error> {
                let base = Api::get().map_err(|_| Error::Unavailable)?;
                // SAFETY: fixed project SONAME; no page-supplied library paths.
                let library = unsafe { Library::new("libgstmse-genez-1.0.so.0") }
                    .map_err(|_| Error::Unavailable)?;
                // SAFETY: our fork exports this fixed ABI/version marker.
                let version = *unsafe { library.get::<unsafe extern "C" fn() -> c_uint>(b"genez_gst_mse_patch_version\0") }
                    .map_err(|_| Error::Unavailable)?;
                // SAFETY: version is the verified zero-argument C function.
                if unsafe { version() } != 1 { return Err(Error::Unavailable); }
                macro_rules! symbol {
                    ($lib:expr, $symbol:literal, $signature:ty) => {{
                        // SAFETY: fixed symbols follow the exact public 1.28 C
                        // headers; the owning libraries outlive every pointer.
                        *unsafe { $lib.get::<$signature>(concat!($symbol, "\0").as_bytes()) }
                            .map_err(|_| Error::Unavailable)?
                    }};
                }
                let api = Self {
                    $($name: {
                        // SAFETY: fixed MSE function and public C signature.
                        *unsafe { library.get::<$ty>(concat!(stringify!($name), "\0").as_bytes()) }
                            .map_err(|_| Error::Unavailable)?
                    },)+
                    object_new: symbol!(base._libraries.2, "g_object_new", unsafe extern "C" fn(GType, *const c_char, ...) -> Ptr),
                    object_ref: symbol!(base._libraries.0, "gst_object_ref", unsafe extern "C" fn(Ptr) -> Ptr),
                    bin_add: symbol!(base._libraries.0, "gst_bin_add", unsafe extern "C" fn(Ptr, Ptr) -> c_int),
                    request_pad: symbol!(base._libraries.0, "gst_element_request_pad_simple", unsafe extern "C" fn(Ptr, *const c_char) -> Ptr),
                    pad_link: symbol!(base._libraries.0, "gst_pad_link", unsafe extern "C" fn(Ptr, Ptr) -> c_int),
                    connect: symbol!(base._libraries.2, "g_signal_connect_data", unsafe extern "C" fn(Ptr, *const c_char, unsafe extern "C" fn(), Ptr, Option<unsafe extern "C" fn(Ptr, Ptr)>, c_int) -> SignalId),
                    disconnect: symbol!(base._libraries.2, "g_signal_handler_disconnect", unsafe extern "C" fn(Ptr, SignalId)),
                    array_unref: symbol!(base._libraries.3, "g_array_unref", unsafe extern "C" fn(*mut Array)),
                    main_iteration: symbol!(base._libraries.3, "g_main_context_iteration", unsafe extern "C" fn(Ptr, c_int) -> c_int),
                    base,
                    _library: library,
                };
                Ok(Arc::new(api))
            }
        }
    }
}
mse_api! {
    gst_media_source_new: unsafe extern "C" fn() -> Ptr;
    genez_gst_media_source_reopen: unsafe extern "C" fn(Ptr) -> c_int;
    gst_media_source_is_type_supported: unsafe extern "C" fn(*const c_char) -> c_int;
    gst_media_source_attach: unsafe extern "C" fn(Ptr, Ptr);
    gst_media_source_detach: unsafe extern "C" fn(Ptr);
    gst_media_source_get_ready_state: unsafe extern "C" fn(Ptr) -> c_int;
    gst_media_source_get_duration: unsafe extern "C" fn(Ptr) -> u64;
    gst_media_source_set_duration: unsafe extern "C" fn(Ptr, u64, *mut *mut GError) -> c_int;
    gst_media_source_end_of_stream: unsafe extern "C" fn(Ptr, c_int, *mut *mut GError) -> c_int;
    gst_media_source_add_source_buffer: unsafe extern "C" fn(Ptr, *const c_char, *mut *mut GError) -> Ptr;
    gst_media_source_remove_source_buffer: unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> c_int;
    gst_media_source_get_active_source_buffers: unsafe extern "C" fn(Ptr) -> Ptr;
    gst_media_source_set_live_seekable_range: unsafe extern "C" fn(Ptr, u64, u64, *mut *mut GError) -> c_int;
    gst_media_source_clear_live_seekable_range: unsafe extern "C" fn(Ptr, *mut *mut GError) -> c_int;
    gst_source_buffer_list_get_length: unsafe extern "C" fn(Ptr) -> c_uint;
    gst_source_buffer_list_index: unsafe extern "C" fn(Ptr, c_uint) -> Ptr;
    gst_source_buffer_append_buffer: unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> c_int;
    gst_source_buffer_remove: unsafe extern "C" fn(Ptr, u64, u64, *mut *mut GError) -> c_int;
    gst_source_buffer_abort: unsafe extern "C" fn(Ptr, *mut *mut GError) -> c_int;
    gst_source_buffer_get_updating: unsafe extern "C" fn(Ptr) -> c_int;
    gst_source_buffer_get_buffered: unsafe extern "C" fn(Ptr, *mut *mut GError) -> *mut Array;
    gst_source_buffer_get_append_mode: unsafe extern "C" fn(Ptr) -> c_int;
    gst_source_buffer_set_append_mode: unsafe extern "C" fn(Ptr, c_int, *mut *mut GError) -> c_int;
    gst_source_buffer_get_timestamp_offset: unsafe extern "C" fn(Ptr) -> u64;
    gst_source_buffer_set_timestamp_offset: unsafe extern "C" fn(Ptr, u64, *mut *mut GError) -> c_int;
    gst_source_buffer_get_append_window_start: unsafe extern "C" fn(Ptr) -> u64;
    gst_source_buffer_set_append_window_start: unsafe extern "C" fn(Ptr, u64, *mut *mut GError) -> c_int;
    gst_source_buffer_get_append_window_end: unsafe extern "C" fn(Ptr) -> u64;
    gst_source_buffer_set_append_window_end: unsafe extern "C" fn(Ptr, u64, *mut *mut GError) -> c_int;
    gst_mse_src_get_type: unsafe extern "C" fn() -> GType;
    gst_mse_src_get_ready_state: unsafe extern "C" fn(Ptr) -> c_int;
    gst_mse_src_get_n_audio: unsafe extern "C" fn(Ptr) -> c_uint;
    gst_mse_src_get_n_video: unsafe extern "C" fn(Ptr) -> c_uint;
}

impl MseApi {
    pub fn dispatch_events(&self) {
        for _ in 0..64 {
            // SAFETY: nonblocking iteration of the default GLib context. Its
            // ownership is acquired by GLib, so concurrent players never race.
            if unsafe { (self.main_iteration)(ptr::null_mut(), 0) } == 0 {
                break;
            }
        }
    }
    pub fn get() -> Result<Arc<Self>, Error> {
        static API: OnceLock<Result<Arc<MseApi>, Error>> = OnceLock::new();
        API.get_or_init(Self::load).clone()
    }
    fn result(&self, success: c_int, error: *mut GError) -> Result<(), Error> {
        if success != 0 && error.is_null() {
            return Ok(());
        }
        if error.is_null() {
            return Err(Error::Decode);
        }
        // SAFETY: error is a full, owned GLib GError returned by this call.
        unsafe {
            let result = match (*error).code {
                0 | 3 => Error::InvalidState,
                1 => Error::Type,
                2 => Error::NotSupported,
                4 => Error::QuotaExceeded,
                _ => Error::Decode,
            };
            (self.base.g_error_free)(error);
            Err(result)
        }
    }
    pub fn supported(&self, mime: &str) -> bool {
        let Ok(mime) = CString::new(mime) else {
            return false;
        };
        // SAFETY: live MSE library and bounded NUL-terminated MIME string.
        unsafe { (self.gst_media_source_is_type_supported)(mime.as_ptr()) != 0 }
    }
    pub fn new_source(self: &Arc<Self>) -> Result<NativeSource, Error> {
        // SAFETY: constructor returns a full owned GstMediaSource reference.
        let pointer = unsafe { (self.gst_media_source_new)() };
        if pointer.is_null() {
            return Err(Error::Unavailable);
        }
        Ok(NativeSource {
            object: Element {
                pointer,
                api: self.base.clone(),
            },
            api: self.clone(),
        })
    }
}

pub struct NativeSource {
    object: Element,
    api: Arc<MseApi>,
}
impl NativeSource {
    pub fn dispatch_events(&self) {
        self.api.dispatch_events();
    }
    pub fn reopen(&self) -> Result<(), Error> {
        // SAFETY: the verified project ABI exposes the synchronized opener.
        if unsafe { (self.api.genez_gst_media_source_reopen)(self.object.pointer) } != 0 {
            Ok(())
        } else {
            Err(Error::InvalidState)
        }
    }
    pub fn ready(&self) -> i32 {
        // SAFETY: documented synchronized getter on a live object.
        unsafe { (self.api.gst_media_source_get_ready_state)(self.object.pointer) }
    }
    pub fn duration(&self) -> f64 {
        // SAFETY: live object, documented synchronized getter.
        let value = unsafe { (self.api.gst_media_source_get_duration)(self.object.pointer) };
        if value == u64::MAX {
            f64::NAN
        } else {
            seconds(value)
        }
    }
    pub fn set_duration(&self, value: u64) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: checked time and live native object; error is writable.
        let result = unsafe {
            (self.api.gst_media_source_set_duration)(self.object.pointer, value, &mut error)
        };
        self.api.result(result, error)
    }
    pub fn eos(&self, reason: c_int) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: reason is a validated GstMediaSourceEOSError enum.
        let result = unsafe {
            (self.api.gst_media_source_end_of_stream)(self.object.pointer, reason, &mut error)
        };
        self.api.result(result, error)
    }
    pub fn add_buffer(&self, mime: &str) -> Result<NativeBuffer, Error> {
        let mime = CString::new(mime).map_err(|_| Error::Type)?;
        let mut error = ptr::null_mut();
        // SAFETY: live source, valid C string; returned buffer is full-owned.
        let pointer = unsafe {
            (self.api.gst_media_source_add_source_buffer)(
                self.object.pointer,
                mime.as_ptr(),
                &mut error,
            )
        };
        self.api.result(c_int::from(!pointer.is_null()), error)?;
        Ok(NativeBuffer {
            object: Element {
                pointer,
                api: self.api.base.clone(),
            },
            api: self.api.clone(),
            signals: Mutex::new(Vec::new()),
        })
    }
    pub fn remove_buffer(&self, buffer: &NativeBuffer) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: both owned references are live throughout this operation.
        let result = unsafe {
            (self.api.gst_media_source_remove_source_buffer)(
                self.object.pointer,
                buffer.object.pointer,
                &mut error,
            )
        };
        self.api.result(result, error)
    }
    pub fn active(&self, buffer: &NativeBuffer) -> bool {
        // SAFETY: list and index return full-owned references; all released.
        unsafe {
            let list = (self.api.gst_media_source_get_active_source_buffers)(self.object.pointer);
            if list.is_null() {
                return false;
            }
            let mut found = false;
            for index in 0..(self.api.gst_source_buffer_list_get_length)(list).min(16) {
                let value = (self.api.gst_source_buffer_list_index)(list, index);
                found |= value == buffer.object.pointer;
                if !value.is_null() {
                    (self.api.base.gst_object_unref)(value);
                }
            }
            (self.api.base.gst_object_unref)(list);
            found
        }
    }
    pub fn set_live_range(&self, range: Option<(u64, u64)>) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: bounds checked by caller and valid writable GError output.
        let result = unsafe {
            match range {
                Some((start, end)) => (self.api.gst_media_source_set_live_seekable_range)(
                    self.object.pointer,
                    start,
                    end,
                    &mut error,
                ),
                None => (self.api.gst_media_source_clear_live_seekable_range)(
                    self.object.pointer,
                    &mut error,
                ),
            }
        };
        self.api.result(result, error)
    }
    pub fn detach(&self) {
        // SAFETY: native detach is synchronized and source remains owned.
        unsafe { (self.api.gst_media_source_detach)(self.object.pointer) };
    }
}

#[derive(Clone, Copy)]
pub enum BufferEvent {
    Done,
    Error,
    Abort,
}
struct SignalState {
    callback: Arc<dyn Fn(BufferEvent) + Send + Sync>,
    event: BufferEvent,
}
unsafe extern "C" fn buffer_event(_object: Ptr, data: Ptr) {
    // SAFETY: signal userdata is owned until signal_destroy after disconnection.
    let state = unsafe { &*data.cast::<SignalState>() };
    let _ = catch_unwind(AssertUnwindSafe(|| (state.callback)(state.event)));
}
unsafe extern "C" fn signal_destroy(data: Ptr, _closure: Ptr) {
    // SAFETY: exactly one boxed state was transferred to this signal closure.
    unsafe { drop(Box::from_raw(data.cast::<SignalState>())) };
}
pub struct NativeBuffer {
    object: Element,
    api: Arc<MseApi>,
    signals: Mutex<Vec<SignalId>>,
}
impl NativeBuffer {
    pub fn listen(&self, callback: Arc<dyn Fn(BufferEvent) + Send + Sync>) {
        for (name, event) in [
            (c"on-update-end", BufferEvent::Done),
            (c"on-error", BufferEvent::Error),
            (c"on-abort", BufferEvent::Abort),
        ] {
            let data = Box::into_raw(Box::new(SignalState {
                callback: callback.clone(),
                event,
            }));
            // SAFETY: GLib's generic callback ABI is instantiated by the
            // zero-argument SourceBuffer signals; callback adds instance/data.
            let callback = unsafe {
                std::mem::transmute::<unsafe extern "C" fn(Ptr, Ptr), unsafe extern "C" fn()>(
                    buffer_event,
                )
            };
            // SAFETY: correct signal callback/data; closure owns data after call.
            let id = unsafe {
                (self.api.connect)(
                    self.object.pointer,
                    name.as_ptr(),
                    callback,
                    data.cast(),
                    Some(signal_destroy),
                    0,
                )
            };
            self.signals.lock().unwrap().push(id);
        }
    }
    pub fn append(&self, bytes: &[u8]) -> Result<(), Error> {
        let api = &self.api.base;
        let mut error = ptr::null_mut();
        // SAFETY: sizes match; native append consumes GstBuffer on every path.
        unsafe {
            let buffer =
                (api.gst_buffer_new_allocate)(ptr::null_mut(), bytes.len(), ptr::null_mut());
            if buffer.is_null() {
                return Err(Error::QuotaExceeded);
            }
            if (api.gst_buffer_fill)(buffer, 0, bytes.as_ptr().cast(), bytes.len()) != bytes.len() {
                (api.gst_mini_object_unref)(buffer);
                return Err(Error::Decode);
            }
            let result =
                (self.api.gst_source_buffer_append_buffer)(self.object.pointer, buffer, &mut error);
            self.api.result(result, error)
        }
    }
    pub fn remove(&self, start: u64, end: u64) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: validated timestamps and owned native buffer.
        let result = unsafe {
            (self.api.gst_source_buffer_remove)(self.object.pointer, start, end, &mut error)
        };
        self.api.result(result, error)
    }
    pub fn abort(&self) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: synchronized native operation and writable error pointer.
        let result = unsafe { (self.api.gst_source_buffer_abort)(self.object.pointer, &mut error) };
        self.api.result(result, error)
    }
    pub fn updating(&self) -> bool {
        // SAFETY: synchronized getter on an owned native buffer.
        unsafe { (self.api.gst_source_buffer_get_updating)(self.object.pointer) != 0 }
    }
    pub fn buffered(&self) -> Vec<Range<f64>> {
        let mut error = ptr::null_mut();
        // SAFETY: function returns a full reference to GArray<TimeRange>.
        unsafe {
            let array = (self.api.gst_source_buffer_get_buffered)(self.object.pointer, &mut error);
            if !error.is_null() {
                (self.api.base.g_error_free)(error);
            }
            if array.is_null() {
                return vec![];
            }
            let result = if (*array).length <= 4096 && !(*array).data.is_null() {
                std::slice::from_raw_parts(
                    (*array).data.cast::<TimeRange>(),
                    (*array).length as usize,
                )
                .iter()
                .filter(|r| r.start < r.end && r.end != u64::MAX)
                .map(|r| seconds(r.start)..seconds(r.end))
                .collect()
            } else {
                vec![]
            };
            (self.api.array_unref)(array);
            result
        }
    }
    pub fn mode(&self) -> i32 {
        // SAFETY: synchronized getter on a live native buffer.
        unsafe { (self.api.gst_source_buffer_get_append_mode)(self.object.pointer) }
    }
    pub fn set_mode(&self, value: i32) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: validated enum and live object.
        let result = unsafe {
            (self.api.gst_source_buffer_set_append_mode)(self.object.pointer, value, &mut error)
        };
        self.api.result(result, error)
    }
    pub fn time(&self, kind: u8) -> f64 {
        // SAFETY: fixed getters; kind is internal, never a function address.
        let value = unsafe {
            match kind {
                0 => (self.api.gst_source_buffer_get_timestamp_offset)(self.object.pointer),
                1 => (self.api.gst_source_buffer_get_append_window_start)(self.object.pointer),
                _ => (self.api.gst_source_buffer_get_append_window_end)(self.object.pointer),
            }
        };
        if kind == 0 {
            // The verified fork applies signed GstClockTimeDiff offsets. The
            // public 1.28 getter retains its guint64 ABI, carrying those bits.
            value as i64 as f64 / 1_000_000_000.
        } else if value == u64::MAX {
            f64::INFINITY
        } else {
            seconds(value)
        }
    }
    pub fn set_time(&self, kind: u8, value: u64) -> Result<(), Error> {
        let mut error = ptr::null_mut();
        // SAFETY: validated timestamp and fixed setter selected internally.
        let result = unsafe {
            match kind {
                0 => (self.api.gst_source_buffer_set_timestamp_offset)(
                    self.object.pointer,
                    value,
                    &mut error,
                ),
                1 => (self.api.gst_source_buffer_set_append_window_start)(
                    self.object.pointer,
                    value,
                    &mut error,
                ),
                _ => (self.api.gst_source_buffer_set_append_window_end)(
                    self.object.pointer,
                    value,
                    &mut error,
                ),
            }
        };
        self.api.result(result, error)
    }
}
impl Drop for NativeBuffer {
    fn drop(&mut self) {
        for id in self.signals.get_mut().unwrap().drain(..) {
            // SAFETY: handler belongs to this object; disconnect runs destroy.
            unsafe { (self.api.disconnect)(self.object.pointer, id) };
        }
    }
}
fn seconds(value: u64) -> f64 {
    value as f64 / 1_000_000_000.
}

struct PadLinkState {
    decoder: Element,
    api: Arc<MseApi>,
    tracks: AtomicUsize,
}
unsafe extern "C" fn pad_added(_source: Ptr, pad: Ptr, data: Ptr) {
    // SAFETY: signal owns userdata and supplies a live pad for this callback.
    let state = unsafe { &*data.cast::<PadLinkState>() };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let index = state.tracks.fetch_add(1, Ordering::AcqRel);
        if index >= 8 {
            return;
        }
        // SAFETY: decodebin3 exposes one static sink plus request sink_%u pads.
        unsafe {
            let sink = if index == 0 {
                (state.api.base.gst_element_get_static_pad)(state.decoder.pointer, c"sink".as_ptr())
            } else {
                (state.api.request_pad)(state.decoder.pointer, c"sink_%u".as_ptr())
            };
            if !sink.is_null() {
                let _ = (state.api.pad_link)(pad, sink);
                (state.api.base.gst_object_unref)(sink);
            }
        }
    }));
}
unsafe extern "C" fn pad_destroy(data: Ptr, _closure: Ptr) {
    // SAFETY: this boxed state was transferred to exactly one signal.
    unsafe { drop(Box::from_raw(data.cast::<PadLinkState>())) };
}
pub struct MsePipeline {
    pub pipeline: Pipeline,
    source: Element,
    api: Arc<MseApi>,
}
impl MsePipeline {
    pub fn new(source: &NativeSource, output: &str) -> Result<Self, String> {
        let api = source.api.clone();
        let sink_async = if output == "autoaudiosink" {
            "async-handling=true"
        } else {
            "async=false"
        };
        let pipeline=api.base.pipeline(&format!(
            "decodebin3 name=decoder decoder. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! audioconvert ! audioresample ! \
             audio/x-raw,format=F32LE,layout=interleaved ! volume name=volume ! tee name=decoded_audio \
             decoded_audio. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! {output} name=output {sink_async} \
             decoded_audio. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! appsink name=audio max-buffers=2 drop=true sync=true async=false \
             decoder. ! queue max-size-bytes=16777216 max-size-time=1000000000 ! videoconvert ! video/x-raw,format=BGRA ! \
             appsink name=video max-buffers=2 drop=true sync=true async=false"))?;
        let decoder = pipeline
            .child("decoder")
            .ok_or("Missing adaptive decoder")?;
        // SAFETY: constructing a known GstElement type; fixed property names.
        let pointer = unsafe {
            (api.object_new)(
                (api.gst_mse_src_get_type)(),
                c"name".as_ptr(),
                c"mse-source".as_ptr(),
                ptr::null::<c_char>(),
            )
        };
        if pointer.is_null() {
            return Err("Unable to create MSE source".into());
        }
        // SAFETY: bin takes floating reference; retain a separate owned one.
        unsafe {
            (api.object_ref)(pointer);
        }
        let native = Element {
            pointer,
            api: api.base.clone(),
        };
        // SAFETY: pipeline bin and new element are live; bin takes its reference.
        if unsafe { (api.bin_add)(pipeline.element.pointer, pointer) } == 0 {
            return Err("Unable to attach MSE source".into());
        }
        let data = Box::into_raw(Box::new(PadLinkState {
            decoder,
            api: api.clone(),
            tracks: AtomicUsize::new(0),
        }));
        // SAFETY: pad-added signature is (element,pad,userdata), erased per GLib.
        let callback = unsafe {
            std::mem::transmute::<unsafe extern "C" fn(Ptr, Ptr, Ptr), unsafe extern "C" fn()>(
                pad_added,
            )
        };
        // SAFETY: callback state is owned by the source signal closure.
        unsafe {
            (api.connect)(
                pointer,
                c"pad-added".as_ptr(),
                callback,
                data.cast(),
                Some(pad_destroy),
                0,
            );
        }
        // SAFETY: live GstMediaSource and GstMseSrc now belong to the same worker.
        unsafe { (api.gst_media_source_attach)(source.object.pointer, pointer) };
        Ok(Self {
            pipeline,
            source: native,
            api,
        })
    }
    pub fn ready(&self) -> u8 {
        // SAFETY: native getter on the owned GstMseSrc.
        unsafe { (self.api.gst_mse_src_get_ready_state)(self.source.pointer).clamp(0, 4) as u8 }
    }
    pub fn tracks(&self) -> (u32, u32) {
        // SAFETY: synchronized getters on a live source.
        unsafe {
            (
                (self.api.gst_mse_src_get_n_audio)(self.source.pointer),
                (self.api.gst_mse_src_get_n_video)(self.source.pointer),
            )
        }
    }
}
