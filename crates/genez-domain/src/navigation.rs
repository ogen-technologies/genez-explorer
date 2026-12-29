use std::collections::VecDeque;

pub type TabId = u64;
pub type NavigationId = u64;

/// Per-tab session history. A new navigation removes the forward branch.
#[derive(Debug, Clone, Default)]
pub struct NavigationHistory {
    entries: VecDeque<String>,
    cursor: Option<usize>,
}

impl NavigationHistory {
    pub const MAX_ENTRIES: usize = 128;

    pub fn commit(&mut self, url: String) {
        if self.current() == Some(url.as_str()) {
            return;
        }
        if let Some(cursor) = self.cursor {
            self.entries.truncate(cursor + 1);
        }
        self.entries.push_back(url);
        if self.entries.len() > Self::MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.cursor = Some(self.entries.len() - 1);
    }

    /// Resolve the current entry to a redirect destination without creating a
    /// new navigation or discarding its forward branch.
    pub fn replace_current(&mut self, url: String) {
        if let Some(entry) = self.cursor.and_then(|cursor| self.entries.get_mut(cursor)) {
            *entry = url;
        } else {
            self.commit(url);
        }
    }

    /// Replace the UI history with the bounded snapshot owned by the native
    /// WebView. A rejected snapshot leaves the previous history untouched.
    pub fn replace_snapshot(&mut self, entries: Vec<String>, current: usize) -> bool {
        if entries.is_empty()
            || entries.len() > Self::MAX_ENTRIES
            || current >= entries.len()
            || entries.iter().any(|url| url.len() > 8_192)
        {
            return false;
        }
        self.entries = entries.into();
        self.cursor = Some(current);
        true
    }

    pub fn back(&mut self) -> Option<String> {
        if !self.can_back() {
            return None;
        }
        self.cursor = self.cursor.map(|cursor| cursor - 1);
        self.current().map(str::to_owned)
    }

    pub fn forward(&mut self) -> Option<String> {
        if !self.can_forward() {
            return None;
        }
        self.cursor = self.cursor.map(|cursor| cursor + 1);
        self.current().map(str::to_owned)
    }

    pub fn can_back(&self) -> bool {
        self.cursor.is_some_and(|cursor| cursor > 0)
    }

    pub fn can_forward(&self) -> bool {
        self.cursor
            .is_some_and(|cursor| cursor + 1 < self.entries.len())
    }

    pub fn current(&self) -> Option<&str> {
        self.cursor
            .and_then(|cursor| self.entries.get(cursor))
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_history_snapshot_preserves_cursor_and_rejects_invalid_replacements() {
        let mut history = NavigationHistory::default();
        assert!(history.replace_snapshot(
            vec![
                "https://a.test".into(),
                "https://b.test".into(),
                "https://c.test".into()
            ],
            1,
        ));
        assert_eq!(history.current(), Some("https://b.test"));
        assert!(history.can_back() && history.can_forward());
        assert!(!history.replace_snapshot(Vec::new(), 0));
        assert!(!history.replace_snapshot(vec!["https://bad.test".into()], 1));
        assert!(!history.replace_snapshot(vec!["x".repeat(8193)], 0));
        assert!(!history.replace_snapshot(vec!["https://many.test".into(); 129], 0));
        assert_eq!(history.current(), Some("https://b.test"));
        assert_eq!(history.back().as_deref(), Some("https://a.test"));
        assert_eq!(history.forward().as_deref(), Some("https://b.test"));
    }

    #[test]
    fn moving_and_branching_history_matches_browser_navigation() {
        let mut history = NavigationHistory::default();
        assert_eq!(history.back(), None);
        assert_eq!(history.forward(), None);
        for url in ["https://a.test", "https://b.test", "https://c.test"] {
            history.commit(url.to_owned());
        }
        assert_eq!(history.back().as_deref(), Some("https://b.test"));
        assert_eq!(history.back().as_deref(), Some("https://a.test"));
        assert!(!history.can_back());
        assert_eq!(history.forward().as_deref(), Some("https://b.test"));
        history.commit("https://d.test".to_owned());
        assert!(!history.can_forward());
        assert_eq!(history.back().as_deref(), Some("https://b.test"));
    }

    #[test]
    fn reload_does_not_duplicate_or_remove_forward_history() {
        let mut history = NavigationHistory::default();
        history.commit("https://a.test".to_owned());
        history.commit("https://b.test".to_owned());
        history.back();
        history.commit("https://a.test".to_owned());
        assert!(history.can_forward());
        assert!(!history.can_back());
    }

    #[test]
    fn redirect_replaces_the_current_entry_and_preserves_forward_history() {
        let mut history = NavigationHistory::default();
        history.replace_current("https://a.test".to_owned());
        assert_eq!(history.current(), Some("https://a.test"));
        assert!(!history.can_back());
        history.commit("https://redirect.test".to_owned());
        history.commit("https://later.test".to_owned());
        assert_eq!(history.back().as_deref(), Some("https://redirect.test"));
        history.replace_current("https://destination.test".to_owned());
        assert_eq!(history.current(), Some("https://destination.test"));
        assert_eq!(history.back().as_deref(), Some("https://a.test"));
        assert!(!history.can_back(), "redirect must not add an entry");
        assert_eq!(
            history.forward().as_deref(),
            Some("https://destination.test")
        );
        assert_eq!(history.forward().as_deref(), Some("https://later.test"));
    }

    #[test]
    fn history_has_a_fixed_capacity() {
        let mut history = NavigationHistory::default();
        for index in 0..200 {
            history.commit(format!("https://example.com/{index}"));
        }
        let mut back_count = 0;
        while history.back().is_some() {
            back_count += 1;
        }
        assert_eq!(back_count, NavigationHistory::MAX_ENTRIES - 1);
        assert_eq!(history.current(), Some("https://example.com/72"));
    }
}
