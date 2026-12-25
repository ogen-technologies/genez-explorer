//! Run the opt-in Wayland cache tests against the same egui as the desktop.
//! Tests inside a patched dependency are otherwise outside the host workspace.
extern crate self as egui;
pub use eframe::egui::*;

#[path = "../../../vendor/eframe/src/native/retained.rs"]
mod retained;
