//! Forwarding a tunnel's traffic to the host's other networks with source
//! NAT: what a VPN gateway (an exit node) needs to carry its clients'
//! traffic to the internet and back.
//!
//! [`Forwarding::apply`] turns IP forwarding on for the families of the
//! configured client prefixes, masquerades traffic from those prefixes
//! that arrived through the tunnel and leaves through any other interface,
//! and installs the guards that keep the gateway from becoming more than
//! that:
//!
//! * connections from other interfaces into the tunnel are refused; only
//!   replies to connections the clients opened come back in;
//! * clients reach the host itself only on the tunnel's own addresses
//!   (unless [`ForwardingConfig::host_access`]), not on its LAN or public
//!   addresses where its other services listen;
//! * when this call is what turned forwarding on, the host still does not
//!   route between its other interfaces, as before;
//! * optionally, each client address may hold at most so many tracked
//!   connections ([`ForwardingConfig::max_flows_per_source`]), so one
//!   client cannot fill the host's connection table.
//!
//! Which destinations a client may reach (private ranges, the gateway's
//! LAN) is the caller's decision, made before it writes a packet to the
//! tunnel.
//!
//! | | Linux | macOS | Windows |
//! |---|---|---|---|
//! | Forwarding | `net.ipv4.ip_forward`, `net.ipv6.conf.all.forwarding` (when it was off, interfaces taking router advertisements keep them: `accept_ra` 1 → 2) | `net.inet.ip.forwarding`, `net.inet6.ip6.forwarding` | per interface (`Set-NetIPInterface -Forwarding`) |
//! | NAT and guards | nftables (`nft`), else iptables / ip6tables | `pf` anchor under `com.apple/` | `WinNAT` (`New-NetNat`, IPv4, one prefix) |
//! | Connection cap | `ct count` (nftables), `connlimit` (iptables; measured ineffective through iptables-nft's compatibility layer) | not enforced | not enforced |
//! | Host guard | `fib daddr . iif` / `addrtype --limit-iface-in` | `block in on <tunnel> to (self)` | not enforced |
//!
//! Every change is recorded in a [`Journal`] before it is made, so
//! [`Forwarding::recover`] undoes what a crashed run left, including the
//! forwarding switches it turned on.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::fmt::{self, Write as _};
use std::io;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

use super::journal::Entries;
use super::{Interface, IpPrefix, Journal};

const JOURNAL_HEADER: &str = "istmo-vpn forwarding v1";

/// What the gateway forwards.
///
/// ```
/// use istmo_vpn::desktop::ForwardingConfig;
///
/// let config = ForwardingConfig::default()
///     .source("100.64.0.0/10".parse().unwrap())
///     .source("fd00::/8".parse().unwrap())
///     .max_flows_per_source(std::num::NonZeroU32::new(4096).unwrap());
/// assert_eq!(config.sources().len(), 2);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForwardingConfig {
    sources: Vec<IpPrefix>,
    max_flows_per_source: Option<NonZeroU32>,
    host_access: bool,
}

impl ForwardingConfig {
    /// Forwards and masquerades traffic from `prefix` (the clients'
    /// addresses as they arrive through the tunnel). Forwarding is turned
    /// on for the families the sources use.
    #[must_use]
    pub fn source(mut self, prefix: IpPrefix) -> Self {
        let prefix = prefix.truncated();
        if !self.sources.contains(&prefix) {
            self.sources.push(prefix);
        }
        self
    }

    /// Caps the tracked connections one client address may hold; new
    /// connections beyond it are dropped. Default: no cap.
    #[must_use]
    pub const fn max_flows_per_source(mut self, max: NonZeroU32) -> Self {
        self.max_flows_per_source = Some(max);
        self
    }

    /// Lets clients reach the host's addresses besides the tunnel's
    /// (default `false`: only the tunnel's own addresses).
    #[must_use]
    pub const fn host_access(mut self, allow: bool) -> Self {
        self.host_access = allow;
        self
    }

    /// The source prefixes, in order.
    #[must_use]
    pub fn sources(&self) -> &[IpPrefix] {
        &self.sources
    }

    /// The per-client connection cap.
    #[must_use]
    pub const fn flow_cap(&self) -> Option<NonZeroU32> {
        self.max_flows_per_source
    }

    /// Whether clients may reach the host's other addresses.
    #[must_use]
    pub const fn allows_host_access(&self) -> bool {
        self.host_access
    }

    fn sources_of(&self, ipv6: bool) -> impl Iterator<Item = IpPrefix> + '_ {
        self.sources
            .iter()
            .copied()
            .filter(move |prefix| prefix.is_ipv6() == ipv6)
    }

    fn uses(&self, ipv6: bool) -> bool {
        self.sources_of(ipv6).next().is_some()
    }
}

/// Who sets up NAT and the guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ForwardingBackend {
    /// Linux nftables, one `inet` table per tunnel.
    Nftables,
    /// Linux iptables and ip6tables rules (legacy or `nf_tables`).
    Iptables,
    /// macOS `pf`, one anchor per tunnel.
    Pf,
    /// Windows NAT (`New-NetNat`).
    WinNat,
}

impl ForwardingBackend {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Nftables => "nftables",
            Self::Iptables => "iptables",
            Self::Pf => "pf",
            Self::WinNat => "winnat",
        }
    }
}

impl fmt::Display for ForwardingBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One change and how to undo it, as the journal records it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Undo {
    /// A kernel switch and the value it had (Linux: a path under
    /// `/proc/sys`; macOS: a `sysctl` name).
    Sysctl { key: String, previous: String },
    /// An nftables `inet` table.
    NftTable { name: String },
    /// One iptables rule: the binary, the table, the chain and the rule.
    Iptables {
        binary: String,
        table: String,
        chain: String,
        rule: Vec<String>,
    },
    /// A `pf` anchor's rules.
    PfAnchor { anchor: String },
    /// A `pf` enable reference (`pfctl -E`), released with `pfctl -X`.
    PfToken { token: String },
    /// A Windows NAT.
    WinNat { name: String },
    /// Forwarding turned on for an interface and family (`4` / `6`).
    WinForwarding { index: u32, family: u8 },
}

impl Undo {
    fn render(&self, text: &mut String) {
        let _ = match self {
            Self::Sysctl { key, previous } => writeln!(text, "sysctl {key} {previous}"),
            Self::NftTable { name } => writeln!(text, "nft-table {name}"),
            Self::Iptables {
                binary,
                table,
                chain,
                rule,
            } => writeln!(text, "iptables {binary} {table} {chain} {}", rule.join(" ")),
            Self::PfAnchor { anchor } => writeln!(text, "pf-anchor {anchor}"),
            Self::PfToken { token } => writeln!(text, "pf-token {token}"),
            Self::WinNat { name } => writeln!(text, "winnat {name}"),
            Self::WinForwarding { index, family } => {
                writeln!(text, "win-forwarding {index} {family}")
            }
        };
    }

    fn parse(key: &str, value: &str) -> Option<Self> {
        let mut words = value.split(' ');
        Some(match key {
            "sysctl" => {
                let (key, previous) = value.split_once(' ')?;
                Self::Sysctl {
                    key: key.to_owned(),
                    previous: previous.to_owned(),
                }
            }
            "nft-table" => Self::NftTable {
                name: value.to_owned(),
            },
            "iptables" => Self::Iptables {
                binary: words.next()?.to_owned(),
                table: words.next()?.to_owned(),
                chain: words.next()?.to_owned(),
                rule: words.map(str::to_owned).collect(),
            },
            "pf-anchor" => Self::PfAnchor {
                anchor: value.to_owned(),
            },
            "pf-token" => Self::PfToken {
                token: value.to_owned(),
            },
            "winnat" => Self::WinNat {
                name: value.to_owned(),
            },
            "win-forwarding" => Self::WinForwarding {
                index: words.next()?.parse().ok()?,
                family: words.next()?.parse().ok()?,
            },
            _ => return None,
        })
    }
}

/// The journal's contents.
#[derive(Debug, Default, PartialEq, Eq)]
struct Record {
    backend: Option<String>,
    undo: Vec<Undo>,
}

impl Record {
    fn render(&self) -> String {
        let mut text = format!("{JOURNAL_HEADER}\n");
        if let Some(backend) = &self.backend {
            let _ = writeln!(text, "backend {backend}");
        }
        for undo in &self.undo {
            undo.render(&mut text);
        }
        text
    }

    /// Unknown or malformed lines are skipped, so a damaged journal still
    /// undoes what it can.
    fn parse(text: &str) -> Self {
        let mut record = Self::default();
        let Some(entries) = Entries::parse(text, JOURNAL_HEADER) else {
            return record;
        };
        for (key, value) in entries {
            if key == "backend" {
                record.backend = Some(value.to_owned());
            } else {
                record.undo.extend(Undo::parse(key, value));
            }
        }
        record
    }
}

/// Forwarding applied for one tunnel, undone by [`Forwarding::revert`].
#[derive(Debug)]
pub struct Forwarding {
    tunnel: Interface,
    journal: Journal,
    backend: ForwardingBackend,
    undo: Vec<Undo>,
}

impl Forwarding {
    /// Turns forwarding on for traffic from the tunnel `tunnel` as `config`
    /// says, with the backend detected on this host (Linux: nftables when
    /// `nft` works, else iptables), after undoing whatever a previous run
    /// left in `journal`.
    ///
    /// # Errors
    ///
    /// [`ForwardingError`] when no backend is available, a tool refuses a
    /// change or the journal cannot be written. What was applied before the
    /// failure is undone again.
    pub async fn apply(
        tunnel: &Interface,
        config: &ForwardingConfig,
        journal: Journal,
    ) -> Result<Self, ForwardingError> {
        Self::start(tunnel, config, journal, None).await
    }

    /// [`Forwarding::apply`] with a chosen backend.
    ///
    /// # Errors
    ///
    /// As [`Forwarding::apply`]; [`ForwardingError::Unsupported`] for a
    /// backend this platform does not have.
    pub async fn apply_with(
        backend: ForwardingBackend,
        tunnel: &Interface,
        config: &ForwardingConfig,
        journal: Journal,
    ) -> Result<Self, ForwardingError> {
        Self::start(tunnel, config, journal, Some(backend)).await
    }

    async fn start(
        tunnel: &Interface,
        config: &ForwardingConfig,
        journal: Journal,
        backend: Option<ForwardingBackend>,
    ) -> Result<Self, ForwardingError> {
        if config.sources.is_empty() {
            return Err(ForwardingError::NoSources);
        }
        match Self::recover(&journal).await {
            Ok(true) => tracing::info!("removed forwarding left by a previous run"),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot undo the previous run's forwarding journal");
            }
        }
        let backend = match backend {
            Some(backend) => backend,
            None => imp::detect()?,
        };
        let mut forwarding = Self {
            tunnel: tunnel.clone(),
            journal,
            backend,
            undo: Vec::new(),
        };
        if let Err(error) = imp::apply(&mut forwarding, config).await {
            if let Err(undo) = forwarding.undo_all() {
                tracing::warn!(error = %undo, "cannot undo a partly applied forwarding setup");
            }
            return Err(error);
        }
        tracing::info!(
            tunnel = %forwarding.tunnel,
            backend = %forwarding.backend,
            sources = config.sources.len(),
            "forwarding from the tunnel configured"
        );
        Ok(forwarding)
    }

    /// The backend in use.
    #[must_use]
    pub const fn backend(&self) -> ForwardingBackend {
        self.backend
    }

    /// The tunnel interface.
    #[must_use]
    pub const fn tunnel(&self) -> &Interface {
        &self.tunnel
    }

    /// Undoes every change, in reverse order: NAT and guards first, then
    /// the forwarding switches this setup turned on.
    ///
    /// # Errors
    ///
    /// The first change that could not be undone; the others were still
    /// attempted and the journal keeps what failed for
    /// [`Forwarding::recover`].
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the tools answer inline"
    )]
    pub async fn revert(mut self) -> Result<(), ForwardingError> {
        self.undo_all()
    }

    /// Undoes what the run that wrote `journal` left, then removes the
    /// journal. `Ok(false)` without a journal.
    ///
    /// # Errors
    ///
    /// [`ForwardingError`] when the journal cannot be read or a change
    /// cannot be undone (the journal is then kept).
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the tools answer inline"
    )]
    pub async fn recover(journal: &Journal) -> Result<bool, ForwardingError> {
        let Some(text) = journal
            .read()
            .map_err(|source| ForwardingError::journal(journal, source))?
        else {
            return Ok(false);
        };
        let record = Record::parse(&text);
        let mut first = None;
        let mut left = Vec::new();
        for undo in record.undo.iter().rev() {
            if let Err(error) = imp::undo(undo) {
                first.get_or_insert(error);
                left.push(undo.clone());
            }
        }
        if let Some(error) = first {
            left.reverse();
            let kept = Record {
                backend: record.backend,
                undo: left,
            };
            journal
                .write(&kept.render())
                .map_err(|source| ForwardingError::journal(journal, source))?;
            return Err(error);
        }
        journal
            .remove()
            .map_err(|source| ForwardingError::journal(journal, source))?;
        Ok(true)
    }

    /// Records `undo` in the journal before the change it undoes is made.
    fn record(&mut self, undo: Undo) -> Result<(), ForwardingError> {
        self.undo.push(undo);
        self.save()
    }

    /// Forgets the last recorded change: it was not made.
    fn unrecord(&mut self) -> Result<(), ForwardingError> {
        self.undo.pop();
        self.save()
    }

    fn save(&self) -> Result<(), ForwardingError> {
        let record = Record {
            backend: Some(self.backend.to_string()),
            undo: self.undo.clone(),
        };
        self.journal
            .write(&record.render())
            .map_err(|source| ForwardingError::journal(&self.journal, source))
    }

    fn undo_all(&mut self) -> Result<(), ForwardingError> {
        let mut first = None;
        let mut left = Vec::new();
        while let Some(undo) = self.undo.pop() {
            if let Err(error) = imp::undo(&undo) {
                tracing::warn!(%error, "cannot undo a forwarding change");
                first.get_or_insert(error);
                left.push(undo);
            }
        }
        left.reverse();
        self.undo = left;
        if self.undo.is_empty() {
            self.journal
                .remove()
                .map_err(|source| ForwardingError::journal(&self.journal, source))?;
        } else {
            self.save()?;
        }
        first.map_or(Ok(()), Err)
    }
}

/// Runs `program` with `args` (and `stdin`), failing unless it exits 0.
/// Returns its standard output and error.
fn run(
    op: &'static str,
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
) -> Result<(String, String), ForwardingError> {
    use std::io::Write as _;

    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| ForwardingError::Spawn {
            program: program.to_owned(),
            source,
        })?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes())
            .map_err(|source| ForwardingError::Spawn {
                program: program.to_owned(),
                source,
            })?;
    }
    let output = child
        .wait_with_output()
        .map_err(|source| ForwardingError::Spawn {
            program: program.to_owned(),
            source,
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        Ok((stdout, stderr))
    } else {
        Err(ForwardingError::Refused {
            op,
            program: program.to_owned(),
            detail: format!("{}: {}", output.status, stderr.trim()),
        })
    }
}

/// `name` in `PATH` or the usual system directories.
#[cfg(unix)]
fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(
            [
                "/usr/sbin",
                "/sbin",
                "/usr/bin",
                "/bin",
                "/run/current-system/sw/bin",
            ]
            .into_iter()
            .map(PathBuf::from),
        )
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Why forwarding could not be set up or undone.
#[derive(Debug)]
#[non_exhaustive]
pub enum ForwardingError {
    /// The configuration names no source prefix.
    NoSources,
    /// No backend is available on this host (Linux: neither `nft` nor
    /// `iptables` works).
    NoBackend,
    /// The backend or a setting is not available on this platform.
    Unsupported(&'static str),
    /// A tool could not be run.
    Spawn {
        /// The tool.
        program: String,
        /// Cause.
        source: io::Error,
    },
    /// A tool refused a change.
    Refused {
        /// What was being done.
        op: &'static str,
        /// The tool.
        program: String,
        /// Its exit status and message.
        detail: String,
    },
    /// A kernel switch could not be read or written.
    Switch {
        /// The switch.
        key: String,
        /// Cause.
        source: io::Error,
    },
    /// The journal could not be read, written or removed.
    Journal {
        /// The journal file.
        path: PathBuf,
        /// Cause.
        source: io::Error,
    },
}

impl ForwardingError {
    fn journal(journal: &Journal, source: io::Error) -> Self {
        Self::Journal {
            path: journal.path().to_owned(),
            source,
        }
    }
}

impl fmt::Display for ForwardingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSources => f.write_str("forwarding needs at least one source prefix"),
            Self::NoBackend => f.write_str("no forwarding backend (nftables, iptables) works here"),
            Self::Unsupported(what) => write!(f, "{what} is not supported on this platform"),
            Self::Spawn { program, .. } => write!(f, "cannot run {program}"),
            Self::Refused {
                op,
                program,
                detail,
            } => write!(f, "{op}: {program} failed ({detail})"),
            Self::Switch { key, .. } => write!(f, "cannot set {key}"),
            Self::Journal { path, .. } => {
                write!(f, "forwarding journal {} failed", path.display())
            }
        }
    }
}

impl std::error::Error for ForwardingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. }
            | Self::Switch { source, .. }
            | Self::Journal { source, .. } => Some(source),
            Self::NoSources | Self::NoBackend | Self::Unsupported(_) | Self::Refused { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_dedupes_and_splits_families() {
        let config = ForwardingConfig::default()
            .source("100.64.3.0/10".parse().unwrap())
            .source("100.64.0.0/10".parse().unwrap())
            .source("fd00::/8".parse().unwrap());
        assert_eq!(config.sources().len(), 2);
        assert!(config.uses(false) && config.uses(true));
        assert_eq!(
            config.sources_of(false).collect::<Vec<_>>(),
            vec!["100.64.0.0/10".parse().unwrap()]
        );
        assert!(!config.allows_host_access());
        assert!(config.flow_cap().is_none());
    }

    #[test]
    fn journal_records_roundtrip() {
        let record = Record {
            backend: Some("iptables".to_owned()),
            undo: vec![
                Undo::Sysctl {
                    key: "/proc/sys/net/ipv4/ip_forward".to_owned(),
                    previous: "0".to_owned(),
                },
                Undo::NftTable {
                    name: "istmo_fwd0".to_owned(),
                },
                Undo::Iptables {
                    binary: "/usr/sbin/iptables".to_owned(),
                    table: "nat".to_owned(),
                    chain: "POSTROUTING".to_owned(),
                    rule: ["-s", "100.64.0.0/10", "!", "-o", "fwd0", "-j", "MASQUERADE"]
                        .map(str::to_owned)
                        .to_vec(),
                },
                Undo::PfAnchor {
                    anchor: "com.apple/istmo.utun4".to_owned(),
                },
                Undo::PfToken {
                    token: "123456".to_owned(),
                },
                Undo::WinNat {
                    name: "istmo-acme".to_owned(),
                },
                Undo::WinForwarding {
                    index: 7,
                    family: 4,
                },
            ],
        };
        let text = record.render();
        assert!(text.starts_with(JOURNAL_HEADER));
        assert_eq!(Record::parse(&text), record);
        let damaged = format!("{text}win-forwarding x 4\nfuture key\n");
        assert_eq!(Record::parse(&damaged), record);
        assert_eq!(Record::parse("other\n"), Record::default());
    }
}
