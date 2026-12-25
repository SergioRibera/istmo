# istmo-opener

Open URLs with the system from Rust, for the
[istmo](https://github.com/SergioRibera/istmo) framework: the browser
for `https:`, the mail app for `mailto:`, the dialer for `tel:`, maps
for `geo:`.

| Platform | Backend |
| --- | --- |
| Android | `ACTION_VIEW` intent in `CATEGORY_BROWSABLE` (`native/android/OpenerBackendImpl.kt`) |
| iOS | `UIApplication.shared.open` (`native/ios/OpenerBackendImpl.swift`) |
| Linux | `DesktopOpener`: the desktop portal (`org.freedesktop.portal.OpenURI`), else `xdg-open` |
| macOS, Windows | `DesktopOpener`: `open` or `rundll32 url.dll,FileProtocolHandler`, no shell |

Android API 21 and iOS 14.0 are the plugin's `[min_versions]`, checked by
the app's `build.rs`; neither needs anything newer than the runtime.

## Install

```toml
[dependencies]
istmo-opener = "0.1.1-alpha.14"
```

## Usage

```rust,ignore
use istmo_opener::{OpenerClient, SchemePolicy};

let opener = OpenerClient::from_runtime(&runtime)?;
opener
    .open_checked("https://example.com".into(), &SchemePolicy::default())
    .await?;
```

## Scheme allow-list

Every backend only opens `http`, `https`, `mailto`, `tel`, `sms` and
`geo` by default and fails anything else with
`OpenError::SchemeNotAllowed`. Widen or narrow it per backend:

* Rust callers: `SchemePolicy::default().allow("file")` with
  `OpenerClient::open_checked`.
* Desktop: `DesktopOpener::with_policy(policy)`.
* Android: `OpenerBackendImpl(context, allowedSchemes = setOf(...))`.
* iOS: `OpenerBackendImpl(allowedSchemes: [...])`.

The mobile backends are registered by the generated
`IstmoPluginRegistry`; desktop apps register
`OpenerHost::new(DesktopOpener::default())` themselves.

## Bringing the browser to the front (Wayland)

A Wayland compositor only gives the focus to a window whose launcher
passes an activation token, asked for by the window that has the focus;
without one the page opens behind, in a window marked urgent. Ask for it
on the thread of the window's event loop, then open:

```rust,ignore
use istmo_opener::{ActivationToken, DesktopOpener};

let token = ActivationToken::for_window(&window); // `None` off Wayland
DesktopOpener::default().open_activated("https://example.com", token)?;
```

An opener registered as a host asks by itself with
`DesktopOpener::with_activation(ActivationSource::new(ask))`, where `ask`
reaches the window's thread and answers its token; `istmo-web-auth`'s
`DesktopWebAuth::with_activation` takes the same source.

`window` is anything with raw-window-handle's `HasWindowHandle` and
`HasDisplayHandle` (a winit window).

## System settings pages

`open_settings(SettingsPage)` opens a page of the system settings that
has no URL an app may open, falling back to the closest page the device
has, and answers the page it opened; `has_settings` tells whether the
page itself exists (Xiaomi autostart only on Xiaomi, Redmi and POCO).

| `SettingsPage` | Android | iOS |
| --- | --- | --- |
| `App` | app details (battery, permissions) | the app's page in Settings |
| `AppNotifications` | 8+ app notification settings, else `App` | 16+ notification settings, else `App` |
| `Vpn` | VPN settings (always-on, lockdown) | `Unsupported` |
| `BatteryOptimization` | 6+ battery optimization list, else `App` | `Unsupported` |
| `VendorAutostart` | Xiaomi Security app's "Autostart", else `App` | `Unsupported` |

Desktop answers `OpenError::Unsupported`. The plugin's Android manifest
declares the `<queries>` `has_settings` needs on Android 11+.

```rust,ignore
if opener.has_settings(SettingsPage::VendorAutostart).await? {
    opener.open_settings(SettingsPage::VendorAutostart).await?;
}
```

Full guide: <https://sergioribera.rs/istmo/plugins/opener/>
