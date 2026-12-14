//! The platform-independent half of an endpoint server: admission (per
//! user and global caps), the access check, request handling and event
//! subscriptions. The platform backends accept connections, report who
//! connected and hand each admitted connection to [`Core::spawn`].

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::credentials::Gate;
use super::wire::{self, Connection, Kind, Readiness, Timed};
use super::{EndpointError, Limits, PeerCredentials, UserId};

/// How often a subscription's connection checks that its client is
/// still there while no events flow, and how often blocked loops look
/// at the stop flag.
pub(super) const POLL: Duration = Duration::from_millis(200);

/// Rate limit of warnings about refused or failed connections: at most
/// `WARN_BURST` per `WARN_WINDOW`, then one summary.
const WARN_BURST: u32 = 10;
const WARN_WINDOW: Duration = Duration::from_secs(10);

/// What a server does with the connections it admits.
///
/// [`super::SystemEndpoint::serve`] takes a closure for
/// [`Self::request`]; implement the trait to also decide who may
/// subscribe to events and what they get first.
pub trait Service: Send + Sync + 'static {
    /// Answer one request of an admitted peer: the reply body, or `None`
    /// to close the connection without one (the requester gets
    /// [`EndpointError::NoReply`]). Runs on a thread of its own; it must
    /// return within the requester's reply wait.
    fn request(&self, peer: &PeerCredentials, request: Vec<u8>) -> Option<Vec<u8>>;

    /// Decide on a subscription of an admitted peer. `topics` is what the
    /// subscriber asked for ([`super::SystemEndpoint::subscribe`]); it is
    /// kept with the subscription for [`EventPublisher::publish_to`].
    ///
    /// Return `None` to refuse, or the snapshot the subscriber receives
    /// first ([`super::Subscription::snapshot`]). The subscription is
    /// registered before this runs: an event published meanwhile is
    /// delivered after the snapshot, never lost (it may repeat what the
    /// snapshot already shows). Default: refused, so events reach only
    /// the peers a service lets in explicitly.
    fn subscribe(&self, _peer: &PeerCredentials, _topics: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

/// A [`Service`] answering requests with a closure; subscriptions are
/// refused.
pub(super) struct FnService<F>(pub(super) F);

impl<F> Service for FnService<F>
where
    F: Fn(&PeerCredentials, Vec<u8>) -> Option<Vec<u8>> + Send + Sync + 'static,
{
    fn request(&self, peer: &PeerCredentials, request: Vec<u8>) -> Option<Vec<u8>> {
        (self.0)(peer, request)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every critical section here is a short counter or list update that
    // cannot leave the state half-done: keep going after a panic.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The service of a per-user endpoint: requests go to a closure, and
/// every admitted peer — a process of the same user, nobody else gets in —
/// may subscribe, with an empty snapshot.
pub(super) struct UserService<F>(pub(super) F);

impl<F> Service for UserService<F>
where
    F: Fn(Vec<u8>) -> Option<Vec<u8>> + Send + Sync + 'static,
{
    fn request(&self, _peer: &PeerCredentials, request: Vec<u8>) -> Option<Vec<u8>> {
        (self.0)(request)
    }

    fn subscribe(&self, _peer: &PeerCredentials, _topics: &[u8]) -> Option<Vec<u8>> {
        Some(Vec::new())
    }
}

/// Whom a connection is charged to before its full credentials are
/// known.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Account {
    User(UserId),
    /// The OS could not say (Windows: the client process could not be
    /// opened). All such connections share one budget.
    #[cfg_attr(
        all(unix, not(test)),
        expect(dead_code, reason = "Unix always knows the peer's uid")
    )]
    Unknown,
}

/// The connection budgets of one server.
struct Caps {
    limits: Limits,
    /// The server's own user: bounded by the global caps only.
    server: UserId,
    state: Mutex<CapsState>,
}

#[derive(Default)]
struct CapsState {
    handlers: usize,
    subscribers: usize,
    per_account: HashMap<Account, usize>,
}

impl CapsState {
    fn release_account(&mut self, account: &Account) {
        if let Some(count) = self.per_account.get_mut(account) {
            *count -= 1;
            if *count == 0 {
                self.per_account.remove(account);
            }
        }
    }
}

impl Caps {
    /// Accounts the per-user cap does not apply to: the system account
    /// and the server's own user, who could stop the server anyway.
    fn is_exempt(&self, account: &Account) -> bool {
        matches!(account, Account::User(user) if user.is_system() || *user == self.server)
    }

    fn charge(&self, state: &mut CapsState, account: &Account) -> bool {
        if self.is_exempt(account) {
            return true;
        }
        let count = state.per_account.entry(account.clone()).or_default();
        if *count >= self.limits.max_clients_per_user {
            return false;
        }
        *count += 1;
        true
    }
}

/// What a connection holds while it is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Handler,
    Subscriber,
}

/// One admitted connection's share of the budgets, given back on drop —
/// also when its thread panics.
pub(super) struct Ticket {
    caps: Arc<Caps>,
    account: Account,
    /// Whether `account` was charged (it is not exempt).
    charged: bool,
    role: Role,
}

impl Ticket {
    /// Charge the connection to the user its credentials name, when that
    /// is not the account it was admitted under (Windows reads the
    /// client process before the client's own token). `false`: that
    /// user is at its cap.
    fn settle(&mut self, user: &UserId) -> bool {
        let actual = Account::User(user.clone());
        if actual == self.account {
            return true;
        }
        let mut state = lock(&self.caps.state);
        if !self.caps.charge(&mut state, &actual) {
            return false;
        }
        if self.charged {
            state.release_account(&self.account);
        }
        drop(state);
        self.charged = !self.caps.is_exempt(&actual);
        self.account = actual;
        true
    }

    /// Trade the handler slot for a subscriber slot. `false`: every
    /// subscriber slot is taken.
    fn become_subscriber(&mut self) -> bool {
        let mut state = lock(&self.caps.state);
        if state.subscribers >= self.caps.limits.max_subscribers {
            return false;
        }
        state.handlers -= 1;
        state.subscribers += 1;
        drop(state);
        self.role = Role::Subscriber;
        true
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = lock(&self.caps.state);
        match self.role {
            Role::Handler => state.handlers -= 1,
            Role::Subscriber => state.subscribers -= 1,
        }
        if self.charged {
            state.release_account(&self.account);
        }
    }
}

/// Logs at most a burst of warnings per window, then how many were
/// left out: refused connections must not flood the logs.
pub(super) struct WarnLimiter {
    window: Mutex<WarnWindow>,
}

struct WarnWindow {
    started: Instant,
    emitted: u32,
    suppressed: u32,
}

impl Default for WarnLimiter {
    fn default() -> Self {
        Self {
            window: Mutex::new(WarnWindow {
                started: Instant::now(),
                emitted: 0,
                suppressed: 0,
            }),
        }
    }
}

impl WarnLimiter {
    /// Whether a warning may be logged now.
    pub(super) fn allow(&self) -> bool {
        let mut window = lock(&self.window);
        if window.started.elapsed() >= WARN_WINDOW {
            if window.suppressed > 0 {
                tracing::warn!(
                    target: "istmo.endpoint",
                    suppressed = window.suppressed,
                    "similar endpoint warnings were left out"
                );
            }
            *window = WarnWindow {
                started: Instant::now(),
                emitted: 0,
                suppressed: 0,
            };
        }
        if window.emitted < WARN_BURST {
            window.emitted += 1;
            true
        } else {
            window.suppressed += 1;
            false
        }
    }
}

/// A subscribed connection, as the server's code sees it in
/// [`EventPublisher::publish_to`].
#[derive(Debug)]
pub struct Subscriber {
    peer: PeerCredentials,
    topics: Vec<u8>,
}

impl Subscriber {
    /// Who subscribed.
    #[must_use]
    pub const fn peer(&self) -> &PeerCredentials {
        &self.peer
    }

    /// What the subscriber asked for when it subscribed.
    #[must_use]
    pub fn topics(&self) -> &[u8] {
        &self.topics
    }
}

struct Entry {
    id: u64,
    subscriber: Subscriber,
    queue: flume::Sender<Arc<[u8]>>,
    /// Set when the subscriber fell behind: its connection closes
    /// instead of delivering what is still queued.
    dropped: AtomicBool,
}

/// The live subscriptions of a server.
#[derive(Default)]
struct Registry {
    next_id: AtomicU64,
    entries: Mutex<Vec<Arc<Entry>>>,
    closed: AtomicBool,
}

impl Registry {
    fn add(&self, subscriber: Subscriber, queue: flume::Sender<Arc<[u8]>>) -> Arc<Entry> {
        let entry = Arc::new(Entry {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            subscriber,
            queue,
            dropped: AtomicBool::new(false),
        });
        lock(&self.entries).push(Arc::clone(&entry));
        entry
    }

    fn remove(&self, id: u64) {
        lock(&self.entries).retain(|entry| entry.id != id);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        lock(&self.entries).clear();
    }
}

/// Removes a subscription from the registry when its connection ends.
struct Registered<'a> {
    registry: &'a Registry,
    entry: Arc<Entry>,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.registry.remove(self.entry.id);
    }
}

/// Sends events to the subscribers of a running server.
///
/// Cheap to clone; usable from any thread. Publishing never blocks on a
/// subscriber: one
/// whose queue ([`super::SystemEndpoint::with_event_queue`]) is full is
/// disconnected and must subscribe again (and read the state afresh).
#[derive(Clone)]
pub struct EventPublisher {
    core: Arc<Core>,
}

impl fmt::Debug for EventPublisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventPublisher")
            .field("subscribers", &self.subscribers())
            .finish()
    }
}

impl EventPublisher {
    /// Send `event` to every subscriber. Returns how many got it queued.
    ///
    /// # Errors
    ///
    /// [`EndpointError::TooLarge`] when `event` exceeds the endpoint's
    /// message limit.
    pub fn publish(&self, event: &[u8]) -> Result<usize, EndpointError> {
        self.publish_to(event, |_| true)
    }

    /// Send `event` to the subscribers `filter` selects, e.g. by
    /// [`Subscriber::peer`] (only administrators see some events) or
    /// [`Subscriber::topics`]. `filter` runs on the calling thread, once
    /// per subscriber. Returns how many got it queued.
    ///
    /// # Errors
    ///
    /// [`EndpointError::TooLarge`] when `event` exceeds the endpoint's
    /// message limit.
    pub fn publish_to(
        &self,
        event: &[u8],
        filter: impl Fn(&Subscriber) -> bool,
    ) -> Result<usize, EndpointError> {
        // Encoded once and shared by every queue.
        let frame: Arc<[u8]> =
            wire::encode(Kind::Event, event, self.core.limits.max_message_len)?.into();
        let registry = &self.core.registry;
        let entries = lock(&registry.entries).clone();
        let mut delivered = 0;
        for entry in entries {
            if entry.dropped.load(Ordering::Acquire) || !filter(&entry.subscriber) {
                continue;
            }
            match entry.queue.try_send(Arc::clone(&frame)) {
                Ok(()) => delivered += 1,
                Err(flume::TrySendError::Full(_)) => {
                    entry.dropped.store(true, Ordering::Release);
                    registry.remove(entry.id);
                    if self.core.warn.allow() {
                        tracing::warn!(
                            target: "istmo.endpoint",
                            peer = %entry.subscriber.peer.user(),
                            "dropped a subscriber that fell behind"
                        );
                    }
                }
                Err(flume::TrySendError::Disconnected(_)) => registry.remove(entry.id),
            }
        }
        Ok(delivered)
    }

    /// How many subscribers are connected.
    #[must_use]
    pub fn subscribers(&self) -> usize {
        lock(&self.core.registry.entries).len()
    }
}

/// State shared by a server's accept loop, its connection threads and
/// its publishers.
pub(super) struct Core {
    pub(super) limits: Limits,
    service: Arc<dyn Service>,
    gate: Gate,
    caps: Arc<Caps>,
    registry: Registry,
    pub(super) warn: WarnLimiter,
    stop: AtomicBool,
    alive: AtomicBool,
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core")
            .field("limits", &self.limits)
            .field("gate", &self.gate)
            .field("stop", &self.stop)
            .field("alive", &self.alive)
            .finish_non_exhaustive()
    }
}

/// Why a connection was not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AtCapacity;

impl Core {
    pub(super) fn new(limits: Limits, service: Arc<dyn Service>, gate: Gate) -> Arc<Self> {
        let caps = Arc::new(Caps {
            limits,
            server: gate.server().clone(),
            state: Mutex::default(),
        });
        Arc::new(Self {
            limits,
            service,
            gate,
            caps,
            registry: Registry::default(),
            warn: WarnLimiter::default(),
            stop: AtomicBool::new(false),
            alive: AtomicBool::new(true),
        })
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Stop serving: the accept loop and every subscription end within
    /// [`POLL`]; requests in flight finish within their deadlines.
    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.registry.close();
    }

    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(super) fn mark_dead(&self) {
        self.alive.store(false, Ordering::Release);
    }

    pub(super) fn publisher(self: &Arc<Self>) -> EventPublisher {
        EventPublisher {
            core: Arc::clone(self),
        }
    }

    /// Admit a new connection of `account` if the budgets allow: a
    /// handler slot (global) and a connection of the account (per user).
    /// Runs on the accept thread: cheap, never blocks.
    pub(super) fn admit(&self, account: Account) -> Result<Ticket, AtCapacity> {
        let mut state = lock(&self.caps.state);
        if state.handlers >= self.limits.max_clients {
            return Err(AtCapacity);
        }
        if !self.caps.charge(&mut state, &account) {
            return Err(AtCapacity);
        }
        state.handlers += 1;
        drop(state);
        Ok(Ticket {
            caps: Arc::clone(&self.caps),
            charged: !self.caps.is_exempt(&account),
            account,
            role: Role::Handler,
        })
    }

    /// Serve an admitted connection on a thread of its own. `identify`
    /// reads the peer's credentials once the frame header has arrived
    /// (Windows can only impersonate a pipe client after reading from
    /// it).
    pub(super) fn spawn<C: Connection>(
        self: &Arc<Self>,
        conn: C,
        ticket: Ticket,
        identify: impl FnOnce(&mut C) -> std::io::Result<PeerCredentials> + Send + 'static,
    ) {
        let core = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("istmo-endpoint-client".to_owned())
            .spawn(move || {
                let mut conn = conn;
                let mut ticket = ticket;
                if let Err(err) = core.serve(&mut conn, &mut ticket, identify)
                    && core.warn.allow()
                {
                    tracing::warn!(target: "istmo.endpoint", %err, "a connection failed");
                }
            });
        if let Err(err) = spawned
            && self.warn.allow()
        {
            tracing::warn!(target: "istmo.endpoint", %err, "spawning a client thread");
        }
    }

    fn serve<C: Connection>(
        &self,
        conn: &mut C,
        ticket: &mut Ticket,
        identify: impl FnOnce(&mut C) -> std::io::Result<PeerCredentials>,
    ) -> Result<(), EndpointError> {
        // Stopping: no reply, so the requester can retry and reach the
        // next owner once this process lets go of the name.
        if self.is_stopping() {
            return Ok(());
        }
        let budget = self.limits.request_budget;
        let max = self.limits.max_message_len;
        // One deadline for the whole request, header and body.
        let deadline = wire::deadline_after(budget);
        let header = wire::read_header(&mut Timed::until(conn, deadline), max)?;
        let peer = identify(conn).map_err(EndpointError::io("reading who connected"))?;
        if !ticket.settle(peer.user()) {
            self.refuse_busy(conn);
            return Ok(());
        }
        if !self.gate.admits(&peer) {
            if self.warn.allow() {
                tracing::warn!(
                    target: "istmo.endpoint",
                    user = %peer.user(),
                    pid = peer.pid(),
                    "refused a connection the access policy does not admit"
                );
            }
            return Ok(());
        }
        let body = wire::read_body(&mut Timed::until(conn, deadline), header.len)?;
        match header.kind {
            Kind::Message => {
                let Some(reply) = self.service.request(&peer, body) else {
                    return Ok(());
                };
                wire::write_frame(&mut Timed::within(conn, budget), Kind::Message, &reply, max)?;
                conn.finish(wire::deadline_after(budget));
                Ok(())
            }
            Kind::Subscribe => self.subscription(conn, ticket, peer, body),
            Kind::Event | Kind::Busy => Err(EndpointError::Protocol("unexpected message kind")),
        }
    }

    /// Tell the peer the server is full. Best effort, bounded.
    fn refuse_busy<C: Connection>(&self, conn: &mut C) {
        let budget = self.limits.request_budget;
        drop(std::io::Write::write_all(
            &mut Timed::within(conn, budget),
            &wire::BUSY_FRAME,
        ));
        conn.finish(wire::deadline_after(budget));
    }

    /// Serve a subscription until the client leaves, falls behind or the
    /// server stops.
    fn subscription<C: Connection>(
        &self,
        conn: &mut C,
        ticket: &mut Ticket,
        peer: PeerCredentials,
        topics: Vec<u8>,
    ) -> Result<(), EndpointError> {
        if self.registry.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        if !ticket.become_subscriber() {
            self.refuse_busy(conn);
            return Ok(());
        }
        let budget = self.limits.request_budget;
        let max = self.limits.max_message_len;
        let (queue, events) = flume::bounded(self.limits.event_queue);
        let registered = Registered {
            registry: &self.registry,
            entry: self.registry.add(Subscriber { peer, topics }, queue),
        };
        let subscriber = &registered.entry.subscriber;
        let Some(snapshot) = self.service.subscribe(&subscriber.peer, &subscriber.topics) else {
            return Ok(());
        };
        wire::write_frame(
            &mut Timed::within(conn, budget),
            Kind::Message,
            &snapshot,
            max,
        )?;
        loop {
            if self.is_stopping() || registered.entry.dropped.load(Ordering::Acquire) {
                return Ok(());
            }
            match events.recv_timeout(POLL) {
                Ok(frame) => {
                    if registered.entry.dropped.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    std::io::Write::write_all(&mut Timed::within(conn, budget), &frame)
                        .map_err(EndpointError::read("sending an event"))?;
                }
                // A subscriber never writes after subscribing: anything
                // readable is its hang-up (or a protocol breach).
                Err(flume::RecvTimeoutError::Timeout) => {
                    match conn
                        .readiness(Duration::ZERO)
                        .map_err(EndpointError::io("checking a subscriber"))?
                    {
                        Readiness::Idle => {}
                        Readiness::Readable | Readiness::Closed => return Ok(()),
                    }
                }
                Err(flume::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_endpoint::AccessPolicy;

    #[cfg(unix)]
    fn user(id: u32) -> UserId {
        UserId::from_uid(id)
    }

    #[cfg(windows)]
    fn user(id: u32) -> UserId {
        UserId::from_canonical_sid(if id == 0 {
            "S-1-5-18".to_owned()
        } else {
            format!("S-1-5-21-1-2-3-{id}")
        })
    }

    fn core(limits: Limits) -> Arc<Core> {
        Core::new(
            limits,
            Arc::new(FnService(|_: &PeerCredentials, _| None)),
            Gate::new(AccessPolicy::AnyUser, user(1000)),
        )
    }

    #[test]
    fn per_user_caps_bound_each_user_but_not_the_server_or_the_system() {
        let core = core(Limits {
            max_clients: 5,
            max_clients_per_user: 2,
            ..Limits::default()
        });
        let alice = || Account::User(user(1001));
        let a1 = core.admit(alice()).unwrap();
        let _a2 = core.admit(alice()).unwrap();
        assert_eq!(core.admit(alice()).err(), Some(AtCapacity));
        let _bob = core.admit(Account::User(user(1002))).unwrap();
        // The server's user and root share only the global cap.
        let _server = core.admit(Account::User(user(1000))).unwrap();
        let _root = core.admit(Account::User(user(0))).unwrap();
        assert_eq!(
            core.admit(Account::User(user(1000))).err(),
            Some(AtCapacity),
            "global cap"
        );
        drop(a1);
        assert!(core.admit(alice()).is_ok(), "a slot came back");
    }

    #[test]
    fn unknown_accounts_share_one_budget() {
        let core = core(Limits {
            max_clients_per_user: 1,
            ..Limits::default()
        });
        let _first = core.admit(Account::Unknown).unwrap();
        assert!(core.admit(Account::Unknown).is_err());
    }

    #[test]
    fn settling_moves_the_charge_to_the_real_user() {
        let core = core(Limits {
            max_clients_per_user: 1,
            ..Limits::default()
        });
        let mut ticket = core.admit(Account::Unknown).unwrap();
        assert!(ticket.settle(&user(1001)));
        // Unknown is free again; 1001 is at its cap.
        let _other = core.admit(Account::Unknown).unwrap();
        assert!(core.admit(Account::User(user(1001))).is_err());
        let mut full = core.admit(Account::User(user(1002))).unwrap();
        assert!(!full.settle(&user(1001)), "1001 has no room left");
        drop(ticket);
        assert!(full.settle(&user(1001)));
    }

    #[test]
    fn subscribers_have_their_own_cap() {
        let core = core(Limits {
            max_clients: 2,
            max_subscribers: 1,
            ..Limits::default()
        });
        let mut first = core.admit(Account::User(user(1001))).unwrap();
        assert!(first.become_subscriber());
        let mut second = core.admit(Account::User(user(1002))).unwrap();
        assert!(!second.become_subscriber());
        // The subscriber gave its handler slot back.
        let _third = core.admit(Account::User(user(1003))).unwrap();
        drop(first);
        assert!(second.become_subscriber());
    }

    #[test]
    fn warnings_are_rate_limited() {
        let limiter = WarnLimiter::default();
        let allowed = (0..100).filter(|_| limiter.allow()).count();
        assert_eq!(allowed, WARN_BURST as usize);
    }
}
