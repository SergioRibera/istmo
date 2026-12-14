//! The platform-independent half of an endpoint server: admission (per
//! user and global caps), the access check, request handling and event
//! subscriptions. The platform backends accept connections, report who
//! connected and hand each admitted connection to [`Core::spawn`].

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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

/// Who a new connection is, as far as the accept thread can tell before
/// anything is read from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Applicant {
    /// The kernel's account of the connection (Unix `SO_PEERCRED` /
    /// `getpeereid`), which the client cannot change afterwards.
    #[cfg_attr(
        all(windows, not(test)),
        expect(dead_code, reason = "Windows reads the client process first")
    )]
    Verified(UserId),
    /// The user of the client process and whether its token is an
    /// administrator's (Windows, read through the client's pid). Only a
    /// claim until the client's own token confirms it: it never exempts
    /// the connection from the per-user cap, and a reserved slot it got
    /// is given back (or the connection refused) if the token disagrees.
    #[cfg_attr(
        all(unix, not(test)),
        expect(dead_code, reason = "Unix always knows the peer's uid")
    )]
    Claimed { user: UserId, admin: bool },
    /// Nobody could be named (Windows: the client process could not be
    /// opened). All such connections share one per-user budget.
    #[cfg_attr(
        all(unix, not(test)),
        expect(dead_code, reason = "Unix always knows the peer's uid")
    )]
    Unknown,
}

/// The per-user budget a connection is charged to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Account {
    User(UserId),
    Unknown,
}

/// What a connection may use of the server's budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Standing {
    /// May take the slots reserved for the system account,
    /// administrators and the server's own user.
    privileged: bool,
    /// Not bounded by the per-user cap: only a verified privileged
    /// account.
    exempt: bool,
}

/// The connection budgets of one server.
struct Caps {
    limits: Limits,
    /// The server's own user: privileged, like the system account.
    server: UserId,
    state: Mutex<CapsState>,
}

#[derive(Default)]
struct CapsState {
    handlers: Pool,
    subscribers: Pool,
    per_account: HashMap<Account, usize>,
}

/// Slots of one kind (handlers or subscribers) in use.
#[derive(Default)]
struct Pool {
    held: usize,
    /// Of those, held by connections that are not privileged.
    ordinary: usize,
}

impl Pool {
    /// Whether a connection of `privileged` standing fits in a pool of
    /// `max` slots of which `reserved` are kept for privileged ones.
    const fn has_room(&self, max: usize, reserved: usize, privileged: bool) -> bool {
        let ordinary_max = max.saturating_sub(reserved);
        self.held < max && (privileged || self.ordinary < ordinary_max)
    }

    const fn take(&mut self, privileged: bool) {
        self.held += 1;
        if !privileged {
            self.ordinary += 1;
        }
    }

    const fn give_back(&mut self, privileged: bool) {
        self.held -= 1;
        if !privileged {
            self.ordinary -= 1;
        }
    }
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
    fn is_privileged(&self, user: &UserId) -> bool {
        user.is_system() || *user == self.server
    }

    /// Budget key and standing of an applicant.
    fn assess(&self, applicant: &Applicant) -> (Account, Standing) {
        match applicant {
            Applicant::Verified(user) => {
                let privileged = self.is_privileged(user);
                (
                    Account::User(user.clone()),
                    Standing {
                        privileged,
                        exempt: privileged,
                    },
                )
            }
            Applicant::Claimed { user, admin } => (
                Account::User(user.clone()),
                Standing {
                    privileged: *admin || self.is_privileged(user),
                    exempt: false,
                },
            ),
            Applicant::Unknown => (
                Account::Unknown,
                Standing {
                    privileged: false,
                    exempt: false,
                },
            ),
        }
    }

    /// Slots of a pool kept for privileged connections: at most all but
    /// one, so an ordinary user can always get in when nobody else is.
    fn reserved(&self, max: usize) -> usize {
        self.limits.reserved_clients.min(max.saturating_sub(1))
    }

    fn pool_room(&self, state: &CapsState, role: Role, privileged: bool) -> bool {
        let (pool, max) = state.pool_of(role, &self.limits);
        pool.has_room(max, self.reserved(max), privileged)
    }

    /// Whether a connection already holding a privileged slot of `role`
    /// can keep it as an ordinary one.
    fn ordinary_room(&self, state: &CapsState, role: Role) -> bool {
        let (pool, max) = state.pool_of(role, &self.limits);
        pool.ordinary < max.saturating_sub(self.reserved(max))
    }

    fn charge(&self, state: &mut CapsState, account: &Account, standing: Standing) -> bool {
        if standing.exempt {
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

impl CapsState {
    const fn pool_of(&self, role: Role, limits: &Limits) -> (&Pool, usize) {
        match role {
            Role::Handler => (&self.handlers, limits.max_clients),
            Role::Subscriber => (&self.subscribers, limits.max_subscribers),
        }
    }

    const fn pool(&mut self, role: Role) -> &mut Pool {
        match role {
            Role::Handler => &mut self.handlers,
            Role::Subscriber => &mut self.subscribers,
        }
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
    standing: Standing,
    role: Role,
}

impl Ticket {
    /// Move the connection to the budgets of the credentials its client
    /// presented. `false`: they leave no room for it (that user is at
    /// its cap, or a connection admitted as privileged turned out not to
    /// be and the ordinary slots are full).
    fn settle(&mut self, peer: &PeerCredentials) -> bool {
        let privileged = peer.is_admin() || self.caps.is_privileged(peer.user());
        let standing = Standing {
            privileged,
            exempt: privileged,
        };
        let account = Account::User(peer.user().clone());
        if account == self.account && standing == self.standing {
            return true;
        }
        let mut state = lock(&self.caps.state);
        if self.standing.privileged && !privileged && !self.caps.ordinary_room(&state, self.role) {
            return false;
        }
        let recharge = account != self.account || standing.exempt != self.standing.exempt;
        if recharge {
            if !self.caps.charge(&mut state, &account, standing) {
                return false;
            }
            if !self.standing.exempt {
                state.release_account(&self.account);
            }
        }
        let pool = state.pool(self.role);
        pool.give_back(self.standing.privileged);
        pool.take(privileged);
        drop(state);
        self.account = account;
        self.standing = standing;
        true
    }

    /// Trade the handler slot for a subscriber slot. `false`: no
    /// subscriber slot is left for this connection.
    fn become_subscriber(&mut self) -> bool {
        let mut state = lock(&self.caps.state);
        let privileged = self.standing.privileged;
        if !self.caps.pool_room(&state, Role::Subscriber, privileged) {
            return false;
        }
        state.handlers.give_back(privileged);
        state.subscribers.take(privileged);
        drop(state);
        self.role = Role::Subscriber;
        true
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = lock(&self.caps.state);
        state.pool(self.role).give_back(self.standing.privileged);
        if !self.standing.exempt {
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

/// One encoded event, shared by every queue it was published to. Counts
/// towards the server's queued event bytes until the last queue lets go.
struct Frame {
    bytes: Vec<u8>,
    total: Arc<AtomicUsize>,
}

impl Frame {
    fn new(bytes: Vec<u8>, total: &Arc<AtomicUsize>) -> Self {
        total.fetch_add(bytes.len(), Ordering::AcqRel);
        Self {
            bytes,
            total: Arc::clone(total),
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes.len(), Ordering::AcqRel);
    }
}

/// A frame waiting in (or being written from) one subscriber's queue.
/// Counts towards that subscriber's pending bytes until it is dropped.
struct Queued {
    frame: Arc<Frame>,
    pending: Arc<AtomicUsize>,
}

impl Queued {
    fn new(frame: &Arc<Frame>, pending: &Arc<AtomicUsize>) -> Self {
        pending.fetch_add(frame.bytes.len(), Ordering::AcqRel);
        Self {
            frame: Arc::clone(frame),
            pending: Arc::clone(pending),
        }
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        self.pending
            .fetch_sub(self.frame.bytes.len(), Ordering::AcqRel);
    }
}

struct Entry {
    id: u64,
    subscriber: Subscriber,
    queue: flume::Sender<Queued>,
    /// The receiving end too, so a dropped subscriber's backlog is freed
    /// at once instead of when its connection thread notices.
    backlog: flume::Receiver<Queued>,
    /// Bytes queued for this subscriber, including the event being
    /// written.
    pending: Arc<AtomicUsize>,
    /// Set when the subscriber fell behind: its connection closes
    /// instead of delivering what is still queued.
    dropped: AtomicBool,
}

impl Entry {
    /// Disconnect a subscriber that fell behind and free its backlog.
    fn drop_behind(&self, registry: &Registry) {
        self.dropped.store(true, Ordering::Release);
        registry.remove(self.id);
        drop(self.backlog.drain());
    }
}

/// The live subscriptions of a server.
#[derive(Default)]
struct Registry {
    next_id: AtomicU64,
    entries: Mutex<Vec<Arc<Entry>>>,
    closed: AtomicBool,
    /// Bytes of event frames held by any queue, each frame counted once.
    queued: Arc<AtomicUsize>,
}

impl Registry {
    fn add(&self, subscriber: Subscriber, event_queue: usize) -> Arc<Entry> {
        let (queue, backlog) = flume::bounded(event_queue);
        let entry = Arc::new(Entry {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            subscriber,
            queue,
            backlog,
            pending: Arc::default(),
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
        let entries = std::mem::take(&mut *lock(&self.entries));
        for entry in entries {
            drop(entry.backlog.drain());
        }
    }
}

/// What publishing did with an event for one subscriber.
enum Delivery {
    Queued,
    /// Its queue is full or holds too many bytes: it is disconnected.
    Behind,
    /// Its connection already ended.
    Gone,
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
/// whose queue is full ([`super::SystemEndpoint::with_event_queue`],
/// [`super::SystemEndpoint::with_event_bytes`]), or that still has
/// events pending while the server holds more than
/// [`super::SystemEndpoint::with_total_event_bytes`], is disconnected and
/// must subscribe again (and read the state afresh).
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
        let limits = &self.core.limits;
        let registry = &self.core.registry;
        let encoded = wire::encode(Kind::Event, event, limits.max_message_len)?;
        let len = encoded.len();
        // Checked before this frame counts: over the total, only idle
        // subscribers take more.
        let over_total = registry.queued.load(Ordering::Acquire) + len > limits.total_event_bytes;
        // Encoded once and shared by every queue.
        let frame = Arc::new(Frame::new(encoded, &registry.queued));
        let entries = lock(&registry.entries).clone();
        let mut delivered = 0;
        for entry in entries {
            if entry.dropped.load(Ordering::Acquire) || !filter(&entry.subscriber) {
                continue;
            }
            let pending = entry.pending.load(Ordering::Acquire);
            let behind = pending > 0 && (over_total || pending + len > limits.event_bytes);
            let outcome = if behind {
                Delivery::Behind
            } else {
                match entry.queue.try_send(Queued::new(&frame, &entry.pending)) {
                    Ok(()) => Delivery::Queued,
                    Err(flume::TrySendError::Full(_)) => Delivery::Behind,
                    Err(flume::TrySendError::Disconnected(_)) => Delivery::Gone,
                }
            };
            match outcome {
                Delivery::Queued => delivered += 1,
                Delivery::Behind => {
                    entry.drop_behind(registry);
                    if self.core.warn.allow() {
                        tracing::warn!(
                            target: "istmo.endpoint",
                            peer = %entry.subscriber.peer.user(),
                            "dropped a subscriber that fell behind"
                        );
                    }
                }
                Delivery::Gone => registry.remove(entry.id),
            }
        }
        Ok(delivered)
    }

    /// Bytes of events queued for all subscribers, each event counted
    /// once.
    #[cfg(test)]
    fn queued_bytes(&self) -> usize {
        self.core.registry.queued.load(Ordering::Acquire)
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

    /// Admit a new connection if the budgets allow: a handler slot
    /// (global, with `reserved_clients` of them kept for the
    /// system account, administrators and the server's own user) and a
    /// connection of the applicant's account (per user). Runs on the
    /// accept thread: cheap, never blocks.
    pub(super) fn admit(&self, applicant: &Applicant) -> Result<Ticket, AtCapacity> {
        let (account, standing) = self.caps.assess(applicant);
        let mut state = lock(&self.caps.state);
        if !self
            .caps
            .pool_room(&state, Role::Handler, standing.privileged)
        {
            return Err(AtCapacity);
        }
        if !self.caps.charge(&mut state, &account, standing) {
            return Err(AtCapacity);
        }
        state.handlers.take(standing.privileged);
        drop(state);
        Ok(Ticket {
            caps: Arc::clone(&self.caps),
            account,
            standing,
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
        // One deadline for the whole request, header and body; the header
        // (sent in the same write as the body by every requester) must
        // come much sooner, so connections that say nothing give their
        // slot back quickly.
        let deadline = wire::deadline_after(budget);
        let header_deadline = wire::deadline_after(self.limits.header_budget).min(deadline);
        let header = wire::read_header(&mut Timed::until(conn, header_deadline), max)?;
        let peer = identify(conn).map_err(EndpointError::io("reading who connected"))?;
        if !ticket.settle(&peer) {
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
        let registered = Registered {
            registry: &self.registry,
            entry: self
                .registry
                .add(Subscriber { peer, topics }, self.limits.event_queue),
        };
        let events = registered.entry.backlog.clone();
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
                Ok(queued) => {
                    if registered.entry.dropped.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    std::io::Write::write_all(
                        &mut Timed::within(conn, budget),
                        &queued.frame.bytes,
                    )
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

    fn peer(id: u32) -> PeerCredentials {
        #[cfg(unix)]
        return PeerCredentials::new(user(id), Vec::new(), None);
        #[cfg(windows)]
        return PeerCredentials::new(
            user(id),
            Vec::new(),
            None,
            crate::local_endpoint::credentials::TokenTraits::default(),
        );
    }

    /// Register a subscriber that never reads, as its connection thread
    /// would.
    fn stalled_subscriber(core: &Core, id: u32) -> Arc<Entry> {
        core.registry.add(
            Subscriber {
                peer: peer(id),
                topics: id.to_be_bytes().to_vec(),
            },
            core.limits.event_queue,
        )
    }

    fn core(limits: Limits) -> Arc<Core> {
        Core::new(
            limits,
            Arc::new(FnService(|_: &PeerCredentials, _| None)),
            Gate::new(AccessPolicy::AnyUser, user(1000)),
        )
    }

    fn verified(id: u32) -> Applicant {
        Applicant::Verified(user(id))
    }

    #[test]
    fn per_user_caps_bound_each_user_but_not_the_server_or_the_system() {
        let core = core(Limits {
            max_clients: 5,
            reserved_clients: 0,
            max_clients_per_user: 2,
            ..Limits::default()
        });
        let a1 = core.admit(&verified(1001)).unwrap();
        let _a2 = core.admit(&verified(1001)).unwrap();
        assert_eq!(core.admit(&verified(1001)).err(), Some(AtCapacity));
        let _bob = core.admit(&verified(1002)).unwrap();
        // The server's user and root share only the global cap.
        let _server = core.admit(&verified(1000)).unwrap();
        let _root = core.admit(&verified(0)).unwrap();
        assert_eq!(
            core.admit(&verified(1000)).err(),
            Some(AtCapacity),
            "global cap"
        );
        drop(a1);
        assert!(core.admit(&verified(1001)).is_ok(), "a slot came back");
    }

    #[test]
    fn many_users_cannot_lock_out_the_system_account_or_the_server() {
        let core = core(Limits {
            max_clients: 8,
            reserved_clients: 2,
            max_clients_per_user: 2,
            ..Limits::default()
        });
        // Three accounts (or one user's sub-uids) fill every ordinary slot.
        let mut held = Vec::new();
        for id in 2001..2010 {
            while let Ok(ticket) = core.admit(&verified(id)) {
                held.push(ticket);
            }
        }
        assert_eq!(held.len(), 6, "ordinary slots = max - reserved");
        assert!(core.admit(&verified(2042)).is_err());
        assert!(core.admit(&Applicant::Unknown).is_err());
        let claimed = Applicant::Claimed {
            user: user(2042),
            admin: false,
        };
        assert!(core.admit(&claimed).is_err());
        // The reserved slots stay for root and the server's user.
        let root = core.admit(&verified(0)).unwrap();
        let _server = core.admit(&verified(1000)).unwrap();
        assert!(core.admit(&verified(0)).is_err(), "global cap");
        drop(root);
        assert!(core.admit(&verified(0)).is_ok());
        drop(held.pop());
        assert!(core.admit(&verified(2042)).is_ok());
    }

    #[test]
    fn claimed_admins_get_a_reserved_slot_only_until_their_token_disagrees() {
        let core = core(Limits {
            max_clients: 3,
            reserved_clients: 1,
            max_clients_per_user: 1,
            ..Limits::default()
        });
        let _a = core.admit(&verified(2001)).unwrap();
        let _b = core.admit(&verified(2002)).unwrap();
        let claim = |id| Applicant::Claimed {
            user: user(id),
            admin: true,
        };
        // Pre-identification claims never escape the per-user cap.
        let mut claimed = core.admit(&claim(3001)).unwrap();
        assert!(core.admit(&claim(3001)).is_err(), "claims are not exempt");
        // The token names an ordinary user: no ordinary slot is left.
        assert!(!claimed.settle(&peer(3001)));
        drop(claimed);
        // Confirmed by the token: the connection becomes exempt.
        let mut confirmed = core.admit(&claim(3001)).unwrap();
        assert!(confirmed.settle(&peer(0)));
        assert!(core.admit(&claim(3001)).is_err(), "global cap");
        drop(confirmed);
        assert!(core.admit(&claim(3001)).is_ok());
    }

    #[test]
    fn unknown_accounts_share_one_budget() {
        let core = core(Limits {
            max_clients_per_user: 1,
            ..Limits::default()
        });
        let _first = core.admit(&Applicant::Unknown).unwrap();
        assert!(core.admit(&Applicant::Unknown).is_err());
    }

    #[test]
    fn settling_moves_the_charge_to_the_real_user() {
        let core = core(Limits {
            max_clients_per_user: 1,
            ..Limits::default()
        });
        let mut ticket = core.admit(&Applicant::Unknown).unwrap();
        assert!(ticket.settle(&peer(1001)));
        // Unknown is free again; 1001 is at its cap.
        let _other = core.admit(&Applicant::Unknown).unwrap();
        assert!(core.admit(&verified(1001)).is_err());
        let mut full = core.admit(&verified(1002)).unwrap();
        assert!(!full.settle(&peer(1001)), "1001 has no room left");
        drop(ticket);
        assert!(full.settle(&peer(1001)));
    }

    #[test]
    fn subscribers_have_their_own_cap() {
        let core = core(Limits {
            max_clients: 3,
            max_subscribers: 2,
            reserved_clients: 1,
            ..Limits::default()
        });
        let mut first = core.admit(&verified(1001)).unwrap();
        assert!(first.become_subscriber());
        let mut second = core.admit(&verified(1002)).unwrap();
        assert!(!second.become_subscriber(), "the last one is reserved");
        // The subscriber gave its handler slot back.
        let _third = core.admit(&verified(1003)).unwrap();
        let mut root = core.admit(&verified(0)).unwrap();
        assert!(root.become_subscriber());
        drop(first);
        assert!(second.become_subscriber());
    }

    /// Frame of a 40-byte event: 9 bytes of header.
    const FRAME: usize = 49;

    #[test]
    fn a_subscriber_over_its_event_bytes_is_dropped_and_its_backlog_freed() {
        let core = core(Limits {
            event_bytes: 2 * FRAME,
            ..Limits::default()
        });
        let publisher = core.publisher();
        let held: Vec<_> = (1..=3).map(|id| stalled_subscriber(&core, id)).collect();
        assert_eq!(publisher.publish(&[0; 40]).unwrap(), 3);
        assert_eq!(publisher.publish(&[1; 40]).unwrap(), 3);
        // Shared frames count once, however many queues hold them.
        assert_eq!(publisher.queued_bytes(), 2 * FRAME);
        assert_eq!(publisher.publish(&[2; 40]).unwrap(), 0);
        assert_eq!(publisher.subscribers(), 0);
        assert!(
            held.iter()
                .all(|entry| entry.dropped.load(Ordering::Acquire))
        );
        assert_eq!(publisher.queued_bytes(), 0, "backlogs freed at once");
    }

    #[test]
    fn over_the_total_only_idle_subscribers_take_more() {
        let core = core(Limits {
            total_event_bytes: 2 * FRAME,
            ..Limits::default()
        });
        let publisher = core.publisher();
        let first = stalled_subscriber(&core, 1);
        let second = stalled_subscriber(&core, 2);
        let only = |id: u32| move |subscriber: &Subscriber| subscriber.topics() == id.to_be_bytes();
        assert_eq!(publisher.publish_to(&[0; 40], only(1)).unwrap(), 1);
        assert_eq!(publisher.publish_to(&[1; 40], only(1)).unwrap(), 1);
        // Over the total: the idle subscriber still gets its event...
        assert_eq!(publisher.publish_to(&[2; 40], only(2)).unwrap(), 1);
        assert_eq!(publisher.queued_bytes(), 3 * FRAME);
        // ...but every subscriber with events pending is let go.
        assert_eq!(publisher.publish(&[3; 40]).unwrap(), 0);
        assert!(first.dropped.load(Ordering::Acquire));
        assert!(second.dropped.load(Ordering::Acquire));
        assert_eq!(publisher.queued_bytes(), 0);
    }

    #[test]
    fn a_full_event_queue_drops_the_subscriber() {
        let core = core(Limits {
            event_queue: 2,
            ..Limits::default()
        });
        let publisher = core.publisher();
        let entry = stalled_subscriber(&core, 1);
        assert_eq!(publisher.publish(b"a").unwrap(), 1);
        assert_eq!(publisher.publish(b"b").unwrap(), 1);
        assert_eq!(publisher.publish(b"c").unwrap(), 0);
        assert!(entry.dropped.load(Ordering::Acquire));
        assert_eq!(publisher.queued_bytes(), 0);
    }

    #[test]
    fn warnings_are_rate_limited() {
        let limiter = WarnLimiter::default();
        let allowed = (0..100).filter(|_| limiter.allow()).count();
        assert_eq!(allowed, WARN_BURST as usize);
    }
}
