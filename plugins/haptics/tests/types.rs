//! Wire round trips, error recovery and calls through the runtime.

use std::sync::{Arc, Mutex};

use istmo_haptics::{
    Feedback, Haptics, HapticsCapabilities, HapticsClient, HapticsError, HapticsHost, ImpactStyle,
    NotificationType, UnavailableHaptics,
};

#[test]
fn feedback_round_trips_the_wire() {
    for feedback in [
        Feedback::Impact(ImpactStyle::Rigid),
        Feedback::Selection,
        Feedback::Notification(NotificationType::Failure),
    ] {
        let bytes = istmo_core::codec::encode(&feedback).expect("encode");
        let (decoded, _) = istmo_core::codec::decode::<Feedback>(&bytes).expect("decode");
        assert_eq!(decoded, feedback);
    }
}

#[test]
fn plugin_error_payload_decodes_to_typed_error() {
    let err = HapticsError::Backend("no vibrator".into());
    let bytes = istmo_core::codec::encode(&err).expect("encode");
    assert_eq!(
        HapticsError::from(istmo_core::IstmoError::PluginError { bytes }),
        err
    );
}

/// Records what reaches the backend, like a native host would see it.
#[derive(Default)]
struct Recording {
    played: Mutex<Vec<Feedback>>,
    prepared: Mutex<Vec<Feedback>>,
}

struct Shared(Arc<Recording>);

impl Haptics for Shared {
    async fn capabilities(&self) -> HapticsCapabilities {
        HapticsCapabilities {
            available: true,
            enabled: false,
        }
    }

    async fn prepare(&self, feedback: Feedback) -> Result<(), HapticsError> {
        self.0.prepared.lock().unwrap().push(feedback);
        Ok(())
    }

    async fn play(&self, feedback: Feedback) -> Result<(), HapticsError> {
        self.0.played.lock().unwrap().push(feedback);
        Ok(())
    }
}

#[test]
fn client_calls_reach_the_backend_through_the_runtime() {
    let rt = istmo_core::Runtime::mock().runtime;
    let backend = Arc::new(Recording::default());
    rt.register_host(HapticsHost::new(Shared(backend.clone())));
    let client = HapticsClient::from_runtime(&rt).expect("client");
    pollster::block_on(async {
        let caps = client.capabilities().await.expect("capabilities");
        assert!(caps.available && !caps.enabled);
        client.prepare(Feedback::Selection).await.expect("prepare");
        client.impact(ImpactStyle::Heavy).await.expect("impact");
        client.selection_changed().await.expect("selection");
        client
            .notify(NotificationType::Warning)
            .await
            .expect("notify");
    });
    assert_eq!(*backend.prepared.lock().unwrap(), [Feedback::Selection]);
    assert_eq!(
        *backend.played.lock().unwrap(),
        [
            Feedback::Impact(ImpactStyle::Heavy),
            Feedback::Selection,
            Feedback::Notification(NotificationType::Warning),
        ]
    );
}

#[test]
fn unavailable_backend_reports_nothing_and_accepts_calls() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(HapticsHost::new(UnavailableHaptics));
    let client = HapticsClient::from_runtime(&rt).expect("client");
    pollster::block_on(async {
        assert_eq!(
            client.capabilities().await.expect("capabilities"),
            HapticsCapabilities::default()
        );
        client.impact(ImpactStyle::Light).await.expect("no-op");
    });
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
fn desktop_without_haptics_is_silent() {
    use istmo_haptics::DesktopHaptics;

    let caps = pollster::block_on(DesktopHaptics.capabilities());
    assert!(!caps.available);
    pollster::block_on(DesktopHaptics.play(Feedback::Selection)).expect("no-op");
}
