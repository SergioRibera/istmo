use std::marker::PhantomData;

use istmo_menu::{CheckState, Shortcut, ShortcutParseError};

use super::{Action, Entry, EntryKind, MenuSource};
use crate::{Icon, TrayError};

/// Marker types for what [`Menu`] added last, which decides the
/// modifiers it offers: a shortcut fits an item, not a separator.
pub mod kind {
    mod sealed {
        pub trait Sealed {}
    }

    /// Nothing to modify: the menu is empty, or the last call added
    /// several entries ([`each`](super::Menu::each),
    /// [`when`](super::Menu::when)).
    #[derive(Debug, Clone, Copy)]
    pub struct NoItem;
    /// After [`item`](super::Menu::item).
    #[derive(Debug, Clone, Copy)]
    pub struct Item;
    /// After [`check`](super::Menu::check).
    #[derive(Debug, Clone, Copy)]
    pub struct Check;
    /// After [`radio`](super::Menu::radio).
    #[derive(Debug, Clone, Copy)]
    pub struct Radio;
    /// After [`submenu`](super::Menu::submenu).
    #[derive(Debug, Clone, Copy)]
    pub struct Submenu;
    /// After [`header`](super::Menu::header).
    #[derive(Debug, Clone, Copy)]
    pub struct Header;
    /// After [`separator`](super::Menu::separator).
    #[derive(Debug, Clone, Copy)]
    pub struct Separator;

    /// An entry was just added: it can be hidden.
    pub trait Placed: sealed::Sealed {}
    /// Items and submenus: they can be disabled and have an icon.
    pub trait Clickable: Placed {}
    /// Items: they show a shortcut, a subtitle and a badge.
    pub trait Labelled: Clickable {}
    /// Check and radio items: the app may manage their state.
    pub trait Toggle: Labelled {}
    /// Submenus, headers and separators: a key names them for changes.
    pub trait Keyable: Placed {}

    impl sealed::Sealed for NoItem {}
    impl sealed::Sealed for Item {}
    impl sealed::Sealed for Check {}
    impl sealed::Sealed for Radio {}
    impl sealed::Sealed for Submenu {}
    impl sealed::Sealed for Header {}
    impl sealed::Sealed for Separator {}

    impl Placed for Item {}
    impl Placed for Check {}
    impl Placed for Radio {}
    impl Placed for Submenu {}
    impl Placed for Header {}
    impl Placed for Separator {}

    impl Clickable for Item {}
    impl Clickable for Check {}
    impl Clickable for Radio {}
    impl Clickable for Submenu {}

    impl Labelled for Item {}
    impl Labelled for Check {}
    impl Labelled for Radio {}

    impl Toggle for Check {}
    impl Toggle for Radio {}

    impl Keyable for Submenu {}
    impl Keyable for Header {}
    impl Keyable for Separator {}
}

/// A shortcut, or text that parses as one (`"Ctrl+O"`, `"CmdOrCtrl+Q"`).
pub trait IntoShortcut {
    /// # Errors
    /// The text does not parse.
    fn into_shortcut(self) -> Result<Shortcut, ShortcutParseError>;
}

impl IntoShortcut for Shortcut {
    fn into_shortcut(self) -> Result<Shortcut, ShortcutParseError> {
        Ok(self)
    }
}

impl IntoShortcut for &str {
    fn into_shortcut(self) -> Result<Shortcut, ShortcutParseError> {
        self.parse()
    }
}

impl IntoShortcut for String {
    fn into_shortcut(self) -> Result<Shortcut, ShortcutParseError> {
        self.parse()
    }
}

/// One entry, owned.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent item flags, as in the menu model"
)]
struct Node<A> {
    kind: EntryKind<A>,
    parent: Option<usize>,
    label: String,
    icon: Option<Icon>,
    enabled: bool,
    visible: bool,
    shortcut: Option<Shortcut>,
    subtitle: Option<String>,
    badge: Option<String>,
    default: bool,
    manual: bool,
}

/// A menu, built in display order.
///
/// Each call adds an entry; the modifiers that follow (`icon`,
/// `shortcut`, `disabled`, ...) change that entry, and only the ones that
/// fit it compile: `K` tracks what was added last ([`kind`]).
///
/// ```
/// use istmo_tray::Menu;
///
/// #[derive(Clone, PartialEq, Eq, Hash)]
/// enum Act { Open, Wifi, Light, Dark, Quit }
///
/// let menu = Menu::new()
///     .header("Zerac")
///     .item(Act::Open, "&Open").shortcut("CmdOrCtrl+O")
///     .check(Act::Wifi, "Wi-Fi", true)
///     .separator()
///     .submenu("Theme", |m| m
///         .radio(Act::Light, "Light", true)
///         .radio(Act::Dark, "Dark", false))
///     .item(Act::Quit, "&Quit");
/// # let _ = menu;
/// ```
///
/// A shortcut only fits an item:
///
/// ```compile_fail
/// # use istmo_tray::Menu;
/// let menu = Menu::<u8>::new().separator().shortcut("Ctrl+S");
/// ```
#[must_use]
pub struct Menu<A, K = kind::NoItem> {
    nodes: Vec<Node<A>>,
    /// The submenu new entries go into.
    parent: Option<usize>,
    /// The entry the modifiers change.
    last: Option<usize>,
    /// The first problem met, reported when the menu is set.
    error: Option<TrayError>,
    kind: PhantomData<fn() -> K>,
}

impl<A: std::fmt::Debug, K> std::fmt::Debug for Menu<A, K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Menu")
            .field("nodes", &self.nodes)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<A: Clone, K> Clone for Menu<A, K> {
    fn clone(&self) -> Self {
        Self {
            nodes: self.nodes.clone(),
            parent: self.parent,
            last: self.last,
            error: self.error.clone(),
            kind: PhantomData,
        }
    }
}

impl<A> Default for Menu<A> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            parent: None,
            last: None,
            error: None,
            kind: PhantomData,
        }
    }
}

impl<A> Menu<A> {
    /// An empty menu.
    pub fn new() -> Self {
        Self::default()
    }
}

impl<A: Action, K> Menu<A, K> {
    /// A clickable item. `&` in `label` marks the mnemonic (`&Open`).
    pub fn item(self, action: A, label: impl Into<String>) -> Menu<A, kind::Item> {
        self.push(EntryKind::Item(action), label.into())
    }

    /// A check item that flips itself when clicked (see
    /// [`manual`](Menu::manual)).
    pub fn check(
        self,
        action: A,
        label: impl Into<String>,
        state: impl Into<CheckState>,
    ) -> Menu<A, kind::Check> {
        self.push(EntryKind::Check(action, state.into()), label.into())
    }

    /// A radio item that selects itself when clicked. Radio items next
    /// to each other form a group: selecting one clears the rest.
    pub fn radio(
        self,
        action: A,
        label: impl Into<String>,
        selected: bool,
    ) -> Menu<A, kind::Radio> {
        self.push(EntryKind::Radio(action, selected), label.into())
    }

    /// A submenu whose entries `items` adds.
    pub fn submenu<J>(
        self,
        label: impl Into<String>,
        items: impl FnOnce(Menu<A>) -> Menu<A, J>,
    ) -> Menu<A, kind::Submenu> {
        let outer = self.parent;
        let mut menu: Menu<A, kind::Submenu> = self.push(EntryKind::Submenu(None), label.into());
        let submenu = menu.last;
        menu.parent = submenu;
        let mut menu = items(menu.retype()).retype::<kind::Submenu>();
        menu.parent = outer;
        menu.last = submenu;
        menu
    }

    /// A section title.
    pub fn header(self, label: impl Into<String>) -> Menu<A, kind::Header> {
        self.push(EntryKind::Header(None), label.into())
    }

    pub fn separator(self) -> Menu<A, kind::Separator> {
        self.push(EntryKind::Separator(None), String::new())
    }

    /// Adds entries for every element of `items`.
    ///
    /// ```
    /// # use istmo_tray::Menu;
    /// let files = ["a.txt", "b.txt"];
    /// let menu = Menu::new().each(files.iter().enumerate(), |m, (at, name)| m.item(at, *name));
    /// # let _ = menu;
    /// ```
    pub fn each<T, J>(
        self,
        items: impl IntoIterator<Item = T>,
        mut add: impl FnMut(Menu<A>, T) -> Menu<A, J>,
    ) -> Menu<A> {
        items
            .into_iter()
            .fold(self.retype(), |menu, item| add(menu, item).retype())
    }

    /// Adds what `add` adds when `condition` holds.
    pub fn when<J>(self, condition: bool, add: impl FnOnce(Menu<A>) -> Menu<A, J>) -> Menu<A> {
        let menu = self.retype();
        if condition { add(menu).retype() } else { menu }
    }

    fn push<J>(mut self, kind: EntryKind<A>, label: String) -> Menu<A, J> {
        self.last = Some(self.nodes.len());
        self.nodes.push(Node {
            kind,
            parent: self.parent,
            label,
            icon: None,
            enabled: true,
            visible: true,
            shortcut: None,
            subtitle: None,
            badge: None,
            default: false,
            manual: false,
        });
        self.retype()
    }

    fn edit(mut self, change: impl FnOnce(&mut Node<A>)) -> Self {
        if let Some(node) = self.last.and_then(|at| self.nodes.get_mut(at)) {
            change(node);
        }
        self
    }

    fn retype<J>(self) -> Menu<A, J> {
        Menu {
            nodes: self.nodes,
            parent: self.parent,
            last: self.last,
            error: self.error,
            kind: PhantomData,
        }
    }
}

impl<A: Action, K: kind::Placed> Menu<A, K> {
    pub fn hidden(self) -> Self {
        self.edit(|node| node.visible = false)
    }

    pub fn visible(self, visible: bool) -> Self {
        self.edit(|node| node.visible = visible)
    }
}

impl<A: Action, K: kind::Clickable> Menu<A, K> {
    pub fn disabled(self) -> Self {
        self.edit(|node| node.enabled = false)
    }

    pub fn enabled(self, enabled: bool) -> Self {
        self.edit(|node| node.enabled = enabled)
    }

    pub fn icon(self, icon: &Icon) -> Self {
        let icon = icon.clone();
        self.edit(|node| node.icon = Some(icon))
    }
}

impl<A: Action, K: kind::Labelled> Menu<A, K> {
    /// A key combination shown next to the label (display only).
    /// Text that does not parse is reported when the menu is set.
    pub fn shortcut(mut self, shortcut: impl IntoShortcut) -> Self {
        match shortcut.into_shortcut() {
            Ok(shortcut) => self.edit(|node| node.shortcut = Some(shortcut)),
            Err(err) => {
                self.error
                    .get_or_insert_with(|| TrayError::InvalidShortcut(err.to_string()));
                self
            }
        }
    }

    /// A second line under the label (macOS 14+).
    pub fn subtitle(self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.edit(|node| node.subtitle = Some(text))
    }

    /// Short text at the trailing edge, a count or "New" (macOS 14+).
    pub fn badge(self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.edit(|node| node.badge = Some(text))
    }

    /// The menu's default item: bold on Windows, run by a double click
    /// on the icon.
    pub fn default_item(self) -> Self {
        self.edit(|node| node.default = true)
    }
}

impl<A: Action, K: kind::Toggle> Menu<A, K> {
    /// The app manages this item's state: a click reports
    /// [`Event::Item`](crate::Event::Item) and changes nothing.
    pub fn manual(self) -> Self {
        self.edit(|node| node.manual = true)
    }
}

impl<A: Action, K: kind::Keyable> Menu<A, K> {
    /// Names this submenu, header or separator so it can be changed
    /// later.
    pub fn key(self, action: A) -> Self {
        self.edit(|node| match &mut node.kind {
            EntryKind::Submenu(key) | EntryKind::Header(key) | EntryKind::Separator(key) => {
                *key = Some(action);
            }
            EntryKind::Item(_) | EntryKind::Check(..) | EntryKind::Radio(..) | EntryKind::End => {}
        })
    }
}

impl<A: Action, K> MenuSource for Menu<A, K> {
    type Action = A;
    type Entries<'a>
        = Entries<'a, A>
    where
        Self: 'a;

    fn entries(&self) -> Entries<'_, A> {
        Entries {
            nodes: &self.nodes,
            at: 0,
            open: Vec::new(),
        }
    }

    fn check(&self) -> Result<(), TrayError> {
        self.error.clone().map_or(Ok(()), Err)
    }
}

/// The entries of a [`Menu`], with an [`Entry::end`] after the last
/// item of each submenu.
#[derive(Debug)]
pub struct Entries<'a, A> {
    nodes: &'a [Node<A>],
    at: usize,
    /// Submenus open at this point, innermost last.
    open: Vec<usize>,
}

impl<'a, A: Clone> Iterator for Entries<'a, A> {
    type Item = Entry<'a, A>;

    fn next(&mut self) -> Option<Entry<'a, A>> {
        let node = self.nodes.get(self.at);
        // Close the submenus the next node is not in.
        if let Some(&innermost) = self.open.last()
            && node.is_none_or(|node| node.parent != Some(innermost))
        {
            self.open.pop();
            return Some(Entry::end());
        }
        let node = node?;
        if matches!(node.kind, EntryKind::Submenu(_)) {
            self.open.push(self.at);
        }
        self.at += 1;
        Some(Entry {
            kind: node.kind.clone(),
            label: &node.label,
            icon: node.icon.as_ref(),
            enabled: node.enabled,
            visible: node.visible,
            shortcut: node.shortcut.as_ref(),
            subtitle: node.subtitle.as_deref(),
            badge: node.badge.as_deref(),
            default: node.default,
            manual: node.manual,
        })
    }
}
