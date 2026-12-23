use istmo_core::HostCtx;

use super::{
    PushCapabilities, PushError, PushMessage, PushNotifications, PushRegistration,
    PushRegistrationEvent, PushRequest, PushUnavailable,
};

/// Push host for targets without a push service: every call fails with
/// [`PushError::Unavailable`] and its reason, the streams end at once.
///
/// The default reason is [`PushUnavailable::Desktop`]: Linux, Windows
/// and macOS apps register it (macOS APNs is not wired yet), and receive
/// server messages over their own connection while running.
///
/// ```rust,ignore
/// runtime.register_host(PushNotificationsHost::new(UnavailablePush::default()));
/// ```
#[derive(Debug, Clone, Copy)]
pub struct UnavailablePush {
    reason: PushUnavailable,
}

impl Default for UnavailablePush {
    fn default() -> Self {
        Self::new(PushUnavailable::Desktop)
    }
}

impl UnavailablePush {
    /// A host failing with `reason`.
    #[must_use]
    pub const fn new(reason: PushUnavailable) -> Self {
        Self { reason }
    }
}

impl PushNotifications for UnavailablePush {
    async fn capabilities(&self, _ctx: HostCtx) -> PushCapabilities {
        PushCapabilities {
            backend: "unavailable".to_owned(),
            providers: Vec::new(),
            background_delivery: false,
            distributors: Vec::new(),
        }
    }

    async fn register(
        &self,
        _ctx: HostCtx,
        _request: PushRequest,
    ) -> Result<PushRegistration, PushError> {
        Err(PushError::Unavailable(self.reason))
    }

    async fn registration(&self, _ctx: HostCtx) -> Result<Option<PushRegistration>, PushError> {
        Ok(None)
    }

    async fn unregister(&self, _ctx: HostCtx) -> Result<(), PushError> {
        Ok(())
    }

    fn registrations(&self) -> flume::Receiver<PushRegistrationEvent> {
        // The sender is dropped here: the stream ends at once.
        flume::bounded(1).1
    }

    fn messages(&self) -> flume::Receiver<PushMessage> {
        flume::bounded(1).1
    }
}
