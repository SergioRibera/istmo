//! What the user did with a tray item.

use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

use istmo_menu::CheckState;

use crate::engine::{Hit, lock};
use crate::menu::{Action, Ids};
use crate::{HostState, Pointer, ScrollDelta};

/// Something that happened to a tray item. `A` is the app's action
/// type: the menu reports the action of the item that was clicked.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event<A> {
    /// Left click, with [`PrimaryAction::Activate`](crate::PrimaryAction::Activate).
    Click(Pointer),
    /// Middle click.
    SecondaryClick(Pointer),
    DoubleClick(Pointer),
    Scroll(ScrollDelta),
    MenuOpened,
    MenuClosed,
    /// A menu item was clicked: an action, or a check / radio item the
    /// app manages itself.
    Item(A),
    /// A check item was clicked and flipped to this state.
    Check(A, CheckState),
    /// A radio item was clicked and is now the selected one of its
    /// group.
    Radio(A),
    /// The tray host came, went or restarted.
    Host(HostState),
}

impl<A> Event<A> {
    /// The action of the menu item this event is about.
    #[must_use]
    pub const fn action(&self) -> Option<&A> {
        match self {
            Self::Item(action) | Self::Check(action, _) | Self::Radio(action) => Some(action),
            Self::Click(_)
            | Self::SecondaryClick(_)
            | Self::DoubleClick(_)
            | Self::Scroll(_)
            | Self::MenuOpened
            | Self::MenuClosed
            | Self::Host(_) => None,
        }
    }

    /// The same event with its action mapped.
    pub fn map<B>(self, f: impl FnOnce(A) -> B) -> Event<B> {
        match self {
            Self::Item(action) => Event::Item(f(action)),
            Self::Check(action, state) => Event::Check(f(action), state),
            Self::Radio(action) => Event::Radio(f(action)),
            Self::Click(pointer) => Event::Click(pointer),
            Self::SecondaryClick(pointer) => Event::SecondaryClick(pointer),
            Self::DoubleClick(pointer) => Event::DoubleClick(pointer),
            Self::Scroll(delta) => Event::Scroll(delta),
            Self::MenuOpened => Event::MenuOpened,
            Self::MenuClosed => Event::MenuClosed,
            Self::Host(state) => Event::Host(state),
        }
    }

    /// The same event with its action mapped; `None` when `f` finds no
    /// action.
    pub(crate) fn filter_map<B>(self, f: impl FnOnce(A) -> Option<B>) -> Option<Event<B>> {
        Some(match self {
            Self::Item(action) => Event::Item(f(action)?),
            Self::Check(action, state) => Event::Check(f(action)?, state),
            Self::Radio(action) => Event::Radio(f(action)?),
            Self::Click(pointer) => Event::Click(pointer),
            Self::SecondaryClick(pointer) => Event::SecondaryClick(pointer),
            Self::DoubleClick(pointer) => Event::DoubleClick(pointer),
            Self::Scroll(delta) => Event::Scroll(delta),
            Self::MenuOpened => Event::MenuOpened,
            Self::MenuClosed => Event::MenuClosed,
            Self::Host(state) => Event::Host(state),
        })
    }
}

/// A tray item's events, in order. Ends when the item is removed.
///
/// Iterating blocks; [`try_recv`](Self::try_recv) does not, and
/// [`recv_async`](Self::recv_async) awaits on any executor.
///
/// ```no_run
/// # fn demo(tray: &istmo_tray::Tray<&'static str>) {
/// for event in tray.events() {
///     if event.action() == Some(&"quit") {
///         break;
///     }
/// }
/// # }
/// ```
#[must_use = "events are only delivered while the receiver lives"]
pub struct Events<A> {
    rx: flume::Receiver<Event<Hit>>,
    ids: Arc<Mutex<Ids<A>>>,
}

impl<A> std::fmt::Debug for Events<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Events")
            .field("pending", &self.rx.len())
            .finish_non_exhaustive()
    }
}

impl<A: Action> Events<A> {
    pub(crate) const fn new(rx: flume::Receiver<Event<Hit>>, ids: Arc<Mutex<Ids<A>>>) -> Self {
        Self { rx, ids }
    }

    /// Waits for the next event; `None` once the item is removed.
    #[must_use]
    pub fn recv(&self) -> Option<Event<A>> {
        loop {
            let event = self.rx.recv().ok()?;
            if let Some(event) = self.resolve(event) {
                return Some(event);
            }
        }
    }

    /// The next event if one is waiting.
    #[must_use]
    pub fn try_recv(&self) -> Option<Event<A>> {
        loop {
            let event = self.rx.try_recv().ok()?;
            if let Some(event) = self.resolve(event) {
                return Some(event);
            }
        }
    }

    /// Waits at most `timeout` for the next event.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Event<A>> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let event = match deadline {
                Some(deadline) => self.rx.recv_deadline(deadline).ok()?,
                None => self.rx.recv().ok()?,
            };
            if let Some(event) = self.resolve(event) {
                return Some(event);
            }
        }
    }

    /// Awaits the next event; `None` once the item is removed.
    pub async fn recv_async(&self) -> Option<Event<A>> {
        loop {
            let event = self.rx.recv_async().await.ok()?;
            if let Some(event) = self.resolve(event) {
                return Some(event);
            }
        }
    }

    /// The action behind a menu hit. A hit on an item that left the
    /// menu since is dropped.
    fn resolve(&self, event: Event<Hit>) -> Option<Event<A>> {
        event.filter_map(|hit| lock(&self.ids).action(hit.id).cloned())
    }
}

impl<A: Action> Iterator for Events<A> {
    type Item = Event<A>;

    fn next(&mut self) -> Option<Event<A>> {
        self.recv()
    }
}
