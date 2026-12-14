//! HTTP proxy the tunnel recommends to apps (Android `setHttpProxy`, iOS
//! `NEProxySettings`).

use istmo_macros::message;

use super::ConfigError;

/// A proxy server.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyServer {
    pub host: String,
    pub port: u16,
    /// Credentials (iOS `NEProxyServer.username` / `password`). Android
    /// cannot carry them: [`TunnelError::Unsupported`](crate::TunnelError::Unsupported).
    pub credentials: Option<ProxyCredentials>,
}

impl ProxyServer {
    /// `host:port` without credentials.
    #[must_use]
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            credentials: None,
        }
    }

    /// Authenticate with `username` / `password` (iOS only).
    #[must_use]
    pub fn credentials(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.credentials = Some(ProxyCredentials {
            username: username.into(),
            password: password.into(),
        });
        self
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.host.trim().is_empty() || self.port == 0 {
            return Err(ConfigError::InvalidProxy(format!(
                "{}:{}",
                self.host, self.port
            )));
        }
        Ok(())
    }
}

/// Proxy credentials.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ProxyCredentials {
    pub username: String,
    pub password: String,
}

/// The password never reaches a log.
impl std::fmt::Debug for ProxyCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyCredentials")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// Fixed proxy servers per scheme. Android has one proxy for both
/// schemes: `http` and `https` must then be equal or one of them `None`.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyServers {
    pub http: Option<ProxyServer>,
    pub https: Option<ProxyServer>,
}

/// Where the proxy comes from.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProxyMode {
    /// Fixed servers.
    Servers(ProxyServers),
    /// A PAC file at this URL (iOS `proxyAutoConfigurationURL`). Android
    /// does not support PAC proxies over a VPN.
    PacUrl(String),
    /// PAC JavaScript source (iOS `proxyAutoConfigurationJavaScript`).
    PacScript(String),
}

/// HTTP proxy settings of the tunnel. A recommendation: apps that do not
/// read the system proxy ignore it.
///
/// | Field | Android 10+ | iOS |
/// |---|---|---|
/// | `Servers`, one server | `ProxyInfo.buildDirectProxy` | `httpServer` / `httpsServer` |
/// | `Servers`, two different servers | unsupported | yes |
/// | `PacUrl` / `PacScript` | unsupported | yes |
/// | `exceptions` | exclusion list | `exceptionList` |
/// | `exclude_simple_hostnames` | unsupported | yes |
/// | `match_domains` | unsupported | yes |
/// | credentials | unsupported | yes |
///
/// Android before 10 has no VPN proxy at all.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyConfig {
    pub mode: ProxyMode,
    /// Host patterns that skip the proxy (`*.corp.example`).
    pub exceptions: Vec<String>,
    /// Single-label host names skip the proxy (iOS).
    pub exclude_simple_hostnames: bool,
    /// Only hosts under these domains use the proxy (iOS); empty means
    /// every host.
    pub match_domains: Vec<String>,
}

impl ProxyConfig {
    /// One server for HTTP and HTTPS.
    #[must_use]
    pub fn server(server: ProxyServer) -> Self {
        Self::with_mode(ProxyMode::Servers(ProxyServers {
            http: Some(server.clone()),
            https: Some(server),
        }))
    }

    /// The PAC file at `url`.
    #[must_use]
    pub fn pac_url(url: impl Into<String>) -> Self {
        Self::with_mode(ProxyMode::PacUrl(url.into()))
    }

    #[must_use]
    pub const fn with_mode(mode: ProxyMode) -> Self {
        Self {
            mode,
            exceptions: Vec::new(),
            exclude_simple_hostnames: false,
            match_domains: Vec::new(),
        }
    }

    #[must_use]
    pub fn exceptions(mut self, hosts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.exceptions = hosts.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub const fn exclude_simple_hostnames(mut self, exclude: bool) -> Self {
        self.exclude_simple_hostnames = exclude;
        self
    }

    #[must_use]
    pub fn match_domains(mut self, domains: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.match_domains = domains.into_iter().map(Into::into).collect();
        self
    }

    pub(super) fn validate(&self) -> Result<(), ConfigError> {
        match &self.mode {
            ProxyMode::Servers(ProxyServers { http, https }) => {
                if http.is_none() && https.is_none() {
                    return Err(ConfigError::InvalidProxy("no proxy server".into()));
                }
                http.iter().chain(https).try_for_each(ProxyServer::validate)
            }
            ProxyMode::PacUrl(text) | ProxyMode::PacScript(text) if text.trim().is_empty() => {
                Err(ConfigError::InvalidProxy("empty PAC URL or script".into()))
            }
            ProxyMode::PacUrl(_) | ProxyMode::PacScript(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies_need_a_server_with_a_port() {
        assert!(
            ProxyConfig::server(ProxyServer::new("proxy", 3128))
                .validate()
                .is_ok()
        );
        assert!(matches!(
            ProxyConfig::server(ProxyServer::new("proxy", 0)).validate(),
            Err(ConfigError::InvalidProxy(_))
        ));
        let empty = ProxyConfig::with_mode(ProxyMode::Servers(ProxyServers {
            http: None,
            https: None,
        }));
        assert!(matches!(
            empty.validate(),
            Err(ConfigError::InvalidProxy(_))
        ));
        assert!(ProxyConfig::pac_url(" ").validate().is_err());
    }

    #[test]
    fn credentials_stay_out_of_debug_output() {
        let server = ProxyServer::new("proxy", 8080).credentials("me", "hunter2");
        assert!(!format!("{server:?}").contains("hunter2"));
    }
}
