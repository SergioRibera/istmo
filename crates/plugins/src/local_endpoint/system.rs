//! System-scope endpoint: a privileged service serving the processes of
//! other local users, with the peer's credentials checked on every
//! connection.

#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::credentials::Gate;
use super::{
    AccessPolicy, EndpointError, EndpointName, Limits, PeerCredentials, UserId, check_len, platform,
};

/// A machine-wide endpoint served by a system service to other users.
///
/// Unlike [`super::LocalEndpoint`], whose name is private to one user,
/// the name of a system endpoint is one OS object every user can find:
///
/// - **Linux / macOS** — the Unix socket `<directory>/<name>.sock`
///   (`/run` on Linux, `/var/run/istmo` on macOS; see
///   [`Self::with_directory`]), guarded by an `flock`ed
///   `<name>.lock` next to it. The socket's mode and group follow the
///   [`AccessPolicy`]: `0666` for any user, `0660` and the policy's
///   group, `0600` for the server's user or administrators only.
/// - **Windows** — the named pipe `\\.\pipe\<name>`, created with
///   `FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS`
///   and a DACL built from the policy. Clients get read/write access
///   but never the right to create pipe instances, so nobody but the
///   server's user, `SYSTEM` and administrators can serve the name.
///
/// The server checks every connection's [`PeerCredentials`] against the
/// policy before it reads the request (Windows reads the request first:
/// a pipe client can only be impersonated after it has written) and
/// hands them to the handler. Requesters trust only a server running as
/// the system account, an administrator or themselves, so a squatter
/// cannot answer in the service's place.
///
/// ```no_run
/// use istmo_plugins::{AccessPolicy, EndpointName, GroupId, SystemEndpoint};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let endpoint = SystemEndpoint::from(EndpointName::try_from("rs.example.daemon")?);
///
/// // The service (root / LocalSystem): members of `example` may connect.
/// let policy = AccessPolicy::Group(GroupId::lookup("example")?);
/// let _server = endpoint.serve(policy, |peer, request| {
///     // Tag the connection: only administrators may change settings.
///     if request.starts_with(b"set ") && !peer.is_admin() {
///         return Some(b"denied".to_vec());
///     }
///     Some(b"ok".to_vec())
/// })?;
///
/// // The per-user app.
/// let reply = endpoint.request(b"status")?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct SystemEndpoint {
    name: EndpointName,
    limits: Limits,
    /// `None`: the platform's default system directory.
    #[cfg(unix)]
    directory: Option<PathBuf>,
}

impl From<EndpointName> for SystemEndpoint {
    fn from(name: EndpointName) -> Self {
        Self {
            name,
            limits: Limits::default(),
            #[cfg(unix)]
            directory: None,
        }
    }
}

impl SystemEndpoint {
    /// Largest request or reply body, in bytes. Default 1 MiB.
    #[must_use]
    pub const fn with_max_message_len(mut self, len: u32) -> Self {
        self.limits.max_message_len = len;
        self
    }

    /// Requests the server handles at once; more wait in the OS queue
    /// (Unix) or are turned away (Windows). Default 8, at least 1.
    #[must_use]
    pub fn with_max_clients(mut self, clients: usize) -> Self {
        self.limits.max_clients = clients.max(1);
        self
    }

    /// Total time the server gives one requester to send its whole
    /// request. Default 1.5 s. Unix only: synchronous Windows pipes have
    /// no read timeout.
    #[must_use]
    pub const fn with_request_budget(mut self, budget: Duration) -> Self {
        self.limits.request_budget = budget;
        self
    }

    /// How long [`Self::request`] waits for the reply once the request
    /// is sent. Default 5 s.
    #[must_use]
    pub const fn with_reply_wait(mut self, wait: Duration) -> Self {
        self.limits.reply_wait = wait;
        self
    }

    /// Directory holding the socket and its lock file, instead of `/run`
    /// (Linux) or `/var/run/istmo` (macOS, created `0755` by the server
    /// when missing: `/var/run` itself is writable by the `daemon`
    /// group there): e.g. a service's own runtime directory.
    ///
    /// The server refuses a directory that is not owned by root (or, for
    /// a server that does not run as root, by its own user) or that its
    /// group or other users can write to: anyone who can write to it
    /// could plant, replace or remove the endpoint's files.
    #[cfg(unix)]
    #[must_use]
    pub fn with_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.directory = Some(directory.into());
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
        )
        .socket_path()
        .to_owned()
    }

    /// Serve the name on background threads until the returned server is
    /// dropped.
    ///
    /// Each connection whose [`PeerCredentials`] `policy` admits runs
    /// `handler` on a thread of its own (at most
    /// [`Self::with_max_clients`] at once); refused connections are
    /// closed without a reply. The handler returns the reply body, or
    /// `None` to close the connection without one.
    ///
    /// # Errors
    ///
    /// - [`EndpointError::AlreadyServed`] — another process serves or
    ///   holds the name.
    /// - [`EndpointError::Io`] — the directory is not trusted (Unix), the
    ///   socket or pipe cannot be created (creating one in `/run` needs
    ///   root), or the server thread cannot be spawned.
    pub fn serve(
        &self,
        policy: AccessPolicy,
        handler: impl Fn(&PeerCredentials, Vec<u8>) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<SystemServer, EndpointError> {
        let location = self.location(&policy)?;
        let platform::Claim::Owner(endpoint) = platform::claim(location)? else {
            return Err(EndpointError::AlreadyServed);
        };
        let gate = Gate::new(policy, UserId::current()?);
        let server = platform::Server::spawn(endpoint, self.limits, Arc::new(handler), gate)?;
        Ok(SystemServer(server))
    }

    /// Send `body` to the server and return its reply.
    ///
    /// Retries for about two seconds while nobody listens.
    ///
    /// # Errors
    ///
    /// - [`EndpointError::NotListening`] — no server came up in time.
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
        check_len(body.len(), self.limits.max_message_len)?;
        // The requester side never shapes OS permissions: any policy
        // resolves to the same location.
        let location = self.location(&AccessPolicy::AnyUser)?;
        platform::request(&location, &self.limits, body)
    }

    #[cfg_attr(
        unix,
        expect(
            clippy::unnecessary_wraps,
            reason = "naming the pipe reads the user's SID on Windows, which can fail"
        )
    )]
    fn location(&self, policy: &AccessPolicy) -> Result<platform::Location, EndpointError> {
        #[cfg(unix)]
        {
            Ok(platform::Location::system(
                self.directory.as_deref(),
                &self.name,
                policy,
            ))
        }
        #[cfg(windows)]
        {
            platform::Location::system(&self.name, policy)
        }
    }
}

/// A running system endpoint server. Dropping it stops serving and frees
/// the name.
#[derive(Debug)]
pub struct SystemServer(platform::Server);

impl SystemServer {
    /// Whether the server still accepts requests. Turns `false` when the
    /// endpoint is lost (its lock file removed, the pipe failed).
    #[must_use]
    pub fn is_serving(&self) -> bool {
        self.0.is_alive()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::Path;

    use super::*;
    use crate::local_endpoint::GroupId;

    /// A fresh private directory standing in for `/run`.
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
    fn nobody_listening() {
        let dir = TestDir::new("silent");
        let endpoint = dir.endpoint();
        assert!(matches!(
            endpoint.request(b"anyone?"),
            Err(EndpointError::NotListening)
        ));
    }
}
