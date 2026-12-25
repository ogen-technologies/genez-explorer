//! Native chrome only. Site content, HTTP languages, addresses and user data
//! never participate in message lookup.
mod catalog;
mod messages;

use eframe::egui;
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Language {
    #[default]
    French,
    English,
}

impl Language {
    pub fn translate(self, native: &str) -> &str {
        match self {
            Self::French => native,
            Self::English => catalog::english(native),
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "fr" => Some(Self::French),
            "en" => Some(Self::English),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::French => "fr",
            Self::English => "en",
        }
    }
}

// Read the context once at the entry to the native frame. No egui memory
// lock per label. Nested previews restore their caller, even during unwinding.
thread_local! {
    static FRAME: Cell<Language> = const { Cell::new(Language::French) };
}

#[must_use]
pub(crate) struct FrameLanguage {
    previous: Language,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Drop for FrameLanguage {
    fn drop(&mut self) {
        FRAME.set(self.previous);
    }
}

pub(crate) fn enter(ctx: &egui::Context) -> FrameLanguage {
    FrameLanguage {
        previous: FRAME.replace(crate::theme::language(ctx)),
        _thread: std::marker::PhantomData,
    }
}

#[inline]
pub(crate) fn current() -> Language {
    FRAME.get()
}

#[inline]
pub(crate) fn tr(native: &str) -> &str {
    current().translate(native)
}

// Both formats are checked by Rust. Only the selected branch allocates.
// Keep interpolated values outside the translation catalog.
macro_rules! tr_format {
    ($fr:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        match $crate::i18n::current() {
            $crate::i18n::Language::French => format!($fr $(, $arg)*),
            $crate::i18n::Language::English => format!($en $(, $arg)*),
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_scope_restores_outer_window_and_localizes_service_messages() {
        let fr = egui::Context::default();
        let en = egui::Context::default();
        crate::theme::set_language(&en, Language::English);
        let message = "Déverrouillez ce profil pour continuer.";
        {
            let _en = enter(&en);
            assert_eq!(tr(message), "Unlock this profile to continue.");
            assert_eq!(tr("Langue de l’interface"), "Interface language");
            assert_eq!(tr_format!("{} octets", "{} bytes", 12), "12 bytes");
            {
                let _fr = enter(&fr);
                assert_eq!(tr(message), message);
            }
            assert_eq!(current(), Language::English);
            assert_eq!(tr("HTTP 418"), "HTTP 418");
        }
        assert_eq!(current(), Language::French);
    }
}
