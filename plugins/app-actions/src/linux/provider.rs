//! `io.github.app_actions.Provider1`, which only the broker may call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use istmo_bus::Bus;
use istmo_core::CancelToken;
use istmo_core::sync::lock;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

use super::broker::BrokerAccess;
use super::wire::{self, BROKER, Error, Received, Sent};
use crate::Client;
use crate::context::Reporter;
use crate::service::{Call, Shared};

/// This app on the session bus, until it is dropped.
#[derive(Debug)]
pub(crate) struct Provider {
    bus: Bus,
    path: String,
}

impl Provider {
    /// `None` when there is no session bus. With `queue` the name of the app
    /// comes once the process that has it ends.
    pub(crate) fn start(shared: Arc<Shared>, queue: bool) -> Result<Option<Self>, String> {
        let bus = match Bus::session("istmo-actions-bus") {
            Ok(bus) => bus,
            Err(error) => {
                tracing::info!(%error, "no session bus, so only the command line runs actions");
                return Ok(None);
            }
        };
        let path = format!("/{}", shared.app_id.replace('.', "/").replace('-', "_"));
        istmo_bus::wait(serve(&bus, shared, &path, queue))?;
        Ok(Some(Self { bus, path }))
    }

    /// Tells the broker that the list of actions is another one.
    pub(crate) fn changed(&self) {
        let told = istmo_bus::wait(async {
            let emitter = SignalEmitter::new(&self.bus, self.path.as_str())?;
            Actions::manifest_changed(&emitter).await
        });
        if let Err(error) = told {
            tracing::warn!(%error, "the broker does not know that the actions changed");
        }
    }
}

async fn serve(
    connection: &Connection,
    shared: Arc<Shared>,
    path: &str,
    queue: bool,
) -> Result<(), String> {
    let name = shared.app_id.clone();
    let actions = Actions {
        shared,
        running: Arc::default(),
    };
    let failed = |error: zbus::Error| error.to_string();
    connection
        .object_server()
        .at(path, actions)
        .await
        .map_err(failed)?;
    let flags = if queue {
        RequestNameFlags::empty()
    } else {
        RequestNameFlags::DO_NOT_QUEUE
    };
    match connection
        .request_name_with_flags(name.as_str(), flags)
        .await
    {
        Ok(RequestNameReply::Exists) | Err(zbus::Error::NameTaken) => {
            Err(format!("another program has the name {name}"))
        }
        Ok(_) => Ok(()),
        Err(error) => Err(failed(error)),
    }
}

#[derive(Debug)]
struct Actions {
    shared: Arc<Shared>,
    running: Running,
}

type Running = Arc<Mutex<HashMap<String, CancelToken>>>;

/// Forgets the invocation when dropped, also when the call is.
struct Invocation {
    running: Running,
    id: String,
}

impl Drop for Invocation {
    fn drop(&mut self) {
        lock(&self.running).remove(&self.id);
    }
}

#[interface(name = "io.github.app_actions.Provider1")]
impl Actions {
    #[zbus(out_args("manifest"))]
    async fn get_manifest(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, Error> {
        require_broker(connection, &header).await?;
        Ok(self.shared.manifest().to_json().to_string())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the D-Bus signature plus zbus's own"
    )]
    #[zbus(out_args("result"))]
    async fn invoke(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        invocation: &str,
        action: &str,
        arguments: &str,
        mut options: Received,
    ) -> Result<Sent, Error> {
        require_broker(connection, &header).await?;
        let cancel = CancelToken::new();
        lock(&self.running).insert(invocation.to_owned(), cancel.clone());
        let _invocation = Invocation {
            running: Arc::clone(&self.running),
            id: invocation.to_owned(),
        };
        let arguments = if arguments.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(arguments)
                .map_err(|error| Error::InvalidArguments(error.to_string()))?
        };
        let name =
            wire::entry(&mut options, "client-name").unwrap_or_else(|| "A program".to_owned());
        // A broker older than the ids of clients gives none.
        let id: Option<String> = wire::entry(&mut options, "client-id");
        // The command line has ids of its own: see `run_here`.
        let key = id.as_ref().map(|id| format!("broker:{id}"));
        let client = Client {
            id: id.unwrap_or_else(|| format!("unverified:{name}")),
            name,
        };
        let access = BrokerAccess {
            connection: connection.clone(),
            invocation: invocation.to_owned(),
            own: self.shared.own_access(key, &client),
        };
        let (reporter, steps) = flume::unbounded::<(f64, String)>();
        let report: Reporter = Arc::new(move |fraction, message: &str| {
            let _ended = reporter.send((fraction, message.to_owned()));
        });
        let run = self.shared.run(Call {
            action: action.to_owned(),
            arguments,
            files: wire::received(&mut options),
            client,
            cancel,
            activation_token: wire::entry(&mut options, "activation-token"),
            report: Some(report),
            access: Some(Arc::new(access)),
        });
        // Only the broker, which tells the client.
        let emitter = emitter.set_destination(BROKER.try_into()?);
        let tell = async {
            while let Ok((fraction, message)) = steps.recv_async().await {
                if let Err(error) = Self::progress(&emitter, invocation, fraction, &message).await {
                    tracing::debug!(%error, "the progress of an action was not told");
                }
            }
            std::future::pending().await
        };
        wire::reply(futures_lite::future::or(run, tell).await?)
    }

    async fn cancel(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        invocation: &str,
    ) -> Result<(), Error> {
        require_broker(connection, &header).await?;
        lock(&self.running)
            .get(invocation)
            .ok_or_else(|| Error::NotFound(format!("“{invocation}” is not running")))?
            .cancel();
        Ok(())
    }

    #[zbus(signal)]
    async fn progress(
        emitter: &SignalEmitter<'_>,
        invocation: &str,
        fraction: f64,
        message: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn manifest_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// The broker asks the person before it calls; anyone else would skip that.
async fn require_broker(connection: &Connection, header: &Header<'_>) -> Result<(), Error> {
    let name = BusName::try_from(BROKER)?;
    let owner = DBusProxy::new(connection).await?.get_name_owner(name).await;
    match (owner, header.sender()) {
        (Ok(owner), Some(sender)) if owner.as_str() == sender.as_str() => Ok(()),
        _ => Err(Error::Denied(
            "only the App Actions broker may call this app".to_owned(),
        )),
    }
}
