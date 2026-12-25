//! TextEdit sees only bullets, including in its undo history and accessibility
//! data. Keep the actual UTF-8 input in one bounded, erased-on-drop allocation.
use crate::i18n::tr;
use crate::widgets;
use eframe::egui::{self, TextBuffer};
use genez_application::profiles::{ProfileSecret, MAX_PASSPHRASE_CHARS};
use zeroize::{Zeroize, Zeroizing};

const MAX_INPUT_BYTES: usize = MAX_PASSPHRASE_CHARS * 4 * 4;

#[derive(Default)]
pub(super) struct PassphraseField {
    value: Zeroizing<String>,
    mask: String,
    overflow: bool,
    shown: bool,
}

impl PassphraseField {
    pub fn has_input(&self) -> bool {
        self.overflow || !self.value.is_empty()
    }
    pub fn ready(&self) -> bool {
        !self.overflow && !self.value.is_empty()
    }
    pub fn erase(&mut self) {
        self.value.zeroize();
        self.mask.clear();
        self.overflow = false;
        self.shown = false;
    }
    pub fn take_secret(&mut self) -> Result<ProfileSecret, String> {
        if self.overflow {
            self.erase();
            return Err(tr("Phrase trop longue. Recommencez la saisie.").into());
        }
        let value = std::mem::take(&mut *self.value);
        self.erase();
        ProfileSecret::passphrase(value)
    }

    pub fn show(&mut self, ui: &mut egui::Ui, id: &'static str, prompt: &str) -> bool {
        ui.label(egui::RichText::new(prompt).strong());
        let id = egui::Id::new(id);
        let response = widgets::text_field(
            ui,
            egui::TextEdit::singleline(self)
                .id(id)
                .password(true)
                .desired_width(f32::INFINITY)
                .min_size(egui::vec2(0., 44.))
                .vertical_align(egui::Align::Center),
        );
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            state.clear_undoer();
            state.store(ui.ctx(), id);
        }
        if !self.shown && ui.is_enabled() {
            response.request_focus();
            self.shown = true;
        }
        if self.overflow {
            ui.colored_label(
                crate::theme::colors(ui.ctx()).error,
                tr("Saisie trop longue. Effacez le champ."),
            );
        }
        self.ready() && response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    }
}
impl TextBuffer for PassphraseField {
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        &self.mask
    }
    fn insert_text(&mut self, text: &str, char_index: usize) -> usize {
        if self.overflow || text.len() > MAX_INPUT_BYTES - self.value.len() {
            self.overflow = true;
            return 0;
        }
        if self.value.is_empty() {
            self.value.reserve_exact(MAX_INPUT_BYTES);
        }
        let count = self.value.insert_text(text, char_index);
        self.mask.extend(std::iter::repeat_n('•', count));
        count
    }
    fn delete_char_range(&mut self, range: std::ops::Range<usize>) {
        self.value.delete_char_range(range.clone());
        self.mask.delete_char_range(range);
    }
    fn clear(&mut self) {
        self.erase();
    }
    fn replace_with(&mut self, _: &str) {
        // Undo data contains only the display mask and cannot restore a secret.
        self.erase();
    }
}
