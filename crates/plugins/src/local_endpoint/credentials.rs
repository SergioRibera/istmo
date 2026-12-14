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

    /// The group named `name` in the system account database (`/etc/group`
    /// or NSS on Unix, the local or domain accounts on Windows).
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

/// Identity of the process on the other end of a connection, as the
/// kernel reported it when the connection was made.
///
/// - **Linux** — `SO_PEERCRED` (uid, gid, pid) and `SO_PEERGROUPS`
///   (supplementary groups; only the primary group on kernels before 4.13).
/// - **macOS** — `LOCAL_PEERCRED` (uid and up to 16 groups) and
///   `LOCAL_PEERPID`.
/// - **Windows** — the client's token, read by impersonating it
///   (`ImpersonateNamedPipeClient`): user SID and the enabled groups
///   (deny-only groups, such as `Administrators` in a non-elevated UAC
///   token, are left out), plus `GetNamedPipeClientProcessId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCredentials {
    user: UserId,
    groups: Vec<GroupId>,
    pid: Option<u32>,
}

impl PeerCredentials {
    pub(super) const fn new(user: UserId, groups: Vec<GroupId>, pid: Option<u32>) -> Self {
        Self { user, groups, pid }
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

    /// Process id of the peer, when the OS reports it. A pid can be
    /// reused once that process exits: use it for logs, not for trust.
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

    pub(super) fn admits(&self, peer: &PeerCredentials) -> bool {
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

    #[test]
    fn current_user_resolves() {
        let me = UserId::current().unwrap();
        assert_ne!(me.to_string(), "");
    }
}
