//! Per-user local endpoint: one owner per name, request/reply messages
//! from other processes of the same user.
//!
//! A name is claimed by at most one process at a time. The owner serves
//! requests with a handler; every other process that claims the same name
//! is told it is taken and can [`LocalEndpoint::request`] the owner
//! instead. Single-instance apps, a CLI talking to its running GUI, a
//! helper process handing results back: any two processes of one user on
//! one machine.
//!
//! ```no_run
//! use istmo_plugins::{EndpointClaim, EndpointName, LocalEndpoint};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let endpoint = LocalEndpoint::from(EndpointName::try_from("rs.example.app.control")?);
//! match endpoint.claim()? {
//!     EndpointClaim::Owner(owned) => {
//!         // Keep the server alive for as long as requests are welcome.
//!         let _server = owned.serve(|request: Vec<u8>| {
//!             let mut reply = b"echo: ".to_vec();
//!             reply.extend_from_slice(&request);
//!             Some(reply)
//!         })?;
//!         // … run the app …
//!     }
//!     EndpointClaim::Taken => {
//!         let reply = endpoint.request(b"hello")?;
//!         assert_eq!(reply, b"echo: hello");
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Messages are opaque bytes; encode them with [`istmo_core::codec`] (or
//! anything else) on both ends.
//!
//! Endpoints:
//!
//! - **Linux / macOS** — a Unix domain socket guarded by an `flock`ed
//!   lock file in a directory only the user can enter
//!   (`$XDG_RUNTIME_DIR`, else the per-user temp dir, else a private
//!   `istmo-<uid>` directory under `/tmp`). The lock, not the socket,
//!   decides who owns the name, so two simultaneous claims cannot both
//!   win and a crashed owner leaves no stale owner behind (the kernel
//!   drops the lock with the process).
//! - **Windows** — a named pipe created with
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE` (atomic ownership) and
//!   `PIPE_REJECT_REMOTE_CLIENTS`, with a DACL for the user and SYSTEM
//!   only; both ends check the other process runs as the same user.
//!
//! Both servers also check who connected (`SO_PEERCRED` / `getpeereid`,
//! the pipe client's token) before reading a request. Other users never
//! reach an endpoint; nothing here authenticates processes of the same
//! user, which can reach each other's endpoints by design.
//!
//! Besides request/reply, a server pushes events to the processes that
//! subscribed ([`LocalEndpoint::subscribe`], [`LocalServer::publisher`]).
//! Every request and subscription also has an async form that works on
//! any executor. Servers bound every read and write with a deadline,
//! cap connections per user and in total, and drop a subscriber that
//! falls behind instead of waiting for it.
//!
//! [`SystemEndpoint`] is the machine-wide counterpart for a privileged
//! service and the per-user processes it serves: one well-known name, an
//! [`AccessPolicy`] that shapes the OS permissions and is checked against
//! the [`PeerCredentials`] of every connection, and the same framing.

use std::fmt;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

mod client;
mod credentials;
mod server;
mod system;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
mod wire;

pub use client::Subscription;
#[cfg(windows)]
pub use credentials::IntegrityLevel;
pub use credentials::{AccessCheck, AccessPolicy, GroupId, PeerCredentials, UserId};
pub use server::{EventPublisher, Service, Subscriber};
pub use system::{SystemEndpoint, SystemServer};

use credentials::Gate;
use server::{Core, UserService};

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

const MAX_NAME_LEN: usize = 64;

/// Name of a per-user endpoint.
///
/// 1–64 ASCII letters, digits, `.`, `-` and `_`, not starting with `.`.
/// A reverse-DNS name (`rs.example.app.control`) keeps apps apart: the
/// namespace is shared by every program of the user.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EndpointName(String);

impl EndpointName {
    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A name for istmo's own endpoints, outside the public namespace
    /// (`:` never passes validation), so an app using its bundle id as
    /// an endpoint name never meets them.
    pub(crate) fn reserved(scope: &str, name: &Self) -> Self {
        Self(format!("istmo.{scope}:{}", name.0))
    }

    /// Short, fixed-length stem for the OS objects of the name: Unix
    /// socket paths are limited to 104 bytes on macOS and app sandboxes
    /// put `$TMPDIR` deep.
    fn stem(&self) -> String {
        // FNV-1a: stable across builds and platforms, no dependency.
        let hash = self
            .0
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        format!("istmo-{hash:016x}")
    }
}

impl TryFrom<&str> for EndpointName {
    type Error = EndpointError;

    /// Accepts 1–64 ASCII letters, digits, `.`, `-` and `_` — safe as a
    /// file name and a pipe name on every desktop OS.
    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        let valid = !raw.is_empty()
            && raw.len() <= MAX_NAME_LEN
            && !raw.starts_with('.')
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(EndpointError::InvalidName(raw.to_owned()))
        }
    }
}

impl std::str::FromStr for EndpointName {
    type Err = EndpointError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

impl fmt::Display for EndpointName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A local endpoint name with the limits both ends apply.
///
/// Built from an [`EndpointName`]; the `with_*` methods change the
/// defaults. Owner and requesters should agree on
/// [`Self::with_max_message_len`]: each end refuses a bigger frame.
#[derive(Debug, Clone)]
pub struct LocalEndpoint {
    name: EndpointName,
    limits: Limits,
}

#[derive(Debug, Clone, Copy)]
struct Limits {
    max_message_len: u32,
    max_clients: usize,
    reserved_clients: usize,
    max_clients_per_user: usize,
    max_subscribers: usize,
    event_queue: usize,
    event_bytes: usize,
    total_event_bytes: usize,
    header_budget: Duration,
    request_budget: Duration,
    reply_wait: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_message_len: 1 << 20,
            max_clients: 64,
            reserved_clients: 8,
            max_clients_per_user: 4,
            max_subscribers: 64,
            event_queue: 64,
            event_bytes: 4 << 20,
            total_event_bytes: 32 << 20,
            header_budget: Duration::from_millis(250),
            request_budget: Duration::from_millis(1500),
            reply_wait: Duration::from_secs(5),
        }
    }
}

/// The `with_*` limit builders shared by [`LocalEndpoint`] and
/// [`SystemEndpoint`].
macro_rules! limit_builders {
    () => {
        /// Largest request, reply or event body, in bytes. Default 1 MiB.
        /// Both ends should agree: each refuses a bigger frame.
        #[must_use]
        pub const fn with_max_message_len(mut self, len: u32) -> Self {
            self.limits.max_message_len = len;
            self
        }

        /// Requests the server handles at once, whoever sends them.
        /// Connections beyond it are answered "busy" right away and
        /// retried by the requester for about two seconds
        /// ([`EndpointError::Busy`]). Default 64, at least 1.
        #[must_use]
        pub fn with_max_clients(mut self, clients: usize) -> Self {
            self.limits.max_clients = clients.max(1);
            self
        }

        /// Of [`Self::with_max_clients`] (and of the subscriber slots),
        /// how many only the system account, administrators and the
        /// server's own user may take, so other users holding every
        /// ordinary slot cannot lock them out. At most all slots but one.
        /// Default 8.
        #[must_use]
        pub const fn with_reserved_clients(mut self, clients: usize) -> Self {
            self.limits.reserved_clients = clients;
            self
        }

        /// Connections (requests in flight and subscriptions) one user
        /// may hold at once, so a single account cannot take every slot.
        /// The system account, administrators and the server's own user
        /// are bounded by the global limits only, once the OS confirmed
        /// who they are. Default 4, at least 1.
        #[must_use]
        pub fn with_max_clients_per_user(mut self, clients: usize) -> Self {
            self.limits.max_clients_per_user = clients.max(1);
            self
        }

        /// Event subscriptions the server keeps at once. Default 64, at
        /// least 1.
        #[must_use]
        pub fn with_max_subscribers(mut self, subscribers: usize) -> Self {
            self.limits.max_subscribers = subscribers.max(1);
            self
        }

        /// Events queued per subscriber, on each end. A subscriber whose
        /// server-side queue is full is disconnected rather than slowing
        /// the publisher down; its [`Subscription`] then ends with
        /// [`EndpointError::Closed`]. Default 64, at least 1.
        #[must_use]
        pub fn with_event_queue(mut self, events: usize) -> Self {
            self.limits.event_queue = events.max(1);
            self
        }

        /// Bytes of events the server keeps queued for one subscriber.
        /// A subscriber with events still pending that would go over it
        /// is disconnected like one whose queue is full; an idle one
        /// always takes the next event, whatever its size. Default 4 MiB.
        #[must_use]
        pub const fn with_event_bytes(mut self, bytes: usize) -> Self {
            self.limits.event_bytes = bytes;
            self
        }

        /// Bytes of events the server keeps queued for all subscribers
        /// together (an event queued for several of them counts once).
        /// Once over it, every subscriber that still has events pending
        /// is disconnected and its queue freed; idle ones still get the
        /// new event. Server memory for events thus stays below this
        /// plus one event per subscriber. Default 32 MiB.
        #[must_use]
        pub const fn with_total_event_bytes(mut self, bytes: usize) -> Self {
            self.limits.total_event_bytes = bytes;
            self
        }

        /// Time the server gives a new connection to send the 9-byte
        /// header of its request, within [`Self::with_request_budget`]:
        /// requesters send it at once, so a connection that stays silent
        /// gives its slot back early. Default 250 ms.
        #[must_use]
        pub const fn with_header_budget(mut self, budget: Duration) -> Self {
            self.limits.header_budget = budget;
            self
        }

        /// Total time the server gives one requester to send its whole
        /// request (a deadline, not a per-read timeout, so a trickling
        /// client cannot hold a handler), and the time it gives a reply
        /// or an event to be taken by the peer. Default 1.5 s.
        #[must_use]
        pub const fn with_request_budget(mut self, budget: Duration) -> Self {
            self.limits.request_budget = budget;
            self
        }

        /// How long a request waits for the reply once it is sent; it
        /// covers the handler's run time. Default 5 s.
        #[must_use]
        pub const fn with_reply_wait(mut self, wait: Duration) -> Self {
            self.limits.reply_wait = wait;
            self
        }
    };
}

use limit_builders;

impl From<EndpointName> for LocalEndpoint {
    fn from(name: EndpointName) -> Self {
        Self {
            name,
            limits: Limits::default(),
        }
    }
}

impl LocalEndpoint {
    limit_builders!();

    /// The endpoint's name.
    #[must_use]
    pub const fn name(&self) -> &EndpointName {
        &self.name
    }

    /// Try to own the name.
    ///
    /// # Errors
    ///
    /// [`EndpointError::Io`] when the OS objects of the endpoint cannot
    /// be created (no private runtime directory, pipe creation failed).
    pub fn claim(&self) -> Result<EndpointClaim, EndpointError> {
        Ok(
            match platform::claim(platform::Location::user(&self.name)?)? {
                platform::Claim::Owner(endpoint) => EndpointClaim::Owner(OwnedEndpoint {
                    endpoint: Box::new(endpoint),
                    limits: self.limits,
                }),
                platform::Claim::Taken => EndpointClaim::Taken,
            },
        )
    }

    /// Send `body` to the owner of the name and return its reply.
    ///
    /// Retries for about two seconds while nobody listens (the owner
    /// may have claimed the name and not be serving yet) or the owner is
    /// at capacity.
    ///
    /// # Errors
    ///
    /// - [`EndpointError::NotListening`] — nobody served the name in time.
    /// - [`EndpointError::Busy`] — the owner stayed at capacity.
    /// - [`EndpointError::NoReply`] — the owner closed the connection or
    ///   did not answer within [`Self::with_reply_wait`].
    /// - [`EndpointError::ForeignOwner`] — the endpoint belongs to
    ///   another user.
    /// - [`EndpointError::TooLarge`] — `body` or the reply exceeds
    ///   [`Self::with_max_message_len`].
    /// - [`EndpointError::Io`] / [`EndpointError::Protocol`] — the
    ///   exchange failed.
    pub fn request(&self, body: &[u8]) -> Result<Vec<u8>, EndpointError> {
        client::request(&platform::Location::user(&self.name)?, &self.limits, body)
    }

    /// [`Self::request`] for async code, on any executor: the exchange
    /// starts right away on a thread of its own and the future resolves
    /// with its outcome. Dropping the future abandons the reply; the
    /// thread still ends within the endpoint's deadlines.
    ///
    /// # Errors
    ///
    /// As [`Self::request`].
    pub fn request_async(
        &self,
        body: &[u8],
    ) -> impl Future<Output = Result<Vec<u8>, EndpointError>> + Send + 'static {
        let location = platform::Location::user(&self.name);
        let limits = self.limits;
        let body = body.to_vec();
        client::off_thread(move || client::request(&location?, &limits, &body))
    }

    /// Subscribe to the events the owner publishes
    /// ([`LocalServer::publisher`]). `topics` is handed to the owner's
    /// [`Service::subscribe`] and kept with the subscription.
    ///
    /// # Errors
    ///
    /// As [`Self::request`]; [`EndpointError::NoReply`] also when the
    /// owner refused the subscription.
    pub fn subscribe(&self, topics: &[u8]) -> Result<Subscription, EndpointError> {
        client::subscribe(&platform::Location::user(&self.name)?, &self.limits, topics)
    }

    /// [`Self::subscribe`] for async code, on any executor.
    ///
    /// # Errors
    ///
    /// As [`Self::subscribe`].
    pub fn subscribe_async(
        &self,
        topics: &[u8],
    ) -> impl Future<Output = Result<Subscription, EndpointError>> + Send + 'static {
        let location = platform::Location::user(&self.name);
        let limits = self.limits;
        let topics = topics.to_vec();
        client::off_thread(move || client::subscribe(&location?, &limits, &topics))
    }
}

/// Outcome of [`LocalEndpoint::claim`].
#[derive(Debug)]
pub enum EndpointClaim {
    /// This process owns the name until the value is dropped.
    Owner(OwnedEndpoint),
    /// Another process owns the name; [`LocalEndpoint::request`] reaches it.
    Taken,
}

/// Ownership of an endpoint name. Dropping it frees the name.
///
/// Holding it without serving is a plain single-instance lock: requests
/// to the name then time out instead of reaching anyone.
#[derive(Debug)]
pub struct OwnedEndpoint {
    endpoint: Box<platform::Endpoint>,
    limits: Limits,
}

impl OwnedEndpoint {
    /// Serve requests on background threads until the returned server
    /// is dropped.
    ///
    /// `handler` runs on a thread of its own per request (at most
    /// [`LocalEndpoint::with_max_clients`] at once) and returns the reply
    /// body, or `None` to close the connection without one. It must
    /// return within the requester's reply wait. Every process of this
    /// user may also subscribe to the events of
    /// [`LocalServer::publisher`].
    ///
    /// # Errors
    ///
    /// [`EndpointError::Io`] when the server thread cannot be spawned or
    /// the user of this process cannot be read.
    pub fn serve(
        self,
        handler: impl Fn(Vec<u8>) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<LocalServer, EndpointError> {
        let gate = Gate::exact_user(UserId::current()?);
        let core = Core::new(self.limits, Arc::new(UserService(handler)), gate);
        let server = platform::Server::spawn(*self.endpoint, Arc::clone(&core))?;
        Ok(LocalServer { server, core })
    }
}

/// A running endpoint server. Dropping it stops serving and frees the
/// name.
#[derive(Debug)]
pub struct LocalServer {
    server: platform::Server,
    core: Arc<Core>,
}

impl LocalServer {
    /// Whether the server still accepts requests. Turns `false` when the
    /// endpoint is lost (its lock file removed, the pipe failed); the
    /// name may belong to another process by then.
    #[must_use]
    pub fn is_serving(&self) -> bool {
        self.server.is_alive()
    }

    /// Sends events to the processes subscribed with
    /// [`LocalEndpoint::subscribe`].
    #[must_use]
    pub fn publisher(&self) -> EventPublisher {
        self.core.publisher()
    }
}

/// Failure of a local endpoint.
#[derive(Debug)]
#[non_exhaustive]
pub enum EndpointError {
    /// The name is not a valid [`EndpointName`].
    InvalidName(String),
    /// An I/O step of the endpoint failed.
    Io {
        /// What was being done.
        op: &'static str,
        /// The OS error.
        source: io::Error,
    },
    /// The name is owned, but nobody accepted the request in time.
    NotListening,
    /// The owner closed the connection or did not reply in time.
    NoReply,
    /// The endpoint is served by another user's process.
    ForeignOwner,
    /// A request or reply body exceeds the endpoint's message limit.
    TooLarge {
        /// Size of the body.
        len: usize,
        /// The limit.
        max: u32,
    },
    /// The peer broke the framing protocol.
    Protocol(&'static str),
    /// Another process already serves the system endpoint (or holds its
    /// name).
    AlreadyServed,
    /// The OS refused the connection: the endpoint's access policy does
    /// not include this user.
    AccessDenied,
    /// No such group, or not a valid group identifier.
    UnknownGroup(String),
    /// The server stayed at capacity (globally or for this user) while
    /// the request retried.
    Busy,
    /// The subscription ended: the server stopped, or dropped this
    /// subscriber because it fell behind.
    Closed,
    /// No such user, or not a valid user identifier.
    UnknownUser(String),
}

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(
                f,
                "invalid endpoint name `{name}` (expected 1-64 ASCII letters, digits, `.`, `-` or `_`)"
            ),
            Self::Io { op, source } => write!(f, "{op}: {source}"),
            Self::NotListening => f.write_str("the endpoint owner is not listening"),
            Self::NoReply => f.write_str("the endpoint owner did not reply"),
            Self::ForeignOwner => f.write_str("the endpoint belongs to another user"),
            Self::TooLarge { len, max } => {
                write!(f, "message of {len} bytes exceeds the {max}-byte limit")
            }
            Self::Protocol(what) => write!(f, "local endpoint protocol: {what}"),
            Self::AlreadyServed => f.write_str("another process already serves the endpoint"),
            Self::AccessDenied => f.write_str("access to the endpoint was denied"),
            Self::UnknownGroup(group) => write!(f, "unknown group `{group}`"),
            Self::Busy => f.write_str("the endpoint server is at capacity"),
            Self::Closed => f.write_str("the endpoint server ended the subscription"),
            Self::UnknownUser(user) => write!(f, "unknown user `{user}`"),
        }
    }
}

impl std::error::Error for EndpointError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::InvalidName(_)
            | Self::NotListening
            | Self::NoReply
            | Self::ForeignOwner
            | Self::TooLarge { .. }
            | Self::Protocol(_)
            | Self::AlreadyServed
            | Self::AccessDenied
            | Self::UnknownGroup(_)
            | Self::Busy
            | Self::Closed
            | Self::UnknownUser(_) => None,
        }
    }
}

impl EndpointError {
    const fn io(op: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Io { op, source }
    }

    /// A read that ran out of time or hit the end of the stream: the peer
    /// went away or stalled.
    fn read(op: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| match source.kind() {
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset => Self::NoReply,
            _ => Self::Io { op, source },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation() {
        assert!(EndpointName::try_from("rs.example.app").is_ok());
        assert!(EndpointName::try_from("my_app-2").is_ok());
        for bad in ["", ".hidden", "a/b", "a b", "a\\b", "a:b", &"x".repeat(65)] {
            assert!(EndpointName::try_from(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reserved_names_differ_from_public_ones() {
        let public = EndpointName::try_from("rs.example.app").unwrap();
        let reserved = EndpointName::reserved("documents", &public);
        assert_ne!(public.stem(), reserved.stem());
        assert!(EndpointName::try_from(reserved.as_str()).is_err());
    }

    fn test_endpoint(name: &str) -> LocalEndpoint {
        let name = format!("istmo-test-endpoint-{name}-{}", std::process::id());
        LocalEndpoint::from(EndpointName::try_from(name.as_str()).unwrap())
    }

    #[test]
    fn owner_answers_requests() {
        let endpoint = test_endpoint("echo");
        let EndpointClaim::Owner(owned) = endpoint.claim().unwrap() else {
            panic!("first claim must win");
        };
        assert!(matches!(endpoint.claim().unwrap(), EndpointClaim::Taken));
        let server = owned
            .serve(|request| (request != b"drop").then(|| [b"re: ".as_slice(), &request].concat()))
            .unwrap();
        assert!(server.is_serving());
        assert_eq!(endpoint.request(b"one").unwrap(), b"re: one");
        assert_eq!(endpoint.request(&[]).unwrap(), b"re: ");
        assert!(matches!(
            endpoint.request(b"drop"),
            Err(EndpointError::NoReply)
        ));

        // Once the owner is gone the name can be claimed again. Windows
        // does not join the pipe thread on drop: give it a moment.
        drop(server);
        let reclaimed = (0..20).any(|_| {
            let claimed = matches!(endpoint.claim().unwrap(), EndpointClaim::Owner(_));
            if !claimed {
                std::thread::sleep(Duration::from_millis(50));
            }
            claimed
        });
        assert!(
            reclaimed,
            "the name stayed taken after the server was dropped"
        );
    }

    #[test]
    fn oversized_messages_are_refused() {
        let endpoint = test_endpoint("limits").with_max_message_len(4);
        let EndpointClaim::Owner(owned) = endpoint.claim().unwrap() else {
            panic!("first claim must win");
        };
        let _server = owned.serve(|_| Some(b"too long".to_vec())).unwrap();
        assert!(matches!(
            endpoint.request(b"12345"),
            Err(EndpointError::TooLarge { len: 5, max: 4 })
        ));
        // The handler's reply breaks the limit: the server drops it.
        assert!(matches!(
            endpoint.request(b"ok"),
            Err(EndpointError::NoReply)
        ));
    }

    fn serve_echo(endpoint: &LocalEndpoint) -> LocalServer {
        let EndpointClaim::Owner(owned) = endpoint.claim().unwrap() else {
            panic!("first claim must win");
        };
        owned
            .serve(|request| Some([b"re: ".as_slice(), &request].concat()))
            .unwrap()
    }

    #[test]
    fn events_reach_subscribers_in_order_until_the_server_stops() {
        let endpoint = test_endpoint("events");
        let server = serve_echo(&endpoint);
        let publisher = server.publisher();
        let subscription = endpoint.subscribe(b"all").unwrap();
        assert_eq!(subscription.snapshot(), b"");
        // `subscribe` returns once the server registered the subscriber.
        assert_eq!(publisher.publish(b"one").unwrap(), 1);
        assert_eq!(publisher.publish(b"two").unwrap(), 1);
        assert_eq!(subscription.recv().unwrap(), b"one");
        assert_eq!(
            pollster::block_on(subscription.recv_async()).unwrap(),
            b"two"
        );
        assert_eq!(
            subscription
                .recv_timeout(Duration::from_millis(50))
                .unwrap(),
            None
        );
        assert!(matches!(
            publisher.publish(&vec![0; (1 << 20) + 1]),
            Err(EndpointError::TooLarge { .. })
        ));
        drop(server);
        assert!(matches!(subscription.recv(), Err(EndpointError::Closed)));
        assert!(matches!(
            subscription.try_recv(),
            Err(EndpointError::Closed)
        ));
        assert_eq!(publisher.publish(b"late").unwrap(), 0);
    }

    #[test]
    fn async_requests_and_subscriptions_resolve_on_any_executor() {
        let endpoint = test_endpoint("async");
        let server = serve_echo(&endpoint);
        let reply = pollster::block_on(endpoint.request_async(b"hi")).unwrap();
        assert_eq!(reply, b"re: hi");
        let subscription = pollster::block_on(endpoint.subscribe_async(b"")).unwrap();
        server.publisher().publish(b"event").unwrap();
        assert_eq!(subscription.recv().unwrap(), b"event");
        drop(server);
        assert!(matches!(
            pollster::block_on(endpoint.request_async(b"hi")),
            Err(EndpointError::NotListening)
        ));
    }

    #[test]
    fn a_dropped_subscription_frees_its_slot() {
        let endpoint = test_endpoint("unsubscribe");
        let server = serve_echo(&endpoint);
        let publisher = server.publisher();
        let subscription = endpoint.subscribe(b"").unwrap();
        assert_eq!(publisher.subscribers(), 1);
        drop(subscription);
        let since = std::time::Instant::now();
        while publisher.subscribers() > 0 {
            assert!(
                since.elapsed() < Duration::from_secs(3),
                "subscriber stayed"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
