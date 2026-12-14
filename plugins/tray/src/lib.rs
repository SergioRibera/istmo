//! Tray icons with menus for Linux, Windows and macOS (and the favicon on
//! the web), from plain Rust.
//!
//! ```no_run
//! use istmo_tray::{Event, Icon, Menu, Tray};
//!
//! #[derive(Clone, PartialEq, Eq, Hash)]
//! enum Act {
//!     Pause,
//!     Quit,
//! }
//!
//! let tray = Tray::builder()
//!     .icon(Icon::png(std::fs::read("icon.png")?)?)
//!     .tooltip("Uploader")
//!     .menu(
//!         Menu::new()
//!             .check(Act::Pause, "Pause uploads", false)
//!             .separator()
//!             .item(Act::Quit, "&Quit")
//!             .shortcut("CmdOrCtrl+Q"),
//!     )
//!     .on_menu(|action, _tray| {
//!         if *action == Act::Quit {
//!             istmo_tray::quit();
//!         }
//!     })
//!     .build()?;
//!
//! istmo_tray::run_event_loop();
//! # drop(tray);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! * Menu items are named by the app's own action type; clicks come
//!   back as [`Event`]s carrying it.
//! * A [`Menu`] can be set again whole: items that kept their place are
//!   sent as property changes, and menus that are open update in place
//!   where the platform allows. [`edit`](TrayHandle::edit) changes
//!   single items; a [`MenuSource`] renders the menu straight from app
//!   state.
//! * Icons are decoded once ([`Icon`]); [`Animation`]s run on the
//!   crate's own timer.
//! * Item kinds a platform lacks are emulated (radio items on macOS,
//!   mixed checks on Windows), and properties it cannot show are
//!   ignored rather than refused, so one menu works everywhere.
//!   [`capabilities`] tells which is which.
//!
//! | Platform | Backend |
//! | --- | --- |
//! | Linux | `StatusNotifierItem` + `com.canonical.dbusmenu` over D-Bus (KDE Plasma, waybar, xfce4-panel, GNOME with the `AppIndicator` extension) |
//! | Windows | The notification area (`Shell_NotifyIconW`) |
//! | macOS | The menu bar (`NSStatusItem`) |
//! | Web | The tab's favicon: only the icon |
//! | Others | Building a tray fails with [`TrayError::Unsupported`] |
//!
//! A tray-only app calls [`run_event_loop`] from `main`; on macOS that
//! runs the application's main loop. An app with its own event loop
//! (winit, eframe, GTK) does not need it.
//!
//! The `istmo` feature adds the `plugin` module: the same tray as an
//! [istmo](https://github.com/SergioRibera/istmo) plugin.

#![doc(html_root_url = "https://docs.rs/istmo-tray")]

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(crate)` marks crate-internal items; plain `pub` in private modules trips `unreachable_pub`"
)]
mod desktop;
#[cfg_attr(
    not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
    allow(
        dead_code,
        reason = "the favicon backend uses only the icon half of the engine; targets without a tray use none of it"
    )
)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(crate)` marks crate-internal items; plain `pub` in private modules trips `unreachable_pub`"
)]
mod engine;
mod event;
mod icon;
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
    allow(dead_code, reason = "only the desktop backends rasterise icons")
)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(crate)` marks crate-internal items; plain `pub` in private modules trips `unreachable_pub`"
)]
mod image;
pub mod menu;
#[cfg(feature = "istmo")]
#[cfg_attr(
    not(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos",
        target_arch = "wasm32"
    )),
    allow(
        dead_code,
        unused_macros,
        reason = "the plugin's host adapter only runs where a tray backend exists"
    )
)]
pub mod plugin;
mod tray;
mod types;
#[cfg(target_arch = "wasm32")]
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(crate)` marks crate-internal items; plain `pub` in private modules trips `unreachable_pub`"
)]
mod web;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use desktop::{quit, run_event_loop};
pub use event::{Event, Events};
pub use icon::{Animation, Icon, TrayIcon};
pub use istmo_menu::{self, CheckState, Modifiers, Shortcut};
pub use menu::{Action, Entry, EntryKind, Menu, MenuSource};
pub use tray::{Edit, NoIcon, Tray, TrayBuilder, TrayHandle, capabilities};
pub use types::*;

/// The backend for the target.
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(crate)` marks crate-internal items; plain `pub` in private modules trips `unreachable_pub`"
)]
mod platform {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    pub(super) use crate::desktop::start;
    #[cfg(target_arch = "wasm32")]
    pub(super) use crate::web::start;

    /// No tray on this target.
    #[cfg(not(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos",
        target_arch = "wasm32"
    )))]
    pub(super) fn start(
        _shared: &std::sync::Arc<crate::engine::Shared>,
    ) -> Result<std::sync::Arc<dyn crate::engine::Backend>, crate::TrayError> {
        Err(crate::TrayError::Unsupported(crate::Feature::Tray))
    }
}
