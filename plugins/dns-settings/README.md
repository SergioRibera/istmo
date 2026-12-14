# istmo-dns-settings

System-wide encrypted DNS without a VPN, for
[istmo](https://github.com/SergioRibera/istmo): iOS `NEDNSSettingsManager`
(iOS 14+) installs a DNS-over-HTTPS or DNS-over-TLS resolver for the whole
device, optionally only for some domains (`match_domain`) or networks
(on-demand rules).

| | iOS | Android |
|---|---|---|
| DoH / DoT resolver | `NEDNSSettingsManager` (14+) | not a target (see below) |
| client identity | 16+ (`identityReference`) | — |
| failover to the network resolver | 26+ (`allowFailover`) | — |

```rust
use istmo_dns_settings::{DnsSettingsClient, DnsSettingsConfig, DnsTransport};

let config = DnsSettingsConfig::builder(
    "Example DNS",
    DnsTransport::Https("https://dns.example.com/dns-query".into()),
)
.server("192.0.2.53".parse()?)          // bootstrap address of the resolver
.build()?;
let status = DnsSettingsClient::acquire()?.install(config).await?;
if !status.enabled {
    // the person turns it on in the Settings app; apps cannot
}
```

* The plugin adds `dns-settings` to the app's
  `com.apple.developer.networking.networkextension` entitlement.
* `enabled` is read only, and `NEDNSSettingsManager` documents no change
  notification for it: read `status()` again when the app comes back to
  the foreground.

## Android

Apps cannot set the system Private DNS: the setting needs
`WRITE_SECURE_SETTINGS`, a signature / privileged permission. A device
owner (MDM) can set it with
`DevicePolicyManager.setGlobalPrivateDnsModeSpecifiedHost`; an app that
needs its own resolver runs it behind a `VpnService` (`istmo-vpn`, whose
`DnsConfig` servers the system uses while the tunnel is up). This plugin
exposes nothing on Android rather than an API that cannot work.
