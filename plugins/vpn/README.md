# istmo-vpn

Mobile VPN entry points for [istmo](https://github.com/SergioRibera/istmo):
Android `VpnService` and iOS `NEPacketTunnelProvider`, with the tunnel's
packet path handed to Rust. For apps whose data plane is Rust (a mesh or
exit-node VPN over UDP).

| Contract | Rust | Process | Android | iOS |
|---|---|---|---|---|
| `istmo.vpn` | `VpnClient` | app | `VpnService.prepare`, `IstmoVpnService` | `NETunnelProviderManager` |
| `istmo.vpn.tunnel` | `TunnelClient` | tunnel | `VpnService.Builder`, `protect` | `setTunnelNetworkSettings`, `utun` |
| `istmo.vpn.handler` | `TunnelHandler` (you implement) | tunnel | called by `IstmoVpnService` | called by `IstmoPacketTunnelProvider` |

The tunnel process is the app process on Android and the packet tunnel
extension on iOS ([`templates/ios-packet-tunnel`](templates/ios-packet-tunnel/README.md)).

## Usage

```rust
use istmo_vpn::{
    Consent, DnsConfig, IpNet, StartTrigger, StopReason, TunDevice, TunnelClient,
    TunnelConfig, TunnelError, TunnelHandler, VpnClient, VpnProfile,
};

// App process.
let vpn = VpnClient::acquire()?;
if vpn.prepare(VpnProfile::new("Acme mesh", "coord.acme.example")).await? == Consent::Granted {
    vpn.start(session_token.to_vec()).await?;
}

// Tunnel process.
#[derive(Default)]
struct MyTunnel { device: std::sync::Mutex<Option<TunDevice>> }

impl TunnelHandler for MyTunnel {
    async fn start(&self, trigger: StartTrigger, options: Vec<u8>) -> Result<(), TunnelError> {
        let tunnel = TunnelClient::acquire().map_err(TunnelError::from)?;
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
}

istmo::runtime!(
    plugins: [istmo_vpn::VpnClient, istmo_vpn::TunnelClient],
    hosts: [istmo_vpn::TunnelHandler => MyTunnel::default()],
);
```

(Error conversions are abbreviated; `?` on parse / IO errors needs a
`From` into your error type.)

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
* Excluded routes need Android 13. DNS cannot be split: every query goes
  to the configured servers. Without an IPv6 address or route, IPv6
  traffic does not enter the tunnel.
* An ongoing notification is optional: set
  `IstmoVpnService.notificationFactory` from Kotlin to run in the
  foreground.

**iOS**

* Needs the packet tunnel extension target; see the template README.
* `TunDevice` borrows the provider's `utun` (`Framing::AfPrefixed`). The
  descriptor is not public API; see the template README for the risk.
* On-demand rules through `VpnClient::set_on_demand`.
