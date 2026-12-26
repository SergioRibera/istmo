//! The session bus for a backend whose calls block.
//!
//! zbus runs a connection on the runtime it was built in, and with its
//! `tokio` feature (which any crate of the app can turn on) that runtime
//! only runs while a thread is inside `zbus::block_on`. A named thread
//! stays there for as long as the backend uses the connection, and
//! everybody else waits with [`wait`], which runs nothing and so also works
//! inside a task of another runtime, where `zbus::block_on` panics.

use std::num::NonZeroUsize;
use std::ops::Deref;
use std::sync::Arc;

use futures_lite::{Stream, StreamExt};
use zbus::fdo::{DBusProxy, NameOwnerChangedStream, RequestNameFlags, RequestNameReply};
use zbus::{Connection, MessageStream};

use super::{platform, spawn};
use crate::{NotificationError, PlatformError};

/// Blocks this thread until `future` is done.
pub(super) fn wait<F: Future>(future: F) -> F::Output {
    pollster::block_on(future)
}

/// The connection of a backend, and what keeps its runtime running.
#[derive(Debug, Clone)]
pub(super) struct Bus {
    conn: Connection,
    /// The thread of the runtime ends when the last clone is dropped.
    _running: Arc<flume::Sender<()>>,
}

impl Deref for Bus {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl Bus {
    /// Over `given`, or a connection of its own to the session bus.
    pub(super) fn open(given: Option<Connection>) -> Result<Self, NotificationError> {
        let (running, stopped) = flume::bounded::<()>(0);
        let (opened, connection) = flume::bounded(1);
        spawn("istmo-notif-bus", move || {
            zbus::block_on(async move {
                let conn = match given {
                    Some(conn) => Ok(conn),
                    None => Connection::session().await,
                };
                let _sent = opened.send(conn);
                let _dropped = stopped.recv_async().await;
            });
        })?;
        let conn = connection
            .recv()
            .map_err(|_closed| {
                NotificationError::Platform(PlatformError {
                    code: 0,
                    message: "the session bus thread ended".to_owned(),
                })
            })?
            .map_err(platform)?;
        Ok(Self {
            conn,
            _running: Arc::new(running),
        })
    }

    /// The messages `rule` matches, at most `queued` of them waiting.
    pub(super) fn signals(
        &self,
        rule: zbus::match_rule::Builder<'_>,
        queued: usize,
    ) -> zbus::Result<Items<MessageStream>> {
        wait(MessageStream::for_match_rule(
            rule.build()?,
            &self.conn,
            NonZeroUsize::new(queued),
        ))
        .map(Items)
    }

    /// The unique name that owns `name`.
    pub(super) fn owner_of(&self, name: &'static str) -> Option<String> {
        wait(async {
            let proxy = DBusProxy::new(&self.conn).await.ok()?;
            let owner = proxy.get_name_owner(name.try_into().ok()?).await.ok()?;
            Some(owner.to_string())
        })
    }

    /// The changes of owner of `name`.
    pub(super) fn owner_changes(
        &self,
        name: &'static str,
    ) -> zbus::Result<Items<NameOwnerChangedStream>> {
        wait(async {
            DBusProxy::new(&self.conn)
                .await?
                .receive_name_owner_changed_with_args(&[(0, name)])
                .await
                .map(Items)
        })
    }

    /// Takes `name` when it is free; whether this connection owns it.
    pub(super) fn claim(&self, name: &str) -> bool {
        wait(self.request_name_with_flags(name, RequestNameFlags::DO_NOT_QUEUE)).is_ok_and(
            |reply| {
                matches!(
                    reply,
                    RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
                )
            },
        )
    }
}

/// The items of a stream, waited for one by one: nothing of the bus is held
/// while the caller handles one, which may call the bus itself.
pub(super) struct Items<S>(pub(super) S);

impl<S: Stream + Unpin> Iterator for Items<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<S::Item> {
        wait(self.0.next())
    }
}
