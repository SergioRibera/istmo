# istmo-back

System back navigation for [istmo](https://github.com/SergioRibera/istmo)
apps: Android's back button and back gesture, with predictive back
progress, delivered to a Rust UI only while it can go back.

| Platform | Backend |
|---|---|
| Android | `OnBackPressedCallback` on a `ComponentActivity` (GameActivity), else the platform `OnBackInvokedDispatcher` (API 33+); progress on API 34+; the plugin opts the app into predictive back |
| iOS | no system back: reports none, the event stream ends at once |
| Desktop, web | `NoSystemBack`: same; map Escape, mouse back, `Alt+Left` / `Cmd+[` to the app's back action |

```toml
[dependencies]
istmo-back = "0.1.1-alpha.14"
```

```rust
use istmo::StreamItem;
use istmo_back::{BackEvent, BackNavigationClient};

let back = BackNavigationClient::from_runtime(&runtime)?;
let events = back.events()?;
back.set_enabled(ui.can_go_back()).await?;
while let Ok(StreamItem::Event(event)) = events.recv_async().await {
    if event == BackEvent::Invoked && !ui.go_back() {
        back.default_back().await?;
    }
}
```

Guide: <https://sergioribera.rs/istmo/plugins/back/>.
