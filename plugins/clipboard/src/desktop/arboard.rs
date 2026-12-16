//! Linux and Windows through arboard.
//!
//! Linux: Wayland data-control when the compositor offers it, X11
//! otherwise. Sensitive copies add the `x-kde-passwordManagerHint`
//! MIME type with the value `secret`, which clipboard managers that
//! honour it (Klipper, `CopyQ`, …) do not record.
//!
//! Windows: sensitive copies add the `ExcludeClipboardContentFromMonitorProcessing`
//! format and the `CanIncludeInClipboardHistory` /
//! `CanUploadToCloudClipboard` formats set to `0`, which keep the item
//! out of clipboard history (Win+V), Cloud Clipboard sync and clipboard
//! monitors that honour them.

use arboard::Error;
#[cfg(target_os = "linux")]
use arboard::SetExtLinux as _;
#[cfg(target_os = "windows")]
use arboard::SetExtWindows as _;

use crate::{ClipboardError, CopyText, Sensitivity};

/// What identifies our copy on the clipboard later. Windows: the
/// clipboard sequence number right after the copy. Linux: the text, as
/// neither protocol tells a client that its selection was replaced by
/// identical content.
#[cfg(target_os = "linux")]
pub(super) type Mark = String;
#[cfg(target_os = "windows")]
pub(super) type Mark = Option<std::num::NonZeroU32>;

pub(super) struct System {
    clipboard: arboard::Clipboard,
}

fn backend(err: &Error) -> ClipboardError {
    match err {
        Error::ClipboardNotSupported => ClipboardError::Unavailable,
        other => ClipboardError::Backend(other.to_string()),
    }
}

impl System {
    pub(super) fn open() -> Result<Self, ClipboardError> {
        arboard::Clipboard::new()
            .map(|clipboard| Self { clipboard })
            .map_err(|err| {
                tracing::debug!(target: "istmo.clipboard", %err, "no clipboard");
                ClipboardError::Unavailable
            })
    }

    pub(super) fn read_text(&mut self) -> Result<Option<String>, ClipboardError> {
        match self.clipboard.get_text() {
            Ok(text) => Ok(Some(text)),
            // Empty, or holding something that is not text.
            Err(Error::ContentNotAvailable | Error::ConversionFailure) => Ok(None),
            Err(err) => Err(backend(&err)),
        }
    }

    pub(super) fn copy_text(&mut self, item: &CopyText) -> Result<Mark, ClipboardError> {
        let set = self.clipboard.set();
        let set = match item.sensitivity {
            Sensitivity::Normal => set,
            #[cfg(target_os = "linux")]
            Sensitivity::Sensitive => set.exclude_from_history(),
            #[cfg(target_os = "windows")]
            Sensitivity::Sensitive => set
                .exclude_from_monitoring()
                .exclude_from_history()
                .exclude_from_cloud(),
        };
        set.text(item.text.as_str()).map_err(|err| backend(&err))?;
        #[cfg(target_os = "linux")]
        let mark = item.text.clone();
        #[cfg(target_os = "windows")]
        let mark = clipboard_win::raw::seq_num();
        Ok(mark)
    }

    #[cfg_attr(
        target_os = "windows",
        expect(
            clippy::unused_self,
            clippy::needless_pass_by_ref_mut,
            clippy::trivially_copy_pass_by_ref,
            reason = "shares the signature of the Linux check, which reads the clipboard"
        )
    )]
    pub(super) fn holds(&mut self, mark: &Mark) -> bool {
        #[cfg(target_os = "linux")]
        let held = matches!(self.read_text(), Ok(Some(text)) if text == *mark);
        // No sequence number means the window station hides it from
        // this process: nothing to compare, leave the clipboard alone.
        #[cfg(target_os = "windows")]
        let held = mark.is_some() && clipboard_win::raw::seq_num() == *mark;
        held
    }

    pub(super) fn clear(&mut self) -> Result<(), ClipboardError> {
        self.clipboard.clear().map_err(|err| backend(&err))
    }
}
