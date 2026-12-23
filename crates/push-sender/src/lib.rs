//! Sends push messages from an app server to the devices that registered
//! with `istmo-notifications` (feature `push`).
//!
//! * [`ApnsClient`]: Apple Push Notification service over HTTP/2 with
//!   token-based authentication (a `.p8` key signed as an ES256 JWT).
//! * [`FcmClient`]: Firebase Cloud Messaging HTTP v1 with a service
//!   account (an RS256 JWT exchanged for a cached OAuth2 access token).
//! * [`WebPushClient`]: Web Push and UnifiedPush endpoints (RFC 8030),
//!   payload encrypted per RFC 8291, VAPID per RFC 8292.
//! * [`Sender`]: the clients an app configured, dispatching on a
//!   [`Target`].
//!
//! Every client builds the same [`Message`] into the payload the
//! `istmo-notifications` device side reads (see [`payload`]): Android
//! and web receive data messages that the plugin renders through the
//! app's channels, so lock-screen visibility and channel settings
//! apply; Apple receives an alert the system shows, with a category the
//! plugin registers per [`Visibility`].
//!
//! Failures are typed ([`SendError`]); [`SendError::drop_token`] says
//! when the token or endpoint is gone for good and must be deleted.
//! Nothing in this crate logs, and no error message carries a device
//! token, an endpoint URL or payload content.
//!
//! # Transport
//!
//! Clients are generic over a [`Transport`]. The default
//! `ReqwestTransport` (feature `reqwest`) needs a Tokio runtime; any
//! other executor plugs in its own HTTP client through the trait.
//!
//! # Example
//!
//! ```no_run
//! # #[cfg(feature = "reqwest")]
//! # async fn demo(p8: &str, token: &str) -> Result<(), istmo_push_sender::SendError> {
//! use istmo_push_sender::{Alert, ApnsClient, ApnsEnvironment, ApnsKey, Message, Visibility};
//!
//! let key = ApnsKey::from_p8_pem(p8, "ABC123DEFG", "TEAMID1234")?;
//! let apns = ApnsClient::new(key, "com.example.myos")?;
//! let message = Message::alert(
//!     Alert::new("New message from your coach")
//!         .with_body("Session moved to 18:00")
//!         .with_channel("messages")
//!         .with_visibility(Visibility::Private),
//! )
//! .with_id("msg-42");
//! match apns.send(token, ApnsEnvironment::Production, &message).await {
//!     Ok(_) => {}
//!     Err(err) if err.drop_token() => { /* delete the token */ }
//!     Err(err) => return Err(err),
//! }
//! # Ok(()) }
//! ```

#![doc(html_root_url = "https://docs.rs/istmo-push-sender")]
#![warn(missing_docs)]
#![allow(
    clippy::redundant_pub_crate,
    reason = "crate-private items in private modules stay `pub(crate)` for `unreachable_pub`"
)]
#![allow(
    clippy::doc_markdown,
    reason = "product names (UnifiedPush, OAuth2, TestFlight) are prose, not code"
)]

mod apns;
mod b64;
mod error;
mod fcm;
mod jwt;
mod message;
pub mod payload;
mod sender;
mod transport;
mod webpush;

pub use apns::{ApnsClient, ApnsEnvironment, ApnsKey};
pub use error::{CredentialsError, MessageError, Provider, SendError, TransportError};
pub use fcm::{FcmClient, ServiceAccount};
pub use message::{
    Alert, MAX_COLLAPSE_LEN, MAX_ID_LEN, MAX_USER_DATA_LEN, Message, Priority, Visibility,
};
pub use sender::{Delivered, Sender, Target};
#[cfg(feature = "reqwest")]
pub use transport::ReqwestTransport;
pub use transport::{HttpRequest, HttpResponse, Transport};
pub use webpush::{
    EndpointPolicy, GeneratedVapidKey, Subscription, VapidKey, WebPushClient, encrypt_aes128gcm,
};
