//! Every client against a local fake of its provider: APNs over
//! cleartext HTTP/2, the Google token endpoint and FCM over HTTP/1.1,
//! a Web Push / UnifiedPush endpoint that decrypts what it receives.
//!
//! The keys under `tests/fixtures/` were generated for these tests only.

#![allow(
    clippy::doc_markdown,
    clippy::too_many_lines,
    clippy::significant_drop_tightening,
    reason = "test scenarios read top to bottom"
)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
use istmo_push_sender::{
    Alert, ApnsClient, ApnsEnvironment, ApnsKey, EndpointPolicy, FcmClient, Message, Provider,
    ReqwestTransport, SendError, Sender, ServiceAccount, Subscription, Target, VapidKey,
    Visibility, WebPushClient,
};
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{Value, json};

const APNS_KEY: &str = include_str!("fixtures/test-apns-key.p8");
const RSA_KEY: &str = include_str!("fixtures/test-service-account-key.pem");

/// A request as the fake saw it.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    version: http::Version,
    headers: http::HeaderMap,
    body: Vec<u8>,
}

type Handler = Arc<dyn Fn(&Seen) -> Response<Full<Bytes>> + Send + Sync>;

/// Serves `handler` on a fresh port, HTTP/2 only or HTTP/1.1 only.
async fn serve(h2: bool, handler: Handler) -> (SocketAddr, Arc<Mutex<Vec<Seen>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let handler = Arc::clone(&handler);
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let handler = Arc::clone(&handler);
                    let log = Arc::clone(&log);
                    async move {
                        let (parts, body) = req.into_parts();
                        let body = body.collect().await.unwrap().to_bytes().to_vec();
                        let seen = Seen {
                            path: parts.uri.path().to_owned(),
                            version: parts.version,
                            headers: parts.headers,
                            body,
                        };
                        let response = handler(&seen);
                        log.lock().unwrap().push(seen);
                        Ok::<_, Infallible>(response)
                    }
                });
                let io = TokioIo::new(stream);
                if h2 {
                    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(io, service)
                        .await;
                } else {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, service)
                        .await;
                }
            });
        }
    });
    (addr, seen)
}

fn reply(status: u16, headers: &[(&str, &str)], body: &Value) -> Response<Full<Bytes>> {
    let mut builder = Response::builder().status(status);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let body = if body.is_null() {
        Bytes::new()
    } else {
        Bytes::from(body.to_string())
    };
    builder.body(Full::new(body)).unwrap()
}

fn header<'a>(seen: &'a Seen, name: &str) -> &'a str {
    seen.headers.get(name).map_or("", |v| v.to_str().unwrap())
}

fn jwt_parts(token: &str) -> (Value, Value, String, Vec<u8>) {
    let mut parts = token.split('.');
    let header = parts.next().unwrap();
    let claims = parts.next().unwrap();
    let signature = URL_SAFE_NO_PAD.decode(parts.next().unwrap()).unwrap();
    let decode = |s: &str| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(s).unwrap()).unwrap();
    (
        decode(header),
        decode(claims),
        format!("{header}.{claims}"),
        signature,
    )
}

fn apns_public_key() -> Vec<u8> {
    // The SubjectPublicKeyInfo point of the fixture, read back through
    // a signature made with it.
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
    let der = base64::engine::general_purpose::STANDARD
        .decode(
            APNS_KEY
                .lines()
                .filter(|l| !l.starts_with("-----"))
                .collect::<String>(),
        )
        .unwrap();
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
        .unwrap()
        .public_key()
        .as_ref()
        .to_vec()
}

fn h2c_transport() -> ReqwestTransport {
    ReqwestTransport::from_client(
        reqwest::Client::builder()
            .http2_prior_knowledge()
            .build()
            .unwrap(),
    )
}

#[tokio::test]
async fn apns_alert_gone_and_auth() {
    let handler: Handler = Arc::new(|seen| match seen.path.as_str() {
        "/3/device/aa11" => reply(
            200,
            &[("apns-id", "0a0b0c0d-0000-0000-0000-000000000001")],
            &Value::Null,
        ),
        "/3/device/bb22" => reply(
            410,
            &[],
            &json!({"reason": "Unregistered", "timestamp": 1_700_000_000_000_i64}),
        ),
        "/3/device/cc33" => reply(400, &[], &json!({"reason": "BadDeviceToken"})),
        "/3/device/dd44" => reply(403, &[], &json!({"reason": "ExpiredProviderToken"})),
        _ => reply(
            429,
            &[("retry-after", "3")],
            &json!({"reason": "TooManyRequests"}),
        ),
    });
    let (addr, seen) = serve(true, handler).await;
    let base = format!("http://{addr}");
    let key = ApnsKey::from_p8_pem(APNS_KEY, "KEY1234567", "TEAM123456").unwrap();
    let client = ApnsClient::with_transport(h2c_transport(), key, "com.example.myos")
        .unwrap()
        .with_base_urls("http://production.invalid", base);

    let message = Message::alert(
        Alert::new("Coach")
            .with_body("Moved to 18:00")
            .with_group("coach-1")
            .with_visibility(Visibility::Private),
    )
    .with_id("msg-1")
    .with_collapse_key("session-9")
    .with_ttl(Duration::from_secs(3600));
    let delivered = client
        .send("aa11", ApnsEnvironment::Sandbox, &message)
        .await
        .unwrap();
    assert_eq!(delivered.provider, Provider::Apns);
    assert_eq!(delivered.notification_id.as_deref(), Some("msg-1"));
    assert_eq!(
        delivered.message_id.as_deref(),
        Some("0a0b0c0d-0000-0000-0000-000000000001")
    );

    let request = seen.lock().unwrap()[0].clone();
    assert_eq!(request.version, http::Version::HTTP_2);
    assert_eq!(header(&request, "apns-topic"), "com.example.myos");
    assert_eq!(header(&request, "apns-push-type"), "alert");
    assert_eq!(header(&request, "apns-priority"), "10");
    assert_eq!(header(&request, "apns-collapse-id"), "session-9");
    assert!(header(&request, "apns-expiration").parse::<u64>().unwrap() > 1_700_000_000);
    let token = header(&request, "authorization")
        .strip_prefix("bearer ")
        .unwrap();
    let (jwt_header, claims, input, signature) = jwt_parts(token);
    assert_eq!(jwt_header, json!({"alg": "ES256", "kid": "KEY1234567"}));
    assert_eq!(claims["iss"], "TEAM123456");
    ring::signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, apns_public_key())
        .verify(input.as_bytes(), &signature)
        .unwrap();
    let payload: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(payload["aps"]["alert"]["title"], "Coach");
    assert_eq!(payload["aps"]["category"], "istmo.push.private");
    assert_eq!(payload["istmo.id"], "msg-1");

    // A data message is a background push at priority 5.
    client
        .send(
            "aa11",
            ApnsEnvironment::Sandbox,
            &Message::data().with_data("sync", "1"),
        )
        .await
        .unwrap();
    {
        let log = seen.lock().unwrap();
        assert_eq!(header(&log[1], "apns-push-type"), "background");
        assert_eq!(header(&log[1], "apns-priority"), "5");
        // The provider token is reused.
        assert_eq!(
            header(&log[0], "authorization"),
            header(&log[1], "authorization")
        );
    }

    let gone = client
        .send("bb22", ApnsEnvironment::Sandbox, &message)
        .await
        .unwrap_err();
    assert!(gone.drop_token(), "{gone}");
    assert!(matches!(
        gone,
        SendError::Gone {
            since_ms: Some(1_700_000_000_000),
            ..
        }
    ));
    let wrong = client
        .send("cc33", ApnsEnvironment::Sandbox, &message)
        .await
        .unwrap_err();
    assert!(matches!(wrong, SendError::WrongToken { .. }));
    let auth = client
        .send("dd44", ApnsEnvironment::Sandbox, &message)
        .await
        .unwrap_err();
    assert!(matches!(auth, SendError::Auth { status: 403, .. }));
    assert!(!auth.drop_token());
    let limited = client
        .send("ee55", ApnsEnvironment::Sandbox, &message)
        .await
        .unwrap_err();
    assert_eq!(limited.retry_after(), Some(Duration::from_secs(3)));

    // Not hex: refused before anything is sent, and never echoed.
    let bad = client
        .send("../x", ApnsEnvironment::Sandbox, &message)
        .await
        .unwrap_err();
    assert!(!bad.to_string().contains("../x"));
}

#[tokio::test]
async fn fcm_token_cache_data_message_and_errors() {
    let token_calls = Arc::new(Mutex::new(0_u32));
    let calls = Arc::clone(&token_calls);
    let handler: Handler = Arc::new(move |seen| {
        if seen.path == "/token" {
            *calls.lock().unwrap() += 1;
            let form = String::from_utf8(seen.body.clone()).unwrap();
            assert!(form.starts_with(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion="
            ));
            return reply(
                200,
                &[],
                &json!({"access_token": "at-1", "expires_in": 3600, "token_type": "Bearer"}),
            );
        }
        assert_eq!(seen.path, "/v1/projects/myos-test/messages:send");
        assert_eq!(header(seen, "authorization"), "Bearer at-1");
        let body: Value = serde_json::from_slice(&seen.body).unwrap();
        match body["message"]["token"].as_str().unwrap() {
            "good" => reply(
                200,
                &[],
                &json!({"name": "projects/myos-test/messages/0:1"}),
            ),
            "gone" => reply(
                404,
                &[],
                &json!({"error": {"code": 404, "status": "NOT_FOUND", "message": "Requested entity was not found.",
                "details": [{"@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", "errorCode": "UNREGISTERED"}]}}),
            ),
            "other" => reply(
                403,
                &[],
                &json!({"error": {"code": 403, "status": "PERMISSION_DENIED",
                "details": [{"@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", "errorCode": "SENDER_ID_MISMATCH"}]}}),
            ),
            _ => reply(
                503,
                &[("retry-after", "7")],
                &json!({"error": {"code": 503, "status": "UNAVAILABLE",
                "details": [{"@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", "errorCode": "UNAVAILABLE"}]}}),
            ),
        }
    });
    let (addr, seen) = serve(false, handler).await;
    let account = ServiceAccount::from_json(
        &json!({
            "type": "service_account",
            "project_id": "myos-test",
            "private_key_id": "kid-1",
            "private_key": RSA_KEY,
            "client_email": "push@myos-test.iam.gserviceaccount.com",
            "token_uri": format!("http://{addr}/token"),
        })
        .to_string(),
    )
    .unwrap();
    let client = FcmClient::with_transport(ReqwestTransport::new().unwrap(), account)
        .unwrap()
        .with_base_url(format!("http://{addr}"));

    let message = Message::alert(Alert::new("Delivery").with_channel("deliveries"))
        .with_id("d-1")
        .with_user_data("{\"order\":7}");
    let delivered = client.send("good", &message).await.unwrap();
    assert_eq!(
        delivered.message_id.as_deref(),
        Some("projects/myos-test/messages/0:1")
    );
    client.send("good", &message).await.unwrap();
    assert_eq!(*token_calls.lock().unwrap(), 1, "access token is cached");

    {
        let log = seen.lock().unwrap();
        let token_request = &log[0];
        let form = String::from_utf8(token_request.body.clone()).unwrap();
        let assertion = form.rsplit_once("assertion=").unwrap().1;
        let (jwt_header, claims, input, signature) = jwt_parts(assertion);
        assert_eq!(jwt_header["alg"], "RS256");
        assert_eq!(jwt_header["kid"], "kid-1");
        assert_eq!(claims["iss"], "push@myos-test.iam.gserviceaccount.com");
        assert_eq!(
            claims["scope"],
            "https://www.googleapis.com/auth/firebase.messaging"
        );
        assert_eq!(claims["aud"], format!("http://{addr}/token"));
        assert_eq!(
            claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(),
            3600
        );
        assert_eq!(signature.len(), 256);
        let der = base64::engine::general_purpose::STANDARD
            .decode(
                RSA_KEY
                    .lines()
                    .filter(|l| !l.starts_with("-----"))
                    .collect::<String>(),
            )
            .unwrap();
        let pair = ring::signature::RsaKeyPair::from_pkcs8(&der).unwrap();
        ring::signature::UnparsedPublicKey::new(
            &RSA_PKCS1_2048_8192_SHA256,
            pair.public().as_ref(),
        )
        .verify(input.as_bytes(), &signature)
        .unwrap();
        let send: Value = serde_json::from_slice(&log[1].body).unwrap();
        assert_eq!(send["message"]["data"]["istmo.title"], "Delivery");
        assert_eq!(send["message"]["data"]["istmo.channel"], "deliveries");
        assert_eq!(send["message"]["data"]["istmo.ud"], "{\"order\":7}");
        assert_eq!(send["message"]["android"]["priority"], "HIGH");
        assert!(send["message"].get("notification").is_none());
    }

    let gone = client.send("gone", &message).await.unwrap_err();
    assert!(gone.drop_token());
    assert!(matches!(gone, SendError::Gone { .. }));
    let other = client.send("other", &message).await.unwrap_err();
    assert!(matches!(other, SendError::WrongToken { .. }));
    let busy = client.send("busy", &message).await.unwrap_err();
    assert!(busy.is_retryable());
    assert_eq!(busy.retry_after(), Some(Duration::from_secs(7)));
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[&[u8]], out: &mut [u8]) {
    Salt::new(HKDF_SHA256, salt)
        .extract(ikm)
        .expand(info, Len(out.len()))
        .unwrap()
        .fill(out)
        .unwrap();
}

/// RFC 8291 decryption on the user agent side.
fn decrypt(body: &[u8], ua_private: EphemeralPrivateKey, ua_public: &[u8], auth: &[u8]) -> Vec<u8> {
    let salt = &body[..16];
    let rs = u32::from_be_bytes(body[16..20].try_into().unwrap());
    assert_eq!(rs, 4096);
    let id_len = usize::from(body[20]);
    assert_eq!(id_len, 65);
    let as_public = &body[21..21 + id_len];
    let record = &body[21 + id_len..];
    let secret = agree_ephemeral(
        ua_private,
        &UnparsedPublicKey::new(&ECDH_P256, as_public),
        <[u8]>::to_vec,
    )
    .unwrap();
    let mut ikm = [0; 32];
    hkdf(
        auth,
        &secret,
        &[b"WebPush: info\0", ua_public, as_public],
        &mut ikm,
    );
    let mut cek = [0; 16];
    hkdf(salt, &ikm, &[b"Content-Encoding: aes128gcm\0"], &mut cek);
    let mut nonce = [0; 12];
    hkdf(salt, &ikm, &[b"Content-Encoding: nonce\0"], &mut nonce);
    let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek).unwrap());
    let mut record = record.to_vec();
    let plain = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut record,
        )
        .unwrap();
    assert_eq!(plain.last(), Some(&2), "last-record delimiter");
    plain[..plain.len() - 1].to_vec()
}

#[tokio::test]
async fn unified_push_and_web_push_encrypt_and_sign() {
    let rng = SystemRandom::new();
    let ua_private = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
    let ua_public = ua_private.compute_public_key().unwrap().as_ref().to_vec();
    let mut auth = [0_u8; 16];
    rng.fill(&mut auth).unwrap();
    let keys: Arc<Mutex<HashMap<&'static str, EphemeralPrivateKey>>> =
        Arc::new(Mutex::new(HashMap::from([("/up/live", ua_private)])));
    let plaintexts = Arc::new(Mutex::new(Vec::new()));
    let (keys_h, plain_h, ua_public_h) = (
        Arc::clone(&keys),
        Arc::clone(&plaintexts),
        ua_public.clone(),
    );
    let handler: Handler = Arc::new(move |seen| match seen.path.as_str() {
        "/up/live" => {
            let private = keys_h.lock().unwrap().remove("/up/live").unwrap();
            plain_h
                .lock()
                .unwrap()
                .push(decrypt(&seen.body, private, &ua_public_h, &auth));
            reply(201, &[("location", "/m/1")], &Value::Null)
        }
        _ => reply(410, &[], &Value::Null),
    });
    let (addr, seen) = serve(false, handler).await;

    let vapid = VapidKey::generate().unwrap();
    let vapid_public = vapid.public_key.clone();
    let reloaded = VapidKey::from_pkcs8_pem(&vapid.pkcs8_pem).unwrap();
    assert_eq!(reloaded.public_key_base64url(), vapid_public);
    let client = WebPushClient::with_transport(ReqwestTransport::new().unwrap())
        .with_vapid(vapid.key, "mailto:ops@example.com")
        .unwrap()
        .with_endpoint_policy(EndpointPolicy::Any);
    let sender = Sender::default().with_web_push(client);

    let p256dh = URL_SAFE_NO_PAD.encode(&ua_public);
    let auth_b64 = URL_SAFE_NO_PAD.encode(auth);
    let live = Subscription::new(format!("http://{addr}/up/live"), &p256dh, &auth_b64).unwrap();
    let message = Message::alert(Alert::new("Alert").with_body("Heart rate high"))
        .with_id("a-1")
        .with_collapse_key("hr")
        .with_ttl(Duration::from_secs(60));
    let delivered = sender
        .send(Target::UnifiedPush(&live), &message)
        .await
        .unwrap();
    assert_eq!(delivered.provider, Provider::UnifiedPush);

    let plain = plaintexts.lock().unwrap()[0].clone();
    let json: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(json["istmo.v"], "1");
    assert_eq!(json["istmo.id"], "a-1");
    assert_eq!(json["istmo.title"], "Alert");
    assert_eq!(json["istmo.body"], "Heart rate high");

    {
        let request = seen.lock().unwrap()[0].clone();
        assert_eq!(header(&request, "ttl"), "60");
        assert_eq!(header(&request, "urgency"), "high");
        assert_eq!(header(&request, "topic"), "hr");
        assert_eq!(header(&request, "content-encoding"), "aes128gcm");
        let authorization = header(&request, "authorization");
        let rest = authorization.strip_prefix("vapid t=").unwrap();
        let (jwt, k) = rest.split_once(", k=").unwrap();
        assert_eq!(k, vapid_public);
        let (jwt_header, claims, input, signature) = jwt_parts(jwt);
        assert_eq!(jwt_header, json!({"typ": "JWT", "alg": "ES256"}));
        assert_eq!(claims["aud"], format!("http://{addr}"));
        assert_eq!(claims["sub"], "mailto:ops@example.com");
        ring::signature::UnparsedPublicKey::new(
            &ECDSA_P256_SHA256_FIXED,
            URL_SAFE_NO_PAD.decode(k).unwrap(),
        )
        .verify(input.as_bytes(), &signature)
        .unwrap();
    }

    let stale = Subscription::new(format!("http://{addr}/up/stale"), &p256dh, &auth_b64).unwrap();
    let gone = sender
        .send(Target::WebPush(&stale), &message)
        .await
        .unwrap_err();
    assert!(gone.drop_token());
    assert!(!gone.to_string().contains("stale"));

    // The default policy refuses a cleartext or internal endpoint.
    let strict = WebPushClient::with_transport(ReqwestTransport::new().unwrap());
    let refused = strict.send(&live, &message).await.unwrap_err();
    assert!(matches!(refused, SendError::Message(_)));

    // No APNs client configured.
    let missing = sender
        .send(
            Target::Apns {
                token: "aa",
                environment: ApnsEnvironment::Production,
            },
            &message,
        )
        .await
        .unwrap_err();
    assert!(matches!(missing, SendError::NotConfigured(Provider::Apns)));
}
