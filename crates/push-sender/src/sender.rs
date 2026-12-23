//! One entry point for every provider.

use crate::{
    ApnsClient, ApnsEnvironment, FcmClient, Message, Provider, SendError, Subscription, Transport,
    WebPushClient,
};

/// A send the provider accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Delivered {
    /// Which provider accepted it.
    pub provider: Provider,
    /// The provider's id for the message (APNs `apns-id`, FCM `name`).
    pub message_id: Option<String>,
    /// The notification id the device uses (generated when the message
    /// had an alert and no id): a later message with it replaces this one.
    pub notification_id: Option<String>,
}

/// Where a message goes: what the device's `PushRegistration` holds.
#[derive(Debug, Clone, Copy)]
pub enum Target<'a> {
    /// An APNs device token (hex) and its environment.
    Apns {
        /// Device token.
        token: &'a str,
        /// Environment the token belongs to.
        environment: ApnsEnvironment,
    },
    /// An FCM registration token.
    Fcm {
        /// Registration token.
        token: &'a str,
    },
    /// A browser push subscription.
    WebPush(&'a Subscription),
    /// A UnifiedPush endpoint with its keys.
    UnifiedPush(&'a Subscription),
}

impl Target<'_> {
    /// The provider of this target.
    #[must_use]
    pub const fn provider(&self) -> Provider {
        match self {
            Self::Apns { .. } => Provider::Apns,
            Self::Fcm { .. } => Provider::Fcm,
            Self::WebPush(_) => Provider::WebPush,
            Self::UnifiedPush(_) => Provider::UnifiedPush,
        }
    }
}

/// The provider clients an app server configured.
#[derive(Debug)]
pub struct Sender<T> {
    apns: Option<ApnsClient<T>>,
    fcm: Option<FcmClient<T>>,
    web: Option<WebPushClient<T>>,
}

impl<T> Default for Sender<T> {
    fn default() -> Self {
        Self {
            apns: None,
            fcm: None,
            web: None,
        }
    }
}

impl<T: Transport> Sender<T> {
    /// Adds the APNs client.
    #[must_use]
    pub fn with_apns(mut self, client: ApnsClient<T>) -> Self {
        self.apns = Some(client);
        self
    }

    /// Adds the FCM client.
    #[must_use]
    pub fn with_fcm(mut self, client: FcmClient<T>) -> Self {
        self.fcm = Some(client);
        self
    }

    /// Adds the client for Web Push and UnifiedPush endpoints.
    #[must_use]
    pub fn with_web_push(mut self, client: WebPushClient<T>) -> Self {
        self.web = Some(client);
        self
    }

    /// Sends `message` to `target` with the matching client.
    pub async fn send(
        &self,
        target: Target<'_>,
        message: &Message,
    ) -> Result<Delivered, SendError> {
        let missing = || SendError::NotConfigured(target.provider());
        match target {
            Target::Apns { token, environment } => {
                self.apns
                    .as_ref()
                    .ok_or_else(missing)?
                    .send(token, environment, message)
                    .await
            }
            Target::Fcm { token } => {
                self.fcm
                    .as_ref()
                    .ok_or_else(missing)?
                    .send(token, message)
                    .await
            }
            Target::WebPush(subscription) => {
                self.web
                    .as_ref()
                    .ok_or_else(missing)?
                    .send_as(Provider::WebPush, subscription, message)
                    .await
            }
            Target::UnifiedPush(subscription) => {
                self.web
                    .as_ref()
                    .ok_or_else(missing)?
                    .send_as(Provider::UnifiedPush, subscription, message)
                    .await
            }
        }
    }
}
