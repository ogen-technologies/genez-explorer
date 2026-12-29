//! Standalone regression test for the actual WebRender upload path.
//! cargo test -p genez-gpu --test instance_stream
//! A tiny CPU store makes overwrite attempts and fence errors deterministic.
extern crate self as gleam;

#[path = "../../../engines/genez-servo/vendor/webrender/src/device/instance_stream.rs"]
mod instance_stream;
use instance_stream::InstanceStream;
use std::{cell::Cell, ffi::c_void, ptr};

pub mod gl {
    pub type GLsync = *const u8;
    pub const MAP_WRITE_BIT: u32 = 2;
    pub const MAP_PERSISTENT_BIT: u32 = 64;
    pub const MAP_COHERENT_BIT: u32 = 128;
    pub const ARRAY_BUFFER: u32 = 0x8892;
    pub const SYNC_GPU_COMMANDS_COMPLETE: u32 = 0x9117;
    pub const ALREADY_SIGNALED: u32 = 0x911a;
    pub const TIMEOUT_EXPIRED: u32 = 0x911b;
    pub const CONDITION_SATISFIED: u32 = 0x911c;
}

struct Buffer;
impl Buffer {
    fn bind(&self, _: &Device) {}
}
#[allow(clippy::upper_case_acronyms)] // Match the upstream type name.
struct VAO {
    instance_vbo_id: Buffer,
}
const QUAD: VAO = VAO {
    instance_vbo_id: Buffer,
};
struct Attribute;
impl Attribute {
    fn size_in_bytes(&self) -> u32 {
        4
    }
    fn bind_to_vao(&self, index: u32, divisor: u32, stride: i32, offset: u32, gl: &Device) {
        assert_eq!((index, divisor, stride), (1, 1, 4));
        gl.offset.set(offset);
    }
}
struct VertexDescriptor {
    instance_attributes: [Attribute; 1],
    vertex_attributes: [Attribute; 1],
}
const LAYOUT: VertexDescriptor = VertexDescriptor {
    instance_attributes: [Attribute],
    vertex_attributes: [Attribute],
};
impl VertexDescriptor {
    fn instance_stride(&self) -> u32 {
        4
    }
}
#[derive(Default)]
struct Device {
    // Exactly three banks of eight bytes.
    memory: Cell<[u8; 24]>,
    offset: Cell<u32>,
    status: Cell<u32>,
    mapping_error: bool,
    fence_error: bool,
    deleted: Cell<u32>,
    closed: bool,
}
impl Device {
    fn gl(&self) -> &Device {
        self
    }
    fn bind_vao(&self, _: &VAO) {}
    fn create_vao_with_new_instances(&self, _: &VertexDescriptor, _: &VAO) -> VAO {
        QUAD
    }
    fn delete_vao(&mut self, _: VAO) {
        assert!(!self.closed);
        self.closed = true;
    }
    fn buffer_storage(&self, _: u32, size: isize, _: *const c_void, flags: u32) {
        assert_eq!((size, flags), (24, 194));
    }
    fn map_buffer_range(&self, _: u32, _: isize, _: isize, _: u32) -> *mut c_void {
        if self.mapping_error {
            ptr::null_mut()
        } else {
            self.memory.as_ptr().cast()
        }
    }
    fn fence_sync(&self, _: u32, _: u32) -> gl::GLsync {
        if self.fence_error {
            ptr::null()
        } else {
            ptr::dangling()
        }
    }
    fn delete_sync(&self, _: gl::GLsync) {
        self.deleted.set(self.deleted.get() + 1);
    }
    fn client_wait_sync(&self, _: gl::GLsync, flags: u32, timeout: u64) -> u32 {
        assert_eq!((flags, timeout), (0, 0));
        self.status.get()
    }
}
fn upload(stream: &mut InstanceStream, device: &mut Device, byte: u8) -> bool {
    stream.upload(device, &QUAD, &LAYOUT, 8, &[[byte; 4]])
}

#[test]
fn rejects_unbounded_sizes_and_layout_changes_before_writing() {
    let mut stream = InstanceStream::default();
    let mut d = Device::default();
    for capacity in [0, 65537, usize::MAX] {
        assert!(!stream.upload(&mut d, &QUAD, &LAYOUT, capacity, &[1u32]));
    }
    assert!(upload(&mut stream, &mut d, 1));
    assert!(!stream.upload(&mut d, &QUAD, &LAYOUT, 16, &[2u32]));
    assert_eq!(&d.memory.get()[4..], &[0; 20]);
    stream.deinit(&mut d);
}

#[test]
fn no_overlap_in_a_frame_or_across_unsignalled_banks() {
    let mut stream = InstanceStream::default();
    let mut d = Device::default();
    assert!(!stream.upload(&mut d, &QUAD, &LAYOUT, 8, &[1u8]));
    assert!(!stream.upload(&mut d, &QUAD, &LAYOUT, 8, &[0u32; 3]));
    for bank in 0..3 {
        assert!(upload(&mut stream, &mut d, bank + 1));
        assert_eq!(d.offset.get(), u32::from(bank) * 8);
        assert!(upload(&mut stream, &mut d, bank + 1));
        assert_eq!(d.offset.get(), u32::from(bank) * 8 + 4);
        assert!(!upload(&mut stream, &mut d, 99));
        stream.end_frame(&d);
    }
    let original = d.memory.get();
    assert_eq!(&original[..8], &[1; 8]);
    assert_eq!(&original[8..16], &[2; 8]);
    assert_eq!(&original[16..], &[3; 8]);
    d.status.set(gl::TIMEOUT_EXPIRED);
    assert!(!upload(&mut stream, &mut d, 99));
    assert_eq!(d.memory.get(), original);
    d.status.set(gl::ALREADY_SIGNALED);
    assert!(upload(&mut stream, &mut d, 4));
    assert_eq!(&d.memory.get()[..4], &[4; 4]);
    assert_eq!(&d.memory.get()[4..], &original[4..]);
    stream.deinit(&mut d);
    assert_eq!(d.deleted.get(), 3);
    assert!(d.closed);
}

#[test]
fn mapping_and_fence_failures_disable_reuse() {
    for mapping_error in [true, false] {
        let mut stream = InstanceStream::default();
        let mut d = Device {
            mapping_error,
            fence_error: true,
            ..Default::default()
        };
        assert_eq!(upload(&mut stream, &mut d, 7), !mapping_error);
        stream.end_frame(&d);
        let before = d.memory.get();
        assert!(!upload(&mut stream, &mut d, 8));
        assert_eq!(d.memory.get(), before);
        stream.deinit(&mut d);
        assert!(d.closed);
    }
}
