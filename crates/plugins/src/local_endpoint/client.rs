//! The requester half of an endpoint: one request/reply exchange, event
//! subscriptions, and the async forms of both.
//!
//! The async forms are executor-agnostic: the blocking exchange runs on
//! a short-lived thread and the future awaits a channel, like istmo's
//! other streams (`recv` / `recv_async` / `try_recv`). Every step of the
//! exchange has a deadline, so an abandoned future's thread always ends.

use std::future::Future;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::server::POLL;
use super::wire::{self, Connection, Kind, Readiness, Timed};
use super::{EndpointError, Limits, platform};

/// How long a requester keeps trying to reach a server that is not
/// listening yet or is at capacity.
const CONNECT_WINDOW: Duration = Duration::from_secs(2);
/// Pause between two attempts.
pub(super) const CONNECT_BACKOFF: Duration = Duration::from_millis(100);

/// Until when a requester keeps trying, from now.
pub(super) fn connect_window() -> Instant {
    wire::deadline_after(CONNECT_WINDOW)
}

/// Send one frame of `kind` and read the answer: the body of the
/// server's `Message` frame.
fn exchange<C: Connection>(
    conn: &mut C,
    kind: Kind,
    body: &[u8],
    limits: &Limits,
) -> Result<Vec<u8>, EndpointError> {
    let frame = wire::encode(kind, body, limits.max_message_len)?;
    let sent = Timed::within(conn, limits.request_budget).write_all(&frame);
    if let Err(err) = sent {
        // The server hung up before taking the request: it was full
        // (a `Busy` frame may be waiting) or stopping. Either way it
        // never saw the request, so trying again is safe.
        return if wire::hung_up(&err) {
            Err(EndpointError::Busy)
        } else {
            Err(EndpointError::read("sending a message")(err))
        };
    }
    match wire::read_frame(
        &mut Timed::within(conn, limits.reply_wait),
        limits.max_message_len,
    )? {
        (Kind::Message, reply) => Ok(reply),
        (Kind::Busy, _) => Err(EndpointError::Busy),
        (Kind::Subscribe | Kind::Event, _) => {
            Err(EndpointError::Protocol("unexpected message kind"))
        }
    }
}

/// Connect and exchange, retrying while the server is at capacity.
fn connect_and_exchange(
    location: &platform::Location,
    limits: &Limits,
    kind: Kind,
    body: &[u8],
) -> Result<(platform::Stream, Vec<u8>), EndpointError> {
    wire::check_len(body.len(), limits.max_message_len)?;
    let window = connect_window();
    loop {
        let mut conn = platform::connect(location, window)?;
        match exchange(&mut conn, kind, body, limits) {
            Ok(reply) => return Ok((conn, reply)),
            Err(EndpointError::Busy) if Instant::now() + CONNECT_BACKOFF < window => {
                thread::sleep(CONNECT_BACKOFF);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Send `body` and return the reply.
pub(super) fn request(
    location: &platform::Location,
    limits: &Limits,
    body: &[u8],
) -> Result<Vec<u8>, EndpointError> {
    connect_and_exchange(location, limits, Kind::Message, body).map(|(_, reply)| reply)
}

/// Subscribe with `topics` and start receiving events.
pub(super) fn subscribe(
    location: &platform::Location,
    limits: &Limits,
    topics: &[u8],
) -> Result<Subscription, EndpointError> {
    let (conn, snapshot) = connect_and_exchange(location, limits, Kind::Subscribe, topics)?;
    let (events_tx, events) = flume::bounded(limits.event_queue);
    let limits = *limits;
    thread::Builder::new()
        .name("istmo-endpoint-events".to_owned())
        .spawn(move || receive_events(conn, &events_tx, &limits))
        .map_err(EndpointError::io("spawning the event thread"))?;
    Ok(Subscription {
        snapshot,
        events,
        ended: AtomicBool::new(false),
    })
}

/// Read events into `events` until the server closes the connection or
/// the [`Subscription`] is dropped. A full queue stops the reading,
/// which in turn makes the server drop this subscriber once its own
/// queue is full: a slow app only ever slows itself.
fn receive_events<C: Connection>(
    mut conn: C,
    events: &flume::Sender<Result<Vec<u8>, EndpointError>>,
    limits: &Limits,
) {
    let ended = loop {
        if events.is_disconnected() {
            return;
        }
        match conn.readiness(POLL) {
            Ok(Readiness::Idle) => {}
            Ok(Readiness::Readable) => match wire::read_frame(
                &mut Timed::within(&mut conn, limits.reply_wait),
                limits.max_message_len,
            ) {
                Ok((Kind::Event, event)) => {
                    if events.send(Ok(event)).is_err() {
                        return;
                    }
                }
                Ok(_) => break EndpointError::Protocol("unexpected message kind"),
                Err(EndpointError::NoReply) => break EndpointError::Closed,
                Err(err) => break err,
            },
            Ok(Readiness::Closed) | Err(_) => break EndpointError::Closed,
        }
    };
    let _ = events.send(Err(ended));
}

/// Events a server pushes to this process, from
/// [`super::SystemEndpoint::subscribe`] or
/// [`super::LocalEndpoint::subscribe`].
///
/// Events arrive in the order the server published them. The
/// subscription ends with [`EndpointError::Closed`] when the server
/// stops or drops this subscriber for falling behind: subscribe again
/// and read the state afresh from the new snapshot. Dropping the
/// subscription closes the connection.
#[derive(Debug)]
pub struct Subscription {
    snapshot: Vec<u8>,
    events: flume::Receiver<Result<Vec<u8>, EndpointError>>,
    /// Set once an error ended the subscription. The reader thread sends
    /// that error before its sender is gone, so the channel alone could
    /// still look empty right after it.
    ended: AtomicBool,
}

impl Subscription {
    /// What the server sent when it accepted the subscription (its
    /// [`super::Service::subscribe`]), typically the current state.
    #[must_use]
    pub fn snapshot(&self) -> &[u8] {
        &self.snapshot
    }

    /// The next event, waiting as long as it takes.
    ///
    /// # Errors
    ///
    /// [`EndpointError::Closed`] once the subscription ended (and on
    /// every call after that); [`EndpointError::Protocol`] /
    /// [`EndpointError::TooLarge`] / [`EndpointError::Io`] when the
    /// server broke the protocol or the connection failed.
    pub fn recv(&self) -> Result<Vec<u8>, EndpointError> {
        if self.has_ended() {
            return Err(EndpointError::Closed);
        }
        self.settle(self.events.recv().ok())
            .unwrap_or(Err(EndpointError::Closed))
    }

    /// The next event, or `None` after `timeout`.
    ///
    /// # Errors
    ///
    /// As [`Self::recv`].
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<Vec<u8>>, EndpointError> {
        if self.has_ended() {
            return Err(EndpointError::Closed);
        }
        match self.events.recv_timeout(timeout) {
            Ok(event) => self.end_on_error(event).map(Some),
            Err(flume::RecvTimeoutError::Timeout) => Ok(None),
            Err(flume::RecvTimeoutError::Disconnected) => self.closed(),
        }
    }

    /// The next event if one is waiting.
    ///
    /// # Errors
    ///
    /// As [`Self::recv`].
    pub fn try_recv(&self) -> Result<Option<Vec<u8>>, EndpointError> {
        if self.has_ended() {
            return Err(EndpointError::Closed);
        }
        match self.events.try_recv() {
            Ok(event) => self.end_on_error(event).map(Some),
            Err(flume::TryRecvError::Empty) => Ok(None),
            Err(flume::TryRecvError::Disconnected) => self.closed(),
        }
    }

    /// The next event, awaited on any executor.
    ///
    /// # Errors
    ///
    /// As [`Self::recv`].
    pub async fn recv_async(&self) -> Result<Vec<u8>, EndpointError> {
        if self.has_ended() {
            return Err(EndpointError::Closed);
        }
        let received = self.events.recv_async().await.ok();
        self.settle(received).unwrap_or(Err(EndpointError::Closed))
    }

    fn has_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Remember that the subscription ended, then report it.
    fn closed<T>(&self) -> Result<T, EndpointError> {
        self.ended.store(true, Ordering::Release);
        Err(EndpointError::Closed)
    }

    /// Pass `event` on; an error ends the subscription for good.
    fn end_on_error(
        &self,
        event: Result<Vec<u8>, EndpointError>,
    ) -> Result<Vec<u8>, EndpointError> {
        if event.is_err() {
            self.ended.store(true, Ordering::Release);
        }
        event
    }

    /// What a blocking receive got: an event, or `None` once the reader
    /// thread is gone (which also ends the subscription).
    fn settle(
        &self,
        received: Option<Result<Vec<u8>, EndpointError>>,
    ) -> Option<Result<Vec<u8>, EndpointError>> {
        match received {
            Some(event) => Some(self.end_on_error(event)),
            None => {
                self.ended.store(true, Ordering::Release);
                None
            }
        }
    }
}

/// Run blocking endpoint `work` on a thread of its own and await its
/// result on any executor.
pub(super) fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, EndpointError> + Send + 'static,
) -> impl Future<Output = Result<T, EndpointError>> + Send {
    let (done, result) = flume::bounded(1);
    let spawned = thread::Builder::new()
        .name("istmo-endpoint-request".to_owned())
        .spawn(move || {
            // The future may be gone already; nobody to tell then.
            let _ = done.send(work());
        })
        .map(drop)
        .map_err(EndpointError::io("spawning the request thread"));
    async move {
        spawned?;
        result
            .recv_async()
            .await
            .unwrap_or(Err(EndpointError::NoReply))
    }
}
