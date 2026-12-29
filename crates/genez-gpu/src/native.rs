use crate::{
    ffi::{self, Api, Ptr},
    Capabilities, DeviceId, DrawParams, FormatModifier, SurfaceDescriptor, DRM_FORMAT_ABGR8888,
    DRM_FORMAT_ARGB8888,
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    fs::OpenOptions,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd},
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    ptr,
    rc::Rc,
    sync::{Arc, Mutex},
    thread::ThreadId,
    time::{Duration, Instant},
};

/// Return unused native rendering allocations to Linux after a hidden
/// compositor has dropped its caches. No live surface is unmapped. This can
/// take allocator locks, so the caller must keep it off the presentation path.
pub fn release_unused_render_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: glibc's thread-safe malloc_trim takes only a padding amount.
    // It operates on allocator-owned free pages and takes no application pointers.
    unsafe {
        libc::malloc_trim(0);
    }
}

const NONE: i32 = 0x3038;
const TEXTURE_2D: u32 = 0x0de1;
const FRAMEBUFFER: u32 = 0x8d40;
const READ_FRAMEBUFFER: u32 = 0x8ca8;
const DRAW_FRAMEBUFFER: u32 = 0x8ca9;
const COLOR_ATTACHMENT0: u32 = 0x8ce0;
const SCISSOR_TEST: u32 = 0x0c11;
const TEXTURE0: u32 = 0x84c0;
const GBM_RENDERING: u32 = 1 << 2;

fn owned_fd(fd: i32) -> Result<OwnedFd, String> {
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(fd)
}
pub fn device_id(fd: BorrowedFd<'_>) -> Result<DeviceId, String> {
    let file = std::fs::File::from(fd.try_clone_to_owned().map_err(|e| e.to_string())?);
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.file_type().is_char_device() {
        return Err("GPU render node must be a character device".into());
    }
    let id = DeviceId {
        major: libc::major(metadata.rdev()),
        minor: libc::minor(metadata.rdev()),
    };
    if id.major != 226 || id.minor < 128 {
        return Err("The descriptor is not a Linux DRM render node".into());
    }
    Ok(id)
}
fn open_node(path: &std::path::Path) -> Result<OwnedFd, String> {
    if !path.starts_with("/dev/dri")
        || !path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("renderD"))
    {
        return Err("EGL did not identify a DRM render node".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| format!("DRM render node unavailable: {e}"))?;
    let fd: OwnedFd = file.into();
    device_id(fd.as_fd())?;
    Ok(fd)
}

struct DeviceInner {
    api: Arc<Api>,
    fd: OwnedFd,
    gbm: Ptr,
    lock: Mutex<()>,
}
// GBM operations are serialized on the device. Buffers own the device and their
// backing FD; this does not make any EGL or GL context transferable.
unsafe impl Send for DeviceInner {}
unsafe impl Sync for DeviceInner {}
impl Drop for DeviceInner {
    fn drop(&mut self) {
        unsafe { (self.api.gbm.device_destroy)(self.gbm) }
    }
}

#[derive(Clone)]
pub struct Allocator {
    device: Arc<DeviceInner>,
}
impl Allocator {
    pub fn new(fd: OwnedFd) -> Result<Self, String> {
        device_id(fd.as_fd())?;
        let api = Api::load()?;
        let gbm = unsafe { (api.gbm.create_device)(fd.as_raw_fd()) };
        if gbm.is_null() {
            return Err("GBM cannot open the negotiated render node".into());
        }
        Ok(Self {
            device: Arc::new(DeviceInner {
                api,
                fd,
                gbm,
                lock: Mutex::new(()),
            }),
        })
    }
    pub fn device(&self) -> Result<DeviceId, String> {
        device_id(self.device.fd.as_fd())
    }
    pub fn allocate(
        &self,
        width: u32,
        height: u32,
        format: FormatModifier,
    ) -> Result<Surface, String> {
        crate::validate_size(width, height)?;
        if !matches!(format.format, DRM_FORMAT_ABGR8888 | DRM_FORMAT_ARGB8888)
            || format.modifier == 0x00ff_ffff_ffff_ffff
        {
            return Err("Only explicitly described RGB GPU buffers are supported".into());
        }
        let guard = self
            .device
            .lock
            .lock()
            .map_err(|_| "GBM allocator is poisoned")?;
        let bo = unsafe {
            (self.device.api.gbm.bo_create_with_modifiers2)(
                self.device.gbm,
                width,
                height,
                format.format,
                &format.modifier,
                1,
                GBM_RENDERING,
            )
        };
        if bo.is_null() {
            return Err("GBM rejected the negotiated format/modifier".into());
        }
        let result = (|| {
            let api = &self.device.api;
            if unsafe { (api.gbm.bo_get_plane_count)(bo) } != 1 {
                return Err("GBM allocated more than one RGB plane".into());
            }
            let desc = SurfaceDescriptor {
                width,
                height,
                format: format.format,
                modifier: unsafe { (api.gbm.bo_get_modifier)(bo) },
                stride: unsafe { (api.gbm.bo_get_stride)(bo) },
                offset: unsafe { (api.gbm.bo_get_offset)(bo, 0) },
            };
            desc.validate()?;
            if desc.modifier != format.modifier {
                return Err("GBM changed the negotiated modifier".into());
            }
            Ok(desc)
        })();
        let descriptor = match result {
            Ok(d) => d,
            Err(e) => {
                unsafe { (self.device.api.gbm.bo_destroy)(bo) };
                return Err(e);
            }
        };
        drop(guard);
        Ok(Surface {
            inner: Arc::new(BufferInner {
                device: self.device.clone(),
                bo,
                descriptor,
            }),
        })
    }
}
struct BufferInner {
    device: Arc<DeviceInner>,
    bo: Ptr,
    descriptor: SurfaceDescriptor,
}
unsafe impl Send for BufferInner {}
unsafe impl Sync for BufferInner {}
impl Drop for BufferInner {
    fn drop(&mut self) {
        let _guard = self
            .device
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe { (self.device.api.gbm.bo_destroy)(self.bo) }
    }
}
#[derive(Clone)]
pub struct Surface {
    inner: Arc<BufferInner>,
}
impl Surface {
    pub fn descriptor(&self) -> &SurfaceDescriptor {
        &self.inner.descriptor
    }
    pub fn export_fd(&self) -> Result<OwnedFd, String> {
        let _guard = self
            .inner
            .device
            .lock
            .lock()
            .map_err(|_| "GBM allocator is poisoned")?;
        owned_fd(unsafe { (self.inner.device.api.gbm.bo_get_fd)(self.inner.bo) })
    }
    pub fn duplicate_fd(&self) -> Result<OwnedFd, String> {
        self.export_fd()
    }
}

struct DisplayInner {
    allocator: Allocator,
    display: Ptr,
}
unsafe impl Send for DisplayInner {}
unsafe impl Sync for DisplayInner {}
impl Drop for DisplayInner {
    fn drop(&mut self) {
        unsafe { (self.allocator.device.api.egl.terminate)(self.display) };
    }
}
/// Keeps a GBM device and its initialized EGLDisplay alive across every cloned
/// Surfman connection, including WebGL's independently retained connections.
#[derive(Clone)]
pub struct DisplayLease {
    inner: Arc<DisplayInner>,
}
impl DisplayLease {
    pub fn from_render_node(fd: OwnedFd) -> Result<Self, String> {
        let allocator = Allocator::new(fd)?;
        let api = &allocator.device.api;
        let display = unsafe {
            (api.ext.get_platform_display)(0x31d7, allocator.device.gbm, [NONE].as_ptr())
        };
        if display.is_null() {
            return Err(api.egl_error("EGL GBM display creation failed"));
        }
        let (mut major, mut minor) = (0, 0);
        if unsafe { (api.egl.initialize)(display, &mut major, &mut minor) } == 0 {
            return Err(api.egl_error("EGL GBM initialization failed"));
        }
        let extensions = unsafe { ffi::string((api.egl.query_string)(display, 0x3055)) };
        if !extensions
            .split_ascii_whitespace()
            .any(|extension| extension == "EGL_KHR_surfaceless_context")
        {
            unsafe { (api.egl.terminate)(display) };
            return Err("The GBM EGL display cannot create surfaceless contexts".into());
        }
        Ok(Self {
            inner: Arc::new(DisplayInner { allocator, display }),
        })
    }
    pub fn device(&self) -> Result<DeviceId, String> {
        self.inner.allocator.device()
    }
    pub fn device_id(&self) -> Result<DeviceId, String> {
        self.device()
    }
    /// # Safety
    /// Only the Surfman native adapter may use this handle. It must retain a
    /// clone of this lease for every connection/context using the display.
    pub unsafe fn egl_display(&self) -> *mut c_void {
        self.inner.display
    }
}

#[derive(Clone)]
pub struct Context {
    inner: Rc<ContextInner>,
}
struct ContextInner {
    api: Arc<Api>,
    display: Ptr,
    context: Ptr,
    thread: ThreadId,
    capabilities: Capabilities,
    lease: Option<DisplayLease>,
    gles: bool,
    samplers: bool,
    garbage: RefCell<Vec<Resource>>,
    page_program: RefCell<Option<Program>>,
    effects_program: RefCell<Option<Program>>,
    validated_format: Cell<Option<FormatModifier>>,
}
impl ContextInner {
    fn is_current(&self) -> bool {
        self.thread == std::thread::current().id()
            && unsafe {
                (self.api.egl.get_current_display)() == self.display
                    && (self.api.egl.get_current_context)() == self.context
            }
    }
    fn check(&self) -> Result<(), String> {
        if self.is_current() {
            Ok(())
        } else {
            Err("GPU operation requires its original current EGL context/thread".into())
        }
    }
    fn dispose(&self, resource: Resource) {
        if self.is_current() {
            unsafe { resource.destroy(&self.api, self.display) }
        } else {
            self.garbage.borrow_mut().push(resource)
        }
    }
}
impl Drop for ContextInner {
    fn drop(&mut self) {
        if self.is_current() {
            for resource in self.garbage.get_mut().drain(..) {
                unsafe { resource.destroy(&self.api, self.display) }
            }
            for cache in [&mut self.page_program, &mut self.effects_program] {
                if let Some(program) = cache.get_mut().take() {
                    unsafe { program.destroy(&self.api) }
                }
            }
        } else {
            // EGLImage belongs to the retained display, not to GL's context
            // object namespace. EGL permits destroying it without a current
            // context. Do that before the owner's display lease is dropped;
            // abandoned texture/FBO names remain for context teardown alone.
            for mut resource in self.garbage.get_mut().drain(..) {
                unsafe { resource.destroy_image(&self.api, self.display) }
            }
        }
        // A lost external context owns its remaining GL objects. Never invoke
        // GL through a different context to try to clean them up. Callers clear
        // imports and flush_deletions before destroying their EGL owner.
    }
}
impl Context {
    pub fn current() -> Result<Self, String> {
        Self::query(None)
    }
    /// The confined renderer may only use the GBM display created from the
    /// descriptor delivered by the host. Never reopen the DRM path here.
    pub fn from_display_lease(lease: &DisplayLease) -> Result<Self, String> {
        Self::query(Some(lease.clone()))
    }
    fn query(lease: Option<DisplayLease>) -> Result<Self, String> {
        let api = Api::load()?;
        let display = unsafe { (api.egl.get_current_display)() };
        let context = unsafe { (api.egl.get_current_context)() };
        if display.is_null() || context.is_null() {
            return Err("No current EGL context; CPU presentation remains available".into());
        }
        let extensions = unsafe { ffi::string((api.egl.query_string)(display, 0x3055)) };
        let has = |name: &str| extensions.split_ascii_whitespace().any(|e| e == name);
        for extension in [
            "EGL_EXT_image_dma_buf_import",
            "EGL_EXT_image_dma_buf_import_modifiers",
            "EGL_ANDROID_native_fence_sync",
            "EGL_KHR_wait_sync",
        ] {
            if !has(extension) {
                return Err(format!("GPU sharing requires {extension}"));
            }
        }
        let mut device = 0isize;
        if unsafe { (api.ext.query_display_attrib)(display, 0x322c, &mut device) } == 0 {
            return Err(api.egl_error("EGL device query failed"));
        }
        let node = unsafe { ffi::string((api.ext.query_device_string)(device as Ptr, 0x3377)) };
        let render_node = PathBuf::from(node);
        let device = if let Some(lease) = &lease {
            let device = lease.device()?;
            if display != lease.inner.display
                || render_node != std::path::Path::new(&format!("/dev/dri/renderD{}", device.minor))
            {
                return Err("EGL display does not match the negotiated DRM device".into());
            }
            device
        } else {
            device_id(open_node(&render_node)?.as_fd())?
        };
        let renderer = unsafe { ffi::string((api.gl.get_string)(0x1f01).cast()) };
        let version = unsafe { ffi::string((api.gl.get_string)(0x1f02).cast()) };
        if [
            "llvmpipe",
            "softpipe",
            "software",
            "swrast",
            "swiftshader",
            "lavapipe",
        ]
        .iter()
        .any(|s| renderer.to_ascii_lowercase().contains(s))
        {
            return Err(
                "A software GL renderer cannot activate shared hardware presentation".into(),
            );
        }
        let formats = query_formats(&api, display)?;
        if formats.is_empty() {
            return Err("No sampleable one-plane RGB DMA-BUF format/modifier is available".into());
        }
        Ok(Self {
            inner: Rc::new(ContextInner {
                api,
                display,
                context,
                thread: std::thread::current().id(),
                capabilities: Capabilities {
                    device,
                    render_node,
                    renderer,
                    formats,
                    native_fences: true,
                },
                lease,
                gles: version.starts_with("OpenGL ES"),
                samplers: sampler_objects_supported(&version),
                garbage: RefCell::new(Vec::new()),
                page_program: RefCell::new(None),
                effects_program: RefCell::new(None),
                validated_format: Cell::new(None),
            }),
        })
    }
    pub fn capabilities(&self) -> &Capabilities {
        &self.inner.capabilities
    }
    /// The modifier successfully exercised by the startup sharing diagnostic.
    /// Hosts should advertise this modifier rather than an untested preference.
    pub fn validated_format(&self) -> Option<FormatModifier> {
        self.inner.validated_format.get()
    }
    /// Exercises real GBM allocation, EGL import, shader orientation, alpha and
    /// native acquire/release fences before enabling shared presentation.
    ///
    /// This is the sole production readback: a bounded 16x16 (1 KiB) diagnostic
    /// once per successfully initialized context. Steady-state page presentation
    /// never reads pixels. A missing capability or failed probe selects CPU.
    pub fn self_test_shared_surface(&self) -> Result<(), String> {
        self.flush_deletions()?;
        if self.validated_format().is_some() {
            return Ok(());
        }
        let diagnostic = self.inner.api.diagnostic()?;
        let _state = GlState::capture(&self.inner);
        let _diagnostic_state = DiagnosticState::capture(&self.inner, &diagnostic);
        let allocator = match &self.inner.lease {
            Some(lease) => lease.inner.allocator.clone(),
            None => Allocator::new(self.render_node_fd()?)?,
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut failure = String::from("No allocatable RGB modifier");
        for &format in self.capabilities().formats.iter().take(16) {
            if Instant::now() >= deadline {
                return Err(format!(
                    "GPU startup diagnostic deadline exceeded: {failure}"
                ));
            }
            // Keep both GBM owners alive until their EGLImage/FBO imports are
            // dropped; never infer BO ownership from an exported descriptor.
            let candidates = (|| {
                let source_buffer = allocator.allocate(16, 16, format)?;
                let target_buffer = allocator.allocate(16, 16, format)?;
                let source_fd = source_buffer.export_fd()?;
                let target_fd = target_buffer.export_fd()?;
                let source = self.import_surface(source_buffer.descriptor(), source_fd.as_fd())?;
                let target = self.import_surface(target_buffer.descriptor(), target_fd.as_fd())?;
                Ok::<_, String>((source_buffer, target_buffer, source, target))
            })();
            let (_source_buffer, _target_buffer, source, target) = match candidates {
                Ok(value) => value,
                Err(error) => {
                    failure = error;
                    continue;
                }
            };
            // After the first renderable import, semantic failures are final:
            // no retry may introduce a second diagnostic pixel readback.
            let gl = &self.inner.api.gl;
            unsafe {
                (gl.color_mask)(1, 1, 1, 1);
                if !self.inner.gles {
                    (gl.disable)(0x8db9); // encoded-byte RGB, as in presentation
                }
                (gl.disable)(0x0bd0); // DITHER
                (gl.disable)(0x8c89); // RASTERIZER_DISCARD
                (gl.bind_framebuffer)(FRAMEBUFFER, source.resource.as_ref().unwrap().framebuffer);
                (gl.enable)(SCISSOR_TEST);
                for (index, color) in DIAGNOSTIC_COLORS.iter().enumerate() {
                    (gl.scissor)((index % 2) as i32 * 8, (index / 2) as i32 * 8, 8, 8);
                    (diagnostic.clear_color)(
                        color[0] as f32 / 255.0,
                        color[1] as f32 / 255.0,
                        color[2] as f32 / 255.0,
                        color[3] as f32 / 255.0,
                    );
                    (diagnostic.clear)(0x4000);
                }
                (gl.bind_framebuffer)(FRAMEBUFFER, target.resource.as_ref().unwrap().framebuffer);
                (gl.disable)(SCISSOR_TEST);
                (diagnostic.clear_color)(0.0, 0.0, 0.0, 0.0);
                (diagnostic.clear)(0x4000);
            }
            source.draw(DrawParams {
                viewport: [16, 16],
                rect: [0.0, 0.0, 16.0, 16.0],
                clip: [0, 0, 16, 16],
                clip_corner_radius: [0.0; 4],
                flip_y: true,
                opacity: 1.0,
                blur_radius: 0.0,
            })?;
            let acquire = self.export_fence()?;
            wait_diagnostic_fence(acquire.as_fd(), deadline)?;
            self.wait_fence(acquire)?;
            let release = self.export_fence()?;
            wait_diagnostic_fence(release.as_fd(), deadline)?;
            self.wait_fence(release)?;
            let mut pixels = [0u8; 16 * 16 * 4];
            unsafe {
                // Neutralize host pixel-pack state so this fixed-size Rust
                // array can never be treated as a PBO offset or overrun by a
                // row-length/skip setting. The diagnostic guard restores it.
                (diagnostic.bind_buffer)(0x88eb, 0); // PIXEL_PACK_BUFFER
                for (key, value) in [(0x0d05, 1), (0x0d02, 0), (0x0d03, 0), (0x0d04, 0)] {
                    (diagnostic.pixel_store)(key, value);
                }
                (diagnostic.read_pixels)(0, 0, 16, 16, 0x1908, 0x1401, pixels.as_mut_ptr().cast());
            }
            let error = unsafe { (gl.get_error)() };
            if error != 0 {
                return Err(format!(
                    "GPU startup diagnostic readback failed (GL 0x{error:x})"
                ));
            }
            validate_diagnostic_pixels(&pixels)?;
            drop(source);
            drop(target);
            self.flush_deletions()?;
            self.inner.validated_format.set(Some(format));
            return Ok(());
        }
        Err(format!("GPU startup sharing diagnostic failed: {failure}"))
    }
    pub fn render_node_fd(&self) -> Result<OwnedFd, String> {
        match &self.inner.lease {
            Some(lease) => lease
                .inner
                .allocator
                .device
                .fd
                .try_clone()
                .map_err(|e| e.to_string()),
            None => open_node(&self.inner.capabilities.render_node),
        }
    }
    pub fn is_current(&self) -> bool {
        self.inner.is_current()
    }
    pub fn flush_deletions(&self) -> Result<(), String> {
        self.inner.check()?;
        for resource in self.inner.garbage.borrow_mut().drain(..) {
            unsafe { resource.destroy(&self.inner.api, self.inner.display) }
        }
        Ok(())
    }
    pub fn allocate_surface(
        &self,
        width: u32,
        height: u32,
        format: FormatModifier,
    ) -> Result<Surface, String> {
        Allocator::new(self.render_node_fd()?)?.allocate(width, height, format)
    }
    pub fn import_surface(
        &self,
        descriptor: &SurfaceDescriptor,
        fd: BorrowedFd<'_>,
    ) -> Result<ImportedSurface, String> {
        self.flush_deletions()?;
        descriptor.validate()?;
        if !self
            .capabilities()
            .formats
            .contains(&descriptor.format_modifier())
        {
            return Err("DMA-BUF modifier was not negotiated on this EGL display".into());
        }
        let metadata = std::fs::File::from(fd.try_clone_to_owned().map_err(|e| e.to_string())?)
            .metadata()
            .map_err(|e| e.to_string())?;
        if metadata.len() > 0 && metadata.len() < descriptor.byte_extent()? {
            return Err("DMA-BUF descriptor exceeds the actual buffer size".into());
        }
        let state = GlState::capture(&self.inner);
        let a = [
            0x3057,
            descriptor.width as i32,
            0x3056,
            descriptor.height as i32,
            0x3271,
            descriptor.format as i32,
            0x3272,
            fd.as_raw_fd(),
            0x3273,
            descriptor.offset as i32,
            0x3274,
            descriptor.stride as i32,
            0x3443,
            descriptor.modifier as u32 as i32,
            0x3444,
            (descriptor.modifier >> 32) as u32 as i32,
            NONE,
        ];
        let image = unsafe {
            (self.inner.api.ext.create_image)(
                self.inner.display,
                ptr::null_mut(),
                0x3270,
                ptr::null_mut(),
                a.as_ptr(),
            )
        };
        if image.is_null() {
            return Err(self.inner.api.egl_error("DMA-BUF EGL image import failed"));
        }
        let mut resource = Resource {
            image,
            texture: 0,
            framebuffer: 0,
        };
        let gl = &self.inner.api.gl;
        unsafe {
            (gl.active_texture)(TEXTURE0);
            (gl.gen_textures)(1, &mut resource.texture);
            (gl.bind_texture)(TEXTURE_2D, resource.texture);
            (self.inner.api.ext.image_target_texture)(TEXTURE_2D, image);
            (gl.tex_parameter)(TEXTURE_2D, 0x2801, 0x2601);
            (gl.tex_parameter)(TEXTURE_2D, 0x2800, 0x2601);
            (gl.tex_parameter)(TEXTURE_2D, 0x2802, 0x812f);
            (gl.tex_parameter)(TEXTURE_2D, 0x2803, 0x812f);
            (gl.gen_framebuffers)(1, &mut resource.framebuffer);
            (gl.bind_framebuffer)(FRAMEBUFFER, resource.framebuffer);
            (gl.framebuffer_texture)(
                FRAMEBUFFER,
                COLOR_ATTACHMENT0,
                TEXTURE_2D,
                resource.texture,
                0,
            );
        }
        if unsafe { (gl.check_framebuffer)(FRAMEBUFFER) } != 0x8cd5
            || unsafe { (gl.get_error)() } != 0
        {
            unsafe { resource.destroy(&self.inner.api, self.inner.display) };
            return Err("Imported RGB DMA-BUF is not a complete renderable 2D framebuffer".into());
        }
        drop(state);
        Ok(ImportedSurface {
            context: self.clone(),
            descriptor: descriptor.clone(),
            resource: Some(resource),
        })
    }
    pub fn wait_fence(&self, fd: OwnedFd) -> Result<(), String> {
        self.inner.check()?;
        let attrs = [0x3145, fd.as_raw_fd(), NONE];
        let sync =
            unsafe { (self.inner.api.ext.create_sync)(self.inner.display, 0x3144, attrs.as_ptr()) };
        if sync.is_null() {
            return Err(self.inner.api.egl_error("Native GPU fence import failed"));
        }
        // EGL owns the imported descriptor after successful eglCreateSyncKHR.
        let _ = fd.into_raw_fd();
        let success = unsafe { (self.inner.api.ext.wait_sync)(self.inner.display, sync, 0) };
        unsafe { (self.inner.api.ext.destroy_sync)(self.inner.display, sync) };
        if success == 0 {
            Err(self.inner.api.egl_error("Native GPU wait failed"))
        } else {
            Ok(())
        }
    }
    pub fn export_fence(&self) -> Result<OwnedFd, String> {
        self.inner.check()?;
        let attrs = [0x3145, -1, NONE];
        let sync =
            unsafe { (self.inner.api.ext.create_sync)(self.inner.display, 0x3144, attrs.as_ptr()) };
        if sync.is_null() {
            return Err(self.inner.api.egl_error("Native GPU fence creation failed"));
        }
        unsafe { (self.inner.api.gl.flush)() };
        let fd = unsafe { (self.inner.api.ext.dup_fence)(self.inner.display, sync) };
        unsafe { (self.inner.api.ext.destroy_sync)(self.inner.display, sync) };
        owned_fd(fd)
    }
}

fn query_formats(api: &Api, display: Ptr) -> Result<Vec<FormatModifier>, String> {
    let mut count = 0;
    if unsafe { (api.ext.query_formats)(display, 0, ptr::null_mut(), &mut count) } == 0
        || !(1..=256).contains(&count)
    {
        return Err("Invalid EGL DMA-BUF format count".into());
    }
    let mut formats = vec![0; count as usize];
    if unsafe { (api.ext.query_formats)(display, count, formats.as_mut_ptr(), &mut count) } == 0 {
        return Err(api.egl_error("DMA-BUF format query failed"));
    }
    let mut supported = Vec::new();
    for format in formats
        .into_iter()
        .take(count.max(0) as usize)
        .filter(|f| matches!(*f as u32, DRM_FORMAT_ABGR8888 | DRM_FORMAT_ARGB8888))
    {
        let mut count = 0;
        if unsafe {
            (api.ext.query_modifiers)(
                display,
                format,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut count,
            )
        } == 0
            || !(1..=512).contains(&count)
        {
            continue;
        }
        let mut modifiers = vec![0; count as usize];
        let mut external = vec![0; count as usize];
        if unsafe {
            (api.ext.query_modifiers)(
                display,
                format,
                count,
                modifiers.as_mut_ptr(),
                external.as_mut_ptr(),
                &mut count,
            )
        } == 0
        {
            continue;
        }
        for (modifier, external) in modifiers
            .into_iter()
            .zip(external)
            .take(count.max(0) as usize)
        {
            if external == 0 && modifier != 0x00ff_ffff_ffff_ffff {
                supported.push(FormatModifier {
                    format: format as u32,
                    modifier,
                })
            }
        }
    }
    prefer_device_layout(&mut supported);
    Ok(supported)
}

// The producer and consumer use the very same render node. Probe the first
// GPU-native layout before linear storage, keeping both linear formats in the
// bounded startup trial. The import, pixel and fence checks remain mandatory.
fn prefer_device_layout(formats: &mut Vec<FormatModifier>) {
    let mut seen = std::collections::HashSet::new();
    formats.retain(|f| seen.insert(*f));
    let preferred = formats.iter().copied().find(|f| f.modifier != 0);
    formats.sort_by_key(|f| {
        (
            Some(*f) != preferred,
            f.modifier != 0,
            f.format != DRM_FORMAT_ABGR8888,
        )
    });
}

fn sampler_objects_supported(version: &str) -> bool {
    let version_number = version.split_ascii_whitespace().find_map(|part| {
        let (major, minor) = part.split_once('.')?;
        Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
    });
    version_number.is_some_and(|number| {
        number
            >= if version.starts_with("OpenGL ES") {
                (3, 0)
            } else {
                (3, 3)
            }
    })
}

const DIAGNOSTIC_COLORS: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [64, 64, 64, 128], // premultiplied alpha must survive exactly once
];
fn validate_diagnostic_pixels(pixels: &[u8; 16 * 16 * 4]) -> Result<(), String> {
    for (index, expected) in DIAGNOSTIC_COLORS.iter().enumerate() {
        let x = 4 + (index % 2) * 8;
        let y = 4 + (index / 2) * 8;
        let actual = &pixels[(y * 16 + x) * 4..][..4];
        if actual.iter().zip(expected).any(|(a, b)| a.abs_diff(*b) > 1) {
            return Err(format!(
                "GPU startup diagnostic color/orientation/alpha mismatch at ({x},{y}): {actual:?}, expected {expected:?}"
            ));
        }
    }
    Ok(())
}
fn wait_diagnostic_fence(fd: BorrowedFd<'_>, deadline: Instant) -> Result<(), String> {
    loop {
        if fence_ready(fd).map_err(|e| format!("GPU diagnostic fence failed: {e}"))? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("GPU startup diagnostic fence timed out".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

// Startup-only state: keeping these reads out of GlState avoids any per-frame
// cost. Pixel-pack restoration is mandatory for safe bounded CPU readback.
struct DiagnosticState<'a> {
    owner: &'a ContextInner,
    gl: &'a ffi::DiagnosticGl,
    clear: [f32; 4],
    pack_buffer: i32,
    pack: [i32; 4],
    enabled: [bool; 2],
}
impl<'a> DiagnosticState<'a> {
    fn capture(owner: &'a ContextInner, gl: &'a ffi::DiagnosticGl) -> Self {
        let integer = |key| {
            let mut value = 0;
            unsafe { (owner.api.gl.get_integer)(key, &mut value) };
            value
        };
        let mut clear = [0.0; 4];
        unsafe { (gl.get_float)(0x0c22, clear.as_mut_ptr()) };
        Self {
            owner,
            gl,
            clear,
            pack_buffer: integer(0x88ed),
            pack: [
                integer(0x0d05),
                integer(0x0d02),
                integer(0x0d03),
                integer(0x0d04),
            ],
            enabled: [0x0bd0, 0x8c89].map(|cap| unsafe { (owner.api.gl.is_enabled)(cap) != 0 }),
        }
    }
}
impl Drop for DiagnosticState<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.gl.clear_color)(self.clear[0], self.clear[1], self.clear[2], self.clear[3]);
            (self.gl.bind_buffer)(0x88eb, self.pack_buffer as u32);
            for (key, value) in [0x0d05, 0x0d02, 0x0d03, 0x0d04].into_iter().zip(self.pack) {
                (self.gl.pixel_store)(key, value);
            }
            for (cap, enabled) in [0x0bd0, 0x8c89].into_iter().zip(self.enabled) {
                if enabled {
                    (self.owner.api.gl.enable)(cap)
                } else {
                    (self.owner.api.gl.disable)(cap)
                }
            }
        }
    }
}

pub fn fence_ready(fd: BorrowedFd<'_>) -> std::io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut poll, 1, 0) };
    if result < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if poll.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
        return Err(std::io::Error::other("GPU fence signalled an error"));
    }
    Ok(result > 0 && poll.revents & libc::POLLIN != 0)
}

struct Resource {
    image: Ptr,
    texture: u32,
    framebuffer: u32,
}
impl Resource {
    unsafe fn destroy_image(&mut self, api: &Api, display: Ptr) {
        if !self.image.is_null() {
            unsafe { (api.ext.destroy_image)(display, self.image) };
            self.image = ptr::null_mut();
        }
    }
    unsafe fn destroy(mut self, api: &Api, display: Ptr) {
        unsafe {
            (api.gl.delete_framebuffers)(1, &self.framebuffer);
            (api.gl.delete_textures)(1, &self.texture);
            self.destroy_image(api, display);
        }
    }
}
pub struct ImportedSurface {
    context: Context,
    descriptor: SurfaceDescriptor,
    resource: Option<Resource>,
}
const BLIT_CAPACITY: usize = 4;

fn blit_coordinates(
    width: u32,
    height: u32,
    regions: &[[u32; 4]],
) -> Result<([[i32; 4]; BLIT_CAPACITY], usize), String> {
    if regions.len() > BLIT_CAPACITY {
        return Err("Too many blit regions".into());
    }
    let mut coords = [[0; 4]; BLIT_CAPACITY];
    let mut count = 0;
    for &[x, y, w, h] in regions {
        let right = x
            .checked_add(w)
            .filter(|end| *end <= width)
            .ok_or("Blit outside surface")?;
        let bottom = y
            .checked_add(h)
            .filter(|end| *end <= height)
            .ok_or("Blit outside surface")?;
        if w != 0 && h != 0 {
            coords[count] = [
                x as i32,
                (height - bottom) as i32,
                right as i32,
                (height - y) as i32,
            ];
            count += 1;
        }
    }
    Ok((coords, count))
}

impl ImportedSurface {
    pub fn descriptor(&self) -> &SurfaceDescriptor {
        &self.descriptor
    }
    /// Only a tested, imported single-plane RGB surface on the owner context
    /// can be used as WebRender's final (color-only) composite destination.
    pub fn render_direct(&self, draw: impl FnOnce(u32) -> bool) -> Result<OwnedFd, String> {
        self.context.flush_deletions()?;
        if self.context.validated_format() != Some(self.descriptor.format_modifier()) {
            return Err("Direct target was not validated on this context".into());
        }
        let framebuffer = self
            .resource
            .as_ref()
            .ok_or("Released GPU surface")?
            .framebuffer;
        let gl = &self.context.inner.api.gl;
        if !draw(framebuffer) || unsafe { (gl.get_error)() } != 0 {
            return Err("Direct WebRender composition failed".into());
        }
        self.context.export_fence()
    }
    pub fn blit_from_current_framebuffer(&self) -> Result<OwnedFd, String> {
        self.blit_region([0, 0, self.descriptor.width, self.descriptor.height])
    }

    pub fn blit_region(&self, region: [u32; 4]) -> Result<OwnedFd, String> {
        self.blit_regions(&[region])
    }

    /// One validated batch per slot, with one state save and one release fence.
    pub fn blit_regions(&self, regions: &[[u32; 4]]) -> Result<OwnedFd, String> {
        let (coords, count) =
            blit_coordinates(self.descriptor.width, self.descriptor.height, regions)?;
        self.context.flush_deletions()?;
        if count == 0 {
            return self.context.export_fence();
        }
        let framebuffer = self
            .resource
            .as_ref()
            .ok_or("Released GPU surface")?
            .framebuffer;
        let state = BlitState::bind(&self.context.inner, framebuffer);
        let gl = &self.context.inner.api.gl;
        unsafe {
            for &[x0, y0, x1, y1] in &coords[..count] {
                (gl.blit_framebuffer)(x0, y0, x1, y1, x0, y0, x1, y1, 0x4000, 0x2600);
            }
        }
        let error = unsafe { (gl.get_error)() };
        drop(state);
        if error != 0 {
            return Err(format!("GPU source blit failed (GL 0x{error:x})"));
        }
        self.context.export_fence()
    }
    pub fn draw(&self, params: DrawParams) -> Result<(), String> {
        params.validate()?;
        self.context.flush_deletions()?;
        let [x, y, w, h] = params.rect;
        let [cx, cy, cw, ch] = params.clip;
        let vw = params.viewport[0] as i32;
        let vh = params.viewport[1] as i32;
        let left = cx.clamp(0, vw);
        let top = cy.clamp(0, vh);
        let right = cx.saturating_add(cw).clamp(left, vw);
        let bottom = cy.saturating_add(ch).clamp(top, vh);
        if right == left || bottom == top {
            return Ok(());
        }
        // Use the same premultiplied blend and scissor for both paths. A
        // square page needs only one sample, even if its texture has alpha.
        let owner = &self.context.inner;
        let state = GlState::capture(owner);
        let gl = &owner.api.gl;
        let plain = plain_page(params);
        let (cache, fragment) = if plain {
            (&owner.page_program, PAGE_SHADER)
        } else {
            (&owner.effects_program, FRAGMENT_SHADER)
        };
        if cache.borrow().is_none() {
            *cache.borrow_mut() = Some(Program::new(owner, fragment)?);
        }
        let program = cache.borrow();
        let program = program.as_ref().expect("initialized draw program");
        unsafe {
            for cap in [0x0b71, 0x0b90, 0x0b44] {
                (gl.disable)(cap)
            }
            if !self.context.inner.gles {
                (gl.disable)(0x8db9)
            }
            (gl.enable)(SCISSOR_TEST);
            (gl.scissor)(left, vh - bottom, right - left, bottom - top);
            (gl.viewport)(0, 0, vw, vh);
            (gl.color_mask)(1, 1, 1, 1);
            (gl.enable)(0x0be2);
            (gl.blend_equation)(0x8006, 0x8006);
            (gl.blend_func)(1, 0x0303, 1, 0x0303);
            (gl.use_program)(program.id);
            (gl.bind_vertex_array)(program.vao);
            (gl.active_texture)(TEXTURE0);
            if self.context.inner.samplers {
                (gl.bind_sampler)(0, 0);
            }
            (gl.bind_texture)(
                TEXTURE_2D,
                self.resource
                    .as_ref()
                    .ok_or("Released GPU surface")?
                    .texture,
            );
            (gl.uniform_1i)(program.texture, 0);
            (gl.uniform_2f)(program.viewport, vw as f32, vh as f32);
            (gl.uniform_4f)(program.rect, x, y, w, h);
            (gl.uniform_1f)(program.flip, if params.flip_y { 1.0 } else { 0.0 });
            if !plain {
                (gl.uniform_4f)(program.clip, cx as f32, cy as f32, cw as f32, ch as f32);
                let r = params.clip_corner_radius;
                (gl.uniform_4f)(program.radii, r[0], r[1], r[2], r[3]);
                (gl.uniform_1f)(program.opacity, params.opacity);
                (gl.uniform_2f)(
                    program.blur,
                    params.blur_radius / self.descriptor.width as f32,
                    params.blur_radius / self.descriptor.height as f32,
                );
            }
            (gl.draw_arrays)(0x0004, 0, 6);
        }
        let error = unsafe { (gl.get_error)() };
        drop(state);
        if error == 0 {
            Ok(())
        } else {
            Err(format!("GPU page draw failed (GL 0x{error:x})"))
        }
    }
}
impl Drop for ImportedSurface {
    fn drop(&mut self) {
        if let Some(resource) = self.resource.take() {
            self.context.inner.dispose(resource)
        }
    }
}

/// A blit reads the current read framebuffer without rebinding it. Only
/// the draw target and scissor enable can change during the entire batch.
struct BlitState<'a> {
    owner: &'a ContextInner,
    draw_framebuffer: i32,
    scissor: bool,
}

impl<'a> BlitState<'a> {
    fn bind(owner: &'a ContextInner, destination: u32) -> Self {
        let gl = &owner.api.gl;
        let mut draw_framebuffer = 0;
        unsafe {
            (gl.get_integer)(0x8ca6, &mut draw_framebuffer);
            let scissor = (gl.is_enabled)(SCISSOR_TEST) != 0;
            if scissor {
                (gl.disable)(SCISSOR_TEST);
            }
            (gl.bind_framebuffer)(DRAW_FRAMEBUFFER, destination);
            Self {
                owner,
                draw_framebuffer,
                scissor,
            }
        }
    }
}

impl Drop for BlitState<'_> {
    fn drop(&mut self) {
        let gl = &self.owner.api.gl;
        unsafe {
            (gl.bind_framebuffer)(DRAW_FRAMEBUFFER, self.draw_framebuffer as u32);
            if self.scissor {
                (gl.enable)(SCISSOR_TEST);
            }
        }
    }
}

// Scissor, depth, stencil, culling, blending and desktop-only framebuffer sRGB.
const DRAW_CAPS: [u32; 6] = [SCISSOR_TEST, 0x0b71, 0x0b90, 0x0b44, 0x0be2, 0x8db9];

fn draw_caps(gles: bool) -> &'static [u32] {
    &DRAW_CAPS[..DRAW_CAPS.len() - usize::from(gles)]
}

struct GlState<'a> {
    owner: &'a ContextInner,
    read_framebuffer: i32,
    draw_framebuffer: i32,
    viewport: [i32; 4],
    scissor: [i32; 4],
    program: i32,
    vao: i32,
    active: i32,
    texture: i32,
    sampler: i32,
    blend: [i32; 6],
    color_mask: [u8; 4],
    enabled: [bool; DRAW_CAPS.len()],
}
impl<'a> GlState<'a> {
    fn capture(owner: &'a ContextInner) -> Self {
        let gl = &owner.api.gl;
        let integer = |key| {
            let mut v = 0;
            unsafe { (gl.get_integer)(key, &mut v) };
            v
        };
        let mut viewport = [0; 4];
        let mut scissor = [0; 4];
        let mut color_mask = [0; 4];
        unsafe {
            (gl.get_integer)(0x0ba2, viewport.as_mut_ptr());
            (gl.get_integer)(0x0c10, scissor.as_mut_ptr());
            (gl.get_boolean)(0x0c23, color_mask.as_mut_ptr())
        };
        let active = integer(0x84e0);
        unsafe { (gl.active_texture)(TEXTURE0) };
        let texture = integer(0x8069);
        let sampler = if owner.samplers { integer(0x8919) } else { 0 };
        let mut enabled = [false; DRAW_CAPS.len()];
        for (&cap, value) in draw_caps(owner.gles).iter().zip(&mut enabled) {
            *value = unsafe { (gl.is_enabled)(cap) } != 0;
        }
        Self {
            owner,
            read_framebuffer: integer(0x8caa),
            draw_framebuffer: integer(0x8ca6),
            viewport,
            scissor,
            program: integer(0x8b8d),
            vao: integer(0x85b5),
            active,
            texture,
            sampler,
            blend: [
                integer(0x80c9),
                integer(0x80c8),
                integer(0x80cb),
                integer(0x80ca),
                integer(0x8009),
                integer(0x883d),
            ],
            color_mask,
            enabled,
        }
    }
}
impl Drop for GlState<'_> {
    fn drop(&mut self) {
        let gl = &self.owner.api.gl;
        unsafe {
            (gl.bind_framebuffer)(READ_FRAMEBUFFER, self.read_framebuffer as u32);
            (gl.bind_framebuffer)(DRAW_FRAMEBUFFER, self.draw_framebuffer as u32);
            (gl.viewport)(
                self.viewport[0],
                self.viewport[1],
                self.viewport[2],
                self.viewport[3],
            );
            (gl.scissor)(
                self.scissor[0],
                self.scissor[1],
                self.scissor[2],
                self.scissor[3],
            );
            (gl.use_program)(self.program as u32);
            (gl.bind_vertex_array)(self.vao as u32);
            (gl.active_texture)(TEXTURE0);
            (gl.bind_texture)(TEXTURE_2D, self.texture as u32);
            if self.owner.samplers {
                (gl.bind_sampler)(0, self.sampler as u32);
            }
            (gl.active_texture)(self.active as u32);
            (gl.blend_func)(
                self.blend[0] as u32,
                self.blend[1] as u32,
                self.blend[2] as u32,
                self.blend[3] as u32,
            );
            (gl.blend_equation)(self.blend[4] as u32, self.blend[5] as u32);
            (gl.color_mask)(
                self.color_mask[0],
                self.color_mask[1],
                self.color_mask[2],
                self.color_mask[3],
            );
            for (&cap, enabled) in draw_caps(self.owner.gles).iter().zip(self.enabled) {
                if enabled {
                    (gl.enable)(cap)
                } else {
                    (gl.disable)(cap)
                }
            }
        }
    }
}

const VERTEX_SHADER: &str = r#"
uniform vec2 u_viewport;
uniform vec4 u_rect;
uniform float u_flip;
out vec2 v_uv;
out vec2 v_screen;
void main() {
    vec2 points[6] = vec2[6](vec2(0,0),vec2(1,0),vec2(0,1),
                             vec2(0,1),vec2(1,0),vec2(1,1));
    vec2 point = points[gl_VertexID];
    vec2 screen = u_rect.xy + point * u_rect.zw;
    v_screen = screen;
    gl_Position = vec4(screen.x/u_viewport.x*2.0-1.0,
                       1.0-screen.y/u_viewport.y*2.0,0,1);
    v_uv = vec2(point.x,mix(point.y,1.0-point.y,u_flip));
}
"#;
fn plain_page(params: DrawParams) -> bool {
    params.blur_radius == 0. && params.opacity == 1. && params.clip_corner_radius == [0.; 4]
}

const PAGE_SHADER: &str = r#"
uniform sampler2D u_texture;
in vec2 v_uv;
out vec4 out_color;
void main() {
    out_color = texture(u_texture, v_uv);
}
"#;
const FRAGMENT_SHADER: &str = r#"
uniform sampler2D u_texture;
uniform float u_opacity;
uniform vec2 u_blur;
uniform vec4 u_clip;
uniform vec4 u_radii;
in vec2 v_uv;
in vec2 v_screen;
out vec4 out_color;
void main() {
    vec2 point = v_screen-u_clip.xy;
    vec2 halfsize = u_clip.zw*0.5;
    float radius = point.y<halfsize.y ?
        (point.x<halfsize.x ? u_radii.x : u_radii.y) :
        (point.x<halfsize.x ? u_radii.z : u_radii.w);
    radius = min(radius,min(halfsize.x,halfsize.y));
    vec2 d = abs(point-halfsize)-(halfsize-vec2(radius));
    float distance = length(max(d,vec2(0)))+min(max(d.x,d.y),0.0)-radius;
    // The page itself has square edges; only floating glass panels request
    // rounded antialiasing. Preserve every page pixel at zero radius.
    float mask = radius>0.0 ? 1.0-smoothstep(-0.5,0.5,distance) : 1.0;
    if (mask<=0.0) discard;
    vec4 color;
    if (u_blur.x+u_blur.y>0.0) {
        float weights[5] = float[5](1.0,4.0,6.0,4.0,1.0);
        color = vec4(0);
        for (int y=0;y<5;y++) for (int x=0;x<5;x++) {
            color += texture(u_texture,v_uv+vec2(float(x-2),float(y-2))*u_blur*0.5)
                *weights[x]*weights[y];
        }
        color /= 256.0;
    } else {
        color = texture(u_texture,v_uv);
    }
    // WebRender's render target already uses premultiplied alpha. Retain it;
    // sampling and multiplying a second time would darken translucent pages.
    out_color = color*(u_opacity*mask);
}
"#;

struct Program {
    id: u32,
    vao: u32,
    texture: i32,
    viewport: i32,
    rect: i32,
    flip: i32,
    opacity: i32,
    blur: i32,
    clip: i32,
    radii: i32,
}
impl Program {
    fn new(owner: &ContextInner, fragment: &str) -> Result<Self, String> {
        let prefix = if owner.gles {
            "#version 300 es\nprecision highp float;\n"
        } else {
            "#version 150\n"
        };
        let vertex = format!("{prefix}{VERTEX_SHADER}");
        let fragment = format!("{prefix}{fragment}");
        let gl = &owner.api.gl;
        let vs = compile_shader(gl, 0x8b31, &vertex)?;
        let fs = match compile_shader(gl, 0x8b30, &fragment) {
            Ok(s) => s,
            Err(e) => {
                unsafe { (gl.delete_shader)(vs) };
                return Err(e);
            }
        };
        let id = unsafe { (gl.create_program)() };
        unsafe {
            (gl.attach_shader)(id, vs);
            (gl.attach_shader)(id, fs);
            (gl.link_program)(id);
            (gl.delete_shader)(vs);
            (gl.delete_shader)(fs)
        };
        let mut success = 0;
        unsafe { (gl.get_program)(id, 0x8b82, &mut success) };
        if success == 0 {
            let error = program_log(gl, id);
            unsafe { (gl.delete_program)(id) };
            return Err(error);
        }
        let uniform = |name: &str| {
            let n = ffi::cstring(name).unwrap();
            unsafe { (gl.get_uniform)(id, n.as_ptr()) }
        };
        let mut vao = 0;
        unsafe { (gl.gen_vertex_arrays)(1, &mut vao) };
        Ok(Self {
            id,
            vao,
            texture: uniform("u_texture"),
            viewport: uniform("u_viewport"),
            rect: uniform("u_rect"),
            flip: uniform("u_flip"),
            opacity: uniform("u_opacity"),
            blur: uniform("u_blur"),
            clip: uniform("u_clip"),
            radii: uniform("u_radii"),
        })
    }
    unsafe fn destroy(self, api: &Api) {
        unsafe {
            (api.gl.delete_program)(self.id);
            (api.gl.delete_vertex_arrays)(1, &self.vao)
        }
    }
}
fn compile_shader(gl: &ffi::Gl, kind: u32, source: &str) -> Result<u32, String> {
    let source = ffi::cstring(source)?;
    let shader = unsafe { (gl.create_shader)(kind) };
    unsafe {
        (gl.shader_source)(shader, 1, &source.as_ptr(), ptr::null());
        (gl.compile_shader)(shader)
    };
    let mut success = 0;
    unsafe { (gl.get_shader)(shader, 0x8b81, &mut success) };
    if success != 0 {
        return Ok(shader);
    }
    let mut length = 0;
    unsafe { (gl.get_shader)(shader, 0x8b84, &mut length) };
    let mut bytes = vec![0; length.clamp(1, 16384) as usize];
    let mut written = 0;
    unsafe {
        (gl.get_shader_log)(
            shader,
            bytes.len() as i32,
            &mut written,
            bytes.as_mut_ptr().cast(),
        );
        (gl.delete_shader)(shader)
    };
    bytes.truncate(written.max(0) as usize);
    Err(format!(
        "GPU shader compilation failed: {}",
        String::from_utf8_lossy(&bytes)
    ))
}
fn program_log(gl: &ffi::Gl, id: u32) -> String {
    let mut length = 0;
    unsafe { (gl.get_program)(id, 0x8b84, &mut length) };
    let mut bytes = vec![0; length.clamp(1, 16384) as usize];
    let mut written = 0;
    unsafe {
        (gl.get_program_log)(
            id,
            bytes.len() as i32,
            &mut written,
            bytes.as_mut_ptr().cast(),
        )
    };
    bytes.truncate(written.max(0) as usize);
    format!(
        "GPU shader link failed: {}",
        String::from_utf8_lossy(&bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blit_batches_validate_all_bounds_and_flip_each_origin() {
        let (coords, count) =
            blit_coordinates(80, 60, &[[1, 0, 4, 5], [0; 4], [72, 58, 8, 2]]).unwrap();
        assert_eq!(&coords[..count], &[[1, 55, 5, 60], [72, 0, 80, 2]]);
        assert_eq!(blit_coordinates(80, 60, &[]).unwrap().1, 0);
        for bad in [[80, 0, 1, 1], [1, u32::MAX, 1, 1], [3, 0, u32::MAX, 1]] {
            assert!(blit_coordinates(80, 60, &[[1, 2, 1, 1], bad]).is_err());
        }
        assert!(blit_coordinates(80, 60, &[[0; 4]; 5]).is_err());
    }

    #[test]
    fn native_layout_keeps_both_linear_fallbacks_in_the_trial() {
        let mut formats = vec![
            FormatModifier {
                format: DRM_FORMAT_ABGR8888,
                modifier: 0,
            },
            FormatModifier {
                format: DRM_FORMAT_ARGB8888,
                modifier: 0,
            },
        ];
        formats.extend((1..48).map(|modifier| FormatModifier {
            format: DRM_FORMAT_ABGR8888,
            modifier,
        }));
        formats.push(formats[0]);
        prefer_device_layout(&mut formats);
        assert_eq!(formats.len(), 49);
        assert_eq!(formats[0].modifier, 1);
        assert!(formats[1..3].iter().all(|format| format.modifier == 0));
    }
    #[test]
    fn startup_diagnostic_rejects_flipped_channels_orientation_and_double_alpha() {
        let mut pixels = [0u8; 16 * 16 * 4];
        for (index, expected) in DIAGNOSTIC_COLORS.iter().enumerate() {
            let offset = ((4 + index / 2 * 8) * 16 + 4 + index % 2 * 8) * 4;
            pixels[offset..offset + 4].copy_from_slice(expected);
        }
        validate_diagnostic_pixels(&pixels).unwrap();
        let mut swapped = pixels;
        swapped[272..276].copy_from_slice(&DIAGNOSTIC_COLORS[2]);
        assert!(validate_diagnostic_pixels(&swapped).is_err());
        let mut flipped = pixels;
        flipped[272..276].copy_from_slice(&DIAGNOSTIC_COLORS[1]);
        assert!(validate_diagnostic_pixels(&flipped).is_err());
        let mut double_alpha = pixels;
        double_alpha[816] = 32;
        assert!(validate_diagnostic_pixels(&double_alpha).is_err());
    }
    #[test]
    fn allocation_refuses_regular_files_instead_of_opening_them_as_gpu_devices() {
        let file = OpenOptions::new().read(true).open("/dev/null").unwrap();
        // /dev/null is a character device, but GBM must reject its ioctl ABI.
        assert!(Allocator::new(file.into()).is_err());
        let file = OpenOptions::new().read(true).open("/etc/hostname").unwrap();
        assert!(Allocator::new(file.into()).is_err());
    }
    #[test]
    fn no_current_egl_context_is_a_clean_capability_failure() {
        assert!(Context::current().is_err());
    }
    #[test]
    fn fence_poll_is_nonblocking_and_reports_bad_descriptors() {
        let (reader, _writer) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(!fence_ready(reader.as_fd()).unwrap());
    }

    #[test]
    fn native_shader_program_compiles_in_a_real_surfaceless_context_when_available() {
        // This validates GL shader/VAO creation, not DMA-BUF or hardware
        // acceleration. A machine without EGL can still run metadata tests.
        unsafe fn symbol<T: Copy>(api: &Api, name: &'static std::ffi::CStr) -> Result<T, String> {
            let pointer = unsafe { (api.egl.get_proc_address)(name.as_ptr()) };
            if pointer.is_null() {
                return Err(format!(
                    "Missing test EGL entrypoint {}",
                    name.to_string_lossy()
                ));
            }
            Ok(unsafe { std::mem::transmute_copy(&pointer) })
        }
        unsafe fn probe() -> Result<(), String> {
            let api = Api::load()?;
            type BindApi = unsafe extern "C" fn(u32) -> u32;
            type Choose = unsafe extern "C" fn(Ptr, *const i32, *mut Ptr, i32, *mut i32) -> u32;
            type Create = unsafe extern "C" fn(Ptr, Ptr, Ptr, *const i32) -> Ptr;
            type Current = unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> u32;
            type Destroy = unsafe extern "C" fn(Ptr, Ptr) -> u32;
            let bind: BindApi = unsafe { symbol(&api, c"eglBindAPI") }?;
            let choose: Choose = unsafe { symbol(&api, c"eglChooseConfig") }?;
            let create: Create = unsafe { symbol(&api, c"eglCreateContext") }?;
            let current: Current = unsafe { symbol(&api, c"eglMakeCurrent") }?;
            let destroy: Destroy = unsafe { symbol(&api, c"eglDestroyContext") }?;
            let display =
                unsafe { (api.ext.get_platform_display)(0x31dd, ptr::null_mut(), [NONE].as_ptr()) };
            let (mut major, mut minor) = (0, 0);
            if display.is_null()
                || unsafe { (api.egl.initialize)(display, &mut major, &mut minor) } == 0
            {
                return Err("Surfaceless EGL is unavailable".into());
            }
            struct ProbeDisplay {
                api: Arc<Api>,
                display: Ptr,
                context: Ptr,
                current: Current,
                destroy: Destroy,
            }
            impl Drop for ProbeDisplay {
                fn drop(&mut self) {
                    unsafe {
                        (self.current)(
                            self.display,
                            ptr::null_mut(),
                            ptr::null_mut(),
                            ptr::null_mut(),
                        );
                        if !self.context.is_null() {
                            (self.destroy)(self.display, self.context);
                        }
                        (self.api.egl.terminate)(self.display);
                    }
                }
            }
            let mut fixture = ProbeDisplay {
                api: api.clone(),
                display,
                context: ptr::null_mut(),
                current,
                destroy,
            };
            if unsafe { bind(0x30a2) } == 0 {
                return Err("Desktop OpenGL binding is unavailable".into());
            }
            let mut config = ptr::null_mut();
            let mut count = 0;
            let attrs = [0x3033, 1, 0x3040, 8, 0x3024, 8, 0x3023, 8, 0x3022, 8, NONE];
            if unsafe { choose(display, attrs.as_ptr(), &mut config, 1, &mut count) } == 0
                || count == 0
            {
                return Err("No desktop EGL probe configuration".into());
            }
            fixture.context = unsafe {
                create(
                    display,
                    config,
                    ptr::null_mut(),
                    [0x3098, 3, 0x30fb, 2, NONE].as_ptr(),
                )
            };
            if fixture.context.is_null()
                || unsafe { current(display, ptr::null_mut(), ptr::null_mut(), fixture.context) }
                    == 0
            {
                return Err("Cannot make the EGL probe context current".into());
            }
            let owner = ContextInner {
                api: api.clone(),
                display,
                context: fixture.context,
                lease: None,
                thread: std::thread::current().id(),
                capabilities: Capabilities {
                    device: DeviceId { major: 0, minor: 0 },
                    render_node: PathBuf::new(),
                    renderer: unsafe { ffi::string((api.gl.get_string)(0x1f01).cast()) },
                    formats: Vec::new(),
                    native_fences: false,
                },
                gles: false,
                samplers: sampler_objects_supported(&unsafe {
                    ffi::string((api.gl.get_string)(0x1f02).cast())
                }),
                garbage: RefCell::new(Vec::new()),
                page_program: RefCell::new(None),
                effects_program: RefCell::new(None),
                validated_format: Cell::new(None),
            };
            let diagnostic = api.diagnostic()?;
            {
                let _original = DiagnosticState::capture(&owner, &diagnostic);
                unsafe {
                    (diagnostic.clear_color)(0.125, 0.25, 0.5, 0.75);
                    (diagnostic.pixel_store)(0x0d05, 8);
                    (diagnostic.pixel_store)(0x0d02, 32);
                    (diagnostic.pixel_store)(0x0d03, 1);
                    (diagnostic.pixel_store)(0x0d04, 2);
                    (api.gl.enable)(0x0bd0);
                    (api.gl.disable)(0x8c89);
                }
                {
                    let _restore = DiagnosticState::capture(&owner, &diagnostic);
                    unsafe {
                        (diagnostic.clear_color)(0.0, 0.0, 0.0, 0.0);
                        for key in [0x0d02, 0x0d03, 0x0d04] {
                            (diagnostic.pixel_store)(key, 0);
                        }
                        (diagnostic.pixel_store)(0x0d05, 1);
                        (api.gl.disable)(0x0bd0);
                        (api.gl.enable)(0x8c89);
                    }
                }
                let restored = DiagnosticState::capture(&owner, &diagnostic);
                assert_eq!(restored.clear, [0.125, 0.25, 0.5, 0.75]);
                assert_eq!(restored.pack, [8, 32, 1, 2]);
                assert_eq!(restored.enabled, [true, false]);
            }
            let program = Program::new(&owner, FRAGMENT_SHADER).expect(
                "The production page/blur/rounded-mask shaders must compile on real OpenGL 3.2",
            );
            unsafe { program.destroy(&api) };
            assert_eq!(
                unsafe { (api.gl.get_error)() },
                0,
                "The real shader/VAO probe must leave GL error-free"
            );
            // A tiny ordinary GL texture exercises the same production draw
            // shader without pretending that this software probe tests GBM.
            type TexImage =
                unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
            type ReadPixels = unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void);
            let tex_image: TexImage = unsafe { symbol(&api, c"glTexImage2D") }?;
            let read_pixels: ReadPixels = unsafe { symbol(&api, c"glReadPixels") }?;
            let make_texture = |width: i32, height: i32, pixels: &[u8]| {
                let mut resource = Resource {
                    image: ptr::null_mut(),
                    texture: 0,
                    framebuffer: 0,
                };
                unsafe {
                    (api.gl.gen_textures)(1, &mut resource.texture);
                    (api.gl.bind_texture)(TEXTURE_2D, resource.texture);
                    tex_image(
                        TEXTURE_2D,
                        0,
                        0x8058,
                        width,
                        height,
                        0,
                        0x1908,
                        0x1401,
                        pixels.as_ptr().cast(),
                    );
                    (api.gl.tex_parameter)(TEXTURE_2D, 0x2801, 0x2601);
                    (api.gl.tex_parameter)(TEXTURE_2D, 0x2800, 0x2601);
                    (api.gl.tex_parameter)(TEXTURE_2D, 0x2802, 0x812f);
                    (api.gl.tex_parameter)(TEXTURE_2D, 0x2803, 0x812f);
                    (api.gl.gen_framebuffers)(1, &mut resource.framebuffer);
                    (api.gl.bind_framebuffer)(FRAMEBUFFER, resource.framebuffer);
                    (api.gl.framebuffer_texture)(
                        FRAMEBUFFER,
                        COLOR_ATTACHMENT0,
                        TEXTURE_2D,
                        resource.texture,
                        0,
                    );
                }
                assert_eq!(unsafe { (api.gl.check_framebuffer)(FRAMEBUFFER) }, 0x8cd5);
                resource
            };
            let context = Context {
                inner: Rc::new(owner),
            };
            let source = make_texture(
                2,
                2,
                &[
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
                ],
            );
            let output = make_texture(4, 4, &[0; 64]);
            let image = ImportedSurface {
                context: context.clone(),
                descriptor: SurfaceDescriptor {
                    width: 2,
                    height: 2,
                    format: DRM_FORMAT_ABGR8888,
                    modifier: 0,
                    stride: 8,
                    offset: 0,
                },
                resource: Some(source),
            };
            unsafe { (api.gl.viewport)(1, 2, 7, 9) };
            let params = DrawParams {
                viewport: [4, 4],
                rect: [0., 0., 4., 4.],
                clip: [0, 0, 4, 4],
                clip_corner_radius: [0.; 4],
                flip_y: true,
                opacity: 1.,
                blur_radius: 0.,
            };
            assert!(plain_page(params));
            assert!(!plain_page(DrawParams {
                opacity: 0.8,
                ..params
            }));
            assert!(!plain_page(DrawParams {
                blur_radius: 1.,
                ..params
            }));
            assert!(!plain_page(DrawParams {
                clip_corner_radius: [0., 0., 1., 0.],
                ..params
            }));
            image.draw(params).unwrap();
            assert!(context.inner.page_program.borrow().is_some());
            assert!(context.inner.effects_program.borrow().is_none());
            let mut viewport = [0; 4];
            unsafe { (api.gl.get_integer)(0x0ba2, viewport.as_mut_ptr()) };
            assert_eq!(
                viewport,
                [1, 2, 7, 9],
                "Page painting must restore its embedder's viewport"
            );
            let mut pixels = [0u8; 64];
            unsafe { read_pixels(0, 0, 4, 4, 0x1908, 0x1401, pixels.as_mut_ptr().cast()) };
            for (index, expected) in [
                (0, [255, 0, 0, 255]),
                (3, [0, 255, 0, 255]),
                (12, [0, 0, 255, 255]),
                (15, [255, 255, 255, 255]),
            ] {
                assert_eq!(
                    &pixels[index * 4..index * 4 + 4],
                    &expected,
                    "The real page shader must preserve channels, orientation and square-edge opacity"
                );
            }
            let original = pixels;
            image
                .draw(DrawParams {
                    blur_radius: 8.,
                    ..params
                })
                .unwrap();
            unsafe { read_pixels(0, 0, 4, 4, 0x1908, 0x1401, pixels.as_mut_ptr().cast()) };
            assert_ne!(
                &pixels[..4],
                &[255, 0, 0, 255],
                "The GPU glass filter must actually modify the sampled page"
            );
            assert!(context.inner.effects_program.borrow().is_some());
            image.draw(params).unwrap();
            unsafe { read_pixels(0, 0, 4, 4, 0x1908, 0x1401, pixels.as_mut_ptr().cast()) };
            assert_eq!(
                pixels, original,
                "Glass uniforms must not leak into a plain page"
            );
            drop(image);
            unsafe {
                (api.gl.bind_texture)(TEXTURE_2D, output.texture);
                tex_image(
                    TEXTURE_2D,
                    0,
                    0x8058,
                    4,
                    4,
                    0,
                    0x1908,
                    0x1401,
                    [0u8; 64].as_ptr().cast(),
                );
            }
            let translucent = make_texture(1, 1, &[64, 0, 0, 128]);
            unsafe { (api.gl.bind_framebuffer)(FRAMEBUFFER, output.framebuffer) };
            let image = ImportedSurface {
                context: context.clone(),
                descriptor: SurfaceDescriptor {
                    width: 1,
                    height: 1,
                    format: DRM_FORMAT_ABGR8888,
                    modifier: 0,
                    stride: 4,
                    offset: 0,
                },
                resource: Some(translucent),
            };
            image.draw(params).unwrap();
            unsafe { read_pixels(0, 0, 4, 4, 0x1908, 0x1401, pixels.as_mut_ptr().cast()) };
            assert_eq!(
                &pixels[..4],
                &[64, 0, 0, 128],
                "Premultiplied page alpha must not be multiplied twice"
            );
            drop(image);
            context.flush_deletions().unwrap();
            // Real EGL lifecycle regression: release a queued EGLImage with
            // no context current, but never delete its GL texture/FBO through
            // that absent (or a foreign) context.
            let shared_image = unsafe {
                (api.ext.create_image)(
                    display,
                    fixture.context,
                    0x30b1,
                    output.texture as usize as Ptr,
                    [NONE].as_ptr(),
                )
            };
            assert!(
                !shared_image.is_null(),
                "The lifecycle probe must create a real EGLImage"
            );
            context.inner.garbage.borrow_mut().push(Resource {
                image: shared_image,
                texture: output.texture,
                framebuffer: output.framebuffer,
            });
            assert_ne!(
                unsafe { current(display, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) },
                0
            );
            assert!(!context.is_current());
            drop(context);
            assert_eq!(
                unsafe { (api.ext.destroy_image)(display, shared_image) },
                0,
                "The queued EGLImage must already be released without a current context"
            );
            let _ = unsafe { (api.egl.get_error)() }; // expected EGL_BAD_PARAMETER
            assert_ne!(
                unsafe { current(display, ptr::null_mut(), ptr::null_mut(), fixture.context) },
                0
            );
            let is_texture: unsafe extern "C" fn(u32) -> u8 =
                unsafe { symbol(&api, c"glIsTexture") }?;
            let is_framebuffer: unsafe extern "C" fn(u32) -> u8 =
                unsafe { symbol(&api, c"glIsFramebuffer") }?;
            assert_ne!(
                unsafe { is_texture(output.texture) },
                0,
                "Context-free cleanup must not delete GL texture names"
            );
            assert_ne!(
                unsafe { is_framebuffer(output.framebuffer) },
                0,
                "Context-free cleanup must not delete GL framebuffer names"
            );
            unsafe { output.destroy(&api, display) };
            drop(fixture);
            Ok(())
        }
        if let Err(error) = unsafe { probe() } {
            if std::env::var_os("GENEZ_REQUIRE_GPU_PROBE").is_some() {
                panic!("Required native GL probe failed: {error}")
            }
            eprintln!("SKIP native GL shader probe: {error}");
        }
    }
}
