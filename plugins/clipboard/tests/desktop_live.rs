//! `DesktopClipboard` against a real clipboard.
//!
//! These tests replace the clipboard's content, so they only run when
//! `ISTMO_CLIPBOARD_LIVE=1` is set; `tests/live/run.sh` sets it inside a
//! throwaway X11 (Xvfb) or Wayland (headless sway) session, so the
//! developer's own clipboard is never touched. `ISTMO_CLIPBOARD_PASTE`
//! names a command that prints the clipboard as another client sees it
//! (`xclip -selection clipboard -o` / `wl-paste -n`), and
//! `ISTMO_CLIPBOARD_TYPES` one that lists the offered types
//! (`xclip -selection clipboard -t TARGETS -o` / `wl-paste -l`);
//! `ISTMO_CLIPBOARD_COPY` one that copies its stdin as another app.
#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::Duration;

use istmo_clipboard::{Clipboard, CopyText, DesktopClipboard};
use pollster::block_on;

/// Every test shares the one system clipboard.
static SERIAL: Mutex<()> = Mutex::new(());

fn live() -> bool {
    std::env::var_os("ISTMO_CLIPBOARD_LIVE").is_some_and(|v| v == "1")
}

/// Run the command named by `var` (split on whitespace), feeding `input`.
fn external(var: &str, input: Option<&str>) -> Option<String> {
    let line = std::env::var(var).ok()?;
    let mut parts = line.split_whitespace();
    let mut cmd = Command::new(parts.next()?);
    cmd.args(parts)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if input.is_some() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap_or_else(|e| panic!("{var}: {e}"));
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        // Copy tools fork a server and exit; give it time to own the selection.
        child.wait().unwrap();
        sleep(Duration::from_millis(300));
        return Some(String::new());
    }
    let out = child.wait_with_output().unwrap();
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn other_app_sees() -> Option<String> {
    external("ISTMO_CLIPBOARD_PASTE", None)
}

#[test]
fn copy_then_read_back() {
    if !live() {
        return;
    }
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard = DesktopClipboard::default();
    block_on(clipboard.copy_text(CopyText::plain("istmo plain ñ"))).unwrap();
    assert_eq!(
        block_on(clipboard.read_text()).unwrap().as_deref(),
        Some("istmo plain ñ")
    );
    if let Some(seen) = other_app_sees() {
        assert_eq!(seen.trim_end_matches('\n'), "istmo plain ñ");
    }
    block_on(clipboard.clear()).unwrap();
    assert_eq!(block_on(clipboard.read_text()).unwrap(), None);
}

#[test]
fn sensitive_copy_offers_the_secret_hint() {
    if !live() {
        return;
    }
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard = DesktopClipboard::default();
    block_on(clipboard.copy_text(CopyText::sensitive("hunter2"))).unwrap();
    assert_eq!(
        block_on(clipboard.read_text()).unwrap().as_deref(),
        Some("hunter2")
    );
    if let Some(types) = external("ISTMO_CLIPBOARD_TYPES", None) {
        assert!(
            types
                .lines()
                .any(|t| t.trim() == "x-kde-passwordManagerHint"),
            "offered types: {types:?}"
        );
    }
    block_on(clipboard.copy_text(CopyText::plain("not secret"))).unwrap();
    if let Some(types) = external("ISTMO_CLIPBOARD_TYPES", None) {
        assert!(
            !types
                .lines()
                .any(|t| t.trim() == "x-kde-passwordManagerHint"),
            "offered types: {types:?}"
        );
    }
}

#[test]
fn timed_clear_removes_our_copy() {
    if !live() {
        return;
    }
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard = DesktopClipboard::default();
    block_on(
        clipboard.copy_text(
            CopyText::sensitive("one-time 123456").clear_after(Duration::from_millis(400)),
        ),
    )
    .unwrap();
    assert_eq!(
        block_on(clipboard.read_text()).unwrap().as_deref(),
        Some("one-time 123456")
    );
    sleep(Duration::from_millis(1200));
    assert_eq!(block_on(clipboard.read_text()).unwrap(), None);
}

#[test]
fn timed_clear_leaves_a_newer_copy_of_ours_alone() {
    if !live() {
        return;
    }
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard = DesktopClipboard::default();
    block_on(
        clipboard.copy_text(CopyText::sensitive("old").clear_after(Duration::from_millis(400))),
    )
    .unwrap();
    block_on(clipboard.copy_text(CopyText::plain("newer"))).unwrap();
    sleep(Duration::from_millis(1200));
    assert_eq!(
        block_on(clipboard.read_text()).unwrap().as_deref(),
        Some("newer")
    );
}

#[test]
fn timed_clear_leaves_another_apps_copy_alone() {
    if !live() || std::env::var_os("ISTMO_CLIPBOARD_COPY").is_none() {
        return;
    }
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard = DesktopClipboard::default();
    block_on(
        clipboard.copy_text(CopyText::sensitive("ours").clear_after(Duration::from_millis(800))),
    )
    .unwrap();
    external("ISTMO_CLIPBOARD_COPY", Some("theirs"));
    sleep(Duration::from_millis(1500));
    assert_eq!(
        block_on(clipboard.read_text()).unwrap().as_deref(),
        Some("theirs")
    );
}

#[test]
fn dropping_the_backend_clears_a_pending_copy() {
    if !live() {
        return;
    }
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard = DesktopClipboard::default();
    block_on(clipboard.copy_text(CopyText::sensitive("bye").clear_after(Duration::from_secs(60))))
        .unwrap();
    drop(clipboard);
    let reader = DesktopClipboard::default();
    assert_eq!(block_on(reader.read_text()).unwrap(), None);
}
