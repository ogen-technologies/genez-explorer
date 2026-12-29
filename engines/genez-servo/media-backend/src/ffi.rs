//! The sole unsafe boundary: stable public GStreamer 1.x C functions.
//!
//! No Rust binding to a GstObject/GstBuffer layout is used. Every pointer is
//! opaque and carries an owned reference; the libraries outlive every symbol.
//! Only GstAppSrcCallbacks and GError have public C layouts, documented below.
use libloading::Library;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) mod mse;

type Ptr = *mut c_void;
pub const NULL_STATE: c_int = 1;
pub const PAUSED: c_int = 3;
pub const PLAYING: c_int = 4;
const TIME: c_int = 3;
const MESSAGE_EOS: c_int = 1;
const MESSAGE_ERROR: c_int = 2;
const MESSAGE_WARNING: c_int = 4;

// GLib's documented GError: domain GQuark(u32), code gint, message gchar*.
#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

// GstAppSrcCallbacks from gst/app/gstappsrc.h. GST_PADDING is 4 in the stable
// GStreamer 1.x ABI. GStreamer copies this struct and owns `user_data` until its
// destroy notifier runs, after all callbacks have returned.
#[repr(C)]
struct AppSrcCallbacks {
    need_data: Option<unsafe extern "C" fn(Ptr, c_uint, Ptr)>,
    enough_data: Option<unsafe extern "C" fn(Ptr, Ptr)>,
    seek_data: Option<unsafe extern "C" fn(Ptr, u64, Ptr) -> c_int>,
    reserved: [Ptr; 4],
}

pub enum SourceAction {
    Data(Vec<u8>),
    End,
    Wake,
}
pub struct SourceCallbacks {
    pub need: Box<dyn Fn(u32) -> SourceAction + Send + Sync>,
    pub seek: Box<dyn Fn(u64) -> bool + Send + Sync>,
}
struct CallbackState {
    callbacks: SourceCallbacks,
    api: Arc<Api>,
}

macro_rules! api {
    ($gst:ident, $app:ident, $object:ident, $glib:ident; $($field:ident: $ty:ty => $library:ident;)+) => {
        pub struct Api {
            $($field: $ty,)+
            _libraries: (Library, Library, Library, Library),
        }
        impl Api {
            fn load() -> Result<Arc<Self>, String> {
                // SAFETY: fixed system sonames, never page-controlled paths.
                // Native GStreamer plugins are trusted system dependencies.
                let ($gst, $app, $object, $glib) = unsafe { (
                    Library::new("libgstreamer-1.0.so.0").map_err(|e| e.to_string())?,
                    Library::new("libgstapp-1.0.so.0").map_err(|e| e.to_string())?,
                    Library::new("libgobject-2.0.so.0").map_err(|e| e.to_string())?,
                    Library::new("libglib-2.0.so.0").map_err(|e| e.to_string())?,
                ) };
                let api = Self {
                    // SAFETY: symbol names/signatures follow the public 1.x C
                    // headers. Libraries are retained in this same object.
                    $($field: unsafe { *$library.get::<$ty>(concat!(stringify!($field), "\0").as_bytes())
                        .map_err(|e| e.to_string())? },)+
                    _libraries: ($gst, $app, $object, $glib),
                };
                let mut error = ptr::null_mut();
                // SAFETY: null argc/argv are explicitly supported by gst_init_check.
                if unsafe { (api.gst_init_check)(ptr::null_mut(), ptr::null_mut(), &mut error) } == 0 {
                    return Err(api.error(error, "GStreamer initialization failed"));
                }
                Ok(Arc::new(api))
            }
        }
    }
}

api! {
    gst, app, object, glib;
    gst_init_check: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char, *mut *mut GError) -> c_int => gst;
    gst_parse_launch: unsafe extern "C" fn(*const c_char, *mut *mut GError) -> Ptr => gst;
    gst_object_unref: unsafe extern "C" fn(Ptr) -> () => gst;
    gst_mini_object_unref: unsafe extern "C" fn(Ptr) -> () => gst;
    gst_bin_get_by_name: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr => gst;
    gst_element_set_state: unsafe extern "C" fn(Ptr, c_int) -> c_int => gst;
    gst_element_get_state: unsafe extern "C" fn(Ptr, *mut c_int, *mut c_int, u64) -> c_int => gst;
    gst_element_get_bus: unsafe extern "C" fn(Ptr) -> Ptr => gst;
    gst_bus_timed_pop_filtered: unsafe extern "C" fn(Ptr, u64, c_int) -> Ptr => gst;
    gst_message_parse_error: unsafe extern "C" fn(Ptr, *mut *mut GError, *mut *mut c_char) -> () => gst;
    gst_message_parse_warning: unsafe extern "C" fn(Ptr, *mut *mut GError, *mut *mut c_char) -> () => gst;
    gst_message_has_name: unsafe extern "C" fn(Ptr, *const c_char) -> c_int => gst;
    gst_element_query_duration: unsafe extern "C" fn(Ptr, c_int, *mut i64) -> c_int => gst;
    gst_element_query_position: unsafe extern "C" fn(Ptr, c_int, *mut i64) -> c_int => gst;
    gst_element_seek_simple: unsafe extern "C" fn(Ptr, c_int, c_int, i64) -> c_int => gst;
    gst_element_seek: unsafe extern "C" fn(Ptr, f64, c_int, c_int, c_int, i64, c_int, i64) -> c_int => gst;
    gst_buffer_new_allocate: unsafe extern "C" fn(Ptr, usize, Ptr) -> Ptr => gst;
    gst_buffer_fill: unsafe extern "C" fn(Ptr, usize, *const c_void, usize) -> usize => gst;
    gst_buffer_get_size: unsafe extern "C" fn(Ptr) -> usize => gst;
    gst_buffer_extract: unsafe extern "C" fn(Ptr, usize, *mut c_void, usize) -> usize => gst;
    gst_sample_get_buffer: unsafe extern "C" fn(Ptr) -> Ptr => gst;
    gst_sample_get_caps: unsafe extern "C" fn(Ptr) -> Ptr => gst;
    gst_caps_get_structure: unsafe extern "C" fn(Ptr, c_uint) -> Ptr => gst;
    gst_structure_get_int: unsafe extern "C" fn(Ptr, *const c_char, *mut c_int) -> c_int => gst;
    gst_element_get_static_pad: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr => gst;
    gst_pad_is_linked: unsafe extern "C" fn(Ptr) -> c_int => gst;
    gst_pad_get_current_caps: unsafe extern "C" fn(Ptr) -> Ptr => gst;
    gst_element_factory_find: unsafe extern "C" fn(*const c_char) -> Ptr => gst;
    gst_element_get_factory: unsafe extern "C" fn(Ptr) -> Ptr => gst;
    gst_object_get_name: unsafe extern "C" fn(Ptr) -> *mut c_char => gst;
    gst_child_proxy_get_child_by_index: unsafe extern "C" fn(Ptr, c_uint) -> Ptr => gst;
    gst_element_factory_list_get_elements: unsafe extern "C" fn(u64, c_uint) -> Ptr => gst;
    gst_element_factory_list_filter: unsafe extern "C" fn(Ptr, Ptr, c_int, c_int) -> Ptr => gst;
    gst_plugin_feature_list_free: unsafe extern "C" fn(Ptr) -> () => gst;
    gst_caps_from_string: unsafe extern "C" fn(*const c_char) -> Ptr => gst;
    gst_app_src_push_buffer: unsafe extern "C" fn(Ptr, Ptr) -> c_int => app;
    gst_app_src_end_of_stream: unsafe extern "C" fn(Ptr) -> c_int => app;
    gst_app_src_get_current_level_bytes: unsafe extern "C" fn(Ptr) -> u64 => app;
    gst_app_src_set_size: unsafe extern "C" fn(Ptr, i64) -> () => app;
    gst_app_src_set_callbacks: unsafe extern "C" fn(Ptr, *mut AppSrcCallbacks, Ptr, Option<unsafe extern "C" fn(Ptr)>) -> () => app;
    gst_app_sink_try_pull_sample: unsafe extern "C" fn(Ptr, u64) -> Ptr => app;
    gst_app_sink_try_pull_preroll: unsafe extern "C" fn(Ptr, u64) -> Ptr => app;
    gst_app_sink_is_eos: unsafe extern "C" fn(Ptr) -> c_int => app;
    g_object_set: unsafe extern "C" fn(Ptr, *const c_char, ...) -> () => object;
    g_error_free: unsafe extern "C" fn(*mut GError) -> () => glib;
    g_free: unsafe extern "C" fn(Ptr) -> () => glib;
}

impl Api {
    pub fn get() -> Result<Arc<Self>, String> {
        static API: OnceLock<Result<Arc<Api>, String>> = OnceLock::new();
        API.get_or_init(Self::load).clone()
    }
    fn error(&self, error: *mut GError, fallback: &str) -> String {
        if error.is_null() {
            return fallback.into();
        }
        // SAFETY: non-null GError belongs to this call, message is NUL-terminated.
        unsafe {
            let message = if (*error).message.is_null() {
                fallback.into()
            } else {
                CStr::from_ptr((*error).message)
                    .to_string_lossy()
                    .into_owned()
            };
            (self.g_error_free)(error);
            message
        }
    }
    pub fn has_factory(&self, name: &str) -> bool {
        let Ok(name) = CString::new(name) else {
            return false;
        };
        // SAFETY: valid C string; returned factory is a full reference.
        unsafe {
            let factory = (self.gst_element_factory_find)(name.as_ptr());
            if factory.is_null() {
                false
            } else {
                (self.gst_object_unref)(factory);
                true
            }
        }
    }
    /// Match installed decoder pad templates against fixed, adapter-generated
    /// caps. This also finds hardware/plugin decoders without hardcoding their
    /// factory names. It does not claim the complete container is supported.
    pub fn has_decoder(&self, description: &str) -> bool {
        let Ok(description) = CString::new(description) else {
            return false;
        };
        // SAFETY: all returned caps/lists are full references and freed here.
        // DECODER=1, GST_RANK_MARGINAL=64 and GST_PAD_SINK=2 are stable 1.x enums.
        unsafe {
            let caps = (self.gst_caps_from_string)(description.as_ptr());
            if caps.is_null() {
                return false;
            }
            let decoders = (self.gst_element_factory_list_get_elements)(1, 64);
            let matching = (self.gst_element_factory_list_filter)(decoders, caps, 2, 0);
            let supported = !matching.is_null();
            (self.gst_plugin_feature_list_free)(matching);
            (self.gst_plugin_feature_list_free)(decoders);
            (self.gst_mini_object_unref)(caps);
            supported
        }
    }
    pub fn pipeline(self: &Arc<Self>, description: &str) -> Result<Pipeline, String> {
        let description = CString::new(description).map_err(|_| "Invalid pipeline")?;
        let mut error = ptr::null_mut();
        // SAFETY: valid NUL-terminated pipeline description and writable error.
        let pointer = unsafe { (self.gst_parse_launch)(description.as_ptr(), &mut error) };
        if !error.is_null() || pointer.is_null() {
            if !pointer.is_null() {
                // SAFETY: parse_launch returned an owned pipeline reference.
                unsafe { (self.gst_object_unref)(pointer) };
            }
            return Err(self.error(error, "Unable to create media pipeline"));
        }
        Ok(Pipeline {
            element: Element {
                pointer,
                api: self.clone(),
            },
            events: Mutex::new((None, false)),
        })
    }
}

struct Element {
    pointer: Ptr,
    api: Arc<Api>,
}
// SAFETY: GstObject references are thread-safe. Only documented thread-safe
// operations below access objects; no mutable C layout is exposed to callers.
unsafe impl Send for Element {}
// SAFETY: GStreamer internally synchronizes state, queues and reference counts.
unsafe impl Sync for Element {}
impl Drop for Element {
    fn drop(&mut self) {
        // SAFETY: exactly one owned object reference is released here.
        unsafe { (self.api.gst_object_unref)(self.pointer) };
    }
}
pub struct Pipeline {
    element: Element,
    events: Mutex<(Option<String>, bool)>,
}
pub struct AppSource {
    element: Element,
}
pub struct AppSink {
    element: Element,
}
pub struct Volume {
    element: Element,
}
pub struct Sample {
    pointer: Ptr,
    api: Arc<Api>,
}

impl Pipeline {
    fn child(&self, name: &str) -> Option<Element> {
        let name = CString::new(name).ok()?;
        // SAFETY: pipeline is a bin; get_by_name returns an owned reference.
        let pointer =
            unsafe { (self.element.api.gst_bin_get_by_name)(self.element.pointer, name.as_ptr()) };
        (!pointer.is_null()).then(|| Element {
            pointer,
            api: self.element.api.clone(),
        })
    }
    pub fn source(&self) -> Result<AppSource, String> {
        self.child("source")
            .map(|element| AppSource { element })
            .ok_or_else(|| "Missing appsrc".into())
    }
    pub fn sink(&self, name: &str) -> Option<AppSink> {
        self.child(name).map(|element| AppSink { element })
    }
    pub fn volume(&self) -> Option<Volume> {
        self.child("volume").map(|element| Volume { element })
    }
    /// Resolve the factory actually selected by autoaudiosink. Its initial
    /// placeholder is a fakesink, so callers check only after starting/preroll.
    /// A test sink is accepted exclusively when explicitly requested by host.
    pub fn audio_output(&self, allow_fake: bool) -> Result<Option<String>, String> {
        let Some(mut output) = self.child("output") else {
            return Ok(None);
        };
        let mut name = output.factory_name();
        if name.as_deref() == Some("autoaudiosink") {
            // SAFETY: autoaudiosink implements GstChildProxy, whose selected
            // child is an element. This API returns a full reference.
            let pointer =
                unsafe { (output.api.gst_child_proxy_get_child_by_index)(output.pointer, 0) };
            if pointer.is_null() {
                return Ok(None);
            }
            output = Element {
                pointer,
                api: output.api.clone(),
            };
            name = output.factory_name();
        }
        if !allow_fake && matches!(name.as_deref(), Some("fakesink" | "fakeaudiosink")) {
            return Err("No usable audio device: automatic output selected a silent test sink. Check the PulseAudio/PipeWire session or select GENEZ_AUDIO_SINK explicitly.".into());
        }
        Ok(name)
    }
    pub fn state(&self, state: c_int) -> Result<(), String> {
        // SAFETY: valid pipeline and GstState enum value selected by adapter.
        let result =
            unsafe { (self.element.api.gst_element_set_state)(self.element.pointer, state) };
        if result == 0 {
            Err(self
                .error()
                .unwrap_or_else(|| "Media state transition failed".into()))
        } else {
            Ok(())
        }
    }
    pub fn prerolled(&self) -> bool {
        let mut state = NULL_STATE;
        let mut pending = 0;
        // SAFETY: writable GstState outputs; zero timeout never blocks the
        // monitor. The async=false branches can still be waiting for data.
        let result = unsafe {
            (self.element.api.gst_element_get_state)(
                self.element.pointer,
                &mut state,
                &mut pending,
                0,
            )
        };
        matches!(result, 1 | 3) && state >= PAUSED && pending == 0
    }
    fn query(&self, duration: bool) -> Option<f64> {
        let mut value = 0_i64;
        let api = &self.element.api;
        // SAFETY: writable gint64 and valid TIME format.
        let result = unsafe {
            if duration {
                (api.gst_element_query_duration)(self.element.pointer, TIME, &mut value)
            } else {
                (api.gst_element_query_position)(self.element.pointer, TIME, &mut value)
            }
        };
        (result != 0 && value >= 0).then_some(value as f64 / 1_000_000_000.)
    }
    pub fn duration(&self) -> Option<f64> {
        self.query(true)
    }
    pub fn position(&self) -> Option<f64> {
        self.query(false)
    }
    pub fn seek(&self, seconds: f64, rate: f64) -> bool {
        if !seconds.is_finite() || seconds < 0. || !rate.is_finite() || rate <= 0. {
            return false;
        }
        let position = (seconds * 1_000_000_000.).min(i64::MAX as f64) as i64;
        // Target a negotiated stream. Sending a seek to the whole pipeline
        // also visits its intentionally unlinked audio/video branch; that
        // branch rejects it even when the real stream performed the seek.
        let target = if self.audio_channels().is_some() {
            self.child("volume")
        } else {
            self.child("video")
        };
        let target = target
            .as_ref()
            .map_or(self.element.pointer, |element| element.pointer);
        // SAFETY: TIME, FLUSH|ACCURATE, SET start and NONE stop are stable enums.
        unsafe {
            if (rate - 1.).abs() < f64::EPSILON {
                (self.element.api.gst_element_seek_simple)(target, TIME, 1 | 2, position) != 0
            } else {
                (self.element.api.gst_element_seek)(target, rate, TIME, 1 | 2, 1, position, 0, -1)
                    != 0
            }
        }
    }
    fn message(&self, mask: c_int) -> Option<Ptr> {
        let api = &self.element.api;
        // SAFETY: get_bus returns owned reference; pop returns owned message.
        unsafe {
            let bus = (api.gst_element_get_bus)(self.element.pointer);
            if bus.is_null() {
                return None;
            }
            let message = (api.gst_bus_timed_pop_filtered)(bus, 0, mask);
            (api.gst_object_unref)(bus);
            (!message.is_null()).then_some(message)
        }
    }
    fn poll(&self) {
        let mut events = self
            .events
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // A single combined filter matters: separate ERROR/EOS filters would
        // discard each other's messages in gst_bus_timed_pop_filtered.
        for _ in 0..64 {
            let Some(message) = self.message(MESSAGE_ERROR | MESSAGE_EOS | MESSAGE_WARNING) else {
                break;
            };
            // SAFETY: message is a live owned GstMessage. ERROR messages use the
            // documented GstMessageError structure; the other filtered type is EOS.
            unsafe {
                if (self.element.api.gst_message_has_name)(message, c"GstMessageError".as_ptr())
                    != 0
                {
                    let mut error = ptr::null_mut();
                    let mut debug = ptr::null_mut();
                    (self.element.api.gst_message_parse_error)(message, &mut error, &mut debug);
                    if !debug.is_null() {
                        (self.element.api.g_free)(debug.cast());
                    }
                    events.0 = Some(self.element.api.error(error, "Native media playback error"));
                } else if (self.element.api.gst_message_has_name)(
                    message,
                    c"GstMessageWarning".as_ptr(),
                ) != 0
                {
                    let mut error = ptr::null_mut();
                    let mut debug = ptr::null_mut();
                    (self.element.api.gst_message_parse_warning)(message, &mut error, &mut debug);
                    if !debug.is_null() {
                        (self.element.api.g_free)(debug.cast());
                    }
                    // Do not transport plugin strings: they may contain paths
                    // or data supplied by a remote resource. The UI receives a
                    // fixed diagnostic, while real errors still reach the DOM.
                    if !error.is_null() {
                        (self.element.api.g_error_free)(error);
                    }
                    crate::diagnostics::record("audio-warning", None, "GStreamer reported a playback warning; check the selected audio output and installed codecs.");
                } else {
                    events.1 = true;
                }
                (self.element.api.gst_mini_object_unref)(message);
            }
        }
    }
    pub fn error(&self) -> Option<String> {
        self.poll();
        self.events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .0
            .take()
    }
    pub fn eos(&self) -> bool {
        self.poll();
        std::mem::take(
            &mut self
                .events
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .1,
        )
    }
    pub fn input_linked(&self, name: &str) -> bool {
        let Some(queue) = self.child(name) else {
            return false;
        };
        // SAFETY: queue stays alive and the static pad reference is released here.
        unsafe {
            let api = &queue.api;
            let pad = (api.gst_element_get_static_pad)(queue.pointer, c"sink".as_ptr());
            if pad.is_null() {
                return false;
            }
            let linked = (api.gst_pad_is_linked)(pad) != 0;
            (api.gst_object_unref)(pad);
            linked
        }
    }
    pub fn audio_channels(&self) -> Option<i32> {
        let volume = self.child("volume")?;
        // SAFETY: owned pad/caps references released on all paths.
        unsafe {
            let api = &volume.api;
            let pad = (api.gst_element_get_static_pad)(volume.pointer, c"sink".as_ptr());
            if pad.is_null() {
                return None;
            }
            let caps = (api.gst_pad_get_current_caps)(pad);
            (api.gst_object_unref)(pad);
            if caps.is_null() {
                return None;
            }
            let structure = (api.gst_caps_get_structure)(caps, 0);
            let mut value = 0;
            let valid = !structure.is_null()
                && (api.gst_structure_get_int)(structure, c"channels".as_ptr(), &mut value) != 0;
            (api.gst_mini_object_unref)(caps);
            valid.then_some(value)
        }
    }
}
impl Element {
    fn factory_name(&self) -> Option<String> {
        // SAFETY: factory is borrowed from this live element; get_name returns
        // an allocated C string which is copied and freed before returning.
        unsafe {
            let factory = (self.api.gst_element_get_factory)(self.pointer);
            if factory.is_null() {
                return None;
            }
            let name = (self.api.gst_object_get_name)(factory);
            if name.is_null() {
                return None;
            }
            let result = CStr::from_ptr(name).to_string_lossy().into_owned();
            (self.api.g_free)(name.cast());
            Some(result)
        }
    }
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.state(NULL_STATE);
    }
}
impl AppSource {
    pub fn push(&self, data: &[u8]) -> Result<(), String> {
        push(&self.element.api, self.element.pointer, data)
    }
    pub fn queued(&self) -> u64 {
        // SAFETY: documented thread-safe appsrc property getter.
        unsafe { (self.element.api.gst_app_src_get_current_level_bytes)(self.element.pointer) }
    }
    pub fn size(&self, bytes: u64) {
        // SAFETY: valid appsrc and nonnegative, checked gint64 byte count.
        unsafe {
            (self.element.api.gst_app_src_set_size)(
                self.element.pointer,
                bytes.min(i64::MAX as u64) as i64,
            )
        };
    }
    pub fn callbacks(&self, callbacks: SourceCallbacks) {
        let state = Box::new(CallbackState {
            callbacks,
            api: self.element.api.clone(),
        });
        let mut callbacks = AppSrcCallbacks {
            need_data: Some(need_data),
            enough_data: None,
            seek_data: Some(seek_data),
            reserved: [ptr::null_mut(); 4],
        };
        // SAFETY: GStreamer copies callbacks, owns the boxed userdata and calls
        // destroy_state once after callbacks can no longer run.
        unsafe {
            (self.element.api.gst_app_src_set_callbacks)(
                self.element.pointer,
                &mut callbacks,
                Box::into_raw(state).cast(),
                Some(destroy_state),
            )
        };
    }
}
fn push(api: &Api, source: Ptr, data: &[u8]) -> Result<(), String> {
    // SAFETY: allocation/copy sizes agree; appsrc_push_buffer consumes the owned
    // GstBuffer even on flow errors. Source always has a live reference.
    unsafe {
        let buffer = (api.gst_buffer_new_allocate)(ptr::null_mut(), data.len(), ptr::null_mut());
        if buffer.is_null() {
            return Err("Unable to allocate native audio buffer".into());
        }
        if (api.gst_buffer_fill)(buffer, 0, data.as_ptr().cast(), data.len()) != data.len() {
            (api.gst_mini_object_unref)(buffer);
            return Err("Incomplete native audio copy".into());
        }
        let flow = (api.gst_app_src_push_buffer)(source, buffer);
        if flow < 0 {
            Err(format!("Native source rejected media buffer ({flow})"))
        } else {
            Ok(())
        }
    }
}
unsafe extern "C" fn need_data(source: Ptr, length: c_uint, user_data: Ptr) {
    // SAFETY: callback state is owned by appsrc and valid until destroy_state.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    // Never unwind across a C frame, including an application callback panic.
    let result = catch_unwind(AssertUnwindSafe(|| (state.callbacks.need)(length)));
    match result {
        Ok(SourceAction::Data(data)) => {
            let _ = push(&state.api, source, &data);
        }
        Ok(SourceAction::Wake) => {}
        _ => {
            // SAFETY: source is supplied by this same live appsrc callback.
            unsafe { (state.api.gst_app_src_end_of_stream)(source) };
        }
    }
}
unsafe extern "C" fn seek_data(_source: Ptr, offset: u64, user_data: Ptr) -> c_int {
    // SAFETY: callback state remains alive throughout this callback.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    c_int::from(catch_unwind(AssertUnwindSafe(|| (state.callbacks.seek)(offset))).unwrap_or(false))
}
unsafe extern "C" fn destroy_state(user_data: Ptr) {
    // SAFETY: unique box was transferred with Box::into_raw; notifier runs once.
    unsafe { drop(Box::from_raw(user_data.cast::<CallbackState>())) };
}
impl AppSink {
    pub fn sample(&self, preroll: bool) -> Option<Sample> {
        // SAFETY: appsink methods return full sample references, timeout is zero.
        let pointer = unsafe {
            if preroll {
                (self.element.api.gst_app_sink_try_pull_preroll)(self.element.pointer, 0)
            } else {
                (self.element.api.gst_app_sink_try_pull_sample)(self.element.pointer, 0)
            }
        };
        (!pointer.is_null()).then(|| Sample {
            pointer,
            api: self.element.api.clone(),
        })
    }
    pub fn eos(&self) -> bool {
        // SAFETY: live GstAppSink reference.
        unsafe { (self.element.api.gst_app_sink_is_eos)(self.element.pointer) != 0 }
    }
}
impl Volume {
    pub fn set(&self, volume: f64, muted: bool) {
        // SAFETY: `volume` is a GObject double and `mute` a promoted gboolean.
        // Property names and terminating NULL are fixed, never page strings.
        unsafe {
            (self.element.api.g_object_set)(
                self.element.pointer,
                c"volume".as_ptr(),
                volume.clamp(0., 10.),
                c"mute".as_ptr(),
                c_int::from(muted),
                ptr::null::<c_char>(),
            )
        };
    }
}
impl Sample {
    pub fn integer(&self, name: &str) -> Option<i32> {
        let name = CString::new(name).ok()?;
        // SAFETY: caps/structure are borrowed from this live owned sample.
        unsafe {
            let caps = (self.api.gst_sample_get_caps)(self.pointer);
            if caps.is_null() {
                return None;
            }
            let structure = (self.api.gst_caps_get_structure)(caps, 0);
            if structure.is_null() {
                return None;
            }
            let mut value = 0;
            ((self.api.gst_structure_get_int)(structure, name.as_ptr(), &mut value) != 0)
                .then_some(value)
        }
    }
    pub fn bytes(&self, limit: usize) -> Option<Vec<u8>> {
        // SAFETY: buffer is borrowed from sample; extract copies to valid Vec.
        unsafe {
            let buffer = (self.api.gst_sample_get_buffer)(self.pointer);
            if buffer.is_null() {
                return None;
            }
            let size = (self.api.gst_buffer_get_size)(buffer);
            if size > limit {
                return None;
            }
            let mut bytes = vec![0; size];
            ((self.api.gst_buffer_extract)(buffer, 0, bytes.as_mut_ptr().cast(), size) == size)
                .then_some(bytes)
        }
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        // SAFETY: sample returned a full GstMiniObject reference, released once.
        unsafe { (self.api.gst_mini_object_unref)(self.pointer) };
    }
}
