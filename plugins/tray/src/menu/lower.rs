//! From typed entries to the menu model the engine keeps.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use istmo_menu::{
    CheckItem, IconHandle, IconRef, ItemId, ItemKind, MenuNode, RadioGroupId, RadioItem,
};

use super::{Action, EntryKind, MenuSource};
use crate::TrayError;
use crate::engine::ItemIcons;

/// First id of the entries no action names (separators, headers,
/// submenus): numbered by position, so a menu rebuilt with the same
/// shape keeps their ids and diffs to property changes. Every id stays
/// below `i32::MAX`: dbusmenu ids are `i32` (the app's id + 1), and an id
/// that does not fit is left out of the exported menu.
const UNKEYED: u32 = 1 << 30;

/// The item ids of one tray's actions. An action keeps its id while it
/// stays in the menu.
#[derive(Debug)]
pub(crate) struct Ids<A> {
    by_action: HashMap<A, ItemId>,
    actions: HashMap<ItemId, A>,
    next: u32,
}

impl<A> Default for Ids<A> {
    fn default() -> Self {
        Self {
            by_action: HashMap::new(),
            actions: HashMap::new(),
            next: 1,
        }
    }
}

impl<A: Action> Ids<A> {
    pub(crate) fn action(&self, id: ItemId) -> Option<&A> {
        self.actions.get(&id)
    }

    pub(crate) fn id(&self, action: &A) -> Option<ItemId> {
        self.by_action.get(action).copied()
    }

    fn assign(&mut self, action: &A) -> ItemId {
        if let Some(&id) = self.by_action.get(action) {
            return id;
        }
        // Ids below `UNKEYED`, skipping any still in use after a wrap.
        let id = loop {
            let candidate = ItemId::from(self.next);
            self.next = if self.next + 1 >= UNKEYED {
                1
            } else {
                self.next + 1
            };
            if !self.actions.contains_key(&candidate) {
                break candidate;
            }
        };
        self.by_action.insert(action.clone(), id);
        self.actions.insert(id, action.clone());
        id
    }

    /// Forgets the actions a new menu no longer has.
    pub(crate) fn retain(&mut self, used: &HashSet<ItemId>) {
        self.actions.retain(|id, _| used.contains(id));
        self.by_action.retain(|_, id| used.contains(id));
    }
}

/// A menu ready for the engine.
#[derive(Debug)]
pub(crate) struct Lowered {
    pub(crate) menu: istmo_menu::Menu,
    pub(crate) icons: ItemIcons,
    /// The action ids the menu uses, for [`Ids::retain`] once the
    /// engine took it.
    pub(crate) used: HashSet<ItemId>,
}

/// Numbers `source`'s entries and checks the result. New actions get
/// ids in `ids`; nothing is forgotten until the caller retains.
pub(crate) fn lower<S: MenuSource + ?Sized>(
    source: &S,
    ids: &mut Ids<S::Action>,
) -> Result<Lowered, TrayError> {
    source.check()?;
    let mut nodes = Vec::new();
    let mut icons = ItemIcons::new();
    let mut used = HashSet::new();
    let mut open: Vec<ItemId> = Vec::new();
    // The radio group the previous entry belongs to, if it was a radio
    // item: a radio item right after it joins it.
    let mut group: Option<RadioGroupId> = None;
    let mut groups = 0u32;
    let mut position = 0u32;
    for entry in source.entries() {
        let parent = open.last().copied();
        let mut keyed = |action: &S::Action| {
            let id = ids.assign(action);
            if used.insert(id) {
                Ok(id)
            } else {
                Err(TrayError::DuplicateAction)
            }
        };
        let unkeyed = |position: u32| ItemId::from(UNKEYED | position);
        let (id, kind) = match &entry.kind {
            EntryKind::End => {
                open.pop();
                group = None;
                continue;
            }
            EntryKind::Item(action) => (keyed(action)?, ItemKind::Action),
            EntryKind::Check(action, state) => (
                keyed(action)?,
                ItemKind::Check(CheckItem {
                    state: *state,
                    auto_toggle: !entry.manual,
                }),
            ),
            EntryKind::Radio(action, selected) => {
                let joined = group.unwrap_or_else(|| {
                    groups += 1;
                    RadioGroupId::from(groups)
                });
                (
                    keyed(action)?,
                    ItemKind::Radio(RadioItem {
                        group: joined,
                        selected: *selected,
                        auto_select: !entry.manual,
                    }),
                )
            }
            EntryKind::Submenu(key) => (
                key.as_ref()
                    .map_or_else(|| Ok(unkeyed(position)), &mut keyed)?,
                ItemKind::Submenu,
            ),
            EntryKind::Header(key) => (
                key.as_ref()
                    .map_or_else(|| Ok(unkeyed(position)), &mut keyed)?,
                ItemKind::Header,
            ),
            EntryKind::Separator(key) => (
                key.as_ref()
                    .map_or_else(|| Ok(unkeyed(position)), &mut keyed)?,
                ItemKind::Separator,
            ),
        };
        position += 1;
        group = match kind {
            ItemKind::Radio(radio) => Some(radio.group),
            _ => None,
        };
        if let Some(icon) = entry.icon {
            icons.insert(id, Arc::clone(icon.decoded()));
        }
        nodes.push(MenuNode {
            id,
            parent,
            kind,
            label: entry.label.to_owned(),
            enabled: entry.enabled,
            visible: entry.visible,
            // The icon's identity: a new icon is a changed item.
            icon: entry
                .icon
                .map(|icon| IconRef::Registered(IconHandle::from(icon.serial()))),
            shortcut: entry.shortcut.cloned(),
            subtitle: entry.subtitle.map(str::to_owned),
            badge: entry.badge.map(str::to_owned),
            is_default: entry.default,
        });
        if matches!(kind, ItemKind::Submenu) {
            open.push(id);
            group = None;
        }
    }
    let menu = istmo_menu::Menu::try_from(nodes)?;
    Ok(Lowered { menu, icons, used })
}

#[cfg(test)]
mod tests {
    use istmo_menu::CheckState;

    use super::*;
    use crate::{Entry, Menu};

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    enum Act {
        Open,
        Wifi,
        Light,
        Dark,
        Big,
        Small,
        Quit,
    }

    fn menu() -> Menu<Act, crate::menu::kind::Item> {
        Menu::new()
            .header("App")
            .item(Act::Open, "Open")
            .check(Act::Wifi, "Wi-Fi", true)
            .submenu("Theme", |m| {
                m.radio(Act::Light, "Light", true)
                    .radio(Act::Dark, "Dark", false)
                    .separator()
                    .radio(Act::Big, "Big", false)
                    .radio(Act::Small, "Small", true)
            })
            .separator()
            .item(Act::Quit, "Quit")
    }

    #[test]
    fn nesting_groups_and_ids() {
        let mut ids = Ids::default();
        let lowered = lower(&menu(), &mut ids).unwrap();
        let nodes = lowered.menu.nodes();
        assert_eq!(nodes.len(), 11);
        let theme = nodes[3].id;
        assert!(nodes[4..9].iter().all(|node| node.parent == Some(theme)));
        assert!(nodes[9..].iter().all(|node| node.parent.is_none()));
        let group = |at: usize| match nodes[at].kind {
            ItemKind::Radio(radio) => radio.group,
            other => panic!("not a radio item: {other:?}"),
        };
        assert_eq!(group(4), group(5));
        assert_eq!(group(7), group(8));
        assert_ne!(group(4), group(7));
        assert_eq!(ids.action(nodes[1].id), Some(&Act::Open));
        assert_eq!(lowered.used.len(), 7);
        // Every id survives the trip to a dbusmenu `i32` id (+1 for the root).
        assert!(
            nodes
                .iter()
                .all(|node| i32::try_from(node.id.value).is_ok_and(|id| id < i32::MAX))
        );
    }

    #[test]
    fn the_same_shape_keeps_its_ids() {
        let mut ids = Ids::default();
        let first = lower(&menu(), &mut ids).unwrap();
        let second = lower(&menu().disabled(), &mut ids).unwrap();
        let first_ids: Vec<_> = first.menu.nodes().iter().map(|n| n.id).collect();
        let second_ids: Vec<_> = second.menu.nodes().iter().map(|n| n.id).collect();
        assert_eq!(first_ids, second_ids);
        assert!(matches!(
            first.menu.diff(&second.menu),
            istmo_menu::MenuDiff::Patches(_)
        ));
    }

    #[test]
    fn a_duplicate_action_is_refused() {
        let menu = Menu::new().item(Act::Quit, "Quit").item(Act::Quit, "Exit");
        assert_eq!(
            lower(&menu, &mut Ids::default()).unwrap_err(),
            TrayError::DuplicateAction
        );
    }

    #[test]
    fn a_bad_shortcut_is_reported_when_set() {
        let menu = Menu::new().item(Act::Open, "Open").shortcut("Ctrl+F99");
        assert!(matches!(
            lower(&menu, &mut Ids::default()),
            Err(TrayError::InvalidShortcut(_))
        ));
    }

    #[test]
    fn forgotten_actions_are_dropped() {
        let mut ids = Ids::default();
        lower(&menu(), &mut ids).unwrap();
        let smaller = Menu::new().item(Act::Quit, "Quit");
        let lowered = lower(&smaller, &mut ids).unwrap();
        ids.retain(&lowered.used);
        assert_eq!(ids.id(&Act::Open), None);
        assert!(ids.id(&Act::Quit).is_some());
    }

    #[test]
    fn a_borrowing_source_is_flat_with_ends() {
        struct Recent(Vec<String>);

        impl MenuSource for Recent {
            type Action = usize;
            type Entries<'a> = Box<dyn Iterator<Item = Entry<'a, usize>> + 'a>;

            fn entries(&self) -> Self::Entries<'_> {
                Box::new(
                    std::iter::once(Entry::submenu("Recent"))
                        .chain(self.0.iter().enumerate().map(|(at, f)| Entry::item(at, f)))
                        .chain([Entry::end(), Entry::check(99, "Pinned", CheckState::Mixed)]),
                )
            }
        }

        let source = Recent(vec!["a".to_owned(), "b".to_owned()]);
        let lowered = lower(&source, &mut Ids::default()).unwrap();
        let nodes = lowered.menu.nodes();
        assert_eq!(nodes[1].parent, Some(nodes[0].id));
        assert_eq!(nodes[2].parent, Some(nodes[0].id));
        assert_eq!(nodes[3].parent, None);
    }
}
