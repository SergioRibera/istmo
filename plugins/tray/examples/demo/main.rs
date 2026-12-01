//! A tray-only app: a clock in the menu, the clock as the title on
//! demand, and three icon modes (static, animated, swapped every second).
//!
//! `cargo run -p istmo-tray --example demo`; quit from the menu.

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[expect(
    clippy::redundant_pub_crate,
    reason = "`pub(super)` marks the entry point; plain `pub` in a private module trips `unreachable_pub`"
)]
mod app;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    app::run()
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn main() {
    eprintln!("the demo runs on Linux, Windows and macOS");
}
