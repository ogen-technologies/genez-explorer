//! Tab organization is independent of page lifetimes and network identities.
//! The ordered tab vector is authoritative. Every group is a single nonempty run.
use crate::{Browser, Tab};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabPlacement {
    #[default]
    Top,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TabLayoutPreferences {
    pub placement: TabPlacement,
    pub width: u16,
    pub collapsed: bool,
}

impl Default for TabLayoutPreferences {
    fn default() -> Self {
        Self {
            placement: TabPlacement::Top,
            width: 240,
            collapsed: false,
        }
    }
}

impl TabLayoutPreferences {
    pub const MIN_WIDTH: u16 = 180;
    pub const MAX_WIDTH: u16 = 360;
    pub fn validate(self) -> Result<(), String> {
        if !(Self::MIN_WIDTH..=Self::MAX_WIDTH).contains(&self.width) {
            return Err("Largeur de la colonne d’onglets invalide.".into());
        }
        Ok(())
    }
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabGroupId(u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabGroup {
    pub id: TabGroupId,
    pub name: String,
    pub color: [u8; 3],
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGroup {
    pub start: usize,
    pub count: usize,
    pub name: String,
    pub color: [u8; 3],
    pub collapsed: bool,
}

pub fn validate_group_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.trim() != name
        || name.chars().count() > 48
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err("Donnez au groupe un nom de 1 à 48 caractères sans contrôle.".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabItem {
    Tab(u64),
    Group(TabGroupId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabDrop {
    Before(TabItem),
    After(TabItem),
    Into(TabGroupId),
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabMove {
    pub source: TabItem,
    pub destination: TabDrop,
}

#[derive(Default)]
pub(crate) struct Organization {
    groups: Vec<TabGroup>,
    next_group: u64,
    revision: u64,
}

impl Tab {
    pub fn group(&self) -> Option<TabGroupId> {
        self.group
    }

    /// The compact rail must never fetch anything or use URL credentials.
    pub fn domain_initial(&self) -> Option<char> {
        let address = self.committed_address().unwrap_or(&self.address);
        // Browser addresses have already been normalized. Only read the
        // authority for this decorative glyph, without parsing the page URL
        // or allocating a String on every paint.
        let rest = address
            .strip_prefix("https://")
            .or_else(|| address.strip_prefix("http://"))?;
        let authority = rest.split(['/', '?', '#', '\\']).next()?;
        let host = authority.rsplit('@').next()?;
        host.strip_prefix("www.")
            .unwrap_or(host)
            .chars()
            .next()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_uppercase())
    }
}

impl Browser {
    pub fn tab_groups(&self) -> &[TabGroup] {
        &self.organization.groups
    }

    pub fn tab_group(&self, id: TabGroupId) -> Option<&TabGroup> {
        self.tab_groups().iter().find(|g| g.id == id)
    }

    pub fn tab_revision(&self) -> u64 {
        self.organization.revision
    }

    pub(crate) fn tabs_changed(&mut self) {
        self.organization.revision = self.organization.revision.wrapping_add(1);
        self.organization
            .groups
            .retain(|group| self.tabs.iter().any(|t| t.group == Some(group.id)));
    }

    pub(crate) fn clear_groups(&mut self) {
        for tab in &mut self.tabs {
            tab.group = None;
        }
        self.organization.groups.clear();
        self.tabs_changed();
    }

    fn insert_group(&mut self, name: String, color: [u8; 3], collapsed: bool) -> TabGroupId {
        let id = TabGroupId(self.organization.next_group);
        self.organization.next_group += 1;
        self.organization.groups.push(TabGroup {
            id,
            name,
            color,
            collapsed,
        });
        id
    }

    fn group_span(&self, id: TabGroupId) -> Option<Range<usize>> {
        let start = self.tabs.iter().position(|t| t.group == Some(id))?;
        let count = self.tabs[start..]
            .iter()
            .take_while(|t| t.group == Some(id))
            .count();
        Some(start..start + count)
    }

    pub fn item_span(&self, item: TabItem) -> Option<Range<usize>> {
        match item {
            TabItem::Tab(id) => self.tabs.iter().position(|t| t.id == id).map(|i| i..i + 1),
            TabItem::Group(id) => self.group_span(id),
        }
    }

    /// Resolve IDs at commit time, never from transient displayed indices.
    /// A block moves around another block. A single tab may join its target's run.
    pub fn move_tabs(&mut self, action: TabMove) -> Result<(), String> {
        let source = self
            .item_span(action.source)
            .ok_or("Onglet ou groupe absent.")?;
        let block = matches!(action.source, TabItem::Group(_));
        let (at, membership) = match action.destination {
            TabDrop::End => (self.tabs.len(), None),
            TabDrop::Into(id) => {
                if block {
                    return Err("Les groupes imbriqués ne sont pas pris en charge.".into());
                }
                (self.group_span(id).ok_or("Groupe absent.")?.end, Some(id))
            }
            TabDrop::Before(item) | TabDrop::After(item) => {
                let mut target = self.item_span(item).ok_or("Destination absente.")?;
                let group = self.tabs[target.start].group;
                if block {
                    if let Some(id) = group {
                        target = self.group_span(id).ok_or("Groupe absent.")?;
                    }
                }
                let index = if matches!(action.destination, TabDrop::After(_)) {
                    target.end
                } else {
                    target.start
                };
                (
                    index,
                    if matches!(item, TabItem::Tab(_)) {
                        group
                    } else {
                        None
                    },
                )
            }
        };
        if source.start < at && at < source.end {
            return Ok(());
        }
        let changes_group = !block && self.tabs[source.start].group != membership;
        if !changes_group && (at == source.start || at == source.end) {
            return Ok(());
        }
        if changes_group {
            self.tabs[source.start].group = membership;
        }
        let count = source.len();
        if at < source.start {
            self.tabs[at..source.end].rotate_right(count);
        } else if at > source.end {
            self.tabs[source.start..at].rotate_left(count);
        }
        self.tabs_changed();
        Ok(())
    }

    /// Form a group at the target. Detach first when extracting a member
    /// from the middle of an existing run, so no group can be split.
    pub fn create_group(
        &mut self,
        target: u64,
        also: Option<u64>,
        name: &str,
        color: [u8; 3],
    ) -> Result<TabGroupId, String> {
        let name = name.trim();
        validate_group_name(name)?;
        if let Some(id) = also {
            if id == target || self.item_span(TabItem::Tab(id)).is_none() {
                return Err("Onglet supplémentaire invalide.".into());
            }
        }
        self.ungroup_tab(target)?;
        let index = self
            .item_span(TabItem::Tab(target))
            .ok_or("Onglet absent.")?
            .start;
        let group = self.insert_group(name.to_owned(), color, false);
        self.tabs[index].group = Some(group);
        self.tabs_changed();
        if let Some(id) = also {
            self.move_tabs(TabMove {
                source: TabItem::Tab(id),
                destination: TabDrop::Into(group),
            })?;
        }
        Ok(group)
    }

    pub fn edit_group(&mut self, id: TabGroupId, name: &str, color: [u8; 3]) -> Result<(), String> {
        validate_group_name(name.trim())?;
        let group = self
            .organization
            .groups
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("Groupe absent.")?;
        group.name = name.trim().to_owned();
        group.color = color;
        self.tabs_changed();
        Ok(())
    }

    pub fn toggle_group(&mut self, id: TabGroupId) {
        if let Some(g) = self.organization.groups.iter_mut().find(|g| g.id == id) {
            g.collapsed = !g.collapsed;
            self.tabs_changed();
        }
    }

    pub fn ungroup_tab(&mut self, id: u64) -> Result<(), String> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("Onglet absent.")?;
        if let Some(group) = tab.group {
            self.move_tabs(TabMove {
                source: TabItem::Tab(id),
                destination: TabDrop::After(TabItem::Group(group)),
            })?;
        }
        Ok(())
    }

    pub fn dissolve_group(&mut self, id: TabGroupId) {
        if let Some(span) = self.group_span(id) {
            for tab in &mut self.tabs[span] {
                tab.group = None;
            }
            self.tabs_changed();
        }
    }

    pub fn move_active_tab(&mut self, forward: bool) -> Result<(), String> {
        let source = TabItem::Tab(self.active_tab);
        let at = self.item_span(source).ok_or("Onglet absent.")?.start;
        let Some(next) = at
            .checked_add_signed(if forward { 1 } else { -1 })
            .and_then(|i| self.tabs.get(i))
        else {
            return Ok(());
        };
        let item = TabItem::Tab(next.id);
        self.move_tabs(TabMove {
            source,
            destination: if forward {
                TabDrop::After(item)
            } else {
                TabDrop::Before(item)
            },
        })
    }

    pub(crate) fn saved_groups(&self) -> Vec<SessionGroup> {
        let mut groups = Vec::with_capacity(self.tab_groups().len());
        for group in self.tab_groups() {
            if let Some(span) = self.group_span(group.id) {
                groups.push(SessionGroup {
                    start: span.start,
                    count: span.len(),
                    name: group.name.clone(),
                    color: group.color,
                    collapsed: group.collapsed,
                });
            }
        }
        groups.sort_unstable_by_key(|g| g.start);
        groups
    }

    pub(crate) fn restore_groups(&mut self, groups: Vec<SessionGroup>) {
        self.organization.groups.clear();
        for group in groups {
            let id = self.insert_group(group.name, group.color, group.collapsed);
            for tab in &mut self.tabs[group.start..group.start + group.count] {
                tab.group = Some(id);
            }
        }
        self.tabs_changed();
    }
}
