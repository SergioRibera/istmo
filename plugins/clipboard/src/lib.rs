//! Clipboard text for [`istmo`](https://docs.rs/istmo), with sensitive
//! copies.
//!
//! [`Clipboard`] reads, writes and clears the system clipboard's text.
//! A [`CopyText`] can be marked [`Sensitivity::Sensitive`] (a password,
//! a one-time code, an invite secret): each platform is told to keep it
//! out of clipboard history, cross-device sync and content previews as
//! far as it allows. It can also carry a timeout after which the item is
//! cleared, but only if the clipboard still holds that item: anything
//! the user copied since is left alone.
//!
//! * Android — `ClipboardManager`; sensitive items carry
//!   `ClipDescription.EXTRA_IS_SENSITIVE`.
//! * iOS — `UIPasteboard`; sensitive items are `localOnly`, and the
//!   timeout is the item's `expirationDate`.
//! * macOS — [`DesktopClipboard`] over `NSPasteboard`; sensitive items
//!   carry `org.nspasteboard.ConcealedType` and stay on this Mac.
//! * Windows — [`DesktopClipboard`]; sensitive items carry the
//!   `ExcludeClipboardContentFromMonitorProcessing`,
//!   `CanIncludeInClipboardHistory = 0` and `CanUploadToCloudClipboard = 0`
//!   formats.
//! * Linux — [`DesktopClipboard`] over the Wayland data-control protocols,
//!   falling back to X11; sensitive items carry the
//!   `x-kde-passwordManagerHint = secret` MIME type.
//!
//! What each platform guarantees is in the crate's README and the istmo
//! guide. The generated `IstmoPluginRegistry` registers both mobile
//! backends; desktop apps register [`DesktopClipboard`] themselves.

#![doc(html_root_url = "https://docs.rs/istmo-clipboard")]

use std::fmt;
use std::time::Duration;

use istmo_macros::{message, plugin};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use desktop::DesktopClipboard;

/// Wire identifier for the clipboard plugin.
pub const CLIPBOARD_PLUGIN_ID: &str = "istmo.clipboard";

/// How the system should treat a copied item.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Sensitivity {
    /// Ordinary content: history, sync and previews as the user set them.
    #[default]
    Normal,
    /// Secret content: kept out of clipboard history, cross-device sync
    /// and content previews where the platform allows it.
    Sensitive,
}

/// Text to put on the clipboard.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq)]
pub struct CopyText {
    /// The text itself.
    pub text: String,
    /// Whether the text is secret.
    pub sensitivity: Sensitivity,
    /// Clear the clipboard this many milliseconds after the copy, if it
    /// still holds this item then. `None` keeps it until something else
    /// replaces it.
    pub clear_after_ms: Option<u64>,
}

impl CopyText {
    /// Ordinary text, kept until replaced.
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            sensitivity: Sensitivity::Normal,
            clear_after_ms: None,
        }
    }

    /// Secret text, kept until replaced; add a timeout with
    /// [`clear_after`](Self::clear_after).
    #[must_use]
    pub fn sensitive(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            sensitivity: Sensitivity::Sensitive,
            clear_after_ms: None,
        }
    }

    /// Clear the clipboard `after` the copy if it still holds this item.
    /// Durations beyond `u64::MAX` milliseconds saturate.
    #[must_use]
    pub fn clear_after(mut self, after: Duration) -> Self {
        self.clear_after_ms = Some(u64::try_from(after.as_millis()).unwrap_or(u64::MAX));
        self
    }

    /// The timeout of [`clear_after_ms`](Self::clear_after_ms).
    #[must_use]
    pub fn clear_after_duration(&self) -> Option<Duration> {
        self.clear_after_ms.map(Duration::from_millis)
    }
}

// Manual: the derived `Debug` would print the text, and copies are often
// secrets that must not reach logs.
impl fmt::Debug for CopyText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("CopyText");
        match self.sensitivity {
            Sensitivity::Normal => debug.field("text", &self.text),
            Sensitivity::Sensitive => debug.field("text", &"<redacted>"),
        };
        debug
            .field("sensitivity", &self.sensitivity)
            .field("clear_after_ms", &self.clear_after_ms)
            .finish()
    }
}

/// Why a clipboard call failed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClipboardError {
    /// No clipboard is reachable: no display server (a headless session),
    /// or a platform without one.
    Unavailable,
    /// Any other platform failure, with its message.
    Backend(String),
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("no clipboard is available"),
            Self::Backend(msg) => write!(f, "clipboard backend error: {msg}"),
        }
    }
}

impl std::error::Error for ClipboardError {}

/// Recover the typed error from a failed [`ClipboardClient`] call.
impl From<istmo_core::IstmoError> for ClipboardError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| Self::Backend(format!("decode plugin error payload: {e}")),
                    |(err, _)| err,
                )
            }
            other => Self::Backend(other.to_string()),
        }
    }
}

/// The plugin trait.
#[plugin(name = "istmo.clipboard", crate = "::istmo_core")]
pub trait Clipboard {
    /// The clipboard's text, or `None` when it holds no text.
    ///
    /// Reading may be refused silently, which also gives `None`: Android
    /// 10+ only lets the focused app (or the default keyboard) read, and
    /// iOS 16+ asks the user unless the read follows a paste action.
    // Desktop backends talk to the display server synchronously.
    #[istmo_macros::blocking]
    async fn read_text(&self) -> Result<Option<String>, ClipboardError>;

    /// Replace the clipboard's content with `item`.
    #[istmo_macros::blocking]
    async fn copy_text(&self, item: CopyText) -> Result<(), ClipboardError>;

    /// Empty the clipboard, whoever put the content there, and cancel a
    /// pending timed clear.
    #[istmo_macros::blocking]
    async fn clear(&self) -> Result<(), ClipboardError>;
}

impl ClipboardClient {
    /// Copy ordinary text.
    pub async fn copy_plain(&self, text: impl Into<String>) -> Result<(), ClipboardError> {
        self.copy_text(CopyText::plain(text))
            .await
            .map_err(ClipboardError::from)
    }

    /// Copy secret text, cleared after `clear_after` (if given) when the
    /// clipboard still holds it.
    pub async fn copy_sensitive(
        &self,
        text: impl Into<String>,
        clear_after: Option<Duration>,
    ) -> Result<(), ClipboardError> {
        let item = CopyText::sensitive(text);
        let item = match clear_after {
            Some(after) => item.clear_after(after),
            None => item,
        };
        self.copy_text(item).await.map_err(ClipboardError::from)
    }
}
