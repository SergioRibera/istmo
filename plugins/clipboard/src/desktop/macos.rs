//! macOS through the general `NSPasteboard`.
//!
//! Sensitive copies are prepared with `currentHostOnly`, so Universal
//! Clipboard does not hand them to the user's other devices, and carry
//! the `org.nspasteboard.ConcealedType` type that clipboard managers
//! following <http://nspasteboard.org> treat as a password (not stored,
//! not shown). A copy with a timeout also carries
//! `org.nspasteboard.TransientType`, which tells those managers not to
//! record it at all.
//!
//! `NSPasteboard` objects are not `Send`, so every call looks the general
//! pasteboard up again (a cheap singleton lookup) instead of keeping it.
#![expect(
    clippy::unused_self,
    clippy::needless_pass_by_ref_mut,
    clippy::trivially_copy_pass_by_ref,
    clippy::missing_const_for_fn,
    reason = "shares the signatures of the other platforms' clipboards, which keep a connection"
)]

use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions};
use objc2_foundation::NSString;

use crate::{ClipboardError, CopyText, Sensitivity};

/// The pasteboard's change count right after our copy.
pub(super) type Mark = isize;

/// `NSPasteboardTypeString`.
const PLAIN_TEXT: &str = "public.utf8-plain-text";
const CONCEALED: &str = "org.nspasteboard.ConcealedType";
const TRANSIENT: &str = "org.nspasteboard.TransientType";

pub(super) struct System;

impl System {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "shares the fallible signature of the other platforms' clipboards"
    )]
    pub(super) fn open() -> Result<Self, ClipboardError> {
        Ok(Self)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "shares the fallible signature of the other platforms' clipboards"
    )]
    pub(super) fn read_text(&mut self) -> Result<Option<String>, ClipboardError> {
        Ok(NSPasteboard::generalPasteboard()
            .stringForType(&NSString::from_str(PLAIN_TEXT))
            .map(|text| text.to_string()))
    }

    pub(super) fn copy_text(&mut self, item: &CopyText) -> Result<Mark, ClipboardError> {
        let pasteboard = NSPasteboard::generalPasteboard();
        match item.sensitivity {
            Sensitivity::Normal => {
                pasteboard.clearContents();
            }
            Sensitivity::Sensitive => {
                pasteboard
                    .prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
            }
        }
        if !pasteboard.setString_forType(
            &NSString::from_str(&item.text),
            &NSString::from_str(PLAIN_TEXT),
        ) {
            return Err(ClipboardError::Backend(
                "the pasteboard refused the text".into(),
            ));
        }
        let mut markers = Vec::new();
        if item.sensitivity == Sensitivity::Sensitive {
            markers.push(CONCEALED);
        }
        if item.clear_after_ms.is_some() {
            markers.push(TRANSIENT);
        }
        for marker in markers {
            // The type's presence is the signal; its value is empty.
            if !pasteboard.setString_forType(&NSString::new(), &NSString::from_str(marker)) {
                pasteboard.clearContents();
                return Err(ClipboardError::Backend(format!(
                    "the pasteboard refused the {marker} marker"
                )));
            }
        }
        Ok(pasteboard.changeCount())
    }

    pub(super) fn holds(&mut self, mark: &Mark) -> bool {
        NSPasteboard::generalPasteboard().changeCount() == *mark
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "shares the fallible signature of the other platforms' clipboards"
    )]
    pub(super) fn clear(&mut self) -> Result<(), ClipboardError> {
        NSPasteboard::generalPasteboard().clearContents();
        Ok(())
    }
}
