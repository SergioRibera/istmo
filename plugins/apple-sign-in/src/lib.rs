//! Sign in with Apple for [`istmo`](https://docs.rs/istmo).
//!
//! [`AppleSignIn`] runs the system Sign in with Apple sheet
//! (`ASAuthorizationAppleIDProvider` + `ASAuthorizationController`) and
//! returns what the app's server needs to create a session: the identity
//! token (a JWT), the one-time authorization code and the stable user
//! identifier, plus the name and email the user shares on the **first**
//! sign-in only.
//!
//! * iOS — the Swift backend under `native/ios`, registered by the
//!   generated `IstmoPluginRegistry`.
//! * macOS — `DesktopAppleSignIn` (built on macOS only) drives `AuthenticationServices` from
//!   Rust. It works in a signed `.app` bundle whose provisioning profile
//!   carries the Sign in with Apple capability; elsewhere it reports
//!   [`AppleSignInAvailability::NotBundled`].
//! * Android, Linux, Windows and the web — [`UnavailableAppleSignIn`]:
//!   Apple offers no native API there. Use `istmo-web-auth` with Apple's
//!   web flow (`https://appleid.apple.com/auth/authorize`) instead.
//!
//! Both apps and their servers must verify the identity token: signature
//! against Apple's public keys, `iss`, `aud` (the bundle id) and the
//! `nonce` claim. [`AppleIdRequest::with_nonce`] takes the **raw** nonce
//! the server issued and puts its SHA-256 (lowercase hex) in the request,
//! which is the value the token's `nonce` claim carries; the server
//! hashes its raw nonce the same way and compares.
//!
//! `Debug` output of the request and the credential redacts the tokens,
//! the nonce, the state, the user id, the email and the name
//! (`#[redact]`).

#![doc(html_root_url = "https://docs.rs/istmo-apple-sign-in")]

use std::fmt;

use istmo_macros::{message, plugin, stream};
use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "AuthenticationServices through objc2: requests, delegate, notification observer"
)]
mod desktop;

#[cfg(target_os = "macos")]
pub use desktop::DesktopAppleSignIn;

/// Wire identifier for the Sign in with Apple plugin.
pub const APPLE_SIGN_IN_PLUGIN_ID: &str = "istmo.apple_sign_in";

/// Length of a SHA-256 digest written as lowercase hex.
const SHA256_HEX_LEN: usize = 64;

/// Contact information an app can ask for. Apple shares it on the first
/// sign-in of a user only; later sign-ins return the identifiers alone.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppleIdScope {
    /// The user's name (`ASAuthorization.Scope.fullName`).
    FullName,
    /// The user's email, real or a private relay address
    /// (`ASAuthorization.Scope.email`).
    Email,
}

/// One Sign in with Apple request.
///
/// Build it with [`AppleIdRequest::default`] and the `with_*` methods;
/// [`with_nonce`](Self::with_nonce) hashes the raw nonce for you.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct AppleIdRequest {
    /// Contact information to ask for. Empty asks for nothing but the
    /// identifiers.
    pub scopes: Vec<AppleIdScope>,
    /// SHA-256 of the raw nonce, 64 lowercase hex digits: the request's
    /// `nonce`, echoed in the identity token's `nonce` claim. Set it with
    /// [`with_nonce`](AppleIdRequest::with_nonce).
    #[redact]
    pub hashed_nonce: Option<String>,
    /// Opaque value returned unchanged in [`AppleIdCredential::state`].
    #[redact]
    pub state: Option<String>,
}

impl AppleIdRequest {
    /// Ask for `scope` too.
    #[must_use]
    pub fn with_scope(mut self, scope: AppleIdScope) -> Self {
        if !self.scopes.contains(&scope) {
            self.scopes.push(scope);
        }
        self
    }

    /// Bind the identity token to `raw_nonce`, the single-use random
    /// value the app's server issued: the request carries its SHA-256 in
    /// lowercase hex, the token's `nonce` claim echoes that hash, and the
    /// server compares the claim with the hash of the raw nonce it
    /// stored.
    #[must_use]
    pub fn with_nonce(mut self, raw_nonce: &str) -> Self {
        self.hashed_nonce = Some(sha256_hex(raw_nonce.as_bytes()));
        self
    }

    /// Return `state` in the credential, to tie the answer to the request.
    #[must_use]
    pub fn with_state(mut self, state: impl Into<String>) -> Self {
        self.state = Some(state.into());
        self
    }

    /// Check what the platforms would refuse or misread: a nonce that is
    /// not a SHA-256 in lowercase hex (most likely a raw nonce put in
    /// [`hashed_nonce`](Self::hashed_nonce) by hand) or a repeated scope.
    pub fn validate(&self) -> Result<(), AppleSignInError> {
        if let Some(hash) = &self.hashed_nonce
            && !is_sha256_hex(hash)
        {
            return Err(AppleSignInError::InvalidRequest(
                "hashed_nonce must be 64 lowercase hex digits; pass the raw nonce to \
                 AppleIdRequest::with_nonce"
                    .to_owned(),
            ));
        }
        for (index, scope) in self.scopes.iter().enumerate() {
            if self.scopes[..index].contains(scope) {
                return Err(AppleSignInError::InvalidRequest(format!(
                    "scope {scope:?} requested twice"
                )));
            }
        }
        Ok(())
    }
}

/// SHA-256 of `bytes` in lowercase hex.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(SHA256_HEX_LEN);
    for byte in digest {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn is_sha256_hex(value: &str) -> bool {
    value.len() == SHA256_HEX_LEN && value.bytes().all(|b| HEX.contains(&b))
}

/// The parts of a name the user shared (`PersonNameComponents`). Any part
/// may be missing; Apple fills given and family name.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct PersonName {
    /// Given (first) name.
    #[redact]
    pub given: Option<String>,
    /// Middle name.
    #[redact]
    pub middle: Option<String>,
    /// Family (last) name.
    #[redact]
    pub family: Option<String>,
    /// Nickname.
    #[redact]
    pub nickname: Option<String>,
    /// Prefix such as "Dr.".
    #[redact]
    pub prefix: Option<String>,
    /// Suffix such as "Jr.".
    #[redact]
    pub suffix: Option<String>,
}

impl PersonName {
    /// Whether no part is set (the platform returned an empty name).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.given.is_none()
            && self.middle.is_none()
            && self.family.is_none()
            && self.nickname.is_none()
            && self.prefix.is_none()
            && self.suffix.is_none()
    }
}

/// Apple's estimate of whether a real person signed in
/// (`ASUserDetectionStatus`). One signal for fraud checks, never proof.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RealUserStatus {
    /// The system cannot tell on this device.
    Unsupported,
    /// The system has not decided.
    Undetermined,
    /// The user very likely is a real person.
    LikelyReal,
}

/// A successful Sign in with Apple.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AppleIdCredential {
    /// Stable identifier of the user for this developer team: the
    /// identity token's `sub`. Keep it to check
    /// [`credential_state`](AppleSignIn::credential_state) later.
    #[redact]
    pub user: String,
    /// The identity token, a JWT signed by Apple. Verify it on the server.
    #[redact]
    pub identity_token: String,
    /// Short-lived, single-use authorization code. The server exchanges it
    /// at Apple's token endpoint for a refresh token (needed to revoke the
    /// user's tokens when the account is deleted).
    #[redact]
    pub authorization_code: String,
    /// The contact information the user agreed to share; may be fewer
    /// scopes than requested.
    pub authorized_scopes: Vec<AppleIdScope>,
    /// The email the user chose to share (possibly a private relay
    /// address). First sign-in only.
    #[redact]
    pub email: Option<String>,
    /// The name the user chose to share. First sign-in only; store it,
    /// Apple will not send it again.
    pub full_name: Option<PersonName>,
    /// Whether the user looks like a real person.
    pub real_user_status: RealUserStatus,
    /// [`AppleIdRequest::state`], returned unchanged.
    #[redact]
    pub state: Option<String>,
}

/// Where a user stands with the app (`ASAuthorizationAppleIDProvider.CredentialState`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CredentialState {
    /// The user's authorization was revoked: sign them out.
    Revoked,
    /// The user is authorized.
    Authorized,
    /// The user never signed in to this app with this Apple ID.
    NotFound,
    /// The app moved to another developer team; migrate the user id.
    Transferred,
}

/// The system reported that the Apple ID credential was revoked
/// (`credentialRevokedNotification`): sign the user out and check
/// [`credential_state`](AppleSignIn::credential_state) for the stored
/// user.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CredentialRevoked {
    /// When the event arrived, milliseconds since the Unix epoch.
    pub received_at_unix_ms: u64,
}

/// Whether Sign in with Apple can run here.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppleSignInAvailability {
    /// The system API is there. A missing entitlement still fails at
    /// sign-in time.
    Available,
    /// macOS outside an `.app` bundle: entitlements, and with them Sign in
    /// with Apple, need a signed bundle.
    NotBundled,
    /// No native Sign in with Apple on this platform (Android, Linux,
    /// Windows, the web): use `istmo-web-auth` with Apple's web flow.
    Unsupported,
}

/// Why a Sign in with Apple call failed. Variants follow
/// `ASAuthorizationError.Code` where one applies.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AppleSignInError {
    /// The user closed the sheet (`canceled`).
    Cancelled,
    /// The authorization failed (`failed`), with the system's message.
    Failed(String),
    /// The system answered with something unusable (`invalidResponse`),
    /// or a credential without identity token or authorization code.
    InvalidResponse(String),
    /// The request was not handled (`notHandled`).
    NotHandled,
    /// The request needed UI it was not allowed to show (`notInteractive`).
    NotInteractive,
    /// The authorization failed for a reason the system does not give
    /// (`unknown`; also what a missing entitlement tends to produce).
    Unknown(String),
    /// The request is malformed (see [`AppleIdRequest::validate`]).
    InvalidRequest(String),
    /// Another sign-in of this process is still showing.
    AlreadyInProgress,
    /// No native Sign in with Apple here, with the reason.
    Unavailable(String),
    /// Any other platform failure, with its message.
    Backend(String),
}

impl fmt::Display for AppleSignInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Sign in with Apple cancelled by the user"),
            Self::Failed(msg) => write!(f, "Sign in with Apple failed: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "invalid Sign in with Apple response: {msg}"),
            Self::NotHandled => f.write_str("Sign in with Apple request not handled"),
            Self::NotInteractive => {
                f.write_str("Sign in with Apple needed UI it was not allowed to show")
            }
            Self::Unknown(msg) => {
                write!(f, "Sign in with Apple failed for an unknown reason: {msg}")
            }
            Self::InvalidRequest(msg) => write!(f, "invalid Sign in with Apple request: {msg}"),
            Self::AlreadyInProgress => f.write_str("a Sign in with Apple request is in progress"),
            Self::Unavailable(msg) => write!(f, "Sign in with Apple unavailable: {msg}"),
            Self::Backend(msg) => write!(f, "Sign in with Apple backend error: {msg}"),
        }
    }
}

impl std::error::Error for AppleSignInError {}

/// Recover the typed error from a failed [`AppleSignInClient`] call.
impl From<istmo_core::IstmoError> for AppleSignInError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| Self::Backend(format!("decode plugin error payload: {e}")),
                    |(err, _)| err,
                )
            }
            other => Self::Backend(other.to_string()),
        }
    }
}

/// The plugin trait.
#[plugin(name = "istmo.apple_sign_in", crate = "::istmo_core")]
pub trait AppleSignIn {
    /// Whether Sign in with Apple can run here.
    async fn availability(&self) -> AppleSignInAvailability;

    /// Show the Sign in with Apple sheet and return the credential.
    async fn sign_in(&self, request: AppleIdRequest)
    -> Result<AppleIdCredential, AppleSignInError>;

    /// Where `user` (an [`AppleIdCredential::user`]) stands with the app.
    /// Check it at launch: a revoked or missing credential means sign
    /// out.
    async fn credential_state(&self, user: String) -> Result<CredentialState, AppleSignInError>;

    /// One item each time the system revokes the app's Apple ID
    /// credential while the stream is open. Ends at once where Sign in
    /// with Apple is unavailable.
    #[stream]
    fn revocations(&self) -> CredentialRevoked;
}

impl AppleSignInClient {
    /// [`sign_in`](Self::sign_in) after [`AppleIdRequest::validate`], with
    /// the error decoded.
    pub async fn sign_in_checked(
        &self,
        request: AppleIdRequest,
    ) -> Result<AppleIdCredential, AppleSignInError> {
        request.validate()?;
        self.sign_in(request).await.map_err(AppleSignInError::from)
    }

    /// [`credential_state`](Self::credential_state) with the error decoded.
    pub async fn state_of(&self, user: &str) -> Result<CredentialState, AppleSignInError> {
        self.credential_state(user.to_owned())
            .await
            .map_err(AppleSignInError::from)
    }
}

/// Backend for targets without native Sign in with Apple.
///
/// Android, Linux, Windows and the web have none: it reports
/// [`AppleSignInAvailability::Unsupported`], fails every call with
/// [`AppleSignInError::Unavailable`] and ends every revocation stream at
/// once. Apps there use `istmo-web-auth` with Apple's web flow.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableAppleSignIn;

impl UnavailableAppleSignIn {
    fn error() -> AppleSignInError {
        AppleSignInError::Unavailable(
            "no native Sign in with Apple on this platform; use istmo-web-auth with \
             Apple's web flow"
                .to_owned(),
        )
    }
}

impl AppleSignIn for UnavailableAppleSignIn {
    async fn availability(&self) -> AppleSignInAvailability {
        AppleSignInAvailability::Unsupported
    }

    async fn sign_in(
        &self,
        _request: AppleIdRequest,
    ) -> Result<AppleIdCredential, AppleSignInError> {
        Err(Self::error())
    }

    async fn credential_state(&self, _user: String) -> Result<CredentialState, AppleSignInError> {
        Err(Self::error())
    }

    fn revocations(&self) -> flume::Receiver<CredentialRevoked> {
        // The sender goes away at once: the stream ends.
        flume::bounded(1).1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_is_hashed_to_lowercase_hex() {
        // SHA-256("abc"), FIPS 180-2 appendix B.1.
        let request = AppleIdRequest::default().with_nonce("abc");
        assert_eq!(
            request.hashed_nonce.as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(request.validate(), Ok(()));
    }

    #[test]
    fn a_raw_nonce_in_the_hash_field_is_refused() {
        let request = AppleIdRequest {
            hashed_nonce: Some("raw-server-nonce".to_owned()),
            ..AppleIdRequest::default()
        };
        assert!(matches!(
            request.validate(),
            Err(AppleSignInError::InvalidRequest(_))
        ));
        let upper = AppleIdRequest {
            hashed_nonce: Some(
                "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD".into(),
            ),
            ..AppleIdRequest::default()
        };
        assert!(upper.validate().is_err());
    }

    #[test]
    fn scopes_are_kept_once() {
        let request = AppleIdRequest::default()
            .with_scope(AppleIdScope::Email)
            .with_scope(AppleIdScope::Email)
            .with_scope(AppleIdScope::FullName);
        assert_eq!(
            request.scopes,
            [AppleIdScope::Email, AppleIdScope::FullName]
        );
        let doubled = AppleIdRequest {
            scopes: vec![AppleIdScope::Email, AppleIdScope::Email],
            ..AppleIdRequest::default()
        };
        assert!(doubled.validate().is_err());
    }
}
