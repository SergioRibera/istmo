//! Wire round trips, redaction, error recovery and calls through the
//! runtime.

use std::sync::{Arc, Mutex};

use istmo_apple_sign_in::{
    AppleIdCredential, AppleIdRequest, AppleIdScope, AppleSignIn, AppleSignInAvailability,
    AppleSignInClient, AppleSignInError, AppleSignInHost, CredentialRevoked, CredentialState,
    PersonName, RealUserStatus, UnavailableAppleSignIn,
};
use istmo_core::StreamItem;

fn credential(state: Option<String>) -> AppleIdCredential {
    AppleIdCredential {
        user: "001234.abcdef.0001".to_owned(),
        identity_token: "header.payload.signature".to_owned(),
        authorization_code: "c0de".to_owned(),
        authorized_scopes: vec![AppleIdScope::Email],
        email: Some("someone@privaterelay.appleid.com".to_owned()),
        full_name: Some(PersonName {
            given: Some("Ada".to_owned()),
            family: Some("Lovelace".to_owned()),
            ..PersonName::default()
        }),
        real_user_status: RealUserStatus::LikelyReal,
        state,
    }
}

#[test]
fn credential_round_trips_the_wire() {
    let value = credential(Some("s1".to_owned()));
    let bytes = istmo_core::codec::encode(&value).expect("encode");
    let (decoded, _) = istmo_core::codec::decode::<AppleIdCredential>(&bytes).expect("decode");
    assert_eq!(decoded, value);
}

#[test]
fn debug_output_hides_secrets_and_personal_data() {
    let printed = format!(
        "{:?} {:?}",
        credential(Some("state-value".to_owned())),
        AppleIdRequest::default()
            .with_nonce("n")
            .with_state("state-value"),
    );
    for secret in [
        "001234.abcdef.0001",
        "header.payload.signature",
        "c0de",
        "privaterelay",
        "Ada",
        "Lovelace",
        "state-value",
    ] {
        assert!(!printed.contains(secret), "{secret} leaked: {printed}");
    }
    assert!(printed.contains("LikelyReal"));
}

#[test]
fn plugin_error_payload_decodes_to_typed_error() {
    let err = AppleSignInError::Failed("no entitlement".into());
    let bytes = istmo_core::codec::encode(&err).expect("encode");
    assert_eq!(
        AppleSignInError::from(istmo_core::IstmoError::PluginError { bytes }),
        err
    );
}

/// Records what reaches the backend, like the Swift host would see it.
#[derive(Default)]
struct Recording {
    requests: Mutex<Vec<AppleIdRequest>>,
    users: Mutex<Vec<String>>,
}

struct Shared(Arc<Recording>);

impl AppleSignIn for Shared {
    async fn availability(&self) -> AppleSignInAvailability {
        AppleSignInAvailability::Available
    }

    async fn sign_in(
        &self,
        request: AppleIdRequest,
    ) -> Result<AppleIdCredential, AppleSignInError> {
        let state = request.state.clone();
        self.0.requests.lock().unwrap().push(request);
        Ok(credential(state))
    }

    async fn credential_state(&self, user: String) -> Result<CredentialState, AppleSignInError> {
        let state = if user == "gone" {
            CredentialState::Revoked
        } else {
            CredentialState::Authorized
        };
        self.0.users.lock().unwrap().push(user);
        Ok(state)
    }

    fn revocations(&self) -> flume::Receiver<CredentialRevoked> {
        let (tx, rx) = flume::bounded(1);
        tx.send(CredentialRevoked {
            received_at_unix_ms: 42,
        })
        .expect("buffered");
        rx
    }
}

#[test]
fn client_calls_reach_the_backend_through_the_runtime() {
    let rt = istmo_core::Runtime::mock().runtime;
    let backend = Arc::new(Recording::default());
    rt.register_host(AppleSignInHost::new(Shared(backend.clone())));
    let client = AppleSignInClient::from_runtime(&rt).expect("client");
    pollster::block_on(async {
        assert_eq!(
            client.availability().await.expect("availability"),
            AppleSignInAvailability::Available
        );
        let request = AppleIdRequest::default()
            .with_scope(AppleIdScope::FullName)
            .with_nonce("server-nonce")
            .with_state("s1");
        let signed_in = client.sign_in_checked(request).await.expect("sign in");
        assert_eq!(signed_in.state.as_deref(), Some("s1"));
        assert_eq!(
            client.state_of("gone").await.expect("state"),
            CredentialState::Revoked
        );
        let revocations = client.revocations().expect("revocations");
        assert!(matches!(
            revocations.recv_async().await.expect("event"),
            StreamItem::Event(CredentialRevoked {
                received_at_unix_ms: 42
            })
        ));
        assert!(matches!(
            revocations.recv_async().await.expect("end"),
            StreamItem::Completed
        ));
    });
    let requests = std::mem::take(&mut *backend.requests.lock().unwrap());
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].scopes, [AppleIdScope::FullName]);
    let hash = requests[0].hashed_nonce.as_deref().expect("hashed nonce");
    assert_eq!(hash.len(), 64);
    assert_ne!(hash, "server-nonce");
    assert_eq!(*backend.users.lock().unwrap(), ["gone"]);
}

#[test]
fn a_raw_nonce_never_leaves_the_client() {
    let rt = istmo_core::Runtime::mock().runtime;
    let backend = Arc::new(Recording::default());
    rt.register_host(AppleSignInHost::new(Shared(backend.clone())));
    let client = AppleSignInClient::from_runtime(&rt).expect("client");
    let request = AppleIdRequest {
        hashed_nonce: Some("server-nonce".to_owned()),
        ..AppleIdRequest::default()
    };
    let err = pollster::block_on(client.sign_in_checked(request)).expect_err("refused");
    assert!(matches!(err, AppleSignInError::InvalidRequest(_)));
    assert!(backend.requests.lock().unwrap().is_empty());
}

#[test]
fn unavailable_backend_refuses_and_ends_the_stream() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(AppleSignInHost::new(UnavailableAppleSignIn));
    let client = AppleSignInClient::from_runtime(&rt).expect("client");
    pollster::block_on(async {
        assert_eq!(
            client.availability().await.expect("availability"),
            AppleSignInAvailability::Unsupported
        );
        let err = client
            .sign_in_checked(AppleIdRequest::default())
            .await
            .expect_err("unavailable");
        assert!(matches!(err, AppleSignInError::Unavailable(_)));
        let err = client.state_of("u").await.expect_err("unavailable");
        assert!(matches!(err, AppleSignInError::Unavailable(_)));
        let revocations = client.revocations().expect("revocations");
        assert!(matches!(
            revocations.recv_async().await.expect("end"),
            StreamItem::Completed
        ));
    });
}
