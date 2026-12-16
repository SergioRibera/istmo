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

/// Records what reaches the backend, like a native host would see it.
#[derive(Default)]
struct Recording {
    copied: std::sync::Mutex<Vec<CopyText>>,
    fail_reads: bool,
}

impl istmo_clipboard::Clipboard for Recording {
    async fn read_text(&self) -> Result<Option<String>, ClipboardError> {
        if self.fail_reads {
            return Err(ClipboardError::Unavailable);
        }
        Ok(self
            .copied
            .lock()
            .unwrap()
            .last()
            .map(|item| item.text.clone()))
    }

    async fn copy_text(&self, item: CopyText) -> Result<(), ClipboardError> {
        self.copied.lock().unwrap().push(item);
        Ok(())
    }

    async fn clear(&self) -> Result<(), ClipboardError> {
        self.copied.lock().unwrap().clear();
        Ok(())
    }
}

#[test]
fn client_calls_reach_the_backend_through_the_runtime() {
    use istmo_clipboard::{ClipboardClient, ClipboardHost};

    let rt = istmo_core::Runtime::mock().runtime;
    let backend = std::sync::Arc::new(Recording::default());
    rt.register_host(ClipboardHost::new(ArcBackend(backend.clone())));
    let client = ClipboardClient::from_runtime(&rt).expect("client");

    pollster::block_on(client.copy_sensitive("hunter2", Some(Duration::from_secs(45)))).unwrap();
    assert_eq!(
        backend.copied.lock().unwrap().last(),
        Some(&CopyText::sensitive("hunter2").clear_after(Duration::from_secs(45)))
    );
    assert_eq!(
        pollster::block_on(client.read_text()).unwrap().as_deref(),
        Some("hunter2")
    );
    pollster::block_on(client.clear()).unwrap();
    assert_eq!(pollster::block_on(client.read_text()).unwrap(), None);
}

#[test]
fn backend_errors_arrive_typed() {
    use istmo_clipboard::{ClipboardClient, ClipboardHost};

    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(ClipboardHost::new(Recording {
        fail_reads: true,
        ..Recording::default()
    }));
    let client = ClipboardClient::from_runtime(&rt).expect("client");
    let err = pollster::block_on(client.read_text()).unwrap_err();
    assert_eq!(ClipboardError::from(err), ClipboardError::Unavailable);
}

/// Shares the recording backend with the test.
struct ArcBackend(std::sync::Arc<Recording>);

impl istmo_clipboard::Clipboard for ArcBackend {
    async fn read_text(&self) -> Result<Option<String>, ClipboardError> {
        self.0.read_text().await
    }

    async fn copy_text(&self, item: CopyText) -> Result<(), ClipboardError> {
        self.0.copy_text(item).await
    }

    async fn clear(&self) -> Result<(), ClipboardError> {
        self.0.clear().await
    }
}
