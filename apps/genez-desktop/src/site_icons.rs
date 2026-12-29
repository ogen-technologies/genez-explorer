//! Profile-local GPU cache. Pixel ownership, not a URL or a tab number,
//! identifies the icon. Reusing an address after navigation cannot revive it.
use eframe::egui::{self, Color32, Rect, TextureHandle};
use genez_domain::interaction::{FAVICON_BYTES, FAVICON_SIDE};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{Arc, Weak},
};

struct Entry {
    pixels: Weak<[u8]>,
    texture: TextureHandle,
}

#[derive(Default)]
pub(super) struct SiteIcons(RefCell<VecDeque<Entry>>);

impl SiteIcons {
    pub fn paint(&self, ui: &egui::Ui, rect: Rect, pixels: Option<&Arc<[u8]>>) -> bool {
        let Some(pixels) = pixels.filter(|p| p.len() == FAVICON_BYTES) else {
            return false;
        };
        if !ui.is_rect_visible(rect) {
            return true;
        }
        let mut entries = self.0.borrow_mut();
        let key = Arc::downgrade(pixels);
        let hit = entries
            .iter()
            .position(|entry| Weak::ptr_eq(&entry.pixels, &key));
        let entry = if let Some(entry) = hit.and_then(|i| entries.remove(i)) {
            entry
        } else {
            entries.retain(|entry| entry.pixels.strong_count() > 0);
            if entries.len() >= 96 {
                entries.pop_back();
            }
            Entry {
                pixels: key,
                texture: ui.ctx().load_texture(
                    "site-icon",
                    egui::ColorImage::from_rgba_unmultiplied([FAVICON_SIDE; 2], pixels),
                    egui::TextureOptions::LINEAR,
                ),
            }
        };
        ui.painter().image(
            entry.texture.id(),
            rect,
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        entries.push_front(entry);
        true
    }
}
