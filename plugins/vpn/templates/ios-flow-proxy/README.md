# App proxy and DNS proxy extensions (iOS)

`NEAppProxyProvider` and `NEDNSProxyProvider` run in their own app
extension processes, like the packet tunnel provider. Each extension links
its own Rust static library with its own istmo runtime. `istmo-build`
generates the target; this page is what the app supplies.

| Provider | Feature | `NSExtensionPointIdentifier` | Entitlement value | Principal class |
|---|---|---|---|---|
| App proxy | `app-proxy` | `com.apple.networkextension.app-proxy` | `app-proxy-provider` | `IstmoAppProxyProvider` |
| DNS proxy | `dns-proxy` | `com.apple.networkextension.dns-proxy` | `dns-proxy` | `IstmoDNSProxyProvider` |

| Process | Rust | Native side |
|---|---|---|
| App | `istmo::runtime!(plugins: [FlowProxyClient])` | `FlowProxyBackendImpl` |
| Extension | `istmo::runtime!(plugins: [ProxyProviderClient], hosts: [ProxyHandler => FlowBridge::new(…)])` | `IstmoAppProxyProvider` / `IstmoDNSProxyProvider`, `ProxyProviderBackendImpl` |

## Deployment limits (Apple TN3134)

* **App proxy**: managed devices only. The configuration comes from a
  `com.apple.vpn.managed.applayer` MDM payload naming the extension's
  bundle id and only applies to apps a per-app VPN rule routes to it.
  Put the handler's options in the payload's vendor configuration under
  `istmo.options` (data).
* **DNS proxy**: supervised devices (iOS 11+), or per-app on managed
  devices (iOS 16+). The app installs the configuration with
  `FlowProxyClient::install_dns_proxy`; the default extension bundle id is
  `<app bundle id>.dns-proxy`.

## 1. The extension's Rust crate

```toml
[package]
name = "myapp-dns-proxy"

[lib]
crate-type = ["staticlib"]

[dependencies]
istmo = { version = "…", default-features = false }
istmo-vpn = { version = "…", default-features = false, features = ["dns-proxy"] }
```

```rust
use istmo_vpn::StopReason;
use istmo_vpn::flow_proxy::{Flow, FlowBridge, FlowHandler, ProxyError, ProxyKind};

#[derive(Default)]
struct MyProxy;

impl FlowHandler for MyProxy {
    async fn start(&self, _kind: ProxyKind, _options: Vec<u8>) -> Result<(), ProxyError> {
        Ok(())
    }

    async fn stop(&self, _kind: ProxyKind, _reason: StopReason) {}

    fn flow(&self, flow: Flow) -> Result<(), ProxyError> {
        std::thread::spawn(move || match flow {
            // Read the app's bytes, write the answer; dropping closes the flow.
            Flow::Tcp(tcp) => { /* … */ }
            // `recv()` gives each datagram with its destination.
            Flow::Udp(udp) => { /* … */ }
        });
        Ok(())
    }
}

istmo::runtime!(
    plugins: [istmo_vpn::flow_proxy::ProxyProviderClient],
    hosts: [istmo_vpn::flow_proxy::ProxyHandler => FlowBridge::new(MyProxy)],
);
```

A DNS proxy that forwards what it does not answer reads the system's
resolvers with `ProxyProviderClient::system_dns()`
(`NEDNSProxyProvider.systemDNSSettings`).

## 2. The app's `istmo.toml`

```toml
[[app.ios_extension]]
point = "dns-proxy"                    # or "app-proxy"
crate = "../dns-proxy"                 # the crate above, relative to the app crate
# name = "MyAppDNSProxy"               # default `<app dir>DNSProxy` / `<app dir>AppProxy`
# bundle_id_suffix = "dns-proxy"       # default `dns-proxy` / `app-proxy`
# principal_class = "MyProvider"       # a subclass of the Istmo provider in `sources`
# sources = ["ios/DnsProxy"]           # more Swift, relative to the app crate
```

The app's `build.rs` then writes an `app-extension` target in
`istmo-plugins.yml` with the provider sources from
`native/features/flow-proxy/ios/` (`IstmoProxyProviders`,
`IstmoProxyHandler`, `IstmoFlowPump`), the generated
`Plugins/ProxyProvider/Generated` Swift, the `IstmoRuntime` package and
`NetworkExtension.framework`; its `Info.plist` and entitlements under
`ios/.istmo/extensions/<name>/`; the pre-build phase building the
extension crate; and embeds it in the app. The feature's
`App.entitlements.fragment` adds the matching value to the app's own
entitlements.

Enable the **Network Extensions** capability (App Proxy / DNS Proxy) for
both bundle ids in the Apple developer portal.

## How a flow reaches Rust

1. The system calls `handleNewFlow`; the provider answers `true` and calls
   `ProxyHandler::open_flow` with the flow's `FlowInfo`.
2. `FlowBridge` creates a `UnixStream` pair, hands one end to your
   `FlowHandler::flow` as a `Flow` and returns the other descriptor.
3. `IstmoFlowPump` opens the `NEAppProxyFlow` and moves bytes between it
   and that descriptor in length-prefixed frames (`src/flow_proxy/flow.rs`
   documents the format). Dropping the `Flow` closes the flow; an error
   from `FlowHandler::flow` closes it at once.

The pump uses the iOS 18 flow API (`Network.NWEndpoint`:
`open(withLocalFlowEndpoint:)`, `remoteFlowEndpoint`, datagram pairs) and
falls back to the `NWHostEndpoint` API on earlier versions.
