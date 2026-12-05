# istmo-tray

Tray icons for Linux, Windows and macOS, with menus named by your own
types.

```rust
use istmo_tray::{Icon, Menu, Tray};

#[derive(Clone, PartialEq, Eq, Hash)]
enum Action {
    Sync,
    Pause,
    Quit,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tray = Tray::builder()
        .icon(Icon::svg(include_bytes!("icon.svg"))?.template())
        .tooltip("Uploader")
        .menu(
            Menu::new()
                .item(Action::Sync, "Sync now")
                .check(Action::Pause, "Pause uploads", false)
                .separator()
                .item(Action::Quit, "&Quit")
                .shortcut("CmdOrCtrl+Q"),
        )
        .on_menu(|action, tray| match action {
            Action::Sync => {
                let _ = tray.edit(|e| {
                    e.label(&Action::Sync, "Syncing...").enabled(&Action::Sync, false);
                });
            }
            Action::Pause => println!("paused: {:?}", tray.check_state(&Action::Pause)),
            Action::Quit => istmo_tray::quit(),
        })
        .build()?;

    istmo_tray::run_event_loop();
    drop(tray);
    Ok(())
}
```

The menu hands back `Action::Sync`, not an id you have to look up. The
compiler checks the menu as you build it: `build` exists once there is
an icon, and a shortcut on a separator does not compile.

## Platforms

| | Backend |
| --- | --- |
| Linux | `StatusNotifierItem` and `com.canonical.dbusmenu` over D-Bus. KDE Plasma, waybar, xfce4-panel, GNOME with the AppIndicator extension. No GTK, no libappindicator. |
| Windows | The notification area (`Shell_NotifyIconW`, version 4), per-monitor DPI. |
| macOS | The menu bar (`NSStatusItem`, `NSMenu`). |
| Web | The tab's favicon, so the same code builds for wasm. |

Item kinds a platform lacks are emulated (radio items on macOS, mixed
checks on Windows). Properties it cannot show are ignored rather than
refused, so one menu works everywhere; `istmo_tray::capabilities()`
says which is which.

## Install

```toml
[dependencies]
istmo-tray = "0.1.1-alpha.10"
```

| Feature | Default | |
| --- | --- | --- |
| `svg` | yes | SVG icons, rasterised at the size each tray host asks for |
| `jpeg` | yes | JPEG icons. PNG is always supported. |
| `istmo` | no | The same tray as a plugin of the [istmo](https://github.com/SergioRibera/istmo) bus |

## Menus

Set the whole menu whenever your state changes. Items that kept their
place go to the platform as property changes, and a menu that is open
updates in place where the platform allows it.

```rust
tray.set_menu(
    Menu::new()
        .each(&recent, |m, file| m.item(Action::Open(file.id), &file.name))
        .when(!recent.is_empty(), |m| m.separator())
        .submenu("Theme", |m| {
            m.radio(Action::Light, "Light", theme == Theme::Light)
                .radio(Action::Dark, "Dark", theme == Theme::Dark)
        }),
)?;
```

Or change single items, all at once or not at all:

```rust
tray.edit(|e| {
    e.label(&Action::Sync, "Synced").badge(&Action::Sync, "3");
})?;
```

Checks toggle and radio items select themselves before the click reaches
you; `.manual()` leaves the state to you. To render a menu straight from
your own state without building one first, implement `MenuSource`: its
entries borrow from your data.

## Icons and animations

```rust
let idle = Icon::png(std::fs::read("idle.png")?)?;
let spinner = Animation::uniform(frames, Duration::from_millis(80));

tray.set_icon(&idle)?;
tray.set_icon(spinner)?;
```

An `Icon` is decoded when you make it. Swapping icons later costs a
pointer copy, and animations run on the crate's own timer. Changes
faster than the platform can draw collapse to the latest one.

## Events

Handlers on the builder (`on_menu`, `on_click`, `on_event`) run on a
thread of the tray's own. If you prefer a loop:

```rust
for event in tray.events() {
    match event {
        Event::Item(Action::Quit) => break,
        Event::Check(Action::Pause, state) => pause(state == CheckState::On),
        Event::Click(pointer) => show_window_near(pointer.anchor),
        _ => {}
    }
}
```

`events()` also has `try_recv` and `recv_async`, which works on any
executor.

## Running

An app whose only UI is the tray calls `istmo_tray::run_event_loop()`
from `main` and `istmo_tray::quit()` to leave. On macOS this runs the
application's main loop (call it on the main thread); on Linux and
Windows it only waits. Apps with their own event loop (winit, eframe,
GTK) skip it.

`cargo run -p istmo-tray --example demo` shows a live clock in the
menu, the clock as the title, and static, animated and swapped icons.

## With istmo

With the `istmo` feature, `istmo_tray::plugin` exposes the tray as the
`istmo.tray` plugin for apps that call it through an istmo runtime.
Both sides share one tray engine per process. See the
[guide](https://sergioribera.rs/istmo/plugins/tray/).

## License

MIT or Apache-2.0, at your option.
