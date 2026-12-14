# istmo-flow-proxy

iOS flow-level proxy providers for [istmo](https://github.com/SergioRibera/istmo):
`NEAppProxyProvider` (per-app VPN) and `NEDNSProxyProvider`. Every TCP and
UDP flow the system gives the provider reaches Rust as a `Flow`: a framed
`UnixStream` you read and write like a socket.

| Contract | Rust | Process | iOS |
|---|---|---|---|
| `istmo.flow_proxy` | `FlowProxyClient` | app | `NEDNSProxyManager`, `NEAppProxyProviderManager` (read only) |
| `istmo.flow_proxy.provider` | `ProxyProviderClient` | extension | `cancelProxyWithError` |
| `istmo.flow_proxy.handler` | `FlowBridge` over your `FlowHandler` | extension | called by `IstmoAppProxyProvider` / `IstmoDNSProxyProvider` |

## Where it works (Apple TN3134)

| Provider | iOS | Configured by |
|---|---|---|
| App proxy | 9+, managed devices only | MDM (`com.apple.vpn.managed.applayer`, per-app VPN rules); the app can only list it |
| DNS proxy | 11+ supervised; 16+ per-app on managed devices | the app (`install_dns_proxy`) or MDM |

Neither exists for ordinary App Store installs on unmanaged devices: use
`istmo-vpn` (packet tunnel), `istmo-dns-settings` (encrypted DNS) or
`istmo-relay` there. Android has no app or DNS proxy provider API; per-app
routing and DNS interception go through `VpnService` (`istmo-vpn`), so this
plugin does not target Android.

## Usage

App process:

```rust
use istmo_flow_proxy::{DnsProxyProfile, FlowProxyClient};

let proxy = FlowProxyClient::acquire()?;
proxy.install_dns_proxy(DnsProxyProfile::new("Example DNS filter").options(config_bytes)).await?;
```

Extension process (one static library per provider extension):

```rust
use istmo_flow_proxy::{Flow, FlowBridge, FlowHandler, ProxyError, ProxyKind, StopReason};

struct Resolver;

impl FlowHandler for Resolver {
    async fn start(&self, _kind: ProxyKind, options: Vec<u8>) -> Result<(), ProxyError> {
        Ok(()) // `options`: DnsProxyProfile::options
    }
    async fn stop(&self, _kind: ProxyKind, _reason: StopReason) {}
    fn flow(&self, flow: Flow) -> Result<(), ProxyError> {
        let Flow::Udp(mut udp) = flow else { return Ok(()) }; // dropped = closed
        std::thread::spawn(move || {
            while let Ok(Some(query)) = udp.recv() {
                // answer `query.payload` and `udp.send(&reply)`
            }
        });
        Ok(())
    }
}

istmo::runtime!(
    plugins: [istmo_flow_proxy::ProxyProviderClient],
    hosts: [istmo_flow_proxy::ProxyHandler => FlowBridge::new(Resolver)],
);
```

The extension targets are hand-written for now:
[`templates/ios-flow-proxy`](templates/ios-flow-proxy/README.md). The
plugin adds `app-proxy-provider` and `dns-proxy` to the app's
`com.apple.developer.networking.networkextension` entitlement.
