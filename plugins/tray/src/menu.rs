//! Typed menus.
//!
//! Items are named by the app's own action type `A`: clicks come back as
//! that action, and changes address items by it. A menu is either built
//! with [`Menu`] or rendered from app state by a [`MenuSource`].

use std::hash::Hash;

use istmo_menu::{CheckState, Shortcut};

use crate::{Icon, TrayError};

mod builder;
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(crate)` marks crate-internal items; plain `pub` in private modules trips `unreachable_pub`"
)]
mod lower;

pub use builder::{Entries, IntoShortcut, Menu, kind};
pub(crate) use lower::{Ids, Lowered, lower};

/// An app's action type: anything cloneable, comparable and hashable,
/// usually a small `enum`. Implemented for every such type.
pub trait Action: Clone + Eq + Hash + Send + Sync + 'static {}

impl<T: Clone + Eq + Hash + Send + Sync + 'static> Action for T {}

/// Something a tray menu is rendered from.
///
/// [`Menu`] is one. App state can be another: the entries borrow from it
/// (labels, icons) while the tray reads them, so nothing is collected
/// into an intermediate menu first. Setting a source whose items sit in
/// the same places as before sends only what changed.
///
/// Entries are flat, in display order: [`Entry::submenu`] opens a
/// submenu, [`Entry::end`] closes the innermost one (submenus still
/// open after the last entry close by themselves).
///
/// ```
/// use istmo_tray::{Entry, MenuSource};
///
/// #[derive(Clone, PartialEq, Eq, Hash)]
/// enum Act {
///     Open(usize),
///     Quit,
/// }
///
/// struct Recent {
///     files: Vec<String>,
/// }
///
/// impl MenuSource for Recent {
///     type Action = Act;
///     type Entries<'a> = Box<dyn Iterator<Item = Entry<'a, Act>> + 'a>;
///
///     fn entries(&self) -> Self::Entries<'_> {
///         let files = self
///             .files
///             .iter()
///             .enumerate()
///             .map(|(at, name)| Entry::item(Act::Open(at), name));
///         Box::new(
///             std::iter::once(Entry::submenu("Recent"))
///                 .chain(files)
///                 .chain([Entry::end(), Entry::separator(), Entry::item(Act::Quit, "Quit")]),
///         )
///     }
/// }
/// ```
pub trait MenuSource {
    type Action: Action;

    /// The entries, borrowing from `self`.
    type Entries<'a>: Iterator<Item = Entry<'a, Self::Action>>
    where
        Self: 'a;

    fn entries(&self) -> Self::Entries<'_>;

    /// A problem found while the source was put together (a shortcut
    /// that did not parse), reported when the menu is set.
    ///
    /// # Errors
    /// The first such problem.
    fn check(&self) -> Result<(), TrayError> {
        Ok(())
    }
}

impl<S: MenuSource + ?Sized> MenuSource for &S {
    type Action = S::Action;
    type Entries<'a>
        = S::Entries<'a>
    where
        Self: 'a;

    fn entries(&self) -> Self::Entries<'_> {
        (**self).entries()
    }

    fn check(&self) -> Result<(), TrayError> {
        (**self).check()
    }
}

/// What an [`Entry`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntryKind<A> {
    /// A clickable item.
    Item(A),
    /// A check item and its state.
    Check(A, CheckState),
    /// A radio item and whether it is selected. Radio items next to each
    /// other in one submenu form a group: selecting one clears the rest.
    Radio(A, bool),
    /// Opens a submenu; the entries up to the matching
    /// [`End`](Self::End) are its items. The action, when given, names
    /// it for later changes.
    Submenu(Option<A>),
    /// A section title.
    Header(Option<A>),
    Separator(Option<A>),
    /// Closes the innermost open submenu.
    End,
}

/// One entry of a [`MenuSource`], borrowing its texts and icon.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent item flags, as in the menu model"
)]
pub struct Entry<'a, A> {
    pub(crate) kind: EntryKind<A>,
    pub(crate) label: &'a str,
    pub(crate) icon: Option<&'a Icon>,
    pub(crate) enabled: bool,
    pub(crate) visible: bool,
    pub(crate) shortcut: Option<&'a Shortcut>,
    pub(crate) subtitle: Option<&'a str>,
    pub(crate) badge: Option<&'a str>,
    pub(crate) default: bool,
    pub(crate) manual: bool,
}

impl<'a, A> Entry<'a, A> {
    /// An entry of `kind`: enabled, visible, no extras.
    pub const fn new(kind: EntryKind<A>, label: &'a str) -> Self {
        Self {
            kind,
            label,
            icon: None,
            enabled: true,
            visible: true,
            shortcut: None,
            subtitle: None,
            badge: None,
            default: false,
            manual: false,
        }
    }

    /// A clickable item. `&` in `label` marks the mnemonic (`&Open`).
    pub const fn item(action: A, label: &'a str) -> Self {
        Self::new(EntryKind::Item(action), label)
    }

    /// A check item that flips itself when clicked.
    pub fn check(action: A, label: &'a str, state: impl Into<CheckState>) -> Self {
        Self::new(EntryKind::Check(action, state.into()), label)
    }

    /// A radio item that selects itself when clicked.
    pub const fn radio(action: A, label: &'a str, selected: bool) -> Self {
        Self::new(EntryKind::Radio(action, selected), label)
    }

    /// Opens a submenu, closed by [`end`](Self::end).
    pub const fn submenu(label: &'a str) -> Self {
        Self::new(EntryKind::Submenu(None), label)
    }

    pub const fn header(label: &'a str) -> Self {
        Self::new(EntryKind::Header(None), label)
    }

    pub const fn separator() -> Self {
        Self::new(EntryKind::Separator(None), "")
    }

    /// Closes the innermost open submenu.
    pub const fn end() -> Self {
        Self::new(EntryKind::End, "")
    }

    /// Names a submenu, header or separator, so it can be changed
    /// later. Ignored on items, which have their action.
    pub fn key(mut self, action: A) -> Self {
        match &mut self.kind {
            EntryKind::Submenu(key) | EntryKind::Header(key) | EntryKind::Separator(key) => {
                *key = Some(action);
            }
            EntryKind::Item(_) | EntryKind::Check(..) | EntryKind::Radio(..) | EntryKind::End => {}
        }
        self
    }

    pub const fn icon(mut self, icon: &'a Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub const fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn hidden(mut self) -> Self {
        self.visible = false;
        self
    }

    /// A key combination shown next to the label (display only).
    pub const fn shortcut(mut self, shortcut: &'a Shortcut) -> Self {
        self.shortcut = Some(shortcut);
        self
    }

    /// A second line under the label (macOS 14+).
    pub const fn subtitle(mut self, text: &'a str) -> Self {
        self.subtitle = Some(text);
        self
    }

    /// Short text at the trailing edge, a count or "New" (macOS 14+).
    pub const fn badge(mut self, text: &'a str) -> Self {
        self.badge = Some(text);
        self
    }

    /// The menu's default item: bold on Windows, run by a double click
    /// on the icon.
    pub const fn default_item(mut self) -> Self {
        self.default = true;
        self
    }

    /// A check or radio item the app updates itself: a click reports
    /// [`Event::Item`](crate::Event::Item) and changes nothing.
    pub const fn manual(mut self) -> Self {
        self.manual = true;
        self
    }

    /// What the entry is.
    pub const fn kind(&self) -> &EntryKind<A> {
        &self.kind
    }
}
