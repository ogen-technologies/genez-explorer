/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Small instanced draws on the Linux NVIDIA backend. A single immutable
//! store per vertex layout is divided into three independently fenced ranges.
//! The regular WebRender VAO stays intact for any unsupported or busy frame.
use super::{Device, VertexDescriptor, VAO};
use gleam::gl;
use std::{
    mem,
    ptr::{self, NonNull},
};

const BANKS: usize = 3;
const MAX_BANK_BYTES: usize = 64 * 1024;
const FLAGS: u32 = gl::MAP_WRITE_BIT | gl::MAP_PERSISTENT_BIT | gl::MAP_COHERENT_BIT;

struct Storage {
    vao: VAO,
    base: NonNull<u8>,
    fences: [Option<gl::GLsync>; BANKS],
    capacity: usize,
    bank: usize,
    used: usize,
}

#[derive(Default)]
pub(crate) struct InstanceStream {
    storage: Option<Storage>,
    disabled: bool,
}

impl InstanceStream {
    pub fn upload<T>(
        &mut self,
        device: &mut Device,
        quad: &VAO,
        descriptor: &VertexDescriptor,
        capacity: usize,
        data: &[T],
    ) -> bool {
        let bytes = mem::size_of_val(data);
        if self.disabled
            || capacity > MAX_BANK_BYTES
            || bytes == 0
            || bytes > capacity
            || mem::size_of::<T>() != descriptor.instance_stride() as usize
        {
            return false;
        }
        if self.storage.is_none() {
            let vao = device.create_vao_with_new_instances(descriptor, quad);
            let gl = device.gl();
            vao.instance_vbo_id.bind(gl);
            let size = (BANKS * capacity) as isize;
            gl.buffer_storage(gl::ARRAY_BUFFER, size, ptr::null(), FLAGS);
            let base = gl.map_buffer_range(gl::ARRAY_BUFFER, 0, size, FLAGS);
            let Some(base) = NonNull::new(base.cast::<u8>()) else {
                self.disabled = true;
                device.delete_vao(vao);
                return false;
            };
            self.storage = Some(Storage {
                vao,
                base,
                capacity,
                bank: 0,
                used: 0,
                fences: [None; BANKS],
            });
        }
        let store = self.storage.as_mut().unwrap();
        if capacity != store.capacity || bytes > store.capacity - store.used {
            return false;
        }
        if let Some(fence) = store.fences[store.bank] {
            match device.gl().client_wait_sync(fence, 0, 0) {
                gl::ALREADY_SIGNALED | gl::CONDITION_SATISFIED => {
                    device.gl().delete_sync(fence);
                    store.fences[store.bank] = None;
                }
                gl::TIMEOUT_EXPIRED => return false,
                _ => {
                    self.disabled = true;
                    return false;
                }
            }
        }
        let offset = store.bank * store.capacity + store.used;
        // SAFETY: immutable, persistently mapped GL storage is owned by
        // this context until deinit. Each write fits the bank, advances the
        // cursor and follows the previous use's signalled fence. The source
        // is a distinct CPU slice. Coherent mapping publishes before draw.
        unsafe {
            ptr::copy_nonoverlapping(
                data.as_ptr().cast::<u8>(),
                store.base.as_ptr().add(offset),
                bytes,
            );
        }
        store.used += bytes;
        device.bind_vao(&store.vao);
        let gl = device.gl();
        store.vao.instance_vbo_id.bind(gl);
        let mut start = offset as u32;
        let stride = descriptor.instance_stride() as i32;
        for (i, attr) in descriptor.instance_attributes.iter().enumerate() {
            let index = (descriptor.vertex_attributes.len() + i) as u32;
            attr.bind_to_vao(index, 1, stride, start, gl);
            start += attr.size_in_bytes();
        }
        true
    }

    pub fn end_frame(&mut self, device: &Device) {
        let Some(store) = self.storage.as_mut() else {
            return;
        };
        if store.used == 0 {
            return;
        }
        let fence = device.gl().fence_sync(gl::SYNC_GPU_COMMANDS_COMPLETE, 0);
        if fence.is_null() {
            store.used = 0;
            self.disabled = true;
            return;
        }
        store.fences[store.bank] = Some(fence);
        store.bank = (store.bank + 1) % BANKS;
        store.used = 0;
    }

    pub fn deinit(self, device: &mut Device) {
        if let Some(store) = self.storage {
            for fence in store.fences.iter().flatten().copied() {
                device.gl().delete_sync(fence);
            }
            // Deleting the VAO's instance buffer releases the mapping.
            // OpenGL retains backing storage until any pending draws finish.
            device.delete_vao(store.vao);
        }
    }
}
