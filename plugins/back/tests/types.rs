//! Wire round trips, error recovery and calls through the runtime.

use std::sync::{Arc, Mutex};

use istmo_back::{
    BackCapabilities, BackEdge, BackError, BackEvent, BackNavigation, BackNavigationClient,
    BackNavigationHost, BackProgress, NoSystemBack,
};
use istmo_core::StreamItem;

const fn progress(value: f32) -> BackProgress {
    BackProgress {
        progress: value,
        touch_x: 12.5,
        touch_y: 900.0,
        edge: BackEdge::Left,
    }
}

#[test]
fn events_round_trip_the_wire() {
    for event in [
        BackEvent::Started(progress(0.0)),
        BackEvent::Progressed(progress(0.5)),
        BackEvent::Cancelled,
        BackEvent::Invoked,
    ] {
        let bytes = istmo_core::codec::encode(&event).expect("encode");
        let (decoded, _) = istmo_core::codec::decode::<BackEvent>(&bytes).expect("decode");
        assert_eq!(decoded, event);
    }
}

#[test]
fn plugin_error_payload_decodes_to_typed_error() {
    for err in [BackError::NoActivity, BackError::Backend("x".into())] {
        let bytes = istmo_core::codec::encode(&err).expect("encode");
        assert_eq!(
            BackError::from(istmo_core::IstmoError::PluginError { bytes }),
            err
        );
    }
}

/// A backend that sends a scripted gesture to each subscriber, like the
/// Android one does while enabled.
#[derive(Default)]
struct Scripted {
    enabled: Mutex<Vec<bool>>,
    defaults: Mutex<u32>,
}

struct Shared(Arc<Scripted>);

impl BackNavigation for Shared {
    async fn capabilities(&self) -> BackCapabilities {
        BackCapabilities {
            system_back: true,
            predictive: true,
        }
    }

    async fn set_enabled(&self, enabled: bool) -> Result<(), BackError> {
        self.0.enabled.lock().unwrap().push(enabled);
        Ok(())
    }

    fn events(&self) -> flume::Receiver<BackEvent> {
        let (tx, rx) = flume::unbounded();
        for event in [
            BackEvent::Started(progress(0.0)),
            BackEvent::Progressed(progress(0.4)),
            BackEvent::Cancelled,
            BackEvent::Invoked,
        ] {
            tx.send(event).unwrap();
        }
        rx
    }

    async fn default_back(&self) -> Result<(), BackError> {
        *self.0.defaults.lock().unwrap() += 1;
        Ok(())
    }
}

#[test]
fn events_and_calls_go_through_the_runtime() {
    let rt = istmo_core::Runtime::mock().runtime;
    let backend = Arc::new(Scripted::default());
    rt.register_host(BackNavigationHost::new(Shared(backend.clone())));
    let client = BackNavigationClient::from_runtime(&rt).expect("client");
    let mut seen = Vec::new();
    pollster::block_on(async {
        assert!(
            client
                .capabilities()
                .await
                .expect("capabilities")
                .predictive
        );
        let events = client.events().expect("events");
        client.set_enabled(true).await.expect("enable");
        loop {
            match events.recv_async().await.expect("item") {
                StreamItem::Event(BackEvent::Invoked) => {
                    // Nothing to pop in this app: let the system have it.
                    client.default_back().await.expect("default");
                }
                StreamItem::Event(event) => seen.push(event),
                StreamItem::Completed => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        client.set_enabled(false).await.expect("disable");
    });
    assert_eq!(
        seen,
        [
            BackEvent::Started(progress(0.0)),
            BackEvent::Progressed(progress(0.4)),
            BackEvent::Cancelled,
        ]
    );
    assert_eq!(*backend.enabled.lock().unwrap(), [true, false]);
    assert_eq!(*backend.defaults.lock().unwrap(), 1);
}

#[test]
fn without_system_back_the_stream_ends_at_once() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(BackNavigationHost::new(NoSystemBack));
    let client = BackNavigationClient::from_runtime(&rt).expect("client");
    pollster::block_on(async {
        assert_eq!(
            client.capabilities().await.expect("capabilities"),
            BackCapabilities::default()
        );
        client.set_enabled(true).await.expect("accepted");
        let events = client.events().expect("events");
        assert!(matches!(
            events.recv_async().await.expect("end"),
            StreamItem::Completed
        ));
        client.default_back().await.expect("accepted");
    });
}
