//! Web Push and UnifiedPush: RFC 8030 delivery, RFC 8291 message
//! encryption (`aes128gcm`, RFC 8188), RFC 8292 VAPID.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use http::{Method, Uri};
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde_json::json;

use crate::jwt::{Es256, unix_now};
use crate::payload::{self, WEB_PUSH_MAX_PLAINTEXT};
use crate::sender::Delivered;
use crate::{
    CredentialsError, HttpResponse, Message, MessageError, Priority, Provider, SendError,
    Transport, b64,
};

/// Record size written in the header: one record holds the whole
/// message.
const RECORD_SIZE: u32 = 4096;
/// Default `TTL`: four weeks, what push services keep at most.
const DEFAULT_TTL: u64 = 28 * 24 * 3600;
/// VAPID JWTs live 12 hours (RFC 8292 allows up to 24) and are reused
/// for 11.
const VAPID_LIFETIME: u64 = 12 * 3600;
const VAPID_REUSE: Duration = Duration::from_secs(11 * 3600);
/// UnifiedPush: endpoints are at most 1000 bytes.
const MAX_ENDPOINT_LEN: usize = 1000;

/// A browser `PushSubscription` or a UnifiedPush endpoint with its
/// keys, as the device side reports them (`endpoint`, `p256dh`,
/// `auth`).
#[derive(Clone, PartialEq, Eq)]
pub struct Subscription {
    endpoint: String,
    p256dh: Vec<u8>,
    auth: Vec<u8>,
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The endpoint is a bearer capability: never printed.
        f.debug_struct("Subscription").finish_non_exhaustive()
    }
}

impl Subscription {
    /// From the endpoint URL and the base64url (or base64) `p256dh`
    /// public key and `auth` secret.
    pub fn new(
        endpoint: impl Into<String>,
        p256dh: &str,
        auth: &str,
    ) -> Result<Self, MessageError> {
        let p256dh = b64::decode_any(p256dh).ok_or(MessageError::BadTarget("p256dh"))?;
        let auth = b64::decode_any(auth).ok_or(MessageError::BadTarget("auth"))?;
        Self::from_raw(endpoint, p256dh, auth)
    }

    /// From decoded keys: a 65-byte uncompressed P-256 point and a
    /// 16-byte secret.
    pub fn from_raw(
        endpoint: impl Into<String>,
        p256dh: Vec<u8>,
        auth: Vec<u8>,
    ) -> Result<Self, MessageError> {
        let endpoint = endpoint.into();
        if endpoint.is_empty() || endpoint.len() > MAX_ENDPOINT_LEN {
            return Err(MessageError::BadTarget("endpoint length"));
        }
        if p256dh.len() != 65 || p256dh[0] != 4 {
            return Err(MessageError::BadTarget(
                "p256dh is not an uncompressed P-256 point",
            ));
        }
        if auth.len() != 16 {
            return Err(MessageError::BadTarget("auth is not 16 bytes"));
        }
        Ok(Self {
            endpoint,
            p256dh,
            auth,
        })
    }

    /// The endpoint URL (a bearer capability: do not log it).
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

/// The application server's VAPID key pair (RFC 8292). Its public key
/// is the `applicationServerKey` the device subscribes with.
pub struct VapidKey {
    signer: Es256,
}

impl fmt::Debug for VapidKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VapidKey")
            .field("public_key", &self.public_key_base64url())
            .finish_non_exhaustive()
    }
}

/// A fresh VAPID key pair: store `pkcs8_pem` as a secret, configure
/// `public_key` on the devices.
#[derive(Debug)]
pub struct GeneratedVapidKey {
    /// The key, ready to sign.
    pub key: VapidKey,
    /// PKCS#8 PEM of the private key.
    pub pkcs8_pem: String,
    /// Uncompressed public key, base64url (87 characters).
    pub public_key: String,
}

impl VapidKey {
    /// From a PKCS#8 PEM (`openssl genpkey -algorithm EC -pkeyopt
    /// ec_paramgen_curve:P-256`, then `openssl pkcs8 -topk8 -nocrypt`).
    pub fn from_pkcs8_pem(pem: &str) -> Result<Self, CredentialsError> {
        let der = b64::pem_body(pem, "PRIVATE KEY")
            .ok_or(CredentialsError::Malformed("not a PEM private key"))?;
        Self::from_pkcs8_der(&der)
    }

    /// From PKCS#8 DER bytes.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, CredentialsError> {
        Es256::from_pkcs8(der).map(|signer| Self { signer })
    }

    /// From the base64url raw private scalar (32 bytes) and public point
    /// (65 bytes), the format most Web Push libraries print.
    pub fn from_base64url(private: &str, public: &str) -> Result<Self, CredentialsError> {
        let private = b64::decode_any(private).ok_or(CredentialsError::Malformed("private key"))?;
        let public = b64::decode_any(public).ok_or(CredentialsError::Malformed("public key"))?;
        Es256::from_raw(&private, &public).map(|signer| Self { signer })
    }

    /// A new random key pair.
    pub fn generate() -> Result<GeneratedVapidKey, CredentialsError> {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| CredentialsError::Signing)?;
        let key = Self::from_pkcs8_der(pkcs8.as_ref())?;
        let public_key = key.public_key_base64url();
        let body =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pkcs8.as_ref());
        let mut pkcs8_pem = String::from("-----BEGIN PRIVATE KEY-----\n");
        for line in body.as_bytes().chunks(64) {
            pkcs8_pem.push_str(&String::from_utf8_lossy(line));
            pkcs8_pem.push('\n');
        }
        pkcs8_pem.push_str("-----END PRIVATE KEY-----\n");
        Ok(GeneratedVapidKey {
            key,
            pkcs8_pem,
            public_key,
        })
    }

    /// The uncompressed public key, base64url.
    #[must_use]
    pub fn public_key_base64url(&self) -> String {
        b64::url(self.signer.public_key())
    }
}

/// Which endpoint URLs a [`WebPushClient`] posts to. Endpoints come from
/// devices, so a hostile one could point the server at an internal
/// address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EndpointPolicy {
    /// `https` only, and no `localhost` or IP literal outside the global
    /// unicast ranges (RFC 1918, RFC 4193, loopback, link-local, CGNAT).
    /// A host name resolving to such an address is the transport's to
    /// refuse (UnifiedPush asks servers to check after resolution).
    #[default]
    Public,
    /// Any `http` or `https` URL (tests, a self-hosted distributor on a
    /// private network).
    Any,
}

impl EndpointPolicy {
    fn admits(self, uri: &Uri) -> bool {
        let scheme = uri.scheme_str();
        let Some(host) = uri.host() else {
            return false;
        };
        match self {
            Self::Any => matches!(scheme, Some("https" | "http")),
            Self::Public => scheme == Some("https") && is_public_host(host),
        }
    }
}

fn is_public_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.eq_ignore_ascii_case("localhost") || bare.ends_with(".localhost") {
        return false;
    }
    match bare.parse::<IpAddr>() {
        Err(_) => true,
        Ok(IpAddr::V4(ip)) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
                || (a == 100 && (64..128).contains(&b)))
        }
        Ok(IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            !(ip.is_loopback()
                || ip.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || ip.to_ipv4_mapped().is_some())
        }
    }
}

/// Sends to Web Push and UnifiedPush endpoints.
pub struct WebPushClient<T> {
    transport: T,
    vapid: Option<(VapidKey, String)>,
    policy: EndpointPolicy,
    tokens: Mutex<HashMap<String, (String, Instant)>>,
}

impl<T> fmt::Debug for WebPushClient<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebPushClient")
            .field("vapid", &self.vapid.as_ref().map(|(k, _)| k))
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "reqwest")]
impl WebPushClient<crate::ReqwestTransport> {
    /// A client over [`crate::ReqwestTransport`] without VAPID (some
    /// UnifiedPush distributors accept that; browsers do not).
    pub fn new() -> Result<Self, SendError> {
        Ok(Self::with_transport(crate::ReqwestTransport::new()?))
    }
}

impl<T: Transport> WebPushClient<T> {
    /// A client over `transport`, without VAPID.
    #[must_use]
    pub fn with_transport(transport: T) -> Self {
        Self {
            transport,
            vapid: None,
            policy: EndpointPolicy::default(),
            tokens: Mutex::new(HashMap::new()),
        }
    }

    /// Signs every request with `key`. `subject` is a `mailto:` or
    /// `https:` contact the push service can reach.
    pub fn with_vapid(
        mut self,
        key: VapidKey,
        subject: impl Into<String>,
    ) -> Result<Self, SendError> {
        let subject = subject.into();
        if !(subject.starts_with("mailto:") || subject.starts_with("https:")) {
            return Err(MessageError::Field("vapid subject").into());
        }
        self.vapid = Some((key, subject));
        Ok(self)
    }

    /// Which endpoints may be posted to.
    #[must_use]
    pub const fn with_endpoint_policy(mut self, policy: EndpointPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Sends to a browser subscription.
    pub async fn send(
        &self,
        subscription: &Subscription,
        message: &Message,
    ) -> Result<Delivered, SendError> {
        self.send_as(Provider::WebPush, subscription, message).await
    }

    /// Sends to a UnifiedPush endpoint (same protocol; errors name
    /// UnifiedPush).
    pub async fn send_unified_push(
        &self,
        subscription: &Subscription,
        message: &Message,
    ) -> Result<Delivered, SendError> {
        self.send_as(Provider::UnifiedPush, subscription, message)
            .await
    }

    pub(crate) async fn send_as(
        &self,
        provider: Provider,
        subscription: &Subscription,
        message: &Message,
    ) -> Result<Delivered, SendError> {
        let uri: Uri = subscription
            .endpoint
            .parse()
            .map_err(|_| MessageError::BadTarget("endpoint is not a URL"))?;
        if !self.policy.admits(&uri) {
            return Err(MessageError::BadTarget("endpoint refused by the endpoint policy").into());
        }
        message.validate()?;
        let id = payload::resolve_id(message)?;
        let plaintext = payload::json_object(&payload::data_map(message, id.as_deref()));
        if plaintext.len() > WEB_PUSH_MAX_PLAINTEXT {
            return Err(
                payload::too_large(provider, plaintext.len(), WEB_PUSH_MAX_PLAINTEXT).into(),
            );
        }
        let body = encrypt_aes128gcm(&plaintext, &subscription.p256dh, &subscription.auth)?;
        let ttl = message.ttl.map_or(DEFAULT_TTL, |t| t.as_secs());
        let mut builder = http::Request::builder()
            .method(Method::POST)
            .uri(uri.clone())
            .header("ttl", ttl.to_string())
            .header(
                "urgency",
                match message.effective_priority() {
                    Priority::High => "high",
                    Priority::Normal => "normal",
                },
            )
            .header(http::header::CONTENT_ENCODING, "aes128gcm")
            .header(http::header::CONTENT_TYPE, "application/octet-stream");
        if let Some(key) = &message.collapse_key {
            builder = builder.header("topic", topic(key));
        }
        if let Some(authorization) = self.vapid_header(&uri)? {
            builder = builder.header(http::header::AUTHORIZATION, authorization);
        }
        let request = builder
            .body(body)
            .map_err(|_| MessageError::BadTarget("endpoint"))?;
        let response = self.transport.send(request).await?;
        Self::outcome(provider, &response, id)
    }

    /// `vapid t=<jwt>, k=<public key>` for the endpoint's origin.
    fn vapid_header(&self, uri: &Uri) -> Result<Option<String>, SendError> {
        let Some((key, subject)) = &self.vapid else {
            return Ok(None);
        };
        let audience = origin(uri).ok_or(MessageError::BadTarget("endpoint origin"))?;
        let jwt = {
            let mut tokens = self
                .tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match tokens.get(&audience) {
                Some((jwt, issued)) if issued.elapsed() < VAPID_REUSE => jwt.clone(),
                _ => {
                    let jwt = key.signer.sign(
                    &json!({"typ": "JWT", "alg": "ES256"}),
                    &json!({"aud": audience, "exp": unix_now() + VAPID_LIFETIME, "sub": subject}),
                )?;
                    // Bounded: one entry per push service origin in practice.
                    if tokens.len() > 64 {
                        tokens.clear();
                    }
                    tokens.insert(audience, (jwt.clone(), Instant::now()));
                    jwt
                }
            }
        };
        Ok(Some(format!(
            "vapid t={jwt}, k={}",
            key.public_key_base64url()
        )))
    }

    fn outcome(
        provider: Provider,
        response: &HttpResponse,
        id: Option<String>,
    ) -> Result<Delivered, SendError> {
        let status = response.status().as_u16();
        Err(match status {
            200..=299 => {
                return Ok(Delivered {
                    provider,
                    message_id: None,
                    notification_id: id,
                });
            }
            // RFC 8030: 404 for an expired subscription; 410 is what push
            // services answer for an unsubscribed one.
            404 | 410 => SendError::Gone {
                provider,
                reason: status.to_string(),
                since_ms: None,
            },
            401 | 403 => SendError::Auth {
                provider,
                status,
                reason: None,
            },
            413 => SendError::TooLarge { provider },
            429 => SendError::RateLimited {
                provider,
                retry_after: crate::error::retry_after(response),
            },
            500..=599 => SendError::Unavailable {
                provider,
                status,
                retry_after: crate::error::retry_after(response),
            },
            _ => SendError::Rejected {
                provider,
                status,
                reason: None,
            },
        })
    }
}

/// The ASCII serialization of the URI's origin (`https://host[:port]`).
fn origin(uri: &Uri) -> Option<String> {
    let scheme = uri.scheme_str()?;
    let host = uri.host()?;
    Some(uri.port_u16().map_or_else(
        || format!("{scheme}://{host}"),
        |port| format!("{scheme}://{host}:{port}"),
    ))
}

/// RFC 8030 `Topic`: at most 32 characters of the base64url alphabet.
/// Other keys are hashed into one.
fn topic(key: &str) -> String {
    let valid = !key.is_empty()
        && key.len() <= 32
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if valid {
        return key.to_owned();
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    let mut text = b64::url(digest.as_ref());
    text.truncate(32);
    text
}

/// An HKDF output length.
struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[&[u8]], out: &mut [u8]) -> Result<(), CredentialsError> {
    Salt::new(HKDF_SHA256, salt)
        .extract(ikm)
        .expand(info, Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .map_err(|_| CredentialsError::Signing)
}

/// Encrypts `plaintext` per RFC 8291 into a whole request body.
///
/// `ua_public` is the user agent's 65-byte uncompressed point and
/// `auth` its secret; a fresh ephemeral key and salt are used, in one
/// `aes128gcm` record (header + record are returned).
pub fn encrypt_aes128gcm(
    plaintext: &[u8],
    ua_public: &[u8],
    auth: &[u8],
) -> Result<Vec<u8>, SendError> {
    let rng = SystemRandom::new();
    let private =
        EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(|_| CredentialsError::Signing)?;
    let as_public = private
        .compute_public_key()
        .map_err(|_| CredentialsError::Signing)?
        .as_ref()
        .to_vec();
    let secret = agree_ephemeral(
        private,
        &UnparsedPublicKey::new(&ECDH_P256, ua_public),
        <[u8]>::to_vec,
    )
    .map_err(|_| MessageError::BadTarget("p256dh is not a valid P-256 point"))?;
    let mut salt = [0_u8; 16];
    rng.fill(&mut salt).map_err(|_| CredentialsError::Signing)?;
    Ok(encrypt_with(
        &secret, &as_public, ua_public, auth, &salt, plaintext,
    )?)
}

/// The deterministic part of RFC 8291 §3.4 / RFC 8188, given the ECDH
/// secret and the salt.
fn encrypt_with(
    ecdh_secret: &[u8],
    as_public: &[u8],
    ua_public: &[u8],
    auth: &[u8],
    salt: &[u8; 16],
    plaintext: &[u8],
) -> Result<Vec<u8>, CredentialsError> {
    let mut ikm = [0_u8; 32];
    hkdf(
        auth,
        ecdh_secret,
        &[b"WebPush: info\0", ua_public, as_public],
        &mut ikm,
    )?;
    let mut cek = [0_u8; 16];
    hkdf(salt, &ikm, &[b"Content-Encoding: aes128gcm\0"], &mut cek)?;
    let mut nonce = [0_u8; 12];
    hkdf(salt, &ikm, &[b"Content-Encoding: nonce\0"], &mut nonce)?;

    let key = LessSafeKey::new(
        UnboundKey::new(&AES_128_GCM, &cek).map_err(|_| CredentialsError::Signing)?,
    );
    let mut record = Vec::with_capacity(plaintext.len() + 17);
    record.extend_from_slice(plaintext);
    // Delimiter of the last (only) record; no padding.
    record.push(2);
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut record,
    )
    .map_err(|_| CredentialsError::Signing)?;

    let id_len = u8::try_from(as_public.len()).map_err(|_| CredentialsError::Signing)?;
    let mut body = Vec::with_capacity(21 + as_public.len() + record.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(id_len);
    body.extend_from_slice(as_public);
    body.extend_from_slice(&record);
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Vec<u8> {
        b64::decode_any(text).unwrap()
    }

    /// RFC 8291 Appendix A.
    #[test]
    fn rfc8291_test_vector() {
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let body = encrypt_with(
            &d("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            &d("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8"),
            &d("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
            &d("BTBZMqHH6r4Tts7J_aSIgg"),
            &salt,
            &d("V2hlbiBJIGdyb3cgdXAsIEkgd2FudCB0byBiZSBhIHdhdGVybWVsb24"),
        )
        .unwrap();
        let expected = d(
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN",
        );
        assert_eq!(body, expected);
    }

    #[test]
    fn topics_are_kept_or_hashed() {
        assert_eq!(topic("chat-7"), "chat-7");
        let hashed = topic("chat 7 with spaces");
        assert_eq!(hashed.len(), 32);
        assert!(
            hashed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
    }

    #[test]
    fn public_policy_refuses_internal_endpoints() {
        let ok = |u: &str| EndpointPolicy::Public.admits(&u.parse().unwrap());
        assert!(ok("https://fcm.googleapis.com/fcm/send/x"));
        assert!(!ok("http://push.example.net/x"));
        assert!(!ok("https://localhost/x"));
        assert!(!ok("https://10.0.0.2/x"));
        assert!(!ok("https://100.64.1.1/x"));
        assert!(!ok("https://[fd00::1]/x"));
        assert!(!ok("https://[::ffff:127.0.0.1]/x"));
        assert!(EndpointPolicy::Any.admits(&"http://127.0.0.1:8080/x".parse().unwrap()));
    }

    #[test]
    fn origin_keeps_explicit_ports() {
        assert_eq!(
            origin(&"https://push.example.net/a/b".parse().unwrap()).unwrap(),
            "https://push.example.net"
        );
        assert_eq!(
            origin(&"http://127.0.0.1:9/a".parse().unwrap()).unwrap(),
            "http://127.0.0.1:9"
        );
    }
}
