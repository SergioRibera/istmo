//! iOS on-demand rules (`NEOnDemandRule` and its subclasses), shared by
//! every configuration that takes them: the packet tunnel profile, the
//! personal VPN, system relays and system DNS settings.

use istmo_macros::message;

/// The network interface an [`OnDemandRule`] matches
/// (`NEOnDemandRuleInterfaceType`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceMatch {
    Any,
    Wifi,
    /// iOS only.
    Cellular,
    /// macOS only: the call taking the rule answers its `Unsupported`
    /// error on iOS.
    Ethernet,
}

/// What an [`OnDemandRule`] does when it matches.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OnDemandAction {
    /// `NEOnDemandRuleConnect`.
    Connect,
    /// `NEOnDemandRuleDisconnect`.
    Disconnect,
    /// `NEOnDemandRuleIgnore`: leave the connection as it is.
    Ignore,
    /// `NEOnDemandRuleEvaluateConnection`: decide per connection, by its
    /// destination host name.
    EvaluateConnection(Vec<EvaluateConnectionRule>),
}

/// What an [`EvaluateConnectionRule`] does (`NEEvaluateConnectionRuleAction`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvaluateAction {
    /// Connect when the host cannot be resolved with
    /// [`EvaluateConnectionRule::dns_servers`] or the probe fails.
    ConnectIfNeeded,
    /// Never connect for these hosts (for DNS settings: they keep the
    /// network's resolver).
    NeverConnect,
}

/// One `NEEvaluateConnectionRule`.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EvaluateConnectionRule {
    /// Destination domains, matched by whole labels from the right
    /// (`example.com` matches `www.example.com`).
    pub domains: Vec<String>,
    pub action: EvaluateAction,
    /// Resolvers tried first (`useDNSServers`); empty uses the network's.
    pub dns_servers: Vec<String>,
    /// HTTP(S) URL that must answer 200 (`probeURL`).
    pub probe_url: Option<String>,
}

impl EvaluateConnectionRule {
    /// `action` for connections to `domains`.
    #[must_use]
    pub fn new(
        domains: impl IntoIterator<Item = impl Into<String>>,
        action: EvaluateAction,
    ) -> Self {
        Self {
            domains: domains.into_iter().map(Into::into).collect(),
            action,
            dns_servers: Vec::new(),
            probe_url: None,
        }
    }
}

/// One iOS `NEOnDemandRule`. Rules are evaluated in order; the first whose
/// every condition matches wins. An empty condition matches anything.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnDemandRule {
    pub action: OnDemandAction,
    /// `interfaceTypeMatch`.
    pub interface: InterfaceMatch,
    /// Wi-Fi network names (`ssidMatch`).
    pub ssids: Vec<String>,
    /// Search domains of the current network (`dnsSearchDomainMatch`).
    pub dns_domains: Vec<String>,
    /// Resolver addresses of the current network (`dnsServerAddressMatch`).
    pub dns_servers: Vec<String>,
    /// HTTP(S) URL that must answer 200 for the rule to match (`probeURL`).
    pub probe_url: Option<String>,
}

impl OnDemandRule {
    /// A rule doing `action` on `interface`, with no other condition.
    #[must_use]
    pub const fn new(action: OnDemandAction, interface: InterfaceMatch) -> Self {
        Self {
            action,
            interface,
            ssids: Vec::new(),
            dns_domains: Vec::new(),
            dns_servers: Vec::new(),
            probe_url: None,
        }
    }

    /// Limit the rule to these Wi-Fi network names.
    #[must_use]
    pub fn ssids(mut self, ssids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.ssids = ssids.into_iter().map(Into::into).collect();
        self
    }

    /// Limit the rule to networks with these search domains.
    #[must_use]
    pub fn dns_domains(mut self, domains: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.dns_domains = domains.into_iter().map(Into::into).collect();
        self
    }

    /// Limit the rule to networks with these resolvers.
    #[must_use]
    pub fn dns_servers(mut self, servers: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.dns_servers = servers.into_iter().map(Into::into).collect();
        self
    }

    /// Match only when `url` answers 200.
    #[must_use]
    pub fn probe_url(mut self, url: impl Into<String>) -> Self {
        self.probe_url = Some(url.into());
        self
    }
}

/// On-demand rules and whether they are on (iOS).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnDemand {
    pub enabled: bool,
    pub rules: Vec<OnDemandRule>,
}

impl OnDemand {
    /// Apply on every network.
    #[must_use]
    pub fn always() -> Self {
        Self {
            enabled: true,
            rules: vec![OnDemandRule::new(
                OnDemandAction::Connect,
                InterfaceMatch::Any,
            )],
        }
    }

    /// No on-demand rules.
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            rules: Vec::new(),
        }
    }
}
