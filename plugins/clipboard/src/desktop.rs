//! [`DesktopClipboard`]: the system clipboard on Linux, macOS and
//! Windows, plus the timed clear of sensitive copies.

use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use istmo_core::sync::lock;

use crate::{Clipboard, ClipboardError, CopyText};

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[path = "desktop/arboard.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "desktop/macos.rs"]
mod system;

use system::{Mark, System};

/// Desktop backend over the system clipboard.
///
/// * Linux — Wayland through the data-control protocols
///   (`ext-data-control-v1` / `wlr-data-control`), otherwise X11 (on
///   Wayland compositors without data-control, through Xwayland). This
///   process serves what it copies: the content goes away when the
///   backend is dropped or the process exits, unless a clipboard manager
///   took a copy.
/// * macOS — the general `NSPasteboard`.
/// * Windows — the Win32 clipboard.
///
/// The connection to the clipboard is opened on first use and reopened
/// after a failure. A [`CopyText`] with a timeout is cleared by a
/// background thread (`istmo-clipboard-clear`), and only if the clipboard
/// still holds it: macOS compares the pasteboard's change count, Windows
/// the clipboard sequence number, Linux the text. Dropping the backend
/// clears a pending item the clipboard still holds at once, so a
/// sensitive copy does not outlive the app on platforms that keep
/// clipboard content after its owner exits.
#[derive(Default)]
pub struct DesktopClipboard {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    system: Option<System>,
    /// Bumped by every copy and clear, so a timed clear only ever acts on
    /// the copy that scheduled it.
    generation: u64,
    pending: Option<Pending>,
    worker: bool,
    closed: bool,
}

struct Pending {
    deadline: Instant,
    generation: u64,
    mark: Mark,
}

impl fmt::Debug for DesktopClipboard {
    // Manual: the platform handle has no `Debug`, and the pending mark
    // may be the copied secret itself.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.shared.state);
        f.debug_struct("DesktopClipboard")
            .field("open", &state.system.is_some())
            .field("clear_pending", &state.pending.is_some())
            .finish_non_exhaustive()
    }
}

impl State {
    fn system(&mut self) -> Result<&mut System, ClipboardError> {
        if self.system.is_none() {
            self.system = Some(System::open()?);
        }
        self.system.as_mut().ok_or(ClipboardError::Unavailable)
    }

    /// Run `op` on the open clipboard; a failure closes it so the next
    /// call reconnects (the display server may have gone away).
    fn with_system<T>(
        &mut self,
        op: impl FnOnce(&mut System) -> Result<T, ClipboardError>,
    ) -> Result<T, ClipboardError> {
        let result = op(self.system()?);
        if result.is_err() {
            self.system = None;
        }
        result
    }

    /// Start a new generation, dropping any timed clear of the previous one.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::missing_const_for_fn,
            reason = "only Linux marks (the copied text) have a destructor"
        )
    )]
    fn supersede(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        self.generation
    }

    /// Clear the clipboard if it still holds the copy `pending` was
    /// scheduled for.
    fn clear_if_held(&mut self, pending: &Pending) {
        if pending.generation != self.generation {
            return;
        }
        let result = self.with_system(|system| {
            if system.holds(&pending.mark) {
                system.clear().map(|()| true)
            } else {
                Ok(false)
            }
        });
        match result {
            Ok(true) => tracing::debug!(target: "istmo.clipboard", "timed clear done"),
            Ok(false) => {
                tracing::debug!(target: "istmo.clipboard", "clipboard changed since the copy, left alone");
            }
            Err(err) => tracing::warn!(target: "istmo.clipboard", %err, "timed clear failed"),
        }
    }
}

impl Shared {
    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.wake
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_until<'a>(
        &self,
        state: MutexGuard<'a, State>,
        deadline: Instant,
    ) -> MutexGuard<'a, State> {
        let timeout = deadline.saturating_duration_since(Instant::now());
        self.wake
            .wait_timeout(state, timeout)
            .map_or_else(|poisoned| poisoned.into_inner().0, |(state, _)| state)
    }

    /// The `istmo-clipboard-clear` thread: sleeps until the pending
    /// deadline, then clears if the clipboard still holds that copy.
    fn run_clears(&self) {
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                return;
            }
            let Some(deadline) = state.pending.as_ref().map(|pending| pending.deadline) else {
                state = self.wait(state);
                continue;
            };
            if Instant::now() < deadline {
                state = self.wait_until(state, deadline);
                continue;
            }
            if let Some(pending) = state.pending.take() {
                state.clear_if_held(&pending);
            }
        }
    }
}

impl DesktopClipboard {
    /// Hand `pending` to the clear thread, starting it on first use.
    fn schedule(&self, state: &mut State, pending: Pending) -> Result<(), ClipboardError> {
        state.pending = Some(pending);
        if !state.worker {
            let shared = Arc::clone(&self.shared);
            std::thread::Builder::new()
                .name("istmo-clipboard-clear".into())
                .spawn(move || shared.run_clears())
                .map_err(|e| ClipboardError::Backend(format!("spawn clear thread: {e}")))?;
            state.worker = true;
        }
        self.shared.wake.notify_all();
        Ok(())
    }
}

impl Clipboard for DesktopClipboard {
    async fn read_text(&self) -> Result<Option<String>, ClipboardError> {
        lock(&self.shared.state).with_system(System::read_text)
    }

    async fn copy_text(&self, item: CopyText) -> Result<(), ClipboardError> {
        let mut state = lock(&self.shared.state);
        let generation = state.supersede();
        let mark = state.with_system(|system| system.copy_text(&item))?;
        let Some(after) = item.clear_after_duration() else {
            return Ok(());
        };
        // A timeout too far away to represent never comes.
        let Some(deadline) = Instant::now().checked_add(after) else {
            return Ok(());
        };
        let pending = Pending {
            deadline,
            generation,
            mark,
        };
        if let Err(err) = self.schedule(&mut state, pending) {
            // Without the clear thread the item would stay forever: take
            // it back rather than leave a secret behind.
            state.supersede();
            let _ = state.with_system(System::clear);
            return Err(err);
        }
        drop(state);
        Ok(())
    }

    async fn clear(&self) -> Result<(), ClipboardError> {
        let mut state = lock(&self.shared.state);
        state.supersede();
        state.with_system(System::clear)
    }
}

impl Drop for DesktopClipboard {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        if let Some(pending) = state.pending.take() {
            state.clear_if_held(&pending);
        }
        state.closed = true;
        drop(state);
        self.shared.wake.notify_all();
    }
}
