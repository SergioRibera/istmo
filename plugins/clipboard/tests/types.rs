use std::time::Duration;

use istmo_clipboard::{ClipboardError, CopyText, Sensitivity};

#[test]
fn builders_set_sensitivity_and_timeout() {
    let plain = CopyText::plain("hello");
    assert_eq!(plain.sensitivity, Sensitivity::Normal);
    assert_eq!(plain.clear_after_ms, None);

    let secret = CopyText::sensitive("hunter2").clear_after(Duration::from_secs(30));
    assert_eq!(secret.sensitivity, Sensitivity::Sensitive);
    assert_eq!(secret.clear_after_ms, Some(30_000));
    assert_eq!(secret.clear_after_duration(), Some(Duration::from_secs(30)));
}

#[test]
fn huge_timeouts_saturate() {
    let item = CopyText::plain("x").clear_after(Duration::MAX);
    assert_eq!(item.clear_after_ms, Some(u64::MAX));
}

#[test]
fn debug_redacts_sensitive_text_only() {
    let secret = format!("{:?}", CopyText::sensitive("hunter2"));
    assert!(!secret.contains("hunter2"), "{secret}");
    assert!(secret.contains("<redacted>"), "{secret}");

    let plain = format!("{:?}", CopyText::plain("hello"));
    assert!(plain.contains("hello"), "{plain}");
}

#[test]
fn copy_text_round_trips_the_wire() {
    let item = CopyText::sensitive("ñandú 🔑").clear_after(Duration::from_millis(1500));
    let bytes = istmo_core::codec::encode(&item).expect("encode");
    let (decoded, _) = istmo_core::codec::decode::<CopyText>(&bytes).expect("decode");
    assert_eq!(decoded, item);
}

#[test]
fn plugin_error_payload_decodes_to_typed_error() {
    for err in [
        ClipboardError::Unavailable,
        ClipboardError::Backend("x".into()),
    ] {
        let bytes = istmo_core::codec::encode(&err).expect("encode");
        let decoded = ClipboardError::from(istmo_core::IstmoError::PluginError { bytes });
        assert_eq!(decoded, err);
    }
}
