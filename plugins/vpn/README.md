# istmo-vpn

Mobile VPN entry points for [istmo](https://github.com/SergioRibera/istmo):
Android `VpnService` and iOS `NEPacketTunnelProvider`, with the tunnel's
packet path handed to Rust. For apps whose data plane is Rust (a mesh or
exit-node VPN over UDP).

| Contract | Rust | Process | Android | iOS |
|---|---|---|---|---|
| `istmo.vpn` | `VpnClient` | app | `VpnService.prepare`, `IstmoVpnService` | `NETunnelProviderManager` |
| `istmo.vpn.tunnel` | `TunnelClient` | tunnel | `VpnService.Builder`, `protect` | `setTunnelNetworkSettings`, `utun` / `packetFlow` |
| `istmo.vpn.handler` | `TunnelHandler` (you implement) | tunnel | called by `IstmoVpnService` | called by `IstmoPacketTunnelProvider` |

The tunnel process is the app process on Android and the packet tunnel
extension on iOS, which `istmo-build` generates
([`templates/ios-packet-tunnel`](templates/ios-packet-tunnel/README.md)).

## Usage

```rust
use istmo_vpn::{
    Consent, DnsConfig, IpNet, LifecycleEvent, StartTrigger, StopReason, TunDevice,
    TunnelClient, TunnelConfig, TunnelError, TunnelHandler, VpnClient, VpnProfile,
};

// App process.
let vpn = VpnClient::acquire()?;
let profile = VpnProfile::new("Acme mesh", "coord.acme.example")
    .provider_configuration(saved_session.clone());
if vpn.prepare(profile).await? == Consent::Granted {
    vpn.start(session_token.to_vec()).await?;
}

// Tunnel process.
#[derive(Default)]
struct MyTunnel { device: std::sync::Mutex<Option<TunDevice>> }

impl TunnelHandler for MyTunnel {
    async fn start(&self, trigger: StartTrigger, options: Vec<u8>) -> Result<(), TunnelError> {
        let tunnel = TunnelClient::acquire().map_err(TunnelError::from)?;
        // Always-on / on-demand starts carry no options: read the profile's.
        let session = match trigger {
            StartTrigger::App => options,
            _ => tunnel.provider_configuration().await?,
        };
        let config = TunnelConfig::builder("acme")
            .address("100.64.0.7/32".parse()?)
            .route("100.64.0.0/10".parse()?)
            .route(IpNet::default_v4()) // exit node
            .dns(DnsConfig::new(["100.100.100.100".parse()?]).match_domains(["acme.internal"]))
            .build()?;
        let device = tunnel.open(config).await.map_err(|e| TunnelError::Failed(e.to_string()))?;
        let underlay = std::net::UdpSocket::bind("0.0.0.0:0")?;
        tunnel.protect_socket(std::os::fd::AsFd::as_fd(&underlay)).await?;
        // hand `device` (device.framing()) and `underlay` to the data plane
        *self.device.lock().unwrap() = Some(device);
        Ok(())
    }

    async fn stop(&self, _reason: StopReason) {
        self.device.lock().unwrap().take();
    }

    async fn lifecycle(&self, _event: LifecycleEvent) {}

    async fn app_message(&self, message: Vec<u8>) -> Result<Vec<u8>, TunnelError> {
        Ok(message)
    }
}

istmo::runtime!(
    plugins: [istmo_vpn::VpnClient, istmo_vpn::TunnelClient],
    hosts: [istmo_vpn::TunnelHandler => MyTunnel::default()],
);
```

(Error conversions are abbreviated; `?` on parse / IO errors needs a
`From` into your error type.)

## What each platform does

`Unsupported` means the call fails with `VpnError::Unsupported` /
`TunnelError::Unsupported`; "ignored" means the setting is a label or a
hint the platform has no place for. `VpnClient::capabilities` answers the
same at run time, for the OS version the app runs on.

### Tunnel settings (`TunnelConfig`)

| Setting | Android | iOS |
|---|---|---|
| addresses, routes, MTU, DNS servers, search domains | yes | yes |
| excluded routes | 13+ (`excludeRoute`) | yes |
| DNS match domains (split DNS), `match_domains_no_search` | ignored: every query uses the servers | yes |
| DNS over HTTPS / TLS (`DnsTransport`) | unsupported | 14+ |
| per-app include / exclude (`AppFilter`) | yes | unsupported (MDM `NEAppRule` only) |
| `allow_bypass` | yes | unsupported |
| `allow_family` | yes | ignored (iOS never blocks an unconfigured family) |
| `blocking` descriptor | yes | unsupported |
| `metered` | 10+ | unsupported |
| HTTP proxy, one server | 10+ (`ProxyInfo.buildDirectProxy`) | yes |
| HTTP proxy, separate HTTP / HTTPS servers, credentials, match domains, simple host names | unsupported | yes |
| PAC proxy (URL or script) | unsupported (not over a VPN) | yes |
| `remote_address` | ignored | `tunnelRemoteAddress` |
| `tunnel_overhead` | unsupported | `tunnelOverheadBytes` |
| session name | `setSession` | ignored |
| configure intent | launcher activity, or `IstmoVpnService.configureIntentFactory` | n/a |
| underlying networks | `setUnderlyingNetworks` (22+), automatic | n/a |

### Tunnel process (`TunnelClient`, `TunnelHandler`)

| Feature | Android | iOS |
|---|---|---|
| packet path | detached `establish()` descriptor | provider `utun` descriptor, else `packetFlow` through a socket pair (`PacketPath`) |
| `protect_socket` | `VpnService.protect` | no-op (provider sockets bypass the tunnel) |
| `bind_socket_to_underlay` | 6+ `Network.bindSocket` | `IP_BOUND_IF` / `IPV6_BOUND_IF` |
| `underlay` stream (with interface name) | non-VPN networks | `NWPathMonitor` without `.other` |
| `provider_configuration` | saved by `prepare` in app storage | `providerConfiguration` |
| `always_on` (always-on, lockdown) | 10+ | unsupported |
| `set_reasserting` | no-op | `reasserting` |
| `stop(error)` | stops the service | `cancelTunnelWithError` |
| `send_to_app` → `VpnClient::tunnel_messages` | in-process flow | long-poll provider message |
| `TunnelHandler::lifecycle` (sleep / wake) | never sent | `sleep` / `wake` |
| `TunnelHandler::app_message` ← `VpnClient::send_message` | in-process call | `handleAppMessage` |
| stop reasons | `onRevoke`, requested, failed, system | `NEProviderStopReason` |

### App process (`VpnClient`)

| Feature | Android | iOS |
|---|---|---|
| consent / `prepare` | `VpnService.prepare` dialog | saving the profile (system prompt) |
| profile: name, server, bundle id | ignored | `NETunnelProviderManager` / protocol |
| profile: username, password / identity references, `disconnect_on_sleep` | ignored | yes |
| `ProfileRouting` | ignored | `includeAllNetworks` 14.0, `excludeLocalNetworks` / `enforceRoutes` 14.2, `excludeCellularServices` / `excludeAPNs` 16.4, `excludeDeviceCommunication` 17.4 |
| on-demand rules (connect, disconnect, ignore, evaluate connection; interface, SSID, DNS domain / server, probe URL) | unsupported (always-on is a system setting) | yes (Ethernet rules macOS only) |
| `state` cause, `connected_since_ms` | yes | cause 16+ (`fetchLastDisconnectError`), `connectedDate` |
| `always_on` | 10+, while the tunnel runs | unsupported |
| `open_settings` | VPN settings screen | unsupported |
| `remove_profile` | no-op | `removeFromPreferences` |

## Platform notes

**Android**

* `IstmoVpnService` is declared by the plugin's manifest
  (`BIND_VPN_SERVICE`, `android.net.VpnService` action,
  `SUPPORTS_ALWAYS_ON`, `systemExempted` foreground type). When the person
  turns on always-on, the system starts it without the app: the runtime
  starts headless (`IstmoHost.startHeadless`) and the handler gets
  `StartTrigger::AlwaysOn` with no options.
* The descriptor from `establish()` is detached and owned by the
  `TunDevice`; packets are bare IP (`Framing::RawIp`). Calling `open`
  again builds a new interface; drop the old device after switching.
* Without an address, route or resolver of a family, Android blocks that
  family unless `allow_family` lets it through.
* An ongoing notification is optional: set
  `IstmoVpnService.notificationFactory` from Kotlin to run in the
  foreground (`systemExempted` on Android 14+). A refused promotion
  leaves the tunnel running.

**iOS**

* The packet tunnel extension target is generated; see the extension
  README.
* `TunDevice` borrows the provider's `utun` (`Framing::AfPrefixed`) when
  it finds it. The descriptor is not public API: if a future iOS hides
  it, `open` falls back to `packetFlow` (owned socket, `Framing::RawIp`).
  `open_with(config, PacketPath::PacketFlow)` forces the public path.
