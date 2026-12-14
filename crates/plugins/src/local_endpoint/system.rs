//! System-scope endpoint: a privileged service serving the processes of
//! other local users, with the peer's credentials checked on every
//! connection.

use std::future::Future;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::credentials::Gate;
use super::server::{Core, FnService};
use super::{
    AccessPolicy, EndpointError, EndpointName, EventPublisher, Limits, PeerCredentials, Service,
    Subscription, UserId, client, limit_builders, platform,
};

/// A machine-wide endpoint served by a system service to other users.
///
/// Unlike [`super::LocalEndpoint`], whose name is private to one user,
/// the name of a system endpoint is one OS object every user can find:
///
/// - **Linux / macOS** — the Unix socket `<directory>/<name>.sock`
///   (`/run/istmo` on Linux, `/var/run/istmo` on macOS; see
///   `with_directory`, Unix only), guarded by an `flock`ed
///   `<name>.lock` next to it. The socket's mode and group follow the
///   [`AccessPolicy`]: `0666` for any user, `0660` and the policy's
///   group, `0600` for the server's user or administrators only.
/// - **Windows** — the named pipe
///   `\\.\pipe\ProtectedPrefix\Administrators\<name>` (a namespace
///   only `LocalSystem` and administrators can create pipes in, so no
///   other user can take the name before the service starts; see
///   [`Self::with_server_user`] for other service accounts), created
///   with `FILE_FLAG_FIRST_PIPE_INSTANCE` and
///   `PIPE_REJECT_REMOTE_CLIENTS` and a DACL built from the policy that
///   also denies network logons. Clients get read/write access but never
///   the right to create pipe instances. Restricted, `AppContainer` and
///   below-medium-integrity tokens are refused whatever the policy.
///
/// Every connection is admitted against per-user and global caps
/// ([`Self::with_max_clients_per_user`], [`Self::with_max_clients`],
/// [`Self::with_max_subscribers`]) before anything is read from it, with
/// some slots kept for the system account, administrators and the
/// server's own user ([`Self::with_reserved_clients`]) so other users
/// cannot lock them out; a connection that does not send its request
/// header promptly ([`Self::with_header_budget`]) is closed. Its
/// [`PeerCredentials`] are then checked against the policy and handed
/// to the handler. Every read and write on both ends has a deadline.
/// Requesters trust only a server running as the system account, an
/// administrator, themselves or the account named with
/// [`Self::with_server_user`], so a squatter cannot answer in the
/// service's place.
///
/// # Per-request authorization
///
/// The usual shape for a privileged daemon: the endpoint is open to
/// every local user ([`AccessPolicy::AnyUser`]), anyone may read, and
/// the [`Service`] decides per request who may change state — here
/// administrators and an "operator" account the daemon's own
/// configuration names (istmo has no notion of it). Subscriptions are
/// refused unless [`Service::subscribe`] lets a peer in, and
/// [`EventPublisher::publish_to`](super::EventPublisher::publish_to)
/// picks who receives each event:
///
/// ```no_run
/// use istmo_plugins::{
///     AccessPolicy, EndpointName, PeerCredentials, Service, SystemEndpoint, UserId,
/// };
///
/// /// The daemon's own setting, e.g. read from its config file.
/// struct Config {
///     operator: Option<String>,
/// }
///
/// struct Daemon {
///     /// Resolved once at startup: a renamed or recreated account needs
///     /// a restart (or a config reload that resolves it again).
///     operator: Option<UserId>,
/// }
///
/// impl Daemon {
///     fn may_change_state(&self, peer: &PeerCredentials) -> bool {
///         peer.is_admin() || self.operator.as_ref() == Some(peer.user())
///     }
/// }
///
/// impl Service for Daemon {
///     fn request(&self, peer: &PeerCredentials, request: Vec<u8>) -> Option<Vec<u8>> {
///         Some(match request.as_slice() {
///             b"status" => b"up".to_vec(),
///             b"connect" | b"disconnect" if self.may_change_state(peer) => {
///                 // … change the state …
///                 b"ok".to_vec()
///             }
///             b"connect" | b"disconnect" => {
///                 b"denied: not an administrator or the operator".to_vec()
///             }
///             _ => b"unknown request".to_vec(),
///         })
///     }
///
///     /// Anyone may follow the connection state; only administrators and
///     /// the operator get the `admin` topic. The reply is the snapshot.
///     fn subscribe(&self, peer: &PeerCredentials, topics: &[u8]) -> Option<Vec<u8>> {
///         match topics {
///             b"state" => Some(b"state: disconnected".to_vec()),
///             b"admin" if self.may_change_state(peer) => Some(Vec::new()),
///             _ => None,
///         }
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let config = Config { operator: Some("alice".to_owned()) };
/// let operator = config.operator.as_deref().map(UserId::lookup).transpose()?;
///
/// let endpoint = SystemEndpoint::from(EndpointName::try_from("rs.example.daemon")?);
/// let server = endpoint.serve_service(AccessPolicy::AnyUser, Daemon { operator })?;
///
/// // Push each change only to the subscribers whose topic it belongs to.
/// let events = server.publisher();
/// events.publish_to(b"state: connected", |subscriber| subscriber.topics() == b"state")?;
/// events.publish_to(b"peer added", |subscriber| subscriber.topics() == b"admin")?;
///
/// // The per-user app: one request, then a stream of events.
/// let reply = endpoint.request(b"status")?;
/// let subscription = endpoint.subscribe(b"state")?;
/// while let Ok(event) = subscription.recv() {
///     // … update the UI …
/// #   let _ = event;
/// #   break;
/// }
/// # let _ = reply;
/// # Ok(())
/// # }
/// ```
///
/// From async code use [`Self::request_async`] and
/// [`Subscription::recv_async`]; they work on any executor. A handler
/// that must call into the daemon's async runtime can block on it from
/// its own thread (for example tokio's `Handle::block_on`): handlers
/// run on threads of their own, never on the runtime's.
#[derive(Debug, Clone)]
pub struct SystemEndpoint {
    name: EndpointName,
    limits: Limits,
    /// `None`: the platform's default system directory.
    #[cfg(unix)]
    directory: Option<PathBuf>,
    server_user: Option<ServerUser>,
}

/// The account a system endpoint's server runs as, besides the system
/// account and administrators.
#[derive(Debug, Clone)]
enum ServerUser {
    Id(UserId),
    /// Resolved on every request, so an account whose id changes
    /// between runs (a systemd `DynamicUser`) is followed.
    Name(String),
}

impl From<EndpointName> for SystemEndpoint {
    fn from(name: EndpointName) -> Self {
        Self {
            name,
            limits: Limits::default(),
            #[cfg(unix)]
            directory: None,
            server_user: None,
        }
    }
}

impl SystemEndpoint {
    limit_builders!();

    /// Directory holding the socket and its lock file, instead of
    /// `/run/istmo` (Linux) or `/var/run/istmo` (macOS), which a root
    /// server creates `0755` when missing (a server that is not root
    /// needs it to exist and be its own, or a directory of its own here):
    /// e.g. a service's own runtime directory.
    ///
    /// The server refuses a directory that is not owned by root (or, for
    /// a server that does not run as root, by its own user) or that its
    /// group or other users can write to: anyone who can write to it
    /// could plant, replace or remove the endpoint's files. Outside Linux
    /// (which binds through a descriptor) the directories above it must
    /// be root's too and closed to renames by other users (sticky, or
    /// writable by `wheel` / `daemon` at most).
    #[cfg(unix)]
    #[must_use]
    pub fn with_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.directory = Some(directory.into());
        self
    }

    /// Also trust a server running as `user`, for a service that runs
    /// as a dedicated account instead of root / `LocalSystem`. The
    /// default (root, `LocalSystem`, administrators, or the requester
    /// itself) stays trusted; set it on both ends.
    ///
    /// On Windows the account also picks where the pipe lives:
    /// `NT AUTHORITY\LocalService` and `NetworkService` have protected
    /// namespaces of their own (`\\.\pipe\ProtectedPrefix\LocalService\`
    /// …); any other account (a virtual `NT SERVICE\…` account, a
    /// regular user) serves the unprotected `\\.\pipe\<name>`, which
    /// another user could create first. Requesters refuse such a
    /// squatter, but the service cannot start until it is gone (it logs
    /// the squatter's account).
    ///
    /// A server that is not `LocalSystem` or an administrator can usually
    /// not open other users' processes, which the Windows server needs to
    /// verify each client, so it refuses clients of other users: keep the
    /// default for a service all users talk to. Where a dedicated account
    /// is needed, prefer a virtual `NT SERVICE\<service>` account to
    /// `LocalService` / `NetworkService`: those are shared by many
    /// services, and trusting one trusts all of them — any service of
    /// that account could create the pipe in its protected namespace
    /// before this one starts and answer its requesters. While serving,
    /// the right to create further pipe instances goes to the service's
    /// own service SID when its token has one (an unrestricted service
    /// SID type), else to the whole account, with a warning.
    #[must_use]
    pub fn with_server_user(mut self, user: UserId) -> Self {
        self.server_user = Some(ServerUser::Id(user));
        self
    }

    /// [`Self::with_server_user`] by account name, resolved
    /// ([`UserId::lookup`]) on every request and when serving: a systemd
    /// `DynamicUser` gets a new uid on each start and only resolves while
    /// its service runs. On Unix a name that does not resolve adds no
    /// trust (the request then fails as if nobody served it); on Windows,
    /// where it also names the pipe, it fails with
    /// [`EndpointError::UnknownUser`].
    #[must_use]
    pub fn with_server_user_name(mut self, name: impl Into<String>) -> Self {
        self.server_user = Some(ServerUser::Name(name.into()));
        self
    }

    /// The endpoint's name.
    #[must_use]
    pub const fn name(&self) -> &EndpointName {
        &self.name
    }

    /// The socket path of the endpoint.
    #[cfg(unix)]
    #[must_use]
    pub fn socket_path(&self) -> PathBuf {
        platform::Location::system(
            self.directory.as_deref(),
            &self.name,
            &AccessPolicy::AnyUser,
            None,
        )
        .socket_path()
        .to_owned()
    }

    /// Serve the name on background threads until the returned server is
    /// dropped, answering requests with `handler`.
    ///
    /// Each connection whose [`PeerCredentials`] `policy` admits runs
    /// `handler` on a thread of its own (at most
    /// [`Self::with_max_clients`] at once); refused connections are
    /// closed without a reply. The handler returns the reply body, or
    /// `None` to close the connection without one. Event subscriptions
    /// are refused; use [`Self::serve_service`] to decide who may
    /// subscribe to the events of [`SystemServer::publisher`].
    ///
    /// # Errors
    ///
    /// - [`EndpointError::AlreadyServed`] — another process serves or
    ///   holds the name.
    /// - [`EndpointError::Io`] — the directory is not trusted (Unix), the
    ///   socket or pipe cannot be created (creating one in `/run/istmo` needs
    ///   root), or the server thread cannot be spawned.
    pub fn serve(
        &self,
        policy: AccessPolicy,
        handler: impl Fn(&PeerCredentials, Vec<u8>) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<SystemServer, EndpointError> {
        self.serve_service(policy, FnService(handler))
    }

    /// [`Self::serve`] with a [`Service`], which also decides on event
    /// subscriptions and their snapshots.
    ///
    /// # Errors
    ///
    /// As [`Self::serve`].
    pub fn serve_service(
        &self,
        policy: AccessPolicy,
        service: impl Service,
    ) -> Result<SystemServer, EndpointError> {
        let location = self.location(&policy)?;
        let platform::Claim::Owner(endpoint) = platform::claim(location)? else {
            return Err(EndpointError::AlreadyServed);
        };
        let gate = Gate::new(policy, UserId::current()?);
        let core = Core::new(self.limits, Arc::new(service), gate);
        let server = platform::Server::spawn(endpoint, Arc::clone(&core))?;
        Ok(SystemServer { server, core })
    }

    /// Send `body` to the server and return its reply.
    ///
    /// Retries for about two seconds while nobody listens or the server
    /// is at capacity.
    ///
    /// # Errors
    ///
    /// - [`EndpointError::NotListening`] — no server came up in time.
    /// - [`EndpointError::Busy`] — the server stayed at capacity (for
    ///   everyone, or for this user).
    /// - [`EndpointError::AccessDenied`] — the OS refused the connection
    ///   (the policy does not include this user).
    /// - [`EndpointError::ForeignOwner`] — the endpoint is served by a
    ///   process that is neither the system account, an administrator
    ///   nor this user.
    /// - [`EndpointError::NoReply`] — the server refused the request (its
    ///   policy rejected these credentials), closed the connection or did
    ///   not answer within [`Self::with_reply_wait`].
    /// - [`EndpointError::TooLarge`] / [`EndpointError::Io`] /
    ///   [`EndpointError::Protocol`] — the exchange failed.
    pub fn request(&self, body: &[u8]) -> Result<Vec<u8>, EndpointError> {
        client::request(&self.client_location()?, &self.limits, body)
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
        let location = self.client_location();
        let limits = self.limits;
        let body = body.to_vec();
        client::off_thread(move || client::request(&location?, &limits, &body))
    }

    /// Subscribe to the events the server publishes
    /// ([`SystemServer::publisher`]). `topics` is handed to the server's
    /// [`Service::subscribe`] and kept with the subscription.
    ///
    /// # Errors
    ///
    /// As [`Self::request`]; [`EndpointError::NoReply`] also when the
    /// server refused the subscription.
    pub fn subscribe(&self, topics: &[u8]) -> Result<Subscription, EndpointError> {
        client::subscribe(&self.client_location()?, &self.limits, topics)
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
        let location = self.client_location();
        let limits = self.limits;
        let topics = topics.to_vec();
        client::off_thread(move || client::subscribe(&location?, &limits, &topics))
    }

    /// The requester side never shapes OS permissions: any policy
    /// resolves to the same location.
    fn client_location(&self) -> Result<platform::Location, EndpointError> {
        self.location(&AccessPolicy::AnyUser)
    }

    /// The configured server account, resolved now.
    #[cfg_attr(
        unix,
        expect(
            clippy::unnecessary_wraps,
            reason = "an unresolved name only fails on Windows, where it names the pipe"
        )
    )]
    fn server_user(&self) -> Result<Option<UserId>, EndpointError> {
        match &self.server_user {
            None => Ok(None),
            Some(ServerUser::Id(user)) => Ok(Some(user.clone())),
            #[cfg(unix)]
            Some(ServerUser::Name(name)) => Ok(UserId::lookup(name)
                .inspect_err(|err| {
                    tracing::debug!(target: "istmo.endpoint", %err, "the server user does not resolve");
                })
                .ok()),
            #[cfg(windows)]
            Some(ServerUser::Name(name)) => UserId::lookup(name).map(Some),
        }
    }

    fn location(&self, policy: &AccessPolicy) -> Result<platform::Location, EndpointError> {
        let server_user = self.server_user()?;
        #[cfg(unix)]
        {
            Ok(platform::Location::system(
                self.directory.as_deref(),
                &self.name,
                policy,
                server_user.as_ref(),
            ))
        }
        #[cfg(windows)]
        {
            platform::Location::system(&self.name, policy, server_user.as_ref())
        }
    }
}

/// A running system endpoint server. Dropping it stops serving and frees
/// the name.
#[derive(Debug)]
pub struct SystemServer {
    server: platform::Server,
    core: Arc<Core>,
}

impl SystemServer {
    /// Whether the server still accepts requests. Turns `false` when the
    /// endpoint is lost (its lock file removed, the pipe failed).
    #[must_use]
    pub fn is_serving(&self) -> bool {
        self.server.is_alive()
    }

    /// Sends events to the subscribed clients.
    #[must_use]
    pub fn publisher(&self) -> EventPublisher {
        self.core.publisher()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::Path;

    use super::*;
    use crate::local_endpoint::GroupId;

    /// A fresh private directory standing in for `/run/istmo`.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("istmo-test-system-{tag}-{}", std::process::id()));
            drop(fs::remove_dir_all(&dir));
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Self(dir)
        }

        fn endpoint(&self) -> SystemEndpoint {
            SystemEndpoint::from(EndpointName::try_from("rs.example.system").unwrap())
                .with_directory(&self.0)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn me() -> (u32, u32) {
        // SAFETY: `geteuid` / `getegid` take no arguments and cannot fail.
        unsafe { (libc::geteuid(), libc::getegid()) }
    }

    #[test]
    fn handler_sees_the_requester_credentials() {
        let dir = TestDir::new("creds");
        let endpoint = dir.endpoint();
        let server = endpoint
            .serve(AccessPolicy::SameUser, |peer, request| {
                let uid = peer.user().uid();
                let pid = peer.pid().unwrap_or(0);
                Some(format!("{uid}:{pid}:{}", String::from_utf8_lossy(&request)).into_bytes())
            })
            .unwrap();
        assert!(server.is_serving());
        assert_eq!(mode(&endpoint.socket_path()), 0o600);

        let reply = endpoint.request(b"hi").unwrap();
        let expected = format!("{}:{}:hi", me().0, std::process::id());
        assert_eq!(String::from_utf8(reply).unwrap(), expected);

        drop(server);
        assert!(!endpoint.socket_path().exists(), "socket removed on drop");
    }

    #[test]
    fn a_second_server_is_refused() {
        let dir = TestDir::new("twice");
        let endpoint = dir.endpoint();
        let _server = endpoint
            .serve(AccessPolicy::AnyUser, |_, _| Some(Vec::new()))
            .unwrap();
        assert!(matches!(
            endpoint.serve(AccessPolicy::AnyUser, |_, _| None),
            Err(EndpointError::AlreadyServed)
        ));
    }

    #[test]
    fn group_policy_opens_the_socket_to_the_group() {
        let dir = TestDir::new("group");
        let endpoint = dir.endpoint();
        let (_, gid) = me();
        let _server = endpoint
            .serve(
                AccessPolicy::Group(GroupId::from_gid(gid)),
                move |peer, _| Some(vec![u8::from(peer.is_member_of(&GroupId::from_gid(gid)))]),
            )
            .unwrap();
        let socket = fs::metadata(endpoint.socket_path()).unwrap();
        assert_eq!(socket.gid(), gid);
        assert_eq!(socket.permissions().mode() & 0o7777, 0o660);
        assert_eq!(endpoint.request(b"").unwrap(), [1]);
    }

    #[test]
    fn any_user_policy_opens_the_socket_to_everyone() {
        let dir = TestDir::new("any");
        let endpoint = dir.endpoint();
        let _server = endpoint
            .serve(AccessPolicy::AnyUser, |_, request| Some(request))
            .unwrap();
        assert_eq!(mode(&endpoint.socket_path()), 0o666);
        assert_eq!(endpoint.request(b"echo").unwrap(), b"echo");
    }

    #[test]
    fn refused_peers_get_no_reply() {
        let dir = TestDir::new("refused");
        let endpoint = dir.endpoint();
        let _server = endpoint
            .serve(AccessPolicy::custom(|_| false), |_, _| {
                Some(b"leak".to_vec())
            })
            .unwrap();
        assert!(matches!(
            endpoint.request(b"let me in"),
            Err(EndpointError::NoReply)
        ));
    }

    #[test]
    fn admins_only_refuses_ordinary_users() {
        if me().0 == 0 {
            return;
        }
        let dir = TestDir::new("admins");
        let endpoint = dir.endpoint();
        let _server = endpoint
            .serve(AccessPolicy::AdminsOnly, |_, _| Some(b"leak".to_vec()))
            .unwrap();
        assert!(matches!(
            endpoint.request(b"x"),
            Err(EndpointError::NoReply)
        ));
    }

    #[test]
    fn closure_servers_refuse_subscriptions() {
        let dir = TestDir::new("no-events");
        let endpoint = dir.endpoint();
        let server = endpoint
            .serve(AccessPolicy::AnyUser, |_, request| Some(request))
            .unwrap();
        assert!(matches!(
            endpoint.subscribe(b"state"),
            Err(EndpointError::NoReply)
        ));
        assert_eq!(server.publisher().publish(b"secret").unwrap(), 0);
        assert_eq!(endpoint.request(b"still here").unwrap(), b"still here");
    }

    #[test]
    fn nobody_listening() {
        let dir = TestDir::new("silent");
        let endpoint = dir.endpoint();
        assert!(matches!(
            endpoint.request(b"anyone?"),
            Err(EndpointError::NotListening)
        ));
    }

    /// Readable by everyone; subscriptions to `admin` only for
    /// administrators; a snapshot of the state on subscribe.
    struct Daemon;

    impl Service for Daemon {
        fn request(&self, _peer: &PeerCredentials, request: Vec<u8>) -> Option<Vec<u8>> {
            Some(request)
        }

        fn subscribe(&self, peer: &PeerCredentials, topics: &[u8]) -> Option<Vec<u8>> {
            (topics != b"admin" || peer.is_admin()).then(|| b"state: idle".to_vec())
        }
    }

    #[test]
    fn services_decide_on_subscriptions_and_events_follow_topics() {
        let dir = TestDir::new("service");
        let endpoint = dir.endpoint();
        let server = endpoint
            .serve_service(AccessPolicy::AnyUser, Daemon)
            .unwrap();
        let publisher = server.publisher();

        let state = endpoint.subscribe(b"state").unwrap();
        assert_eq!(state.snapshot(), b"state: idle");
        let other = endpoint.subscribe(b"other").unwrap();
        if me().0 != 0 {
            assert!(matches!(
                endpoint.subscribe(b"admin"),
                Err(EndpointError::NoReply)
            ));
        }
        let sent = publisher
            .publish_to(b"state: up", |subscriber| subscriber.topics() == b"state")
            .unwrap();
        assert_eq!(sent, 1);
        assert_eq!(state.recv().unwrap(), b"state: up");
        assert_eq!(
            other.recv_timeout(Duration::from_millis(100)).unwrap(),
            None
        );
        assert_eq!(endpoint.request(b"ping").unwrap(), b"ping");
    }

    #[test]
    fn server_user_names_resolve_per_request_and_unknown_ones_add_no_trust() {
        #[cfg(target_os = "linux")]
        assert_eq!(UserId::lookup("root").unwrap(), UserId::from_uid(0));
        assert!(matches!(
            UserId::lookup("istmo-no-such-user-x"),
            Err(EndpointError::UnknownUser(_))
        ));
        let dir = TestDir::new("server-user");
        let endpoint = dir
            .endpoint()
            .with_server_user_name("istmo-no-such-user-x")
            .with_reply_wait(Duration::from_millis(200));
        assert!(matches!(
            endpoint.request(b"anyone?"),
            Err(EndpointError::NotListening)
        ));
        let _server = endpoint
            .serve(AccessPolicy::SameUser, |_, request| Some(request))
            .unwrap();
        assert_eq!(endpoint.request(b"me").unwrap(), b"me");
    }
}
