use std::path::Path;
use std::sync::Arc;

use istmo_core::Runtime;
use istmo_plugins::{
    DEFAULT_SOFT_KEYBOARD_CAPACITY, KeyAction, MalformedEdit, SOFT_KEYBOARD_CHANNEL, SoftKeyboard,
    SoftKeyboardEdit, SoftKeyboardError,
};

/// What `IstmoSoftKeyboard.encode` writes (little-endian count, UTF-8).
fn wire(removed: u32, added: &str) -> Vec<u8> {
    let mut bytes = removed.to_le_bytes().to_vec();
    bytes.extend_from_slice(added.as_bytes());
    bytes
}

fn publish(rt: &Arc<Runtime>, bytes: Vec<u8>) {
    rt.publish_early_queue(SOFT_KEYBOARD_CHANNEL, DEFAULT_SOFT_KEYBOARD_CAPACITY, bytes);
}

#[test]
fn edits_typed_before_the_first_subscriber_are_drained_in_order() {
    let rt = Runtime::mock().runtime;
    publish(&rt, wire(0, "h"));
    publish(&rt, wire(0, "ola"));
    publish(&rt, wire(0, "\n"));

    let stream = SoftKeyboard::from_runtime(&rt).expect("declared").stream();
    assert_eq!(stream.recv(), Ok(SoftKeyboardEdit::new(0, "h")));
    assert_eq!(stream.recv(), Ok(SoftKeyboardEdit::new(0, "ola")));
    let enter = stream.recv().expect("edit");
    assert_eq!(enter, SoftKeyboardEdit::enter());
    assert_eq!(enter.actions(), vec![KeyAction::Enter]);
    assert!(stream.try_recv().is_none());
}

#[test]
fn live_edits_reach_the_stream_and_replay_as_keys() {
    let rt = Runtime::mock().runtime;
    let stream = SoftKeyboard::from_runtime(&rt).expect("declared").stream();

    // The keyboard autocorrects "cafe" to "café ".
    SoftKeyboard::publish(&rt, &SoftKeyboardEdit::new(1, "é "));
    let edit = stream.recv().expect("edit");
    assert_eq!(
        edit.actions(),
        vec![KeyAction::Backspace, KeyAction::Text("é ".into())]
    );
}

#[test]
fn malformed_payloads_surface_without_ending_the_stream() {
    let rt = Runtime::mock().runtime;
    let stream = SoftKeyboard::from_runtime(&rt).expect("declared").stream();

    publish(&rt, vec![1, 0]);
    publish(&rt, vec![0, 0, 0, 0, 0xc3]);
    publish(&rt, wire(0, "ok"));
    assert_eq!(
        stream.recv(),
        Err(SoftKeyboardError::Malformed(MalformedEdit::Truncated))
    );
    assert_eq!(
        stream.try_recv(),
        Some(Err(SoftKeyboardError::Malformed(
            MalformedEdit::InvalidUtf8
        )))
    );
    assert_eq!(stream.recv(), Ok(SoftKeyboardEdit::new(0, "ok")));
}

#[test]
fn the_rust_encoding_is_the_wire_layout() {
    // What IstmoSoftKeyboard.encode(2, "ñ\n") writes.
    assert_eq!(
        SoftKeyboardEdit::new(2, "ñ\n").encode(),
        vec![2, 0, 0, 0, 0xc3, 0xb1, b'\n']
    );
}

/// A runtime source of the repository; `None` only in the published
/// crate, whose tarball has none (`cargo package` adds `Cargo.toml.orig`).
fn runtime_source(rel: &str) -> Option<String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    match std::fs::read_to_string(manifest.join("../..").join(rel)) {
        Ok(source) => Some(source),
        Err(_) if manifest.join("Cargo.toml.orig").exists() => None,
        Err(err) => panic!("{rel}: {err}"),
    }
}

#[test]
fn the_android_publisher_uses_the_queue_constants() {
    let Some(source) =
        runtime_source("runtime/android/src/main/java/dev/istmo/runtime/IstmoSoftKeyboard.kt")
    else {
        return;
    };
    assert!(source.contains(&format!("\"{SOFT_KEYBOARD_CHANNEL}\"")));
    assert!(source.contains(&format!(
        "SOFT_KEYBOARD_CAPACITY = {DEFAULT_SOFT_KEYBOARD_CAPACITY}"
    )));
    assert!(source.contains("ByteOrder.LITTLE_ENDIAN"));
    let Some(activities) =
        runtime_source("runtime/android/src/main/java/dev/istmo/runtime/IstmoActivities.kt")
    else {
        return;
    };
    for call in [
        "softKeyboard.stateChanged(newState.text)",
        "softKeyboard.editorAction()",
        "softKeyboard.reset()",
    ] {
        assert!(activities.contains(call), "IstmoGameActivity calls {call}");
    }
}
