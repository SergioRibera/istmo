//! The platform-independent half of the tray: the item table,
//! validation, change coalescing, menu activation, event delivery and
//! the animation timer. A [`Backend`] only mirrors [`State`] onto the
//! platform and reports what the user did.
//!
//! The engine knows nothing about actions or the istmo bus: items are
//! numbered [`Key`]s, menu items are [`ItemId`]s and icons arrive
//! decoded. The typed API and the istmo plugin are both thin layers on
//! top of it.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use istmo_menu::{ActivationEffect, ItemId, ItemPatch, Menu, MenuDiff, RadioGroupId};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use crate::image::{DecodedIcon, MAX_FRAMES};
#[cfg(target_arch = "wasm32")]
pub(crate) use crate::web::{DecodedIcon, MAX_FRAMES};
use crate::{
    Event, HostState, ImageError, ImageFailure, LimitKind, PrimaryAction, Repeat, Support, Tooltip,
    TrayCapabilities, TrayError,
};

/// Longest title / tooltip text accepted, in bytes.
const MAX_TEXT_BYTES: usize = 4096;
/// Events kept for a tray nobody listens to yet.
const BACKLOG: usize = 64;

/// Locks `mutex`, recovering from poisoning: every locked section is a
/// short table update with no panic-prone code, so the data is whole.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One tray item, as numbered by the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Key(u64);

/// A menu item the user activated, as the engine reports it: the item
/// and, for a radio item, its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Hit {
    pub(crate) id: ItemId,
    pub(crate) group: Option<RadioGroupId>,
}

/// Takes the events of one tray. Returns `false` once the receiving
/// side is gone, which unsubscribes it.
pub(crate) type Sink = Box<dyn FnMut(&Event<Hit>) -> bool + Send>;

/// The platform half of the tray.
pub(crate) trait Backend: Send + Sync + 'static {
    fn capabilities(&self) -> TrayCapabilities;

    /// [`State`] has pending changes ([`Shared::take_pending`]).
    fn wake(&self);

    /// Waits (bounded) until the pending changes are on screen. For
    /// removals the platform must see before the process exits.
    fn flush(&self) {}
}

/// Starts a backend over the shared state.
pub(crate) type StartBackend = fn(&Arc<Shared>) -> Result<Arc<dyn Backend>, TrayError>;

/// An icon, static (one frame) or animated, ready for the engine.
#[derive(Debug, Clone)]
pub(crate) struct IconFrames {
    pub(crate) frames: Vec<(Arc<DecodedIcon>, Duration)>,
    pub(crate) repeat: Repeat,
}

impl IconFrames {
    pub(crate) fn single(icon: Arc<DecodedIcon>) -> Self {
        Self {
            frames: vec![(icon, Duration::ZERO)],
            repeat: Repeat::Times(0),
        }
    }
}

/// Menu item icons by item.
pub(crate) type ItemIcons = HashMap<ItemId, Arc<DecodedIcon>>;

/// Everything a tray item starts with.
#[derive(Debug)]
pub(crate) struct NewTray {
    pub(crate) id: String,
    pub(crate) icon: IconFrames,
    pub(crate) title: Option<String>,
    pub(crate) tooltip: Option<Tooltip>,
    pub(crate) menu: Menu,
    pub(crate) item_icons: ItemIcons,
    pub(crate) primary: PrimaryAction,
    pub(crate) windows_guid: Option<String>,
}

/// An icon with its animation state.
#[derive(Debug, Clone)]
pub(crate) struct IconState {
    pub(crate) frames: Vec<(Arc<DecodedIcon>, Duration)>,
    pub(crate) repeat: Repeat,
    pub(crate) current: usize,
    /// Runs finished so far, for [`Repeat::Times`].
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "the browser runs animations")
    )]
    runs: u32,
    #[cfg(not(target_arch = "wasm32"))]
    next_at: Option<Instant>,
}

impl IconState {
    fn new(icon: IconFrames) -> Self {
        let IconFrames { frames, repeat } = icon;
        // On the web the browser runs animations (`Instant::now` panics
        // on wasm32-unknown-unknown).
        #[cfg(not(target_arch = "wasm32"))]
        let next_at =
            (frames.len() > 1 && repeat != Repeat::Times(0)).then(|| Instant::now() + frames[0].1);
        Self {
            frames,
            repeat,
            current: 0,
            runs: 0,
            #[cfg(not(target_arch = "wasm32"))]
            next_at,
        }
    }

    /// The frame on show.
    pub(crate) fn frame(&self) -> &Arc<DecodedIcon> {
        &self.frames[self.current].0
    }

    #[cfg(not(target_arch = "wasm32"))]
    const fn is_animated(&self) -> bool {
        self.next_at.is_some()
    }

    #[cfg(target_arch = "wasm32")]
    #[expect(clippy::unused_self, reason = "the browser runs animations")]
    const fn is_animated(&self) -> bool {
        false
    }

    /// Moves to the next frame when its time has come. Returns whether
    /// the frame changed.
    #[cfg(not(target_arch = "wasm32"))]
    fn advance(&mut self, now: Instant) -> bool {
        let Some(due) = self.next_at else {
            return false;
        };
        if now < due {
            return false;
        }
        let next = self.current + 1;
        if next < self.frames.len() {
            self.current = next;
        } else {
            self.runs = self.runs.saturating_add(1);
            if let Repeat::Times(times) = self.repeat
                && self.runs >= times
            {
                self.next_at = None;
                return false;
            }
            self.current = 0;
        }
        // Catch up from the due time, not from `now`, so a late tick
        // does not stretch the animation; a very late one restarts it.
        let step = self.frames[self.current].1;
        let next_due = due + step;
        self.next_at = Some(if next_due < now { now + step } else { next_due });
        true
    }
}

/// One tray item as the engine knows it.
#[derive(Debug)]
pub(crate) struct TrayState {
    /// Creation order, for backends that need a small number.
    #[cfg_attr(
        any(target_os = "macos", target_arch = "wasm32"),
        expect(dead_code, reason = "status items and the favicon need no number")
    )]
    pub(crate) serial: u32,
    pub(crate) id: String,
    pub(crate) icon: IconState,
    pub(crate) title: Option<String>,
    pub(crate) tooltip: Option<Tooltip>,
    pub(crate) visible: bool,
    pub(crate) primary: PrimaryAction,
    #[cfg_attr(
        not(target_os = "windows"),
        expect(
            dead_code,
            reason = "only the Windows backend identifies icons by GUID"
        )
    )]
    pub(crate) windows_guid: Option<String>,
    pub(crate) menu: Menu,
    pub(crate) item_icons: ItemIcons,
    events: EventHub,
}

/// What changed in one tray since the backend last looked.
#[derive(Debug, Default, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent dirty flag per property"
)]
pub(crate) struct Dirty {
    pub(crate) added: bool,
    pub(crate) removed: bool,
    pub(crate) icon: bool,
    pub(crate) title: bool,
    pub(crate) tooltip: bool,
    pub(crate) visible: bool,
    pub(crate) menu: MenuDirty,
}

/// How the menu changed.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) enum MenuDirty {
    #[default]
    Clean,
    /// These properties, in order.
    Patches(Vec<ItemPatch>),
    /// Anything else: rebuild from [`TrayState::menu`].
    Rebuild,
}

impl MenuDirty {
    fn push(&mut self, patches: Vec<ItemPatch>) {
        if patches.is_empty() {
            return;
        }
        match self {
            Self::Clean => *self = Self::Patches(patches),
            Self::Patches(pending) => pending.extend(patches),
            Self::Rebuild => {}
        }
    }
}

/// Everything the engine owns, behind one lock.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) trays: BTreeMap<Key, TrayState>,
    pending: BTreeMap<Key, Dirty>,
    pub(crate) host: Option<HostState>,
    next_key: u64,
    next_serial: u32,
}

impl State {
    fn dirty(&mut self, tray: Key) -> &mut Dirty {
        self.pending.entry(tray).or_default()
    }
}

/// State shared by the engine, its backend and the animation timer.
#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<State>,
    backend: OnceLock<Weak<dyn Backend>>,
    #[cfg(not(target_arch = "wasm32"))]
    timer: OnceLock<flume::Sender<()>>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The changes since the last call, per tray in creation order. A
    /// tray added and removed in between is left out.
    pub(crate) fn take_pending(&self) -> Vec<(Key, Dirty)> {
        std::mem::take(&mut self.lock().pending)
            .into_iter()
            .filter(|(_, dirty)| !(dirty.added && dirty.removed))
            .collect()
    }

    fn backend(&self) -> Option<Arc<dyn Backend>> {
        self.backend.get().and_then(Weak::upgrade)
    }

    fn wake_backend(&self) {
        if let Some(backend) = self.backend() {
            backend.wake();
        }
    }

    /// Reports a click on an item: runs its automatic state change and
    /// emits the event.
    pub(crate) fn activate_item(&self, tray: Key, item: ItemId) {
        let mut state = self.lock();
        let Some(entry) = state.trays.get_mut(&tray) else {
            return;
        };
        let Some(activation) = entry.menu.activate(item) else {
            return;
        };
        let hit = |group| Hit { id: item, group };
        let event = match activation.effect {
            ActivationEffect::Checked(check) => Event::Check(hit(None), check),
            ActivationEffect::Selected(group) => Event::Radio(hit(Some(group))),
            // `None`, and effects added to the model later.
            _ => Event::Item(hit(None)),
        };
        entry.events.emit(&event);
        if activation.patches.is_empty() {
            return;
        }
        state.dirty(tray).menu.push(activation.patches);
        drop(state);
        self.wake_backend();
    }

    pub(crate) fn emit(&self, tray: Key, event: &Event<Hit>) {
        if let Some(entry) = self.lock().trays.get_mut(&tray) {
            entry.events.emit(event);
        }
    }

    /// Records the tray host's state and tells every tray when it
    /// changed.
    pub(crate) fn set_host(&self, host: HostState) {
        let mut state = self.lock();
        if state.host == Some(host) {
            return;
        }
        let first = state.host.is_none();
        state.host = Some(host);
        if first && host == HostState::Available {
            return;
        }
        for entry in state.trays.values_mut() {
            entry.events.emit(&Event::Host(host));
        }
    }

    /// Marks every tray for a full re-add (the tray host restarted).
    #[cfg_attr(
        not(target_os = "windows"),
        expect(dead_code, reason = "the other backends re-register without a re-add")
    )]
    pub(crate) fn readd_all(&self) {
        let mut state = self.lock();
        let keys: Vec<_> = state.trays.keys().copied().collect();
        for key in keys {
            let dirty = state.dirty(key);
            dirty.added = true;
            dirty.removed = false;
        }
        drop(state);
        self.wake_backend();
    }

    /// Advances every animation that is due; returns when the next one
    /// is due.
    #[cfg(not(target_arch = "wasm32"))]
    fn tick(&self, now: Instant) -> Option<Instant> {
        let mut state = self.lock();
        let mut next: Option<Instant> = None;
        let mut changed = Vec::new();
        for (&key, entry) in &mut state.trays {
            if entry.icon.advance(now) {
                changed.push(key);
            }
            if let Some(due) = entry.icon.next_at {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        let any = !changed.is_empty();
        for key in changed {
            state.dirty(key).icon = true;
        }
        drop(state);
        if any {
            self.wake_backend();
        }
        next
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_timer(self: &Arc<Self>) {
        let sender = self.timer.get_or_init(|| {
            let (tx, rx) = flume::unbounded::<()>();
            let shared = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("istmo-tray-anim".to_owned())
                .spawn(move || animate(&shared, &rx));
            if let Err(err) = spawned {
                tracing::warn!(%err, "tray: the animation timer could not start");
            }
            tx
        });
        let _woken = sender.send(());
    }

    /// The browser runs animations: nothing to start.
    #[cfg(target_arch = "wasm32")]
    #[expect(clippy::unused_self, reason = "same signature as the native timer")]
    const fn start_timer(self: &Arc<Self>) {}
}

/// The animation loop: sleeps until the next frame is due or a new
/// animation starts; ends when the engine is gone.
#[cfg(not(target_arch = "wasm32"))]
fn animate(shared: &Weak<Shared>, wake: &flume::Receiver<()>) {
    loop {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let next = shared.tick(Instant::now());
        drop(shared);
        let woken = next.map_or_else(
            || {
                wake.recv()
                    .map_err(|_| flume::RecvTimeoutError::Disconnected)
            },
            |due| wake.recv_deadline(due),
        );
        if woken == Err(flume::RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

/// Subscribers of one tray's events, with a backlog until the first
/// one arrives.
#[derive(Default)]
struct EventHub {
    backlog: VecDeque<Event<Hit>>,
    sinks: Vec<Sink>,
    subscribed: bool,
}

impl std::fmt::Debug for EventHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventHub")
            .field("backlog", &self.backlog.len())
            .field("sinks", &self.sinks.len())
            .field("subscribed", &self.subscribed)
            .finish()
    }
}

impl EventHub {
    fn emit(&mut self, event: &Event<Hit>) {
        if !self.subscribed {
            if self.backlog.len() == BACKLOG {
                self.backlog.pop_front();
            }
            self.backlog.push_back(event.clone());
            return;
        }
        self.sinks.retain_mut(|sink| sink(event));
    }

    fn subscribe(&mut self, mut sink: Sink) {
        if !self.subscribed {
            self.subscribed = true;
            let backlog = std::mem::take(&mut self.backlog);
            if !backlog.iter().all(&mut sink) {
                return;
            }
        }
        self.sinks.push(sink);
    }
}

/// The tray engine. One per process ([`engine`]); tests build their
/// own over a fake backend.
pub(crate) struct Engine {
    shared: Arc<Shared>,
    start: StartBackend,
    backend: OnceLock<Result<Arc<dyn Backend>, TrayError>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

/// The process's engine. The platform connection (D-Bus, the
/// notification window, the status bar) opens on first use.
pub(crate) fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| Engine::new(crate::platform::start))
}

impl Engine {
    pub(crate) fn new(start: StartBackend) -> Self {
        Self {
            shared: Arc::default(),
            start,
            backend: OnceLock::new(),
        }
    }

    /// The state the backend reads, for tests that play the backend.
    #[cfg(test)]
    pub(crate) const fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// The backend, started on first use.
    fn backend(&self) -> Result<&Arc<dyn Backend>, TrayError> {
        self.backend
            .get_or_init(|| {
                let backend = (self.start)(&self.shared)?;
                let weak = Arc::downgrade(&backend);
                let _set = self.shared.backend.set(weak);
                Ok(backend)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The backend's report, or an all-unsupported one when it cannot
    /// start.
    pub(crate) fn capabilities(&self) -> TrayCapabilities {
        match self.backend() {
            Ok(backend) => {
                let mut caps = backend.capabilities();
                let host = self.shared.lock().host;
                if let Some(host) = host {
                    caps.host = host;
                }
                caps
            }
            Err(err) => {
                tracing::debug!(%err, "tray: backend unavailable");
                TrayCapabilities::none(crate::TrayBackend::Unavailable)
            }
        }
    }

    /// Fails when the backend could not show `icon` at all (an icon
    /// that is only a platform name, where there are none).
    pub(crate) fn check_icon(&self, icon: &DecodedIcon, frame: u32) -> Result<(), TrayError> {
        let names = self.backend()?.capabilities().image_names != Support::Unsupported;
        if icon.usable(names) {
            Ok(())
        } else {
            Err(TrayError::Image(ImageError {
                frame,
                rep: 0,
                reason: ImageFailure::NothingUsable,
            }))
        }
    }

    pub(crate) fn create(&self, spec: NewTray) -> Result<Key, TrayError> {
        let caps = self.backend()?.capabilities();
        check_text(spec.title.as_deref())?;
        check_tooltip(spec.tooltip.as_ref())?;
        let icon = self.icon_state(spec.icon, &caps)?;
        let item_icons = self.item_icons(spec.item_icons, &caps)?;
        let mut state = self.shared.lock();
        if let Some(max) = caps.max_items
            && state.trays.len() >= max as usize
        {
            return Err(TrayError::Limit(LimitKind::Items));
        }
        state.next_key += 1;
        let key = Key(state.next_key);
        let serial = state.next_serial;
        state.next_serial = serial.wrapping_add(1);
        let animated = icon.is_animated();
        state.trays.insert(
            key,
            TrayState {
                serial,
                id: spec.id,
                icon,
                title: spec.title,
                tooltip: spec.tooltip,
                visible: true,
                primary: spec.primary,
                windows_guid: spec.windows_guid,
                menu: spec.menu,
                item_icons,
                events: EventHub::default(),
            },
        );
        state.dirty(key).added = true;
        drop(state);
        if animated {
            self.shared.start_timer();
        }
        self.shared.wake_backend();
        Ok(key)
    }

    pub(crate) fn set_icon(&self, tray: Key, icon: IconFrames) -> Result<(), TrayError> {
        let caps = self.backend()?.capabilities();
        let icon = self.icon_state(icon, &caps)?;
        let animated = icon.is_animated();
        self.update(tray, |entry, dirty| {
            entry.icon = icon;
            dirty.icon = true;
        })?;
        if animated {
            self.shared.start_timer();
        }
        Ok(())
    }

    pub(crate) fn set_title(&self, tray: Key, title: Option<String>) -> Result<(), TrayError> {
        check_text(title.as_deref())?;
        self.update(tray, |entry, dirty| {
            dirty.title |= entry.title != title;
            entry.title = title;
        })
    }

    pub(crate) fn set_tooltip(&self, tray: Key, tooltip: Option<Tooltip>) -> Result<(), TrayError> {
        check_tooltip(tooltip.as_ref())?;
        self.update(tray, |entry, dirty| {
            dirty.tooltip |= entry.tooltip != tooltip;
            entry.tooltip = tooltip;
        })
    }

    pub(crate) fn set_visible(&self, tray: Key, visible: bool) -> Result<(), TrayError> {
        self.update(tray, |entry, dirty| {
            dirty.visible |= entry.visible != visible;
            entry.visible = visible;
        })
    }

    /// Replaces the menu. A menu with the same items in the same places
    /// reaches the backend as property changes.
    pub(crate) fn set_menu(
        &self,
        tray: Key,
        menu: Menu,
        item_icons: ItemIcons,
    ) -> Result<(), TrayError> {
        let caps = self.backend()?.capabilities();
        let item_icons = self.item_icons(item_icons, &caps)?;
        self.update(tray, |entry, dirty| {
            match entry.menu.diff(&menu) {
                MenuDiff::Same => {}
                MenuDiff::Patches(patches) => dirty.menu.push(patches),
                // A future diff kind rebuilds, which is always correct.
                _ => dirty.menu = MenuDirty::Rebuild,
            }
            entry.menu = menu;
            entry.item_icons = item_icons;
        })
    }

    /// Applies `patches`, all or none. `icons` are the item icons the
    /// patches set.
    pub(crate) fn update_items(
        &self,
        tray: Key,
        patches: &[ItemPatch],
        icons: ItemIcons,
    ) -> Result<(), TrayError> {
        let caps = self.backend()?.capabilities();
        let icons = self.item_icons(icons, &caps)?;
        let mut result = Ok(());
        self.update(tray, |entry, dirty| match entry.menu.apply(patches) {
            Ok(applied) => {
                for patch in patches {
                    if patch.change == istmo_menu::ItemChange::Icon(None) {
                        entry.item_icons.remove(&patch.id);
                    }
                }
                entry.item_icons.extend(icons);
                dirty.menu.push(applied);
            }
            Err(err) => result = Err(TrayError::from(err)),
        })?;
        result
    }

    /// Removes the item; its event streams end. Returns whether it
    /// existed.
    pub(crate) fn remove(&self, tray: Key) -> bool {
        let mut state = self.shared.lock();
        let Some(entry) = state.trays.remove(&tray) else {
            return false;
        };
        state.dirty(tray).removed = true;
        drop(state);
        // Dropping the sinks ends the streams; outside the lock.
        drop(entry);
        if let Some(backend) = self.shared.backend() {
            backend.wake();
            backend.flush();
        }
        true
    }

    /// Adds a subscriber. Events emitted before the first subscriber
    /// are replayed to it. Returns `false` when the tray is gone.
    pub(crate) fn subscribe(&self, tray: Key, sink: Sink) -> bool {
        let mut state = self.shared.lock();
        let Some(entry) = state.trays.get_mut(&tray) else {
            return false;
        };
        entry.events.subscribe(sink);
        drop(state);
        true
    }

    /// Runs `read` on the tray's current menu.
    pub(crate) fn with_menu<R>(&self, tray: Key, read: impl FnOnce(&Menu) -> R) -> Option<R> {
        self.shared
            .lock()
            .trays
            .get(&tray)
            .map(|entry| read(&entry.menu))
    }

    /// Runs `change` on the tray and wakes the backend.
    fn update(
        &self,
        tray: Key,
        change: impl FnOnce(&mut TrayState, &mut Dirty),
    ) -> Result<(), TrayError> {
        let mut state = self.shared.lock();
        let State { trays, pending, .. } = &mut *state;
        let entry = trays.get_mut(&tray).ok_or(TrayError::UnknownTray)?;
        let dirty = pending.entry(tray).or_default();
        change(entry, dirty);
        if *dirty == Dirty::default() {
            pending.remove(&tray);
            return Ok(());
        }
        drop(state);
        self.shared.wake_backend();
        Ok(())
    }

    fn icon_state(
        &self,
        icon: IconFrames,
        caps: &TrayCapabilities,
    ) -> Result<IconState, TrayError> {
        if icon.frames.is_empty() {
            return Err(TrayError::Image(ImageError {
                frame: 0,
                rep: 0,
                reason: ImageFailure::Empty,
            }));
        }
        if icon.frames.len() > MAX_FRAMES {
            return Err(TrayError::Limit(LimitKind::Frames));
        }
        let min = Duration::from_millis(u64::from(caps.min_frame_ms.max(1)));
        let animated = icon.frames.len() > 1;
        let mut frames = Vec::with_capacity(icon.frames.len());
        for ((decoded, duration), at) in icon.frames.into_iter().zip(0u32..) {
            self.check_icon(&decoded, at)?;
            frames.push((
                decoded,
                if animated {
                    duration.max(min)
                } else {
                    duration
                },
            ));
        }
        Ok(IconState::new(IconFrames {
            frames,
            repeat: icon.repeat,
        }))
    }

    fn item_icons(
        &self,
        icons: ItemIcons,
        caps: &TrayCapabilities,
    ) -> Result<ItemIcons, TrayError> {
        if caps.menu.item_icons == Support::Unsupported {
            return Ok(ItemIcons::new());
        }
        for icon in icons.values() {
            self.check_icon(icon, 0)?;
        }
        Ok(icons)
    }
}

fn check_text(text: Option<&str>) -> Result<(), TrayError> {
    if text.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
        return Err(TrayError::Limit(LimitKind::Text));
    }
    Ok(())
}

fn check_tooltip(tooltip: Option<&Tooltip>) -> Result<(), TrayError> {
    let Some(tooltip) = tooltip else {
        return Ok(());
    };
    check_text(Some(&tooltip.title))?;
    check_text(tooltip.body.as_deref())
}

/// A backend that only counts wakes, and small icons, for tests.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod testing {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use istmo_menu::{IconImage, ImageData};

    use super::{Backend, DecodedIcon, Shared};
    use crate::{
        EventSupport, HostState, MenuSupport, Support, TrayBackend, TrayCapabilities, TrayError,
    };

    struct FakeBackend {
        wakes: AtomicUsize,
    }

    impl Backend for FakeBackend {
        fn capabilities(&self) -> TrayCapabilities {
            TrayCapabilities {
                backend: TrayBackend::Sni,
                host: HostState::Available,
                max_items: Some(2),
                min_frame_ms: 10,
                image_names: Support::Native,
                template_images: Support::Unsupported,
                title: Support::Native,
                tooltip_body: Support::Native,
                menu: MenuSupport {
                    item_icons: Support::Native,
                    ..MenuSupport::NONE
                },
                events: EventSupport::NONE,
                anchor: None,
            }
        }

        fn wake(&self) {
            self.wakes.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[expect(clippy::unnecessary_wraps, reason = "has the `StartBackend` signature")]
    pub(crate) fn fake(_shared: &Arc<Shared>) -> Result<Arc<dyn Backend>, TrayError> {
        Ok(Arc::new(FakeBackend {
            wakes: AtomicUsize::new(0),
        }))
    }

    pub(crate) fn icon(value: u8) -> Arc<DecodedIcon> {
        let raster = crate::image::Raster {
            width: 2,
            height: 2,
            rgba: [value, value, value, 255].repeat(4),
        };
        let image = IconImage::new(ImageData::Png(raster.to_png()));
        Arc::new(DecodedIcon::decode(&image, 0).unwrap())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use istmo_menu::{CheckState, ItemChange, MenuBuilder};

    use super::testing::{fake, icon};
    use super::*;

    fn spec() -> NewTray {
        NewTray {
            id: "test".to_owned(),
            icon: IconFrames::single(icon(1)),
            title: None,
            tooltip: None,
            menu: MenuBuilder::default()
                .action(1, "a")
                .check(2, "c", CheckState::Off)
                .build()
                .unwrap(),
            item_icons: ItemIcons::new(),
            primary: PrimaryAction::default(),
            windows_guid: None,
        }
    }

    fn events(engine: &Engine, tray: Key) -> flume::Receiver<Event<Hit>> {
        let (tx, rx) = flume::unbounded();
        assert!(engine.subscribe(tray, Box::new(move |event| tx.send(event.clone()).is_ok())));
        rx
    }

    #[test]
    fn changes_coalesce_per_tray() {
        let engine = Engine::new(fake);
        let tray = engine.create(spec()).unwrap();
        for title in ["a", "b", "c"] {
            engine.set_title(tray, Some(title.to_owned())).unwrap();
        }
        let pending = engine.shared.take_pending();
        assert_eq!(pending.len(), 1);
        let dirty = &pending[0].1;
        assert!(dirty.added && dirty.title);
        assert_eq!(
            engine.shared.lock().trays[&tray].title.as_deref(),
            Some("c")
        );

        // Setting the same value again is no change.
        engine.set_title(tray, Some("c".to_owned())).unwrap();
        assert_eq!(engine.shared.take_pending(), Vec::new());
    }

    #[test]
    fn a_tray_added_and_removed_unseen_is_skipped() {
        let engine = Engine::new(fake);
        let tray = engine.create(spec()).unwrap();
        assert!(engine.remove(tray));
        assert_eq!(engine.shared.take_pending(), Vec::new());
        assert!(!engine.remove(tray));
        assert_eq!(engine.set_visible(tray, false), Err(TrayError::UnknownTray));
    }

    #[test]
    fn item_limit_is_enforced() {
        let engine = Engine::new(fake);
        engine.create(spec()).unwrap();
        engine.create(spec()).unwrap();
        assert_eq!(
            engine.create(spec()),
            Err(TrayError::Limit(LimitKind::Items))
        );
    }

    #[test]
    fn events_before_the_first_subscriber_are_replayed() {
        let engine = Engine::new(fake);
        let tray = engine.create(spec()).unwrap();
        engine.shared.activate_item(tray, ItemId::from(2));
        let got: Vec<_> = events(&engine, tray).try_iter().collect();
        let hit = Hit {
            id: ItemId::from(2),
            group: None,
        };
        assert_eq!(got, [Event::Check(hit, CheckState::On)]);
        let pending = engine.shared.take_pending();
        assert!(matches!(pending[0].1.menu, MenuDirty::Patches(_)));
    }

    #[test]
    fn removing_a_tray_ends_its_streams() {
        let engine = Engine::new(fake);
        let tray = engine.create(spec()).unwrap();
        let events = events(&engine, tray);
        engine.remove(tray);
        assert!(events.recv().is_err());
    }

    #[test]
    fn bad_patches_leave_the_menu_alone() {
        let engine = Engine::new(fake);
        let tray = engine.create(spec()).unwrap();
        engine.shared.take_pending();
        let patches = [
            ItemPatch {
                id: ItemId::from(1),
                change: ItemChange::Label("b".to_owned()),
            },
            ItemPatch {
                id: ItemId::from(9),
                change: ItemChange::Enabled(false),
            },
        ];
        assert!(
            engine
                .update_items(tray, &patches, ItemIcons::new())
                .is_err()
        );
        let label = engine
            .with_menu(tray, |menu| {
                menu.get(ItemId::from(1)).unwrap().label.clone()
            })
            .unwrap();
        assert_eq!(label, "a");
        assert_eq!(engine.shared.take_pending(), Vec::new());
    }

    #[test]
    fn animations_loop_and_stop_after_their_runs() {
        let engine = Engine::new(fake);
        let caps = engine.capabilities();
        let frames = IconFrames {
            frames: vec![
                (icon(1), Duration::from_millis(1)),
                (icon(2), Duration::from_millis(1)),
            ],
            repeat: Repeat::Times(1),
        };
        let mut state = engine.icon_state(frames, &caps).unwrap();
        // Durations are raised to the backend's minimum.
        assert_eq!(state.frames[0].1, Duration::from_millis(10));
        let start = Instant::now();
        assert!(!state.advance(start));
        assert!(state.advance(start + Duration::from_millis(10)));
        assert_eq!(state.current, 1);
        // One run done: the last frame stays.
        assert!(!state.advance(start + Duration::from_millis(30)));
        assert_eq!(state.current, 1);
        assert!(state.next_at.is_none());
    }

    #[test]
    fn host_changes_reach_every_tray() {
        let engine = Engine::new(fake);
        let tray = engine.create(spec()).unwrap();
        let events = events(&engine, tray);
        engine.shared.set_host(HostState::Available);
        engine.shared.set_host(HostState::Missing);
        engine.shared.set_host(HostState::Missing);
        let got: Vec<_> = events.try_iter().collect();
        assert_eq!(got, [Event::Host(HostState::Missing)]);
        assert_eq!(engine.capabilities().host, HostState::Missing);
    }
}
