//! The tray as an istmo plugin (`istmo.tray`): the same engine behind
//! the bus contract, for apps that reach it through a runtime.
//!
//! Register the host for the platform (`DesktopTray` on Linux, Windows
//! and macOS, `WebTray` on the web, [`UnavailableTray`] elsewhere) and
//! call it through [`TrayClient`]. Menus are [`istmo_menu`] node lists
//! numbered by the app; events carry those numbers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use istmo_core::{HostCtx, NativeHandleId, Runtime};
use istmo_macros::{owned, plugin, stream};
use istmo_menu::{
    CheckState, IconImage, IconRef, ItemChange, ItemId, ItemPatch, MenuNode, RadioGroupId,
};

use crate::engine::{DecodedIcon, Engine, Hit, IconFrames, ItemIcons, Key, NewTray, lock};
use crate::{
    Event, HostState, PrimaryAction, Repeat, Support, Tooltip, TrayCapabilities, TrayError,
};

mod unavailable;

pub use unavailable::UnavailableTray;

/// Wire identifier of the plugin.
pub const TRAY_PLUGIN_ID: &str = "istmo.tray";

/// Events a subscriber may fall behind before newer ones are dropped.
const SUBSCRIBER_DEPTH: usize = 1024;

/// The tray contract.
///
/// A tray item is created once and changed in place; every change
/// returns once it is accepted (validated, decoded and queued), not once
/// the tray host has drawn it. Changes made faster than the platform
/// thread applies them collapse to the latest.
#[plugin(name = "istmo.tray", remote = false, crate = "::istmo_core")]
pub trait Tray {
    /// What this backend does natively, emulates or ignores, and
    /// whether a tray host is present right now.
    async fn capabilities(&self) -> TrayCapabilities;

    /// Decodes an icon once, for cheap swaps by handle.
    #[owned]
    async fn register_icon(
        &self,
        ctx: HostCtx,
        image: IconImage,
    ) -> Result<RegisteredIcon, TrayError>;

    /// Adds a tray item. Dropping the owned handle removes it.
    #[owned]
    async fn create(&self, ctx: HostCtx, spec: TraySpec) -> Result<TrayItem, TrayError>;

    /// Replaces the icon (stops a running animation).
    async fn set_icon(&self, tray: NativeHandleId, icon: TrayIcon) -> Result<(), TrayError>;

    /// Text next to the icon, where the platform shows one.
    async fn set_title(&self, tray: NativeHandleId, title: Option<String>)
    -> Result<(), TrayError>;

    async fn set_tooltip(
        &self,
        tray: NativeHandleId,
        tooltip: Option<Tooltip>,
    ) -> Result<(), TrayError>;

    async fn set_visible(&self, tray: NativeHandleId, visible: bool) -> Result<(), TrayError>;

    /// Replaces the menu. A menu with the same items in the same places
    /// is applied as property changes.
    async fn set_menu(&self, tray: NativeHandleId, menu: Vec<MenuNode>) -> Result<(), TrayError>;

    /// Changes single items without resending the menu. All or none.
    async fn update_items(
        &self,
        tray: NativeHandleId,
        patches: Vec<ItemPatch>,
    ) -> Result<(), TrayError>;

    /// Removes the item now (dropping the owned handle does the same).
    async fn destroy(&self, tray: NativeHandleId) -> Result<(), TrayError>;

    /// The item's events. Events emitted while nobody listens are kept
    /// (the last 64) and replayed to the first subscriber.
    #[stream]
    fn events(&self, tray: NativeHandleId) -> Result<TrayEvent, TrayError>;
}

/// Phantom tag of a tray item handle.
#[derive(Debug, Clone, Copy)]
pub struct TrayTag(std::convert::Infallible);

/// Phantom tag of a registered icon handle.
#[derive(Debug, Clone, Copy)]
pub struct IconTag(std::convert::Infallible);

/// The answer to `create`. `create_owned` wraps `tray` in a handle that
/// removes the item on drop.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TrayItem {
    #[handle(TrayTag)]
    pub tray: NativeHandleId,
}

/// The answer to `register_icon`. `register_icon_owned` wraps `icon` in
/// a handle that frees the decoded icon on drop.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegisteredIcon {
    #[handle(IconTag)]
    pub icon: NativeHandleId,
}

/// The icon a tray item shows.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TrayIcon {
    Static(IconRef),
    Animated(Animation),
}

impl From<IconRef> for TrayIcon {
    fn from(icon: IconRef) -> Self {
        Self::Static(icon)
    }
}

impl From<IconImage> for TrayIcon {
    fn from(image: IconImage) -> Self {
        Self::Static(IconRef::Inline(image))
    }
}

/// Frames the plugin cycles through on its own timer.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Animation {
    pub frames: Vec<AnimationFrame>,
    pub repeat: Repeat,
}

/// One frame of an [`Animation`].
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnimationFrame {
    pub icon: IconRef,
    /// Raised to the backend's `min_frame_ms`.
    pub duration_ms: u32,
}

/// Everything a tray item starts with.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySpec {
    /// Stable per app: the `StatusNotifierItem` `Id`, the macOS autosave
    /// name that keeps the user's placement across runs.
    pub id: String,
    pub icon: TrayIcon,
    pub title: Option<String>,
    pub tooltip: Option<Tooltip>,
    pub menu: Vec<MenuNode>,
    pub primary: PrimaryAction,
    /// Windows: identify the icon by this GUID
    /// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) so Windows remembers the
    /// user's visibility choice across runs. Binds the registration to
    /// the executable's path: a moved executable cannot add the icon.
    pub windows_guid: Option<String>,
}

impl TraySpec {
    /// A visible item with an icon, no menu, no title or tooltip.
    pub fn new(id: impl Into<String>, icon: impl Into<TrayIcon>) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            title: None,
            tooltip: None,
            menu: Vec::new(),
            primary: PrimaryAction::default(),
            windows_guid: None,
        }
    }

    #[must_use]
    pub fn with_menu(mut self, menu: Vec<MenuNode>) -> Self {
        self.menu = menu;
        self
    }

    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub fn with_tooltip(mut self, tooltip: impl Into<Tooltip>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    #[must_use]
    pub const fn with_primary(mut self, primary: PrimaryAction) -> Self {
        self.primary = primary;
        self
    }
}

/// A check item's new state after it was activated.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CheckChange {
    pub item: ItemId,
    pub state: CheckState,
}

/// A radio item became the selected one of its group.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RadioChange {
    pub group: RadioGroupId,
    pub item: ItemId,
}

/// Something that happened to a tray item.
#[istmo_macros::message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TrayEvent {
    /// Left click with [`PrimaryAction::Activate`].
    Activate(crate::Pointer),
    /// Middle click.
    SecondaryActivate(crate::Pointer),
    DoubleClick(crate::Pointer),
    Scroll(crate::ScrollDelta),
    MenuOpened,
    MenuClosed,
    /// An item was activated (checks and radios after their automatic
    /// state change).
    ItemActivated(ItemId),
    CheckChanged(CheckChange),
    RadioSelected(RadioChange),
    Host(HostState),
}

impl TrayEvent {
    /// The wire events for one engine event: a check or radio click is
    /// the activation followed by the state change.
    fn from_engine(event: &Event<Hit>, mut emit: impl FnMut(Self) -> bool) -> bool {
        match *event {
            Event::Click(pointer) => emit(Self::Activate(pointer)),
            Event::SecondaryClick(pointer) => emit(Self::SecondaryActivate(pointer)),
            Event::DoubleClick(pointer) => emit(Self::DoubleClick(pointer)),
            Event::Scroll(delta) => emit(Self::Scroll(delta)),
            Event::MenuOpened => emit(Self::MenuOpened),
            Event::MenuClosed => emit(Self::MenuClosed),
            Event::Item(hit) => emit(Self::ItemActivated(hit.id)),
            Event::Check(hit, state) => {
                emit(Self::ItemActivated(hit.id))
                    && emit(Self::CheckChanged(CheckChange {
                        item: hit.id,
                        state,
                    }))
            }
            Event::Radio(hit) => {
                let activated = emit(Self::ItemActivated(hit.id));
                hit.group.map_or(activated, |group| {
                    activated
                        && emit(Self::RadioSelected(RadioChange {
                            group,
                            item: hit.id,
                        }))
                })
            }
            Event::Host(state) => emit(Self::Host(state)),
        }
    }
}

impl From<istmo_core::IstmoError> for TrayError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| Self::Bus(format!("decode plugin error payload: {e}")),
                    |(err, _)| err,
                )
            }
            other => Self::Bus(other.to_string()),
        }
    }
}

/// The handles one host gave out, freed by the runtime's release hook.
#[derive(Debug, Default)]
struct Tables {
    trays: Mutex<HashMap<NativeHandleId, Key>>,
    icons: Mutex<HashMap<NativeHandleId, Arc<DecodedIcon>>>,
}

/// The bus side of a host: native handles in, engine keys out.
pub(crate) struct Adapter {
    engine: &'static Engine,
    tables: Arc<Tables>,
    hook: OnceLock<()>,
}

impl std::fmt::Debug for Adapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Adapter").finish_non_exhaustive()
    }
}

impl Default for Adapter {
    fn default() -> Self {
        Self {
            engine: crate::engine::engine(),
            tables: Arc::default(),
            hook: OnceLock::new(),
        }
    }
}

impl Adapter {
    pub(crate) fn capabilities(&self) -> TrayCapabilities {
        self.engine.capabilities()
    }

    fn install_release_hook(&self, ctx: &HostCtx) -> Result<Arc<Runtime>, TrayError> {
        let runtime = ctx.runtime().map_err(|_| TrayError::ShutDown)?;
        self.hook.get_or_init(|| {
            let tables: Weak<Tables> = Arc::downgrade(&self.tables);
            let engine = self.engine;
            runtime.install_native_handle_release_hook(Arc::new(move |id| {
                // Every release in the runtime reaches every hook; ids
                // this host never handed out are in neither table.
                if let Some(tables) = tables.upgrade() {
                    let key = lock(&tables.trays).remove(&id);
                    if let Some(key) = key {
                        engine.remove(key);
                    }
                    lock(&tables.icons).remove(&id);
                }
            }));
        });
        Ok(runtime)
    }

    pub(crate) fn register_icon(
        &self,
        ctx: &HostCtx,
        image: &IconImage,
    ) -> Result<RegisteredIcon, TrayError> {
        let decoded = Arc::new(DecodedIcon::decode(image, 0)?);
        self.engine.check_icon(&decoded, 0)?;
        let runtime = self.install_release_hook(ctx)?;
        let id = runtime.alloc_native_handle_id();
        lock(&self.tables.icons).insert(id, decoded);
        Ok(RegisteredIcon { icon: id })
    }

    pub(crate) fn create(&self, ctx: &HostCtx, spec: TraySpec) -> Result<TrayItem, TrayError> {
        let icon = self.frames(&spec.icon)?;
        let menu = istmo_menu::Menu::try_from(spec.menu)?;
        let item_icons = self.item_icons(menu.nodes())?;
        let runtime = self.install_release_hook(ctx)?;
        let key = self.engine.create(NewTray {
            id: spec.id,
            icon,
            title: spec.title,
            tooltip: spec.tooltip,
            menu,
            item_icons,
            primary: spec.primary,
            windows_guid: spec.windows_guid,
        })?;
        let id = runtime.alloc_native_handle_id();
        lock(&self.tables.trays).insert(id, key);
        Ok(TrayItem { tray: id })
    }

    pub(crate) fn set_icon(&self, tray: NativeHandleId, icon: &TrayIcon) -> Result<(), TrayError> {
        let frames = self.frames(icon)?;
        self.engine.set_icon(self.key(tray)?, frames)
    }

    pub(crate) fn set_title(
        &self,
        tray: NativeHandleId,
        title: Option<String>,
    ) -> Result<(), TrayError> {
        self.engine.set_title(self.key(tray)?, title)
    }

    pub(crate) fn set_tooltip(
        &self,
        tray: NativeHandleId,
        tooltip: Option<Tooltip>,
    ) -> Result<(), TrayError> {
        self.engine.set_tooltip(self.key(tray)?, tooltip)
    }

    pub(crate) fn set_visible(&self, tray: NativeHandleId, visible: bool) -> Result<(), TrayError> {
        self.engine.set_visible(self.key(tray)?, visible)
    }

    pub(crate) fn set_menu(
        &self,
        tray: NativeHandleId,
        nodes: Vec<MenuNode>,
    ) -> Result<(), TrayError> {
        let key = self.key(tray)?;
        let menu = istmo_menu::Menu::try_from(nodes)?;
        let item_icons = self.item_icons(menu.nodes())?;
        self.engine.set_menu(key, menu, item_icons)
    }

    pub(crate) fn update_items(
        &self,
        tray: NativeHandleId,
        patches: &[ItemPatch],
    ) -> Result<(), TrayError> {
        let key = self.key(tray)?;
        // Decode new item icons before touching the menu, so a bad icon
        // leaves it as it was.
        let mut icons = ItemIcons::new();
        for patch in patches {
            if let ItemChange::Icon(Some(icon)) = &patch.change {
                icons.insert(patch.id, self.resolve(icon, 0)?);
            }
        }
        self.engine.update_items(key, patches, icons)
    }

    pub(crate) fn destroy(&self, tray: NativeHandleId) -> Result<(), TrayError> {
        let key = lock(&self.tables.trays)
            .remove(&tray)
            .ok_or(TrayError::UnknownTray)?;
        self.engine.remove(key);
        Ok(())
    }

    pub(crate) fn events(
        &self,
        tray: NativeHandleId,
    ) -> flume::Receiver<Result<TrayEvent, TrayError>> {
        let (tx, rx) = flume::bounded(SUBSCRIBER_DEPTH);
        let sink = {
            let tx = tx.clone();
            Box::new(move |event: &Event<Hit>| {
                TrayEvent::from_engine(event, |wire| match tx.try_send(Ok(wire)) {
                    Ok(()) => true,
                    Err(flume::TrySendError::Full(_)) => {
                        tracing::warn!("tray: an event subscriber is not reading; event dropped");
                        true
                    }
                    Err(flume::TrySendError::Disconnected(_)) => false,
                })
            })
        };
        let subscribed = self
            .key(tray)
            .is_ok_and(|key| self.engine.subscribe(key, sink));
        if !subscribed {
            let _queued = tx.try_send(Err(TrayError::UnknownTray));
        }
        rx
    }

    fn key(&self, tray: NativeHandleId) -> Result<Key, TrayError> {
        lock(&self.tables.trays)
            .get(&tray)
            .copied()
            .ok_or(TrayError::UnknownTray)
    }

    fn frames(&self, icon: &TrayIcon) -> Result<IconFrames, TrayError> {
        match icon {
            TrayIcon::Static(icon) => Ok(IconFrames::single(self.resolve(icon, 0)?)),
            TrayIcon::Animated(animation) => Ok(IconFrames {
                frames: animation
                    .frames
                    .iter()
                    .zip(0u32..)
                    .map(|(frame, at)| {
                        let icon = self.resolve(&frame.icon, at)?;
                        Ok((icon, Duration::from_millis(u64::from(frame.duration_ms))))
                    })
                    .collect::<Result<_, TrayError>>()?,
                repeat: animation.repeat,
            }),
        }
    }

    fn item_icons(&self, nodes: &[MenuNode]) -> Result<ItemIcons, TrayError> {
        if self.engine.capabilities().menu.item_icons == Support::Unsupported {
            return Ok(ItemIcons::new());
        }
        nodes
            .iter()
            .filter_map(|node| node.icon.as_ref().map(|icon| (node.id, icon)))
            .map(|(id, icon)| Ok((id, self.resolve(icon, 0)?)))
            .collect()
    }

    fn resolve(&self, icon: &IconRef, frame: u32) -> Result<Arc<DecodedIcon>, TrayError> {
        match icon {
            IconRef::Inline(image) => Ok(Arc::new(DecodedIcon::decode(image, frame)?)),
            IconRef::Registered(handle) => lock(&self.tables.icons)
                .get(&NativeHandleId::from(*handle))
                .cloned()
                .ok_or(TrayError::UnknownIcon),
            // A future reference kind this host does not know.
            _ => Err(TrayError::UnknownIcon),
        }
    }
}

/// Implements [`Tray`] for a wrapper with an `adapter: Adapter` field.
macro_rules! delegate_tray {
    ($ty:ty) => {
        impl $crate::plugin::Tray for $ty {
            async fn capabilities(&self) -> $crate::TrayCapabilities {
                self.adapter.capabilities()
            }

            async fn register_icon(
                &self,
                ctx: ::istmo_core::HostCtx,
                image: ::istmo_menu::IconImage,
            ) -> Result<$crate::plugin::RegisteredIcon, $crate::TrayError> {
                self.adapter.register_icon(&ctx, &image)
            }

            async fn create(
                &self,
                ctx: ::istmo_core::HostCtx,
                spec: $crate::plugin::TraySpec,
            ) -> Result<$crate::plugin::TrayItem, $crate::TrayError> {
                self.adapter.create(&ctx, spec)
            }

            async fn set_icon(
                &self,
                tray: ::istmo_core::NativeHandleId,
                icon: $crate::plugin::TrayIcon,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.set_icon(tray, &icon)
            }

            async fn set_title(
                &self,
                tray: ::istmo_core::NativeHandleId,
                title: Option<String>,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.set_title(tray, title)
            }

            async fn set_tooltip(
                &self,
                tray: ::istmo_core::NativeHandleId,
                tooltip: Option<$crate::Tooltip>,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.set_tooltip(tray, tooltip)
            }

            async fn set_visible(
                &self,
                tray: ::istmo_core::NativeHandleId,
                visible: bool,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.set_visible(tray, visible)
            }

            async fn set_menu(
                &self,
                tray: ::istmo_core::NativeHandleId,
                menu: Vec<::istmo_menu::MenuNode>,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.set_menu(tray, menu)
            }

            async fn update_items(
                &self,
                tray: ::istmo_core::NativeHandleId,
                patches: Vec<::istmo_menu::ItemPatch>,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.update_items(tray, &patches)
            }

            async fn destroy(
                &self,
                tray: ::istmo_core::NativeHandleId,
            ) -> Result<(), $crate::TrayError> {
                self.adapter.destroy(tray)
            }

            fn events(
                &self,
                tray: ::istmo_core::NativeHandleId,
            ) -> ::flume::Receiver<Result<$crate::plugin::TrayEvent, $crate::TrayError>> {
                self.adapter.events(tray)
            }
        }
    };
}

/// The tray host for Linux, Windows and macOS. Register it with the
/// runtime (`hosts: [TrayClient => DesktopTray::default()]`).
///
/// The platform connection (D-Bus, the notification window, the status
/// bar) opens on first use, not at registration. It is shared with the
/// typed API: one process, one engine.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[derive(Debug, Default)]
pub struct DesktopTray {
    adapter: Adapter,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
delegate_tray!(DesktopTray);

/// The tray host for the web: the tab's favicon. Menus, titles, tooltips
/// and visibility are accepted and ignored, so code written for the
/// desktop runs unchanged; `capabilities()` reports them unsupported.
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Default)]
pub struct WebTray {
    adapter: Adapter,
}

#[cfg(target_arch = "wasm32")]
delegate_tray!(WebTray);

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn wire(event: &Event<Hit>) -> Vec<TrayEvent> {
        let mut out = Vec::new();
        TrayEvent::from_engine(event, |e| {
            out.push(e);
            true
        });
        out
    }

    #[test]
    fn a_check_click_is_the_activation_then_the_state() {
        let hit = Hit {
            id: ItemId::from(2),
            group: None,
        };
        assert_eq!(
            wire(&Event::Check(hit, CheckState::On)),
            [
                TrayEvent::ItemActivated(ItemId::from(2)),
                TrayEvent::CheckChanged(CheckChange {
                    item: ItemId::from(2),
                    state: CheckState::On,
                }),
            ]
        );
    }

    #[test]
    fn a_radio_click_names_its_group() {
        let hit = Hit {
            id: ItemId::from(5),
            group: Some(RadioGroupId::from(1)),
        };
        assert_eq!(
            wire(&Event::Radio(hit)),
            [
                TrayEvent::ItemActivated(ItemId::from(5)),
                TrayEvent::RadioSelected(RadioChange {
                    group: RadioGroupId::from(1),
                    item: ItemId::from(5),
                }),
            ]
        );
    }
}
