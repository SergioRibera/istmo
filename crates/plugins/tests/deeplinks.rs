use std::path::Path;

use istmo_core::{Runtime, codec};
use istmo_plugins::{DEEPLINKS_CHANNEL, DEFAULT_DEEPLINKS_CAPACITY, DeepLink, DeepLinks};

fn publish(rt: &std::sync::Arc<Runtime>, link: &DeepLink) {
    let bytes = codec::encode(link).expect("encode");
    rt.publish_early_queue(DEEPLINKS_CHANNEL, 16, bytes);
}

#[test]
fn first_subscriber_drains_prelaunch_buffer_in_order() {
    let init = Runtime::mock();
    let rt = init.runtime;

    let cold = DeepLink {
        uri: "https://example.com/cold".to_owned(),
        source: Some("intent".to_owned()),
        received_at_ms: Some(1),
    };
    let warm = DeepLink {
        uri: "https://example.com/warm".to_owned(),
        source: Some("intent".to_owned()),
        received_at_ms: Some(2),
    };
    publish(&rt, &cold);
    publish(&rt, &warm);

    let plugin = DeepLinks::from_runtime(&rt).expect("declared");
    let stream = plugin.stream();
    assert_eq!(stream.recv().unwrap(), cold);
    assert_eq!(stream.recv().unwrap(), warm);
}

#[test]
fn live_links_after_subscription_reach_the_stream() {
    let init = Runtime::mock();
    let rt = init.runtime;

    let plugin = DeepLinks::from_runtime(&rt).expect("declared");
    let stream = plugin.stream();
    let live = DeepLink {
        uri: "istmo://open?tab=42".to_owned(),
        source: None,
        received_at_ms: None,
    };
    publish(&rt, &live);
    assert_eq!(stream.recv().unwrap(), live);
}

#[test]
fn second_subscriber_gets_no_backlog_only_live() {
    let init = Runtime::mock();
    let rt = init.runtime;

    let first = DeepLink {
        uri: "https://example.com/first".to_owned(),
        source: None,
        received_at_ms: None,
    };
    publish(&rt, &first);

    let plugin = DeepLinks::from_runtime(&rt).expect("declared");
    let stream_a = plugin.stream();
    let stream_b = plugin.stream();

    assert_eq!(stream_a.recv().unwrap(), first);
    assert!(stream_b.try_recv().is_none());

    let live = DeepLink {
        uri: "https://example.com/live".to_owned(),
        source: None,
        received_at_ms: None,
    };
    publish(&rt, &live);
    assert_eq!(stream_a.recv().unwrap(), live);
    assert_eq!(stream_b.recv().unwrap(), live);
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
fn host_publishers_use_the_queue_constants() {
    for (rel, capacity) in [
        (
            "runtime/android/src/main/java/dev/istmo/runtime/IstmoDeepLinks.kt",
            format!("DEEPLINKS_CAPACITY = {DEFAULT_DEEPLINKS_CAPACITY}"),
        ),
        (
            "runtime/ios/Sources/IstmoRuntime/IstmoDeepLinks.swift",
            format!("deepLinksCapacity: UInt32 = {DEFAULT_DEEPLINKS_CAPACITY}"),
        ),
    ] {
        let Some(source) = runtime_source(rel) else {
            return;
        };
        assert!(
            source.contains(&format!("\"{DEEPLINKS_CHANNEL}\"")),
            "{rel}"
        );
        assert!(source.contains(&capacity), "{rel}");
    }
    let Some(activities) =
        runtime_source("runtime/android/src/main/java/dev/istmo/runtime/IstmoActivities.kt")
    else {
        return;
    };
    assert_eq!(
        activities.matches("IstmoDeepLinks.publish(intent)").count(),
        4,
        "both host activities publish on create and on new intents"
    );
    let Some(app) = runtime_source("runtime/ios/Sources/IstmoRuntime/IstmoApp.swift") else {
        return;
    };
    assert!(app.contains("IstmoDeepLinks.install()"));
}

#[test]
fn the_host_encoding_is_the_wire_layout() {
    // What IstmoDeepLinks.kt / .swift write for ("acequia://join?v=1", "intent", 300).
    let link = DeepLink {
        uri: "acequia://join?v=1".to_owned(),
        source: Some("intent".to_owned()),
        received_at_ms: Some(300),
    };
    let mut expected = vec![18];
    expected.extend_from_slice(b"acequia://join?v=1");
    expected.extend_from_slice(&[1, 6]);
    expected.extend_from_slice(b"intent");
    // Option tag, then 300 as a bincode varint (251 marks a u16).
    expected.extend_from_slice(&[1, 251, 0x2c, 0x01]);
    assert_eq!(codec::encode(&link).unwrap(), expected);
}
