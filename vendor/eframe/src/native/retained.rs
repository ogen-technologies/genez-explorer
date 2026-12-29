//! Exact equality for opt-in applications using immutable GL callbacks.
use egui::epaint::{ClippedPrimitive, Primitive};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Key {
    pub size: [u32; 2],
    pub scale: f32,
    pub clear: [f32; 4],
}

pub(super) struct Draw {
    pub key: Key,
    pub primitives: Vec<ClippedPrimitive>,
}

pub(super) fn eligible(items: &Vec<ClippedPrimitive>) -> bool {
    // No cache for mesh-only views, extra passes (e.g. glass panels),
    // user-managed textures, or unusually large UI geometry.
    let mut callback = false;
    const LIMIT: usize = 2 * 1024 * 1024;
    let Some(mut budget) =
        LIMIT.checked_sub(items.capacity() * std::mem::size_of::<ClippedPrimitive>())
    else {
        return false;
    };
    for item in items {
        let bytes = match &item.primitive {
            Primitive::Callback(_) if !callback => {
                callback = true;
                0
            }
            Primitive::Mesh(mesh) if matches!(mesh.texture_id, egui::TextureId::Managed(_)) => {
                mesh.vertices.capacity() * std::mem::size_of::<egui::epaint::Vertex>()
                    + mesh.indices.capacity() * std::mem::size_of::<u32>()
            }
            _ => return false,
        };
        let Some(left) = budget.checked_sub(bytes) else {
            return false;
        };
        budget = left;
    }
    callback
}

impl Draw {
    pub fn matches(&self, key: Key, items: &[ClippedPrimitive]) -> bool {
        self.key == key
            && self.primitives.len() == items.len()
            && self.primitives.iter().zip(items).all(|(a, b)| {
                a.clip_rect == b.clip_rect
                    && match (&a.primitive, &b.primitive) {
                        (Primitive::Mesh(a), Primitive::Mesh(b)) => a == b,
                        (Primitive::Callback(a), Primitive::Callback(b)) => a == b,
                        _ => false,
                    }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{
        epaint::{Mesh, PaintCallback},
        Rect, TextureId,
    };
    use std::sync::Arc;

    fn callback() -> ClippedPrimitive {
        ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Callback(PaintCallback {
                rect: Rect::EVERYTHING,
                callback: Arc::new(42_u32),
            }),
        }
    }

    fn mesh(mesh: Mesh) -> ClippedPrimitive {
        ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn only_one_callback_with_bounded_managed_geometry_is_eligible() {
        let mut items = vec![mesh(Mesh::default())];
        assert!(!eligible(&items));
        items.push(callback());
        assert!(eligible(&items));
        items.push(callback());
        assert!(!eligible(&items));
        items.pop();
        items.push(mesh(Mesh::with_texture(TextureId::User(1))));
        assert!(!eligible(&items));
        items.pop();
        let mut huge = Mesh::default();
        huge.indices.reserve(600_000);
        items.push(mesh(huge));
        assert!(!eligible(&items));
    }

    #[test]
    fn same_callback_clip_mesh_and_framebuffer_required() {
        let key = Key {
            size: [800, 600],
            scale: 1.,
            clear: [0.; 4],
        };
        let mut items = vec![callback(), mesh(Mesh::default())];
        let draw = Draw {
            key,
            primitives: items.clone(),
        };
        assert!(draw.matches(key, &items));
        assert!(!draw.matches(
            Key {
                size: [801, 600],
                ..key
            },
            &items
        ));
        assert!(!draw.matches(Key { scale: 1.25, ..key }, &items));
        assert!(!draw.matches(
            Key {
                clear: [1.; 4],
                ..key
            },
            &items
        ));
        items[0].clip_rect = Rect::ZERO;
        assert!(!draw.matches(key, &items));
        items[0].clip_rect = Rect::EVERYTHING;
        items[1] = mesh(Mesh::with_texture(TextureId::Managed(2)));
        assert!(!draw.matches(key, &items));
        items[1] = mesh(Mesh::default());
        items[0] = callback();
        assert!(!draw.matches(key, &items));
    }
}
