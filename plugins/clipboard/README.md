# istmo-clipboard

Clipboard text from Rust, for the
[istmo](https://github.com/SergioRibera/istmo) framework: read, write and
clear, plus **sensitive copies** that the platform keeps out of clipboard
history, cross-device sync and previews, with an optional clear after a
timeout that only removes the item if the clipboard still holds it.

| Platform | Backend | Sensitive copy | Timed clear |
| --- | --- | --- | --- |
| Android | `ClipboardManager` (`native/android/ClipboardBackendImpl.kt`) | `ClipDescription.EXTRA_IS_SENSITIVE` (API 24+) | main-thread timer, checked by a token in the clip's extras |
| iOS | `UIPasteboard.general` (`native/ios/ClipboardBackendImpl.swift`) | `localOnly` | the item's `expirationDate` |
| macOS | `DesktopClipboard` over `NSPasteboard` | `currentHostOnly` + `org.nspasteboard.ConcealedType` | change count |
| Windows | `DesktopClipboard` (arboard) | `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0`, `CanUploadToCloudClipboard = 0` | clipboard sequence number |
| Linux | `DesktopClipboard` (arboard: Wayland data-control, else X11) | `x-kde-passwordManagerHint = secret` | text comparison |

Android API 21 and iOS 14.0 are the plugin's `[min_versions]`.

## Install

```toml
[dependencies]
istmo-clipboard = "0.1.1-alpha.12"
```

## Usage

```rust,ignore
use std::time::Duration;
use istmo_clipboard::ClipboardClient;

let clipboard = ClipboardClient::from_runtime(&runtime)?;
clipboard.copy_plain("https://example.com").await?;
clipboard
    .copy_sensitive("aq-7K2M-…", Some(Duration::from_secs(60)))
    .await?;
let text: Option<String> = clipboard.read_text().await?;
```

The mobile backends are registered by the generated
`IstmoPluginRegistry`; desktop apps register
`ClipboardHost::new(DesktopClipboard::default())` themselves.

## What each platform guarantees

The flags are requests: the platform, and clipboard tools that choose to
read them, decide what to do with them.

* **Android 13+** masks sensitive content in the system copy preview;
  keyboards that honour the extra (Gboard) do not offer it as a
  suggestion. Android 7–12 carry the same extra by name, read only by
  keyboards that look for it; Android 5–6 have no clip extras.
  Android 10+ lets only the focused app read the clipboard, so
  `read_text` gives `None` in the background, and a timed clear whose
  deadline falls in the background is retried every 2 s for up to
  10 minutes. The timer lives in the app process.
* **iOS** keeps no clipboard history; `localOnly` keeps the item off
  Universal Clipboard. The system removes an expiring item on time even
  if the app is not running. Reading another app's content prompts on
  iOS 16+ unless it follows a paste action.
* **macOS**: `currentHostOnly` keeps the item off Universal Clipboard;
  clipboard managers that follow nspasteboard.org skip concealed items
  (and transient ones: timed copies also carry
  `org.nspasteboard.TransientType`).
* **Windows**: the three formats keep the item out of clipboard history
  (Win+V), Cloud Clipboard sync and monitors that honour them.
* **Linux**: only clipboard managers that honour the KDE hint (Klipper,
  CopyQ) skip the item. The app serves what it copies: the content goes
  away when the backend is dropped or the app exits, unless a manager
  kept a copy. Wayland needs a compositor with `ext-data-control-v1` or
  `wlr-data-control`; without it (GNOME at the time of writing) the
  backend uses X11 through Xwayland.
* **Desktop timed clear** runs on a background thread of the app; when
  the `DesktopClipboard` is dropped, a pending item the clipboard still
  holds is cleared at once.

Full guide: <https://sergioribera.rs/istmo/plugins/clipboard/>
