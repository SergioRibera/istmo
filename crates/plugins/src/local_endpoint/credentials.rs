//! Who is on the other end of a connection, and who may be.

use std::fmt;
use std::sync::Arc;

use super::{EndpointError, platform};

/// Raw account identifier: a numeric id on Unix, a string SID
/// (`S-1-5-21-…`) on Windows.
#[cfg(unix)]
type RawId = u32;
#[cfg(windows)]
type RawId = Box<str>;

/// `LocalSystem`.
#[cfg(windows)]
pub(super) const SYSTEM_SID: &str = "S-1-5-18";
/// `BUILTIN\Administrators`.
#[cfg(windows)]
pub(super) const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

/// A user account: a uid on Unix, a SID on Windows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UserId(RawId);

impl UserId {
    /// The account with uid `uid`.
    #[cfg(unix)]
    #[must_use]
    pub const fn from_uid(uid: u32) -> Self {
        Self(uid)
    }

    /// The numeric user id.
    #[cfg(unix)]
    #[must_use]
    pub const fn uid(&self) -> u32 {
        self.0
    }

    /// The string SID (`S-1-5-21-…`).
    #[cfg(windows)]
    #[must_use]
    pub fn sid(&self) -> &str {
        &self.0
    }

    #[cfg(windows)]
    pub(super) fn from_canonical_sid(sid: String) -> Self {
        Self(sid.into_boxed_str())
    }

    /// The user account named `name` in the system account database.
    ///
    /// - **Unix** — `getpwnam_r`, so every NSS source (`/etc/passwd`,
    ///   LDAP, sssd, systemd's dynamic users) counts: the server trusts
    ///   whatever the system's name service says.
    /// - **Windows** — `LookupAccountNameW`. Write `DOMAIN\name` (or
    ///   `.\name` for a local account); an unqualified name is only
    ///   accepted when it resolves on this machine (local, built-in or
    ///   well-known accounts), never to a domain account of the same
    ///   name.
    ///
    /// The name is resolved when this is called: keep the result for as
    /// long as the account is meant to stay the same, and look it up
    /// again (e.g. on a configuration reload) if it may be recreated.
    ///
    /// # Errors
    ///
    /// - [`EndpointError::UnknownUser`] — no such user.
    /// - [`EndpointError::Io`] — the account database could not be read.
    pub fn lookup(name: &str) -> Result<Self, EndpointError> {
        platform::lookup_user(name)
    }

    /// The effective user of this process.
    ///
    /// # Errors
    ///
    /// [`EndpointError::Io`] when the process token cannot be read
    /// (Windows only; Unix cannot fail).
    pub fn current() -> Result<Self, EndpointError> {
        platform::current_user()
    }

    /// Whether this is the system account: `root` on Unix, `LocalSystem`
    /// on Windows.
    #[cfg(unix)]
    #[must_use]
    pub const fn is_system(&self) -> bool {
        self.0 == 0
    }

    /// Whether this is the system account: `root` on Unix, `LocalSystem`
    /// on Windows.
    #[cfg(windows)]
    #[must_use]
    pub fn is_system(&self) -> bool {
        &*self.0 == SYSTEM_SID
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A group account: a gid on Unix, a SID on Windows.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(RawId);

impl GroupId {
    /// The group with gid `gid`.
    #[cfg(unix)]
    #[must_use]
    pub const fn from_gid(gid: u32) -> Self {
        Self(gid)
    }

    /// The numeric group id.
    #[cfg(unix)]
    #[must_use]
    pub const fn gid(&self) -> u32 {
        self.0
    }

    /// The group with string SID `sid`, in its canonical spelling.
    ///
    /// # Errors
    ///
    /// [`EndpointError::UnknownGroup`] when `sid` is not a valid SID.
    #[cfg(windows)]
    pub fn from_sid(sid: &str) -> Result<Self, EndpointError> {
        platform::canonical_sid(sid)
            .map(|sid| Self(sid.into_boxed_str()))
            .map_err(|_| EndpointError::UnknownGroup(sid.to_owned()))
    }

    /// The string SID (`S-1-5-32-544`).
    #[cfg(windows)]
    #[must_use]
    pub fn sid(&self) -> &str {
        &self.0
    }

    #[cfg(windows)]
    pub(super) fn from_canonical_sid(sid: String) -> Self {
        Self(sid.into_boxed_str())
    }

    /// The group named `name` in the system account database
    /// (`getgrnam_r` on Unix, so every NSS source counts;
    /// `LookupAccountNameW` on Windows, where `DOMAIN\name` picks a
    /// domain group and an unqualified name only matches local, built-in
    /// and well-known groups). Resolved when this is called; see
    /// [`UserId::lookup`].
    ///
    /// # Errors
    ///
    /// - [`EndpointError::UnknownGroup`] — no such group.
    /// - [`EndpointError::Io`] — the account database could not be read.
    pub fn lookup(name: &str) -> Result<Self, EndpointError> {
        platform::lookup_group(name)
    }
}

impl fmt::Display for GroupId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Mandatory integrity level of a Windows token (the last
/// sub-authority of its `S-1-16-…` label). Ordered: a higher level is
/// more trusted.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IntegrityLevel(u32);

#[cfg(windows)]
impl IntegrityLevel {
    /// Anonymous processes.
    pub const UNTRUSTED: Self = Self(0);
    /// Sandboxes (browser renderers, protected mode).
    pub const LOW: Self = Self(0x1000);
    /// Ordinary user processes.
    pub const MEDIUM: Self = Self(0x2000);
    /// Elevated (administrator) processes.
    pub const HIGH: Self = Self(0x3000);
    /// Services and the system.
    pub const SYSTEM: Self = Self(0x4000);

    /// The level with relative identifier `rid`.
    #[must_use]
    pub const fn from_rid(rid: u32) -> Self {
        Self(rid)
    }

    /// The relative identifier (`0x2000` for medium).
    #[must_use]
    pub const fn rid(self) -> u32 {
        self.0
    }
}

/// What a Windows token says beyond user and groups.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TokenTraits {
    pub(super) integrity: IntegrityLevel,
    /// Created with `CreateRestrictedToken` (restricting SIDs).
    pub(super) restricted: bool,
    /// An `AppContainer` (UWP, sandboxed) process.
    pub(super) app_container: bool,
}

#[cfg(windows)]
impl Default for TokenTraits {
    fn default() -> Self {
        Self {
            integrity: IntegrityLevel::MEDIUM,
            restricted: false,
            app_container: false,
        }
    }
}

#[cfg(windows)]
impl TokenTraits {
    /// A full user token: unrestricted, outside any `AppContainer`, at
    /// medium integrity or above. Anything less is a sandbox that must
    /// not speak for its user.
    pub(super) fn is_full(self) -> bool {
        !self.restricted && !self.app_container && self.integrity >= IntegrityLevel::MEDIUM
    }
}

/// Identity of the process on the other end of a connection, as the
/// kernel reported it when the connection was made.
///
/// - **Linux** — `SO_PEERCRED` (uid, gid, pid) and `SO_PEERGROUPS`
///   (supplementary groups; only the primary group on kernels before 4.13).
/// - **macOS** — `LOCAL_PEERCRED` (uid and up to 16 groups) and
///   `LOCAL_PEERPID`. When all 16 slots are used the list may be cut
///   short, so the groups the directory lists for the user
///   (`getgrouplist`) are added: membership of the account, which may
///   include a group the process itself dropped.
/// - **Windows** — the client's token, read by impersonating it
///   (`ImpersonateNamedPipeClient`): user SID, the enabled groups
///   (deny-only groups, such as `Administrators` in a non-elevated UAC
///   token, are left out) and the integrity level, plus
///   `GetNamedPipeClientProcessId`. Restricted tokens, `AppContainer`
///   tokens and tokens below medium integrity are refused before any
///   policy sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCredentials {
    user: UserId,
    groups: Vec<GroupId>,
    pid: Option<u32>,
    #[cfg(windows)]
    token: TokenTraits,
}

impl PeerCredentials {
    #[cfg(unix)]
    pub(super) const fn new(user: UserId, groups: Vec<GroupId>, pid: Option<u32>) -> Self {
        Self { user, groups, pid }
    }

    #[cfg(windows)]
    pub(super) fn new(
        user: UserId,
        mut groups: Vec<GroupId>,
        pid: Option<u32>,
        token: TokenTraits,
    ) -> Self {
        groups.sort_unstable();
        groups.dedup();
        Self {
            user,
            groups,
            pid,
            token,
        }
    }

    /// Integrity level of the peer's token.
    #[cfg(windows)]
    #[must_use]
    pub const fn integrity_level(&self) -> IntegrityLevel {
        self.token.integrity
    }

    /// Whether the peer's token is restricted (`CreateRestrictedToken`).
    /// Servers never admit such peers.
    #[cfg(windows)]
    #[must_use]
    pub const fn is_restricted(&self) -> bool {
        self.token.restricted
    }

    /// Whether the peer runs in an `AppContainer`. Servers never admit
    /// such peers.
    #[cfg(windows)]
    #[must_use]
    pub const fn is_app_container(&self) -> bool {
        self.token.app_container
    }

    /// The primary group, then the supplementary ones sorted and without
    /// duplicates. Sorting keeps this `O(n log n)`: a peer may report
    /// `NGROUPS_MAX` (65536) groups.
    #[cfg(unix)]
    pub(super) fn group_list(
        primary: u32,
        supplementary: impl IntoIterator<Item = u32>,
    ) -> Vec<GroupId> {
        let mut others: Vec<u32> = supplementary
            .into_iter()
            .filter(|&gid| gid != primary)
            .collect();
        others.sort_unstable();
        others.dedup();
        std::iter::once(primary)
            .chain(others)
            .map(GroupId::from_gid)
            .collect()
    }

    /// The user the peer runs as (effective uid on Unix).
    #[must_use]
    pub const fn user(&self) -> &UserId {
        &self.user
    }

    /// Groups of the peer. On Unix the effective primary group comes
    /// first.
    #[must_use]
    pub fn groups(&self) -> &[GroupId] {
        &self.groups
    }

    /// Process id of the peer, when the OS reports it. For logs only: a
    /// pid can be reused once that process exits, so it may name another
    /// process by the time anyone looks at it. Never base a decision on
    /// it.
    #[must_use]
    pub const fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Whether the peer is a member of `group`.
    #[must_use]
    pub fn is_member_of(&self, group: &GroupId) -> bool {
        self.groups.contains(group)
    }

    /// Whether the peer has administrator rights: `root` on Unix;
    /// `LocalSystem` or an elevated member of `Administrators` on
    /// Windows.
    #[cfg(unix)]
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        self.user.is_system()
    }

    /// Whether the peer has administrator rights: `root` on Unix;
    /// `LocalSystem` or an elevated member of `Administrators` on
    /// Windows.
    #[cfg(windows)]
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.user.is_system()
            || self
                .groups
                .iter()
                .any(|group| group.sid() == ADMINISTRATORS_SID)
    }
}

/// Predicate of [`AccessPolicy::Custom`].
pub type AccessCheck = Arc<dyn Fn(&PeerCredentials) -> bool + Send + Sync>;

/// Who may use a [`super::SystemEndpoint`].
///
/// The policy shapes the OS permissions of the endpoint (socket mode and
/// group on Unix, the pipe's DACL on Windows), so most unwanted peers
/// cannot even connect, and is checked again against the
/// [`PeerCredentials`] of every connection before its request is
/// handled. Administrators ([`PeerCredentials::is_admin`]) are admitted
/// by every built-in policy: they can reach the endpoint anyway.
#[derive(Clone)]
#[non_exhaustive]
pub enum AccessPolicy {
    /// Any local user. Remote clients never reach the endpoint.
    AnyUser,
    /// The user the server runs as.
    SameUser,
    /// Members of a group.
    Group(GroupId),
    /// Administrators only.
    AdminsOnly,
    /// Any local user may connect; the predicate alone decides which
    /// connections are served (administrators included).
    Custom(AccessCheck),
}

impl AccessPolicy {
    /// A [`Self::Custom`] policy from a predicate.
    #[must_use]
    pub fn custom(check: impl Fn(&PeerCredentials) -> bool + Send + Sync + 'static) -> Self {
        Self::Custom(Arc::new(check))
    }
}

impl fmt::Debug for AccessPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AnyUser => f.write_str("AnyUser"),
            Self::SameUser => f.write_str("SameUser"),
            Self::Group(group) => f.debug_tuple("Group").field(group).finish(),
            Self::AdminsOnly => f.write_str("AdminsOnly"),
            Self::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

/// An [`AccessPolicy`] bound to the user the server runs as.
#[derive(Debug, Clone)]
pub(super) struct Gate {
    policy: AccessPolicy,
    server: UserId,
}

impl Gate {
    pub(super) const fn new(policy: AccessPolicy, server: UserId) -> Self {
        Self { policy, server }
    }

    /// Exactly the server's user, administrators excluded: the per-user
    /// [`super::LocalEndpoint`].
    pub(super) fn exact_user(server: UserId) -> Self {
        let expected = server.clone();
        Self::new(
            AccessPolicy::custom(move |peer| peer.user() == &expected),
            server,
        )
    }

    /// The user the server runs as.
    pub(super) const fn server(&self) -> &UserId {
        &self.server
    }

    pub(super) fn admits(&self, peer: &PeerCredentials) -> bool {
        #[cfg(windows)]
        if !peer.token.is_full() {
            return false;
        }
        match &self.policy {
            AccessPolicy::AnyUser => true,
            AccessPolicy::SameUser => peer.user() == &self.server || peer.is_admin(),
            AccessPolicy::Group(group) => peer.is_member_of(group) || peer.is_admin(),
            AccessPolicy::AdminsOnly => peer.is_admin(),
            AccessPolicy::Custom(check) => check(peer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn peer(uid: u32, groups: &[u32]) -> PeerCredentials {
        PeerCredentials::new(
            UserId::from_uid(uid),
            groups.iter().copied().map(GroupId::from_gid).collect(),
            Some(42),
        )
    }

    #[cfg(windows)]
    fn peer(uid: u32, groups: &[u32]) -> PeerCredentials {
        let sid = |id: u32| match id {
            0 => SYSTEM_SID.to_owned(),
            544 => ADMINISTRATORS_SID.to_owned(),
            other => format!("S-1-5-21-1-2-3-{other}"),
        };
        PeerCredentials::new(
            UserId::from_canonical_sid(sid(uid)),
            groups
                .iter()
                .map(|&id| GroupId::from_canonical_sid(sid(id)))
                .collect(),
            Some(42),
            TokenTraits::default(),
        )
    }

    fn group(peer: &PeerCredentials, index: usize) -> GroupId {
        peer.groups()[index].clone()
    }

    #[test]
    fn built_in_policies_admit_admins_and_their_subjects() {
        let server = peer(1000, &[1000]);
        let member = peer(1001, &[1001, 2000]);
        let stranger = peer(1002, &[1002]);
        let root = peer(0, &[0]);
        let staff = group(&member, 1);

        let gate = |policy| Gate::new(policy, server.user().clone());
        let any = gate(AccessPolicy::AnyUser);
        assert!(any.admits(&stranger) && any.admits(&root));

        let same = gate(AccessPolicy::SameUser);
        assert!(same.admits(&server) && same.admits(&root));
        assert!(!same.admits(&member));

        let in_group = gate(AccessPolicy::Group(staff));
        assert!(in_group.admits(&member) && in_group.admits(&root));
        assert!(!in_group.admits(&stranger) && !in_group.admits(&server));

        let admins = gate(AccessPolicy::AdminsOnly);
        assert!(admins.admits(&root));
        assert!(!admins.admits(&server));
    }

    #[test]
    fn custom_and_exact_user_policies_decide_alone() {
        let server = peer(1000, &[1000]);
        let root = peer(0, &[0]);
        let custom = Gate::new(
            AccessPolicy::custom(|peer| peer.pid() == Some(42) && !peer.is_admin()),
            server.user().clone(),
        );
        assert!(custom.admits(&server));
        assert!(!custom.admits(&root));

        let exact = Gate::exact_user(server.user().clone());
        assert!(exact.admits(&server));
        assert!(!exact.admits(&root));
    }

    #[cfg(windows)]
    #[test]
    fn windows_admin_is_system_or_an_enabled_administrators_member() {
        assert!(peer(0, &[]).is_admin());
        assert!(peer(1000, &[1000, 544]).is_admin());
        assert!(!peer(1000, &[1000]).is_admin());
    }

    #[cfg(windows)]
    #[test]
    fn sandboxed_tokens_are_refused_by_every_policy() {
        let server = peer(1000, &[1000]);
        let sandboxed = |token: TokenTraits| {
            let base = peer(1000, &[1000, 544]);
            PeerCredentials::new(
                base.user().clone(),
                base.groups().to_vec(),
                base.pid(),
                token,
            )
        };
        let low = sandboxed(TokenTraits {
            integrity: IntegrityLevel::LOW,
            ..TokenTraits::default()
        });
        let restricted = sandboxed(TokenTraits {
            restricted: true,
            ..TokenTraits::default()
        });
        let container = sandboxed(TokenTraits {
            app_container: true,
            ..TokenTraits::default()
        });
        let custom = AccessPolicy::custom(|_| true);
        for policy in [AccessPolicy::AnyUser, AccessPolicy::SameUser, custom] {
            let gate = Gate::new(policy, server.user().clone());
            assert!(gate.admits(&server));
            for refused in [&low, &restricted, &container] {
                assert!(!gate.admits(refused), "{refused:?}");
            }
        }
        assert!(IntegrityLevel::HIGH > IntegrityLevel::MEDIUM);
        assert_eq!(low.integrity_level(), IntegrityLevel::LOW);
        assert!(restricted.is_restricted() && container.is_app_container());
    }

    #[test]
    fn current_user_resolves() {
        let me = UserId::current().unwrap();
        assert_ne!(me.to_string(), "");
    }
}
