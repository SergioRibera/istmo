# istmo-haptics

Haptic feedback for [istmo](https://github.com/SergioRibera/istmo) apps:
impacts (light, medium, heavy, soft, rigid), selection changes and
notification feedback (success, warning, failure).

| Platform | Backend |
|---|---|
| Android | `View.performHapticFeedback` with the `HapticFeedbackConstants` of the API level; `Vibrator` / `VibrationEffect` fallback; honours the touch feedback setting |
| iOS | `UIImpactFeedbackGenerator`, `UISelectionFeedbackGenerator`, `UINotificationFeedbackGenerator`, with `prepare()` |
| macOS | `DesktopHaptics` over `NSHapticFeedbackManager` (Force Touch trackpads) |
| Linux, Windows, web | `DesktopHaptics` / `UnavailableHaptics`: `capabilities()` reports none, calls succeed and do nothing |

```toml
[dependencies]
istmo-haptics = "0.1.1-alpha.14"
```

```rust
use istmo_haptics::{HapticsClient, ImpactStyle, NotificationType};

let haptics = HapticsClient::from_runtime(&runtime)?;
haptics.impact(ImpactStyle::Medium).await?;
haptics.selection_changed().await?;
haptics.notify(NotificationType::Success).await?;
```

The generated `IstmoPluginRegistry` registers the Android and iOS
backends. Desktop apps register `DesktopHaptics`, web apps
`UnavailableHaptics`:

```rust
runtime.register_host(istmo_haptics::HapticsHost::new(istmo_haptics::DesktopHaptics));
```

Guide: <https://sergioribera.rs/istmo/plugins/haptics/>.
