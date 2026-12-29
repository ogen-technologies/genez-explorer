//! Private dynamically loaded Linux ABI. Function pointers never outlive the
//! owning libraries. Native contexts are checked by the safe facade.
use libloading::Library;
use std::{
    ffi::{c_char, c_void, CStr, CString},
    sync::{Arc, OnceLock},
};
pub type Ptr = *mut c_void;
pub type EglBool = u32;
pub type EglAttrib = isize;

macro_rules! api {
    ($name:ident { $($field:ident : $symbol:literal ($($arg:ty),*) -> $ret:ty;)* }) => {
        pub struct $name { $(pub $field: unsafe extern "C" fn($($arg),*) -> $ret,)* }
        impl $name {
            unsafe fn load(mut symbol: impl FnMut(&[u8])->Result<*const c_void,String>) ->Result<Self,String> {
                Ok(Self { $($field: {
                    let address=symbol(concat!($symbol,"\0").as_bytes())?;
                    // Each signature below is the EGL/GBM/GL C declaration.
                    if address.is_null(){return Err(format!("Missing native symbol {}",$symbol));}
                    unsafe { std::mem::transmute::<*const c_void, unsafe extern "C" fn($($arg),*) -> $ret>(address) }
                },)* })
            }
        }
    }
}
api!(Egl {
    get_current_display:"eglGetCurrentDisplay"()->Ptr;
    get_current_context:"eglGetCurrentContext"()->Ptr;
    get_proc_address:"eglGetProcAddress"(*const c_char)->*const c_void;
    query_string:"eglQueryString"(Ptr,i32)->*const c_char;
    initialize:"eglInitialize"(Ptr,*mut i32,*mut i32)->EglBool;
    terminate:"eglTerminate"(Ptr)->EglBool;
    get_error:"eglGetError"()->i32;
});
api!(Gbm {
    create_device:"gbm_create_device"(i32)->Ptr;
    device_destroy:"gbm_device_destroy"(Ptr)->();
    bo_create_with_modifiers2:"gbm_bo_create_with_modifiers2"(Ptr,u32,u32,u32,*const u64,u32,u32)->Ptr;
    bo_destroy:"gbm_bo_destroy"(Ptr)->();
    bo_get_fd:"gbm_bo_get_fd"(Ptr)->i32;
    bo_get_stride:"gbm_bo_get_stride"(Ptr)->u32;
    bo_get_offset:"gbm_bo_get_offset"(Ptr,i32)->u32;
    bo_get_modifier:"gbm_bo_get_modifier"(Ptr)->u64;
    bo_get_plane_count:"gbm_bo_get_plane_count"(Ptr)->i32;
});
api!(Extensions {
    get_platform_display:"eglGetPlatformDisplayEXT"(u32,Ptr,*const i32)->Ptr;
    query_display_attrib:"eglQueryDisplayAttribEXT"(Ptr,i32,*mut EglAttrib)->EglBool;
    query_device_string:"eglQueryDeviceStringEXT"(Ptr,i32)->*const c_char;
    query_formats:"eglQueryDmaBufFormatsEXT"(Ptr,i32,*mut i32,*mut i32)->EglBool;
    query_modifiers:"eglQueryDmaBufModifiersEXT"(Ptr,i32,i32,*mut u64,*mut EglBool,*mut i32)->EglBool;
    create_image:"eglCreateImageKHR"(Ptr,Ptr,u32,Ptr,*const i32)->Ptr;
    destroy_image:"eglDestroyImageKHR"(Ptr,Ptr)->EglBool;
    create_sync:"eglCreateSyncKHR"(Ptr,u32,*const i32)->Ptr;
    destroy_sync:"eglDestroySyncKHR"(Ptr,Ptr)->EglBool;
    wait_sync:"eglWaitSyncKHR"(Ptr,Ptr,i32)->i32;
    dup_fence:"eglDupNativeFenceFDANDROID"(Ptr,Ptr)->i32;
    image_target_texture:"glEGLImageTargetTexture2DOES"(u32,Ptr)->();
});
api!(Gl {
    get_string:"glGetString"(u32)->*const u8;
    get_integer:"glGetIntegerv"(u32,*mut i32)->();
    get_boolean:"glGetBooleanv"(u32,*mut u8)->();
    get_error:"glGetError"()->u32;
    is_enabled:"glIsEnabled"(u32)->u8;
    enable:"glEnable"(u32)->();
    disable:"glDisable"(u32)->();
    active_texture:"glActiveTexture"(u32)->();
    gen_textures:"glGenTextures"(i32,*mut u32)->();
    delete_textures:"glDeleteTextures"(i32,*const u32)->();
    bind_texture:"glBindTexture"(u32,u32)->();
    bind_sampler:"glBindSampler"(u32,u32)->();
    tex_parameter:"glTexParameteri"(u32,u32,i32)->();
    gen_framebuffers:"glGenFramebuffers"(i32,*mut u32)->();
    delete_framebuffers:"glDeleteFramebuffers"(i32,*const u32)->();
    bind_framebuffer:"glBindFramebuffer"(u32,u32)->();
    framebuffer_texture:"glFramebufferTexture2D"(u32,u32,u32,u32,i32)->();
    check_framebuffer:"glCheckFramebufferStatus"(u32)->u32;
    blit_framebuffer:"glBlitFramebuffer"(i32,i32,i32,i32,i32,i32,i32,i32,u32,u32)->();
    create_shader:"glCreateShader"(u32)->u32;
    shader_source:"glShaderSource"(u32,i32,*const *const c_char,*const i32)->();
    compile_shader:"glCompileShader"(u32)->();
    get_shader:"glGetShaderiv"(u32,u32,*mut i32)->();
    get_shader_log:"glGetShaderInfoLog"(u32,i32,*mut i32,*mut c_char)->();
    delete_shader:"glDeleteShader"(u32)->();
    create_program:"glCreateProgram"()->u32;
    attach_shader:"glAttachShader"(u32,u32)->();
    link_program:"glLinkProgram"(u32)->();
    get_program:"glGetProgramiv"(u32,u32,*mut i32)->();
    get_program_log:"glGetProgramInfoLog"(u32,i32,*mut i32,*mut c_char)->();
    delete_program:"glDeleteProgram"(u32)->();
    use_program:"glUseProgram"(u32)->();
    get_uniform:"glGetUniformLocation"(u32,*const c_char)->i32;
    uniform_1i:"glUniform1i"(i32,i32)->();
    uniform_1f:"glUniform1f"(i32,f32)->();
    uniform_2f:"glUniform2f"(i32,f32,f32)->();
    uniform_4f:"glUniform4f"(i32,f32,f32,f32,f32)->();
    gen_vertex_arrays:"glGenVertexArrays"(i32,*mut u32)->();
    bind_vertex_array:"glBindVertexArray"(u32)->();
    delete_vertex_arrays:"glDeleteVertexArrays"(i32,*const u32)->();
    viewport:"glViewport"(i32,i32,i32,i32)->();
    scissor:"glScissor"(i32,i32,i32,i32)->();
    blend_func:"glBlendFuncSeparate"(u32,u32,u32,u32)->();
    blend_equation:"glBlendEquationSeparate"(u32,u32)->();
    color_mask:"glColorMask"(u8,u8,u8,u8)->();
    draw_arrays:"glDrawArrays"(u32,i32,i32)->();
    flush:"glFlush"()->();
});

// This interface is loaded only for the one-time startup diagnostic. The
// presentation path deliberately exposes no pixel readback operation.
api!(DiagnosticGl {
    clear_color:"glClearColor"(f32,f32,f32,f32)->();
    clear:"glClear"(u32)->();
    get_float:"glGetFloatv"(u32,*mut f32)->();
    read_pixels:"glReadPixels"(i32,i32,i32,i32,u32,u32,*mut c_void)->();
    bind_buffer:"glBindBuffer"(u32,u32)->();
    pixel_store:"glPixelStorei"(u32,i32)->();
});

pub struct Api {
    pub egl: Egl,
    pub gbm: Gbm,
    pub ext: Extensions,
    pub gl: Gl,
    _egl: Library,
    _gbm: Library,
    _gl: Option<Library>,
}
impl Api {
    pub fn diagnostic(&self) -> Result<DiagnosticGl, String> {
        unsafe {
            DiagnosticGl::load(|name| {
                let symbol = (self.egl.get_proc_address)(name.as_ptr().cast());
                if symbol.is_null() {
                    Err(format!(
                        "Missing GPU diagnostic symbol {}",
                        String::from_utf8_lossy(name)
                    ))
                } else {
                    Ok(symbol)
                }
            })
        }
    }
    pub fn load() -> Result<Arc<Self>, String> {
        static API: OnceLock<Result<Arc<Api>, String>> = OnceLock::new();
        API.get_or_init(|| unsafe { Self::load_inner().map(Arc::new) })
            .clone()
    }
    unsafe fn load_inner() -> Result<Self, String> {
        let egl_lib =
            unsafe { Library::new("libEGL.so.1") }.map_err(|e| format!("EGL unavailable: {e}"))?;
        let gbm_lib =
            unsafe { Library::new("libgbm.so.1") }.map_err(|e| format!("GBM unavailable: {e}"))?;
        let gl_lib = unsafe { Library::new("libGL.so.1") }.ok();
        let direct = |lib: &Library, n: &[u8]| {
            unsafe { lib.get::<*const c_void>(n) }
                .map(|p| *p)
                .map_err(|_| format!("Missing native symbol {}", String::from_utf8_lossy(n)))
        };
        let egl = unsafe { Egl::load(|n| direct(&egl_lib, n)) }?;
        let gbm = unsafe { Gbm::load(|n| direct(&gbm_lib, n)) }?;
        let lookup = |n: &[u8]| {
            let ptr = unsafe { (egl.get_proc_address)(n.as_ptr().cast()) };
            if !ptr.is_null() {
                return Ok(ptr);
            }
            if let Ok(p) = direct(&egl_lib, n) {
                return Ok(p);
            }
            if let Some(lib) = &gl_lib {
                if let Ok(p) = direct(lib, n) {
                    return Ok(p);
                }
            }
            Err(format!(
                "Missing GPU extension symbol {}",
                String::from_utf8_lossy(n)
            ))
        };
        let ext = unsafe { Extensions::load(lookup) }?;
        let gl = unsafe { Gl::load(lookup) }?;
        Ok(Self {
            egl,
            gbm,
            ext,
            gl,
            _egl: egl_lib,
            _gbm: gbm_lib,
            _gl: gl_lib,
        })
    }
    pub fn egl_error(&self, what: &str) -> String {
        format!("{what} (EGL 0x{:x})", unsafe { (self.egl.get_error)() })
    }
}
pub unsafe fn string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}
pub fn cstring(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| "NUL in GPU shader source".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn null_symbol_fails_before_constructing_native_function_pointers() {
        // SAFETY: the stub always returns null and no function is called.
        let result = unsafe { super::Egl::load(|_| Ok(std::ptr::null())) };
        assert!(result.is_err());
    }
}
