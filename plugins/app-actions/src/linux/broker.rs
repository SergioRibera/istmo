//! What this app asks of the broker.

use zbus::Connection;

use super::wire::{self, Access1Proxy, Broker1Proxy, Error, MOST_FILES, Sent};
use crate::access::{AccessBackend, OwnAccess};
use crate::endpoint::RunRequest;
use crate::{Access, ActionError, BoxFuture, Grants, Offer, Outcome};

/// Asks through the broker, or in a window of the app when the broker does
/// not implement access.
#[derive(Debug)]
pub(super) struct BrokerAccess {
    pub(super) connection: Connection,
    pub(super) invocation: String,
    pub(super) own: OwnAccess,
}

impl BrokerAccess {
    async fn broker(&self) -> Result<Access1Proxy<'_>, ActionError> {
        Access1Proxy::new(&self.connection)
            .await
            .map_err(|error| Error::ZBus(error).into())
    }
}

impl AccessBackend for BrokerAccess {
    fn request<'a>(
        &'a self,
        offers: &'a [Offer],
        multiple: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, ActionError>> {
        Box::pin(async move {
            let asked: Vec<(&str, &str, &str)> = offers
                .iter()
                .map(|offer| {
                    (
                        offer.resource.as_str(),
                        offer.access.as_str(),
                        offer.title.as_str(),
                    )
                })
                .collect();
            let options = Sent::from([("multiple", multiple.into())]);
            let granted = self
                .broker()
                .await?
                .request_access(&self.invocation, &asked, options)
                .await;
            match granted {
                Err(error) if error.is_not_implemented() => {
                    self.own.request(offers, multiple).await
                }
                granted => Ok(granted?),
            }
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Grants, ActionError>> {
        Box::pin(async move {
            match self.broker().await?.list_access(&self.invocation).await {
                Err(error) if error.is_not_implemented() => self.own.list().await,
                granted => Ok(granted?
                    .into_iter()
                    .filter_map(|(resource, access)| Some((resource, Access::parse(&access)?)))
                    .collect()),
            }
        })
    }

    fn add(&self, created: Vec<(String, Access)>) -> BoxFuture<'_, Result<(), ActionError>> {
        Box::pin(async move {
            let new: Vec<(&str, &str)> = created
                .iter()
                .map(|(resource, access)| (resource.as_str(), access.as_str()))
                .collect();
            let added = self
                .broker()
                .await?
                .add_access(&self.invocation, &new)
                .await;
            match added {
                Err(error) if error.is_not_implemented() => self.own.add(created).await,
                added => Ok(added?),
            }
        })
    }
}

/// `None` when this session has no broker.
pub(crate) fn run_through_broker(
    app_id: &str,
    request: &RunRequest,
) -> Option<Result<Outcome, ActionError>> {
    zbus::block_on(async {
        let connection = Connection::session().await.ok()?;
        let broker = Broker1Proxy::new(&connection).await.ok()?;
        let files = match request.open_files() {
            Ok(files) if files.len() > MOST_FILES => {
                return Some(Err(ActionError::InvalidArguments(format!(
                    "a call takes at most {MOST_FILES} files"
                ))));
            }
            Ok(files) => files,
            Err(error) => return Some(Err(error)),
        };
        let mut options = Sent::from([("client-name", request.client.clone().into())]);
        if !files.is_empty() {
            match wire::passed(files) {
                Ok(files) => options.insert("files", files),
                Err(error) => return Some(Err(Error::ZBus(error).into())),
            };
        }
        let arguments = if request.arguments.is_null() {
            String::new()
        } else {
            request.arguments.to_string()
        };
        let reply = broker
            .invoke("1", app_id, &request.action, &arguments, options)
            .await;
        match reply {
            Err(error) if error.is_no_broker() => None,
            reply => Some(reply.map(wire::outcome).map_err(ActionError::from)),
        }
    })
}
