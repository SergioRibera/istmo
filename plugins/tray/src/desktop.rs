//! Desktop backends, one per platform, and the run loop for apps whose
//! only UI is the tray.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "AppKit calls: target / action wiring and the menu item badge"
)]
mod macos;
#[cfg(target_os = "windows")]
#[allow(
    unsafe_code,
    reason = "Win32 calls: the notification area, popup menus and GDI bitmaps"
)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::start;
#[cfg(target_os = "macos")]
pub(crate) use macos::start;
#[cfg(target_os = "windows")]
pub(crate) use windows::start;

/// Runs the tray until [`quit`] is called, for apps whose only UI is the
/// tray. Apps with their own event loop (winit, eframe, GTK) do not call
/// it: the tray runs beside that loop.
///
/// On macOS it runs the application's main run loop as a menu bar app
/// (no Dock icon); it must be called on the main thread. On Linux and
/// Windows the tray has threads of its own and this only waits.
///
/// # Panics
///
/// On macOS, when called off the main thread.
pub fn run_event_loop() {
    #[cfg(target_os = "macos")]
    macos::run_event_loop();
    #[cfg(not(target_os = "macos"))]
    {
        let mut stopped = crate::engine::lock(&waiter::STOP.0);
        while !*stopped {
            stopped = waiter::STOP
                .1
                .wait(stopped)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *stopped = false;
    }
}

/// Makes [`run_event_loop`] return. Callable from any thread, also from
/// an event handler.
pub fn quit() {
    #[cfg(target_os = "macos")]
    macos::quit();
    #[cfg(not(target_os = "macos"))]
    {
        *crate::engine::lock(&waiter::STOP.0) = true;
        waiter::STOP.1.notify_all();
    }
}

#[cfg(not(target_os = "macos"))]
mod waiter {
    use std::sync::{Condvar, Mutex};

    /// Set by `quit`, cleared by the `run_event_loop` it wakes.
    pub(super) static STOP: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
}
