//! The typed tray item: [`Tray`], its builder and [`TrayHandle`].

use std::sync::{Arc, Mutex, Weak};

use istmo_menu::{CheckState, IconHandle, IconRef, ItemChange, ItemId, ItemKind, ItemPatch};

use crate::engine::{Engine, ItemIcons, Key, NewTray, engine, lock};
use crate::menu::{Action, Ids, IntoShortcut, Lowered, MenuSource, lower};
use crate::{
    Event, Events, Icon, Pointer, PrimaryAction, Tooltip, TrayCapabilities, TrayError, TrayIcon,
};

/// What the running platform's tray does natively, emulates or ignores,
/// and whether a tray host is there right now. Starts the platform
/// connection if it is not up yet.
#[must_use]
pub fn capabilities() -> TrayCapabilities {
    engine().capabilities()
}

/// A tray item: an icon with a menu, removed when dropped.
///
/// `A` is the app's action type (usually an `enum`): menu items are
/// named by it, and clicks come back as it. A tray without a menu can
/// use `()`.
///
/// ```no_run
/// use istmo_tray::{Event, Icon, Menu, Tray};
///
/// #[derive(Clone, PartialEq, Eq, Hash)]
/// enum Act { Sync, Quit }
///
/// let tray = Tray::builder()
///     .icon(Icon::svg(std::fs::read("icon.svg")?)?)
///     .tooltip("Zerac")
///     .menu(Menu::new().item(Act::Sync, "Sync now").separator().item(Act::Quit, "Quit"))
///     .build()?;
///
/// for event in tray.events() {
///     match event {
///         Event::Item(Act::Sync) => tray.edit(|e| { e.label(&Act::Sync, "Syncing..."); })?,
///         Event::Item(Act::Quit) => break,
///         _ => {}
///     }
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Every method of [`TrayHandle`] is available on a `Tray` (through
/// `Deref`).
pub struct Tray<A: Action = ()> {
    handle: TrayHandle<A>,
    owner: Arc<Owner>,
}

impl<A: Action> std::fmt::Debug for Tray<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tray")
            .field("key", &self.owner.key)
            .finish_non_exhaustive()
    }
}

/// Removes the item when the last strong reference goes.
struct Owner {
    engine: &'static Engine,
    key: Key,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.engine.remove(self.key);
    }
}

impl<A: Action> std::ops::Deref for Tray<A> {
    type Target = TrayHandle<A>;

    fn deref(&self) -> &TrayHandle<A> {
        &self.handle
    }
}

impl<A: Action> Tray<A> {
    /// Starts a tray item. [`icon`](TrayBuilder::icon) is required
    /// before [`build`](TrayBuilder::build).
    pub fn builder() -> TrayBuilder<A> {
        TrayBuilder::new()
    }

    /// A handle that does not keep the item alive, for event handlers
    /// and other threads.
    #[must_use]
    pub fn handle(&self) -> TrayHandle<A> {
        self.handle.clone()
    }

    /// Removes the item now (dropping the `Tray` does the same).
    pub fn remove(self) {
        drop(self);
    }
}

/// A handle to a [`Tray`] that does not keep it alive: cheap to clone
/// and to send. Calls on a removed item fail with
/// [`TrayError::UnknownTray`].
pub struct TrayHandle<A> {
    owner: Weak<Owner>,
    ids: Arc<Mutex<Ids<A>>>,
}

impl<A> Clone for TrayHandle<A> {
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            ids: Arc::clone(&self.ids),
        }
    }
}

impl<A> std::fmt::Debug for TrayHandle<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayHandle")
            .field("alive", &(self.owner.strong_count() > 0))
            .finish_non_exhaustive()
    }
}

impl<A: Action> TrayHandle<A> {
    /// Whether the item still exists.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.owner.strong_count() > 0
    }

    /// Shows `icon`: an [`Icon`] or an [`Animation`](crate::Animation).
    /// Stops a running animation.
    ///
    /// # Errors
    /// The item was removed, or the backend cannot show the icon.
    pub fn set_icon(&self, icon: impl Into<TrayIcon>) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        engine.set_icon(key, icon.into().frames())
    }

    /// Text next to the icon, where the platform shows one (macOS, some
    /// Linux panels).
    ///
    /// # Errors
    /// The item was removed, or the text is too long.
    pub fn set_title(&self, title: impl Into<String>) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        engine.set_title(key, Some(title.into()))
    }

    /// # Errors
    /// The item was removed.
    pub fn clear_title(&self) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        engine.set_title(key, None)
    }

    /// The text shown when hovering the icon: a `&str` or a
    /// [`Tooltip`] with a body.
    ///
    /// # Errors
    /// The item was removed, or the text is too long.
    pub fn set_tooltip(&self, tooltip: impl Into<Tooltip>) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        engine.set_tooltip(key, Some(tooltip.into()))
    }

    /// # Errors
    /// The item was removed.
    pub fn clear_tooltip(&self) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        engine.set_tooltip(key, None)
    }

    /// Hides or shows the icon without removing the item.
    ///
    /// # Errors
    /// The item was removed.
    pub fn set_visible(&self, visible: bool) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        engine.set_visible(key, visible)
    }

    /// Replaces the menu. A menu whose items sit where they were only
    /// sends what changed, so calling this on every state change is
    /// cheap; an open menu updates in place where the platform allows.
    ///
    /// # Errors
    /// The item was removed, or the menu is invalid
    /// ([`TrayError::DuplicateAction`], too deep, ...).
    #[expect(
        clippy::significant_drop_tightening,
        reason = "the ids stay locked until the engine took the menu, so a concurrent `set_menu` cannot drop ids this menu just assigned"
    )]
    pub fn set_menu<S>(&self, menu: S) -> Result<(), TrayError>
    where
        S: MenuSource<Action = A>,
    {
        let (engine, key) = self.target()?;
        let mut ids = lock(&self.ids);
        let lowered = lower(&menu, &mut ids)?;
        engine.set_menu(key, lowered.menu, lowered.icons)?;
        ids.retain(&lowered.used);
        Ok(())
    }

    /// Changes single items, all at once or none.
    ///
    /// ```no_run
    /// # use istmo_tray::{CheckState, Tray};
    /// # #[derive(Clone, PartialEq, Eq, Hash)] enum Act { Sync, Wifi }
    /// # fn demo(tray: &Tray<Act>) -> Result<(), istmo_tray::TrayError> {
    /// tray.edit(|e| {
    ///     e.label(&Act::Sync, "Syncing...").enabled(&Act::Sync, false);
    ///     e.check(&Act::Wifi, CheckState::Mixed);
    /// })
    /// # }
    /// ```
    ///
    /// # Errors
    /// The item was removed, an action is not in the menu
    /// ([`TrayError::UnknownAction`]), or a change does not fit its item
    /// (a check state for a plain item).
    pub fn edit(&self, changes: impl FnOnce(&mut Edit<A>)) -> Result<(), TrayError> {
        let (engine, key) = self.target()?;
        let mut edit = Edit {
            changes: Vec::new(),
            error: None,
        };
        changes(&mut edit);
        if let Some(err) = edit.error {
            return Err(err);
        }
        let resolved = {
            let ids = lock(&self.ids);
            edit.changes
                .into_iter()
                .map(|(action, change)| ids.id(&action).map(|id| (id, change)))
                .collect::<Option<Vec<_>>>()
        };
        let resolved = resolved.ok_or(TrayError::UnknownAction)?;
        let mut icons = ItemIcons::new();
        let patches: Vec<_> = resolved
            .into_iter()
            .map(|(id, change)| ItemPatch {
                id,
                change: change.into_patch(id, &mut icons),
            })
            .collect();
        engine.update_items(key, &patches, icons)
    }

    /// The state of a check item; `None` when the action is not a check
    /// item of the menu.
    #[must_use]
    pub fn check_state(&self, action: &A) -> Option<CheckState> {
        match self.kind(action)? {
            ItemKind::Check(check) => Some(check.state),
            _ => None,
        }
    }

    /// Whether a radio item is the selected one of its group; `None`
    /// when the action is not a radio item of the menu.
    #[must_use]
    pub fn is_selected(&self, action: &A) -> Option<bool> {
        match self.kind(action)? {
            ItemKind::Radio(radio) => Some(radio.selected),
            _ => None,
        }
    }

    /// The item's events, from now on. Any number of receivers may
    /// listen; events from before the first one are kept (the last 64)
    /// and replayed to it.
    #[must_use = "events are only delivered while the receiver lives"]
    pub fn events(&self) -> Events<A> {
        let (tx, rx) = flume::unbounded();
        if let Ok((engine, key)) = self.target() {
            engine.subscribe(key, Box::new(move |event| tx.send(event.clone()).is_ok()));
        }
        Events::new(rx, Arc::clone(&self.ids))
    }

    /// Removes the item now. A `Tray` still held is then only a handle
    /// to nothing.
    pub fn remove(&self) {
        if let Ok((engine, key)) = self.target() {
            engine.remove(key);
        }
    }

    fn target(&self) -> Result<(&'static Engine, Key), TrayError> {
        let owner = self.owner.upgrade().ok_or(TrayError::UnknownTray)?;
        Ok((owner.engine, owner.key))
    }

    fn kind(&self, action: &A) -> Option<ItemKind> {
        let (engine, key) = self.target().ok()?;
        let id = lock(&self.ids).id(action)?;
        engine.with_menu(key, |menu| menu.get(id).map(|node| node.kind))?
    }
}

/// Changes to single items, collected by [`TrayHandle::edit`] and sent
/// together.
#[derive(Debug)]
pub struct Edit<A> {
    changes: Vec<(A, Change)>,
    error: Option<TrayError>,
}

#[derive(Debug)]
enum Change {
    Label(String),
    Enabled(bool),
    Visible(bool),
    Check(CheckState),
    Selected(bool),
    Icon(Option<Icon>),
    Subtitle(Option<String>),
    Badge(Option<String>),
    Shortcut(Option<istmo_menu::Shortcut>),
}

impl Change {
    fn into_patch(self, id: ItemId, icons: &mut ItemIcons) -> ItemChange {
        match self {
            Self::Label(text) => ItemChange::Label(text),
            Self::Enabled(on) => ItemChange::Enabled(on),
            Self::Visible(on) => ItemChange::Visible(on),
            Self::Check(state) => ItemChange::Check(state),
            Self::Selected(on) => ItemChange::Selected(on),
            Self::Icon(Some(icon)) => {
                icons.insert(id, Arc::clone(icon.decoded()));
                ItemChange::Icon(Some(IconRef::Registered(IconHandle::from(icon.serial()))))
            }
            Self::Icon(None) => ItemChange::Icon(None),
            Self::Subtitle(text) => ItemChange::Subtitle(text),
            Self::Badge(text) => ItemChange::Badge(text),
            Self::Shortcut(shortcut) => ItemChange::Shortcut(shortcut),
        }
    }
}

impl<A: Action> Edit<A> {
    fn push(&mut self, action: &A, change: Change) -> &mut Self {
        self.changes.push((action.clone(), change));
        self
    }

    pub fn label(&mut self, action: &A, label: impl Into<String>) -> &mut Self {
        self.push(action, Change::Label(label.into()))
    }

    pub fn enabled(&mut self, action: &A, enabled: bool) -> &mut Self {
        self.push(action, Change::Enabled(enabled))
    }

    pub fn visible(&mut self, action: &A, visible: bool) -> &mut Self {
        self.push(action, Change::Visible(visible))
    }

    /// Sets a check item's state: a `bool` or a [`CheckState`].
    pub fn check(&mut self, action: &A, state: impl Into<CheckState>) -> &mut Self {
        self.push(action, Change::Check(state.into()))
    }

    /// Selects a radio item, clearing the rest of its group.
    pub fn select(&mut self, action: &A) -> &mut Self {
        self.push(action, Change::Selected(true))
    }

    /// Clears a radio item.
    pub fn deselect(&mut self, action: &A) -> &mut Self {
        self.push(action, Change::Selected(false))
    }

    pub fn icon(&mut self, action: &A, icon: &Icon) -> &mut Self {
        self.push(action, Change::Icon(Some(icon.clone())))
    }

    pub fn clear_icon(&mut self, action: &A) -> &mut Self {
        self.push(action, Change::Icon(None))
    }

    pub fn subtitle(&mut self, action: &A, text: impl Into<String>) -> &mut Self {
        self.push(action, Change::Subtitle(Some(text.into())))
    }

    pub fn clear_subtitle(&mut self, action: &A) -> &mut Self {
        self.push(action, Change::Subtitle(None))
    }

    pub fn badge(&mut self, action: &A, text: impl Into<String>) -> &mut Self {
        self.push(action, Change::Badge(Some(text.into())))
    }

    pub fn clear_badge(&mut self, action: &A) -> &mut Self {
        self.push(action, Change::Badge(None))
    }

    /// Text that does not parse fails the whole edit.
    pub fn shortcut(&mut self, action: &A, shortcut: impl IntoShortcut) -> &mut Self {
        match shortcut.into_shortcut() {
            Ok(shortcut) => self.push(action, Change::Shortcut(Some(shortcut))),
            Err(err) => {
                self.error
                    .get_or_insert_with(|| TrayError::InvalidShortcut(err.to_string()));
                self
            }
        }
    }

    pub fn clear_shortcut(&mut self, action: &A) -> &mut Self {
        self.push(action, Change::Shortcut(None))
    }
}

/// [`TrayBuilder`] state: no icon yet, so no `build`.
#[derive(Debug, Clone, Copy)]
pub struct NoIcon;

type Handler<A> = Box<dyn FnMut(&Event<A>, &TrayHandle<A>) + Send>;

/// Sets up a [`Tray`]. `I` is the icon once [`icon`](Self::icon) set it:
/// `build` exists only then.
#[must_use]
pub struct TrayBuilder<A: Action, I = NoIcon> {
    icon: I,
    id: Option<String>,
    title: Option<String>,
    tooltip: Option<Tooltip>,
    menu: Result<Option<Lowered>, TrayError>,
    ids: Ids<A>,
    primary: PrimaryAction,
    windows_guid: Option<String>,
    handlers: Vec<Handler<A>>,
}

impl<A: Action, I> std::fmt::Debug for TrayBuilder<A, I> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayBuilder")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("tooltip", &self.tooltip)
            .finish_non_exhaustive()
    }
}

impl<A: Action> TrayBuilder<A> {
    fn new() -> Self {
        Self {
            icon: NoIcon,
            id: None,
            title: None,
            tooltip: None,
            menu: Ok(None),
            ids: Ids::default(),
            primary: PrimaryAction::default(),
            windows_guid: None,
            handlers: Vec::new(),
        }
    }
}

impl<A: Action, I> TrayBuilder<A, I> {
    /// The icon: an [`Icon`] or an [`Animation`](crate::Animation).
    pub fn icon(self, icon: impl Into<TrayIcon>) -> TrayBuilder<A, TrayIcon> {
        TrayBuilder {
            icon: icon.into(),
            id: self.id,
            title: self.title,
            tooltip: self.tooltip,
            menu: self.menu,
            ids: self.ids,
            primary: self.primary,
            windows_guid: self.windows_guid,
            handlers: self.handlers,
        }
    }

    /// A name stable across runs: the `StatusNotifierItem` id on Linux,
    /// the autosave name that keeps the user's placement on macOS.
    /// Defaults to the executable's name.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Text next to the icon, where the platform shows one.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Hover text: a `&str` or a [`Tooltip`] with a body.
    pub fn tooltip(mut self, tooltip: impl Into<Tooltip>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// The menu: a [`Menu`](crate::Menu) or any [`MenuSource`].
    /// Problems with it are reported by `build`.
    pub fn menu<M: MenuSource<Action = A>>(mut self, menu: M) -> Self {
        self.menu = lower(&menu, &mut self.ids).map(Some);
        self
    }

    /// What a left click does: open the menu (the default) or report
    /// [`Event::Click`].
    pub const fn primary(mut self, primary: PrimaryAction) -> Self {
        self.primary = primary;
        self
    }

    /// Windows: identify the icon by this GUID
    /// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) so Windows remembers the
    /// user's choice to show or hide it. Binds the registration to the
    /// executable's path: a moved executable cannot add the icon.
    pub fn windows_guid(mut self, guid: impl Into<String>) -> Self {
        self.windows_guid = Some(guid.into());
        self
    }

    /// Runs `handler` on every event, on a thread of the tray's own.
    /// Handlers run in the order they were added.
    pub fn on_event<F>(mut self, handler: F) -> Self
    where
        F: FnMut(&Event<A>, &TrayHandle<A>) + Send + 'static,
    {
        self.handlers.push(Box::new(handler));
        self
    }

    /// Runs `handler` with the action of every menu item clicked
    /// (actions, checks and radio items alike).
    pub fn on_menu<F>(self, mut handler: F) -> Self
    where
        F: FnMut(&A, &TrayHandle<A>) + Send + 'static,
    {
        self.on_event(move |event, tray| {
            if let Some(action) = event.action() {
                handler(action, tray);
            }
        })
    }

    /// Runs `handler` on a left click (with
    /// [`PrimaryAction::Activate`]) and on a double click.
    pub fn on_click<F>(self, mut handler: F) -> Self
    where
        F: FnMut(&Pointer, &TrayHandle<A>) + Send + 'static,
    {
        self.on_event(move |event, tray| {
            if let Event::Click(pointer) | Event::DoubleClick(pointer) = event {
                handler(pointer, tray);
            }
        })
    }
}

impl<A: Action> TrayBuilder<A, TrayIcon> {
    /// Adds the item to the tray.
    ///
    /// # Errors
    /// No tray on this platform ([`TrayError::Unsupported`]), the
    /// platform connection failed, the icon cannot be shown, or the menu
    /// is invalid.
    pub fn build(self) -> Result<Tray<A>, TrayError> {
        self.build_on(engine())
    }

    pub(crate) fn build_on(self, engine: &'static Engine) -> Result<Tray<A>, TrayError> {
        let Self {
            icon,
            id,
            title,
            tooltip,
            menu,
            mut ids,
            primary,
            windows_guid,
            handlers,
        } = self;
        let (menu, item_icons) = match menu? {
            Some(lowered) => {
                ids.retain(&lowered.used);
                (lowered.menu, lowered.icons)
            }
            None => (istmo_menu::Menu::default(), ItemIcons::new()),
        };
        let key = engine.create(NewTray {
            id: id.unwrap_or_else(default_id),
            icon: icon.frames(),
            title,
            tooltip,
            menu,
            item_icons,
            primary,
            windows_guid,
        })?;
        let owner = Arc::new(Owner { engine, key });
        let handle = TrayHandle {
            owner: Arc::downgrade(&owner),
            ids: Arc::new(Mutex::new(ids)),
        };
        if !handlers.is_empty() {
            dispatch(&handle, handlers)?;
        }
        Ok(Tray { handle, owner })
    }
}

/// The executable's name, the usual tray id.
fn default_id() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| program_name(&exe))
        .unwrap_or_else(|| "tray".to_owned())
}

/// The program's name: the executable's, without what nixpkgs'
/// `wrapProgram` adds (`bin/foo` is moved to `bin/.foo-wrapped`, once per
/// wrap).
fn program_name(exe: &std::path::Path) -> Option<String> {
    let mut name = exe.file_name()?.to_str()?;
    while let Some(inner) = name
        .strip_prefix('.')
        .and_then(|n| n.strip_suffix("-wrapped"))
        .filter(|n| !n.is_empty())
    {
        name = inner;
    }
    std::path::Path::new(name)
        .file_stem()?
        .to_str()
        .map(str::to_owned)
}

/// Runs the handlers on a thread of their own until the item goes.
#[cfg(not(target_arch = "wasm32"))]
fn dispatch<A: Action>(
    handle: &TrayHandle<A>,
    mut handlers: Vec<Handler<A>>,
) -> Result<(), TrayError> {
    let events = handle.events();
    let handle = handle.clone();
    std::thread::Builder::new()
        .name("istmo-tray-events".to_owned())
        .spawn(move || {
            for event in events {
                for handler in &mut handlers {
                    handler(&event, &handle);
                }
            }
        })
        .map(drop)
        .map_err(|err| TrayError::Platform(err.to_string()))
}

/// The favicon reports no events: nothing to run.
#[cfg(target_arch = "wasm32")]
#[expect(clippy::unnecessary_wraps, reason = "same signature as the native one")]
fn dispatch<A: Action>(
    _handle: &TrayHandle<A>,
    _handlers: Vec<Handler<A>>,
) -> Result<(), TrayError> {
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::engine::testing::fake;
    use crate::{Menu, PrimaryAction};

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    enum Act {
        Open,
        Wifi,
        Light,
        Dark,
        Quit,
    }

    fn engine() -> &'static Engine {
        Box::leak(Box::new(Engine::new(fake)))
    }

    fn test_icon() -> Icon {
        let image = istmo_menu::IconImage::new(istmo_menu::ImageData::Png(
            crate::image::Raster {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255],
            }
            .to_png(),
        ));
        Icon::from_image(&image).unwrap()
    }

    fn menu() -> Menu<Act, crate::menu::kind::Item> {
        Menu::new()
            .item(Act::Open, "Open")
            .check(Act::Wifi, "Wi-Fi", false)
            .submenu("Theme", |m| {
                m.radio(Act::Light, "Light", true)
                    .radio(Act::Dark, "Dark", false)
            })
            .separator()
            .item(Act::Quit, "Quit")
    }

    fn build(engine: &'static Engine) -> Tray<Act> {
        Tray::builder()
            .icon(test_icon())
            .menu(menu())
            .primary(PrimaryAction::Activate)
            .build_on(engine)
            .unwrap()
    }

    /// Clicks the item of `action` as a backend would.
    fn click(engine: &Engine, tray: &Tray<Act>, action: &Act) {
        let id = lock(&tray.ids).id(action).unwrap();
        engine.shared().activate_item(tray.owner.key, id);
    }

    #[test]
    fn a_wrapped_program_goes_by_its_own_name() {
        for (exe, name) in [
            ("/usr/bin/foo", "foo"),
            ("/nix/store/x-foo/bin/.foo-wrapped", "foo"),
            ("/nix/store/x-foo/bin/..foo-wrapped-wrapped", "foo"),
            ("/opt/gift-wrapped", "gift-wrapped"),
            ("/opt/.hidden", ".hidden"),
        ] {
            assert_eq!(
                program_name(std::path::Path::new(exe)).as_deref(),
                Some(name),
                "{exe}"
            );
        }
    }

    #[test]
    fn clicks_come_back_as_actions() {
        let engine = engine();
        let tray = build(engine);
        let events = tray.events();
        click(engine, &tray, &Act::Open);
        click(engine, &tray, &Act::Wifi);
        click(engine, &tray, &Act::Dark);
        let got: Vec<_> = std::iter::from_fn(|| events.try_recv()).collect();
        assert_eq!(
            got,
            [
                Event::Item(Act::Open),
                Event::Check(Act::Wifi, CheckState::On),
                Event::Radio(Act::Dark),
            ]
        );
        assert_eq!(tray.check_state(&Act::Wifi), Some(CheckState::On));
        assert_eq!(tray.is_selected(&Act::Light), Some(false));
        assert_eq!(tray.is_selected(&Act::Open), None);
    }

    #[test]
    fn edits_apply_together_or_not_at_all() {
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        struct Missing;

        let engine = engine();
        let tray = build(engine);
        tray.edit(|e| {
            e.label(&Act::Open, "Open...").check(&Act::Wifi, true);
        })
        .unwrap();
        assert_eq!(tray.check_state(&Act::Wifi), Some(CheckState::On));

        // A check state for a plain item: nothing changes.
        let refused = tray.edit(|e| {
            e.label(&Act::Quit, "Exit").check(&Act::Open, true);
        });
        assert!(matches!(refused, Err(TrayError::InvalidMenu(_))));
        let quit = lock(&tray.ids).id(&Act::Quit).unwrap();
        let label = engine
            .with_menu(tray.owner.key, |menu| menu.get(quit).unwrap().label.clone())
            .unwrap();
        assert_eq!(label, "Quit");

        let other: Tray<Missing> = Tray::builder().icon(test_icon()).build_on(engine).unwrap();
        assert_eq!(
            other.edit(|e| {
                e.enabled(&Missing, false);
            }),
            Err(TrayError::UnknownAction)
        );
    }

    #[test]
    fn the_same_menu_shape_sends_only_changes() {
        let engine = engine();
        let tray = build(engine);
        engine.shared().take_pending();
        tray.set_menu(menu().disabled()).unwrap();
        let pending = engine.shared().take_pending();
        assert!(matches!(
            pending[0].1.menu,
            crate::engine::MenuDirty::Patches(ref patches) if patches.len() == 1
        ));
        tray.set_menu(Menu::new().item(Act::Quit, "Quit")).unwrap();
        let pending = engine.shared().take_pending();
        assert_eq!(pending[0].1.menu, crate::engine::MenuDirty::Rebuild);
        assert_eq!(lock(&tray.ids).id(&Act::Open), None);
    }

    #[test]
    fn dropping_the_tray_removes_it_and_ends_its_events() {
        let engine = engine();
        let tray = build(engine);
        let handle = tray.handle();
        let events = tray.events();
        drop(tray);
        assert!(!handle.is_alive());
        assert_eq!(handle.set_visible(false), Err(TrayError::UnknownTray));
        assert!(events.recv().is_none());
        assert!(engine.shared().lock().trays.is_empty());
    }

    #[test]
    fn handlers_run_with_a_handle() {
        let engine = engine();
        let (tx, rx) = mpsc::channel();
        let tray = Tray::builder()
            .icon(test_icon())
            .menu(menu())
            .on_menu(move |action, tray| {
                if *action == Act::Quit {
                    tray.edit(|e| {
                        e.label(&Act::Quit, "Bye");
                    })
                    .unwrap();
                }
                tx.send(action.clone()).unwrap();
            })
            .build_on(engine)
            .unwrap();
        click(engine, &tray, &Act::Quit);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Act::Quit));
        let quit = lock(&tray.ids).id(&Act::Quit).unwrap();
        let label = engine
            .with_menu(tray.owner.key, |menu| menu.get(quit).unwrap().label.clone())
            .unwrap();
        assert_eq!(label, "Bye");
    }

    #[test]
    fn a_bad_menu_fails_the_build() {
        let built = Tray::builder()
            .icon(test_icon())
            .menu(Menu::new().item(1, "a").item(1, "b"))
            .build_on(engine());
        assert_eq!(built.unwrap_err(), TrayError::DuplicateAction);
    }

    #[test]
    fn animations_need_frames() {
        let tray: Tray = Tray::builder()
            .icon(test_icon())
            .build_on(engine())
            .unwrap();
        let empty = crate::Animation::new(Vec::new());
        assert!(matches!(tray.set_icon(empty), Err(TrayError::Image(_))));
        let frames = [test_icon(), test_icon()];
        let blink = crate::Animation::uniform(frames, Duration::from_millis(1)).once();
        tray.set_icon(blink).unwrap();
    }
}
