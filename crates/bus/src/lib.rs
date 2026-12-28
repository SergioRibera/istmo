//! D-Bus connections for plugins whose calls block.
//!
//! zbus runs a connection on the runtime it was built in, and with its
//! `tokio` feature (which any crate of the app can turn on) that runtime
//! only runs while a thread is inside `zbus::block_on`. The thread of a
//! [`Bus`] stays there for as long as somebody uses the connection, and
//! everybody else waits with [`wait`], which runs nothing and so also works
//! inside a task of another runtime, where `zbus::block_on` panics.
//!
//! Internal to istmo's plugins; the crate is empty outside Linux.
#![cfg(target_os = "linux")]

use std::num::NonZeroUsize;
use std::ops::Deref;
use std::sync::Arc;

use futures_lite::{Stream, StreamExt, future};
use zbus::fdo::{DBusProxy, NameOwnerChangedStream, RequestNameFlags, RequestNameReply};
use zbus::names::{BusName, ErrorName};
use zbus::{Connection, DBusError, MessageStream};

/// Blocks this thread until `future` is done.
pub fn wait<F: Future>(future: F) -> F::Output {
    pollster::block_on(future)
}

/// A connection, and what keeps its runtime running.
#[derive(Debug, Clone)]
pub struct Bus {
    // Dropped before `_running`: the thread takes the connection's tasks
    // down on its way out.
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
    /// The connection `connect` makes, run by a thread named `thread`.
    ///
    /// Blocks until it is connected.
    ///
    /// # Errors
    ///
    /// What `connect` fails with, or an I/O error when the thread does not
    /// start.
    pub fn open(
        thread: &str,
        connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    ) -> zbus::Result<Self> {
        let (running, opened) = start(thread, connect)?;
        Self::opened(running, opened.recv())
    }

    /// [`Bus::open`] without blocking the caller's thread.
    ///
    /// # Errors
    ///
    /// As [`Bus::open`].
    pub async fn open_async(
        thread: &str,
        connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    ) -> zbus::Result<Self> {
        let (running, opened) = start(thread, connect)?;
        Self::opened(running, opened.recv_async().await)
    }

    /// A connection of its own to the session bus.
    ///
    /// # Errors
    ///
    /// As [`Bus::open`].
    pub fn session(thread: &str) -> zbus::Result<Self> {
        Self::open(thread, Connection::session())
    }

    /// A connection of its own to the system bus.
    ///
    /// # Errors
    ///
    /// As [`Bus::open`].
    pub fn system(thread: &str) -> zbus::Result<Self> {
        Self::open(thread, Connection::system())
    }

    fn opened(
        running: flume::Sender<()>,
        opened: Result<zbus::Result<Connection>, flume::RecvError>,
    ) -> zbus::Result<Self> {
        let conn =
            opened.map_err(|_ended| zbus::Error::Failure("the bus thread ended".to_owned()))??;
        Ok(Self {
            conn,
            _running: Arc::new(running),
        })
    }

    /// The messages `rule` matches, at most `queued` of them waiting.
    ///
    /// # Errors
    ///
    /// When the rule is not valid or the bus refuses it.
    pub fn signals(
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
    #[must_use]
    pub fn owner_of(&self, name: &str) -> Option<String> {
        wait(async {
            let proxy = DBusProxy::new(&self.conn).await.ok()?;
            let owner = proxy
                .get_name_owner(BusName::try_from(name).ok()?)
                .await
                .ok()?;
            Some(owner.to_string())
        })
    }

    /// The changes of owner of `name`.
    ///
    /// # Errors
    ///
    /// When the bus refuses the match rule.
    pub fn owner_changes(&self, name: &str) -> zbus::Result<Items<NameOwnerChangedStream>> {
        wait(async {
            DBusProxy::new(&self.conn)
                .await?
                .receive_name_owner_changed_with_args(&[(0, name)])
                .await
                .map(Items)
        })
    }

    /// Takes `name` when it is free; whether this connection owns it.
    #[must_use]
    pub fn claim(&self, name: &str) -> bool {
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

type Opened = flume::Receiver<zbus::Result<Connection>>;

/// Starts the thread that connects and then runs the connection until the
/// sender is dropped.
fn start(
    thread: &str,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
) -> zbus::Result<(flume::Sender<()>, Opened)> {
    let (running, stopped) = flume::bounded::<()>(0);
    let (opened, connection) = flume::bounded(1);
    std::thread::Builder::new()
        .name(thread.to_owned())
        .spawn(move || {
            zbus::block_on(async move {
                // A caller that gives up takes a connection that hangs with it.
                let connected = async { Some(connect.await) };
                let given_up = async {
                    let _dropped = stopped.recv_async().await;
                    None
                };
                if let Some(conn) = future::or(connected, given_up).await {
                    let _sent = opened.send(conn);
                    let _dropped = stopped.recv_async().await;
                }
                // One more turn of the runtime, for it to drop the tasks of
                // the closed connection: they hold its socket.
                future::yield_now().await;
            });
        })?;
    Ok((running, connection))
}

/// The items of a stream, waited for one by one: nothing of the bus is held
/// while the caller handles one, which may call the bus itself.
#[derive(Debug)]
pub struct Items<S>(S);

impl<S: Stream + Unpin> Iterator for Items<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<S::Item> {
        wait(self.0.next())
    }
}

/// The D-Bus name of the error a call was answered with.
///
/// zbus gives the standard ones (`org.freedesktop.DBus.Error.*`) as
/// [`zbus::Error::FDO`] and only the rest as [`zbus::Error::MethodError`].
#[must_use]
pub fn error_name(err: &zbus::Error) -> Option<ErrorName<'_>> {
    match err {
        zbus::Error::MethodError(name, ..) => Some(name.as_ref()),
        zbus::Error::FDO(err) => Some(err.name()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use zbus::connection::Builder;
    use zbus::{Guid, fdo};

    use super::*;

    /// Both ends of a connection without a bus daemon, and a second handle
    /// on the server's socket.
    fn pair() -> (Bus, Bus, UnixStream) {
        let (here, there) = UnixStream::pair().unwrap();
        let watched = there.try_clone().unwrap();
        let served = std::thread::spawn(move || {
            Bus::open("test-server", async move {
                Builder::unix_stream(there)
                    .server(Guid::generate())
                    .p2p()
                    .build()
                    .await
            })
            .unwrap()
        });
        let client = Bus::open("test-client", async move {
            Builder::unix_stream(here).p2p().build().await
        })
        .unwrap();
        (client, served.join().unwrap(), watched)
    }

    /// No other thread runs zbus by the time the client goes.
    #[test]
    fn dropping_the_last_clone_closes_the_socket() {
        let (client, server, mut watched) = pair();
        let clone = client.clone();
        drop(client);
        assert!(!server.is_closed());
        drop(server);
        drop(clone);
        watched.set_nonblocking(false).unwrap();
        watched
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut rest = Vec::new();
        watched.read_to_end(&mut rest).unwrap();
    }

    #[test]
    fn giving_up_ends_a_connection_that_hangs() {
        let (alive, ended) = flume::bounded::<()>(0);
        let opening = Bus::open_async("test-hangs", async move {
            let _alive = alive;
            std::future::pending().await
        });
        assert!(wait(future::poll_once(opening)).is_none());
        let end = ended.recv_timeout(Duration::from_secs(10));
        assert_eq!(end, Err(flume::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn a_failed_connection_is_the_callers_error() {
        let err = Bus::open("test-refused", async {
            Err(zbus::Error::Address("nowhere".to_owned()))
        })
        .unwrap_err();
        assert!(matches!(err, zbus::Error::Address(_)), "{err:?}");
        let err = wait(Bus::open_async("test-refused", async {
            Err(zbus::Error::Address("nowhere".to_owned()))
        }))
        .unwrap_err();
        assert!(matches!(err, zbus::Error::Address(_)), "{err:?}");
    }

    #[test]
    fn standard_errors_have_a_name() {
        let err = zbus::Error::from(fdo::Error::UnknownMethod("no".to_owned()));
        assert_eq!(
            error_name(&err).unwrap().as_str(),
            "org.freedesktop.DBus.Error.UnknownMethod"
        );
        assert!(error_name(&zbus::Error::InvalidReply).is_none());
    }
}
