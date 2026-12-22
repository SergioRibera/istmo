//! Text typed on Android's on-screen keyboard.
//!
//! winit maps only key events on Android and drops `GameActivity`'s text
//! input state, so letters typed on an on-screen keyboard (Gboard and
//! others deliver them as `GameTextInput` state changes, not key events)
//! never reach a winit app. `IstmoGameActivity` publishes every change of
//! that state on the `istmo.soft_keyboard` queue as a [`SoftKeyboardEdit`]:
//! the characters removed from the end of the keyboard's text and the text
//! added there. The editor action ("Done", "Go", "Send") is an edit adding
//! `"\n"`, and the keyboard's text starts empty again every time it hides.
//!
//! [`SoftKeyboardEdit::actions`] turns an edit into the key presses a UI
//! toolkit replays into its focused field: Backspaces, typed text, Enter.
//!
//! Wire layout (not the wincode codec, so the activity writes it with a
//! plain `ByteBuffer`): a little-endian `u32` count of removed characters
//! (Unicode scalar values), then the added text in UTF-8.
//!
//! `IstmoNativeActivity` has no `GameTextInput` and publishes nothing; an
//! app with its own `GameActivity` subclass publishes through
//! `IstmoSoftKeyboard` (Kotlin).

use std::fmt;
use std::sync::Arc;

use flume::Receiver;
use istmo_core::early_events::PreMainQueue;
use istmo_core::{IstmoError, Plugin, Runtime};

/// Plugin id of the on-screen keyboard queue.
pub const SOFT_KEYBOARD_PLUGIN_ID: &str = "istmo.soft_keyboard";

/// Early-event channel the edits are published on.
pub const SOFT_KEYBOARD_CHANNEL: &str = "istmo.soft_keyboard";

/// Default number of edits retained before the first subscriber.
pub const DEFAULT_SOFT_KEYBOARD_CAPACITY: usize = 256;

/// Most Backspaces [`SoftKeyboardEdit::actions`] emits for one edit: a
/// selection replaced at once is not a page of text, and a corrupt count
/// must not become billions of key presses.
pub const MAX_BACKSPACES: u32 = 4_096;

/// One change of the on-screen keyboard's text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SoftKeyboardEdit {
    /// Characters (Unicode scalar values) removed from the end.
    pub removed: u32,
    /// Text added after them; `"\n"` stands for the editor action.
    pub added: String,
}

/// A key press an edit stands for, in the order to replay it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    /// Delete the character before the cursor.
    Backspace,
    /// Type this text (never empty, never holding a line break).
    Text(String),
    /// The editor action, or a line break in the added text.
    Enter,
}

/// Why a payload is not a [`SoftKeyboardEdit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MalformedEdit {
    /// Shorter than the 4-byte count.
    Truncated,
    /// The added text is not UTF-8.
    InvalidUtf8,
}

impl fmt::Display for MalformedEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("soft keyboard edit shorter than its 4-byte count"),
            Self::InvalidUtf8 => f.write_str("soft keyboard edit text is not UTF-8"),
        }
    }
}

impl std::error::Error for MalformedEdit {}

/// Errors reading the on-screen keyboard queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SoftKeyboardError {
    /// The queue is gone (the runtime was dropped).
    ChannelClosed,
    /// A payload that is not an edit.
    Malformed(MalformedEdit),
}

impl fmt::Display for SoftKeyboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChannelClosed => f.write_str("soft keyboard queue closed"),
            Self::Malformed(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for SoftKeyboardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ChannelClosed => None,
            Self::Malformed(err) => Some(err),
        }
    }
}

impl From<MalformedEdit> for SoftKeyboardError {
    fn from(err: MalformedEdit) -> Self {
        Self::Malformed(err)
    }
}

impl SoftKeyboardEdit {
    /// An edit removing `removed` characters and adding `added`.
    #[must_use]
    pub fn new(removed: u32, added: impl Into<String>) -> Self {
        Self {
            removed,
            added: added.into(),
        }
    }

    /// The editor action.
    #[must_use]
    pub fn enter() -> Self {
        Self::new(0, "\n")
    }

    /// Decode the wire layout: `removed` (little-endian `u32`), then the
    /// added text in UTF-8.
    ///
    /// # Errors
    ///
    /// [`MalformedEdit`] when the payload is shorter than the count or its
    /// text is not UTF-8.
    pub fn decode(bytes: &[u8]) -> Result<Self, MalformedEdit> {
        let (count, text) = bytes
            .split_first_chunk::<4>()
            .ok_or(MalformedEdit::Truncated)?;
        let added = std::str::from_utf8(text).map_err(|_| MalformedEdit::InvalidUtf8)?;
        Ok(Self::new(u32::from_le_bytes(*count), added))
    }

    /// The wire layout [`decode`](Self::decode) reads.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(4 + self.added.len());
        bytes.extend_from_slice(&self.removed.to_le_bytes());
        bytes.extend_from_slice(self.added.as_bytes());
        bytes
    }

    /// Whether the edit changes nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.removed == 0 && self.added.is_empty()
    }

    /// The key presses this edit is, in order: at most [`MAX_BACKSPACES`]
    /// Backspaces, then the added text split at line breaks into
    /// [`KeyAction::Text`] runs and [`KeyAction::Enter`] presses.
    #[must_use]
    pub fn actions(&self) -> Vec<KeyAction> {
        let removed = self.removed.min(MAX_BACKSPACES);
        let mut actions: Vec<KeyAction> = (0..removed).map(|_| KeyAction::Backspace).collect();
        let mut parts = self.added.split('\n').peekable();
        while let Some(part) = parts.next() {
            if !part.is_empty() {
                actions.push(KeyAction::Text(part.to_owned()));
            }
            if parts.peek().is_some() {
                actions.push(KeyAction::Enter);
            }
        }
        actions
    }
}

/// Reader for the on-screen keyboard queue.
#[derive(Debug, Clone)]
pub struct SoftKeyboard {
    queue: Arc<PreMainQueue>,
}

impl Plugin for SoftKeyboard {
    const PLUGIN_ID: &'static str = SOFT_KEYBOARD_PLUGIN_ID;
}

impl SoftKeyboard {
    /// Client bound to the process-wide runtime.
    ///
    /// # Errors
    ///
    /// Fails when no global runtime is installed or the plugin was not
    /// declared.
    pub fn acquire() -> Result<Self, IstmoError> {
        let rt = Runtime::global()?;
        Self::from_runtime(&rt)
    }

    /// Client bound to `rt` with the default queue capacity.
    ///
    /// # Errors
    ///
    /// [`IstmoError::PluginNotDeclared`] when enforcement is on and the
    /// plugin was not declared.
    pub fn from_runtime(rt: &Arc<Runtime>) -> Result<Self, IstmoError> {
        Self::from_runtime_with_capacity(rt, DEFAULT_SOFT_KEYBOARD_CAPACITY)
    }

    /// Client bound to `rt`, retaining up to `capacity` edits published
    /// before the first subscriber.
    ///
    /// # Errors
    ///
    /// Same as [`from_runtime`](Self::from_runtime).
    pub fn from_runtime_with_capacity(
        rt: &Arc<Runtime>,
        capacity: usize,
    ) -> Result<Self, IstmoError> {
        rt.check_declared(Self::PLUGIN_ID)?;
        Ok(Self {
            queue: rt.early_events().queue(SOFT_KEYBOARD_CHANNEL, capacity),
        })
    }

    /// Subscribe: the first subscriber drains the edits buffered so far.
    #[must_use]
    pub fn stream(&self) -> SoftKeyboardStream {
        SoftKeyboardStream {
            rx: self.queue.subscribe(),
        }
    }

    /// Publish an edit from Rust (tests, other hosts). The Android
    /// activity publishes through `Frame::EarlyEvent` on the same channel.
    pub fn publish(rt: &Runtime, edit: &SoftKeyboardEdit) {
        rt.publish_early_queue(
            SOFT_KEYBOARD_CHANNEL,
            DEFAULT_SOFT_KEYBOARD_CAPACITY,
            edit.encode(),
        );
    }
}

/// On-screen keyboard edits as they arrive.
pub struct SoftKeyboardStream {
    rx: Receiver<Vec<u8>>,
}

impl fmt::Debug for SoftKeyboardStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoftKeyboardStream")
            .field("buffered", &self.rx.len())
            .finish()
    }
}

impl SoftKeyboardStream {
    /// Block until the next edit.
    ///
    /// # Errors
    ///
    /// [`SoftKeyboardError::ChannelClosed`] once the queue is gone, or
    /// [`SoftKeyboardError::Malformed`] when the payload is not an edit.
    pub fn recv(&self) -> Result<SoftKeyboardEdit, SoftKeyboardError> {
        let bytes = self
            .rx
            .recv()
            .map_err(|_| SoftKeyboardError::ChannelClosed)?;
        Ok(SoftKeyboardEdit::decode(&bytes)?)
    }

    /// Async variant of [`recv`](Self::recv).
    ///
    /// # Errors
    ///
    /// Same as [`recv`](Self::recv).
    pub async fn recv_async(&self) -> Result<SoftKeyboardEdit, SoftKeyboardError> {
        let bytes = self
            .rx
            .recv_async()
            .await
            .map_err(|_| SoftKeyboardError::ChannelClosed)?;
        Ok(SoftKeyboardEdit::decode(&bytes)?)
    }

    /// Next buffered edit without blocking, `None` when nothing is
    /// buffered.
    #[must_use]
    pub fn try_recv(&self) -> Option<Result<SoftKeyboardEdit, SoftKeyboardError>> {
        self.rx
            .try_recv()
            .ok()
            .map(|bytes| SoftKeyboardEdit::decode(&bytes).map_err(SoftKeyboardError::from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(removed: u32, added: &str) -> Vec<u8> {
        let mut bytes = removed.to_le_bytes().to_vec();
        bytes.extend_from_slice(added.as_bytes());
        bytes
    }

    #[test]
    fn edits_decode_from_the_wire_layout() {
        assert_eq!(
            SoftKeyboardEdit::decode(&wire(0, "hola")),
            Ok(SoftKeyboardEdit::new(0, "hola"))
        );
        assert_eq!(
            SoftKeyboardEdit::decode(&wire(0x0102_0304, "")),
            Ok(SoftKeyboardEdit::new(0x0102_0304, ""))
        );
        let edit = SoftKeyboardEdit::new(3, "año\n");
        assert_eq!(SoftKeyboardEdit::decode(&edit.encode()), Ok(edit));
    }

    #[test]
    fn accents_and_emoji_stay_whole() {
        let edit = SoftKeyboardEdit::decode(&wire(0, "ñá€😀")).expect("valid edit");
        assert_eq!(edit.actions(), vec![KeyAction::Text("ñá€😀".into())]);
    }

    #[test]
    fn corrections_remove_then_type() {
        // "teh" corrected to "the " by the keyboard: three removed.
        let edit = SoftKeyboardEdit::decode(&wire(3, "the ")).expect("valid edit");
        assert_eq!(
            edit.actions(),
            vec![
                KeyAction::Backspace,
                KeyAction::Backspace,
                KeyAction::Backspace,
                KeyAction::Text("the ".into()),
            ]
        );
        assert_eq!(
            SoftKeyboardEdit::new(1, "").actions(),
            vec![KeyAction::Backspace]
        );
    }

    #[test]
    fn line_breaks_and_the_editor_action_are_enter() {
        assert_eq!(SoftKeyboardEdit::enter().actions(), vec![KeyAction::Enter]);
        assert_eq!(
            SoftKeyboardEdit::new(2, "la\nfin\n\n").actions(),
            vec![
                KeyAction::Backspace,
                KeyAction::Backspace,
                KeyAction::Text("la".into()),
                KeyAction::Enter,
                KeyAction::Text("fin".into()),
                KeyAction::Enter,
                KeyAction::Enter,
            ]
        );
    }

    #[test]
    fn empty_edits_are_no_actions() {
        let edit = SoftKeyboardEdit::decode(&wire(0, "")).expect("valid edit");
        assert!(edit.is_empty());
        assert_eq!(edit.actions(), Vec::new());
    }

    #[test]
    fn backspaces_are_bounded() {
        let actions = SoftKeyboardEdit::new(u32::MAX, "x").actions();
        assert_eq!(actions.len(), MAX_BACKSPACES as usize + 1);
        assert_eq!(actions.last(), Some(&KeyAction::Text("x".into())));
    }

    #[test]
    fn malformed_payloads_are_refused() {
        assert_eq!(SoftKeyboardEdit::decode(&[]), Err(MalformedEdit::Truncated));
        assert_eq!(
            SoftKeyboardEdit::decode(&[1, 0, 0]),
            Err(MalformedEdit::Truncated)
        );
        assert_eq!(
            SoftKeyboardEdit::decode(&[0, 0, 0, 0, 0xff]),
            Err(MalformedEdit::InvalidUtf8)
        );
        // A character cut in half is not text either.
        let mut cut = wire(0, "ñ");
        cut.pop();
        assert_eq!(
            SoftKeyboardEdit::decode(&cut),
            Err(MalformedEdit::InvalidUtf8)
        );
    }
}
