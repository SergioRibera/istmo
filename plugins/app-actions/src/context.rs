use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use istmo_core::CancelToken;

use crate::access::AccessBackend;
use crate::{Access, ActionError, Grants, Offer};

/// Who runs an action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Client {
    /// Tells clients apart, also after an update. It is no proof of who it
    /// is.
    pub id: String,
    /// The name to show.
    pub name: String,
}

pub(crate) type Reporter = Arc<dyn Fn(f64, &str) + Send + Sync>;

/// One run of an action.
#[derive(Clone)]
pub struct ActionContext {
    pub(crate) client: Client,
    pub(crate) cancel: CancelToken,
    pub(crate) activation_token: Option<String>,
    pub(crate) report: Option<Reporter>,
    pub(crate) access: Arc<dyn AccessBackend>,
}

impl ActionContext {
    /// Who runs it.
    #[must_use]
    pub const fn client(&self) -> &Client {
        &self.client
    }

    /// Trips when the client cancels.
    #[must_use]
    pub const fn cancel(&self) -> &CancelToken {
        &self.cancel
    }

    /// With this the app can bring its window to the front. Few clients
    /// have one.
    #[must_use]
    pub fn activation_token(&self) -> Option<&str> {
        self.activation_token.as_deref()
    }

    /// Tells the client how far the action is. `fraction` goes from 0 to 1;
    /// a negative one means that it is not known.
    pub fn progress(&self, fraction: f64, message: &str) {
        if let Some(report) = &self.report {
            report(fraction, message);
        }
    }

    /// # Errors
    ///
    /// [`ActionError::Cancelled`] once the client cancelled.
    pub fn check(&self) -> Result<(), ActionError> {
        if self.cancel.is_cancelled() {
            Err(ActionError::Cancelled("cancelled".to_owned()))
        } else {
            Ok(())
        }
    }

    /// Asks the person for one of `offers`, from the least to the most, and
    /// gives the one granted. There is no question when the client has one
    /// already.
    ///
    /// # Errors
    ///
    /// [`ActionError::Denied`] when they refuse.
    pub async fn request_access(&self, offers: &[Offer]) -> Result<String, ActionError> {
        self.ask(offers, false)
            .await?
            .into_iter()
            .next()
            .ok_or_else(ActionError::not_allowed)
    }

    /// Lets the person choose any number of `offers`, and gives those
    /// granted: none when they refuse.
    ///
    /// # Errors
    ///
    /// When it was cancelled or cannot be asked.
    pub async fn request_several(&self, offers: &[Offer]) -> Result<Vec<String>, ActionError> {
        self.ask(offers, true).await
    }

    /// What the client was given for good.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub async fn grants(&self) -> Result<Grants, ActionError> {
        self.access.list().await
    }

    /// Gives the client what this run created. Never use it for what was
    /// there before: the person is not asked.
    ///
    /// # Errors
    ///
    /// When it cannot be saved.
    pub async fn grant_created(&self, resource: String, access: Access) -> Result<(), ActionError> {
        self.access.add(vec![(resource, access)]).await
    }

    async fn ask(&self, offers: &[Offer], multiple: bool) -> Result<Vec<String>, ActionError> {
        if offers.is_empty() {
            return Ok(Vec::new());
        }
        // Leaving the request is what closes the question.
        unless_cancelled(&self.cancel, self.access.request(offers, multiple)).await?
    }
}

/// Waits for `work`, and drops it as soon as the client cancels.
pub(crate) async fn unless_cancelled<T>(
    cancel: &CancelToken,
    work: impl Future<Output = T>,
) -> Result<T, ActionError> {
    let mut work = pin!(work);
    let mut cancelled = pin!(cancel.cancelled());
    poll_fn(|context| {
        if cancelled.as_mut().poll(context).is_ready() {
            return Poll::Ready(Err(ActionError::Cancelled("cancelled".to_owned())));
        }
        work.as_mut().poll(context).map(Ok)
    })
    .await
}

impl fmt::Debug for ActionContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionContext")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}
