# istmo-relay

iOS network relays for [istmo](https://github.com/SergioRibera/istmo):
`NERelayManager` (iOS 17+) routes traffic for chosen domains through HTTP/3
or HTTP/2 relays (MASQUE: TCP over `CONNECT`, UDP over `connect-udp`,
RFC 9298). No VPN, no extension, no packet code in the app.

| | iOS 17+ | iOS 14–16 | Android |
|---|---|---|---|
| install / enable / remove / status | `NERelayManager.shared()` | `RelayError::Unsupported` | no app API; not a target |
| `last_errors` | iOS 18+ (`getLastClientErrors`) | `Unsupported` | — |

```rust
use istmo_relay::{RelayClient, RelayConfig, RelayServer};

let config = RelayConfig::builder(
    "Example relay",
    RelayServer::http3("https://relay.example.com/")
        .with_http2("https://relay.example.com/")
        .header("Proxy-Authorization", format!("Bearer {token}")),
)
.match_domain("internal.example.com")
.build()?;                                   // ConfigError before anything reaches iOS
let relay = RelayClient::acquire()?;
if relay.capabilities().await?.relays {
    relay.install(config).await?;
}
```

The plugin adds `relay` to the app's
`com.apple.developer.networking.networkextension` entitlement; enable the
Network Extensions capability for the app id. The person can turn the
relay off in Settings unless `ui_toggle(false)`.
