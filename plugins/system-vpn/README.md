# istmo-system-vpn

VPN protocols the mobile OS implements itself, for
[istmo](https://github.com/SergioRibera/istmo): the app hands the OS a
profile (server, identities, credentials, proposals) and the OS runs the
tunnel. No packet path in the app, no extension, no `VpnService`. For a VPN
whose data plane is your own code use `istmo-vpn` instead; both can live in
one app.

| | iOS | Android |
|---|---|---|
| Profile | `NEVPNManager.shared()` (personal VPN) | `VpnManager.provisionVpnProfile` |
| IKEv2 | `NEVPNProtocolIKEv2` | `Ikev2VpnProfile` (API 30+) |
| IKEv1 IPsec | `NEVPNProtocolIPSec` | `Unsupported` |
| Start / stop | `startVPNTunnel` / `stopVPNTunnel` | `startProvisionedVpnProfileSession` (33+; `startProvisionedVpnProfile` on 30–32) / `stopProvisionedVpnProfile` |
| State | `NEVPNStatusDidChange` | `getProvisionedVpnProfileState` (33+), `VPN_MANAGER_EVENT` (33+); `Unknown` on 30–32 |
| Last failure | `fetchLastDisconnectError` (16+) | event categories and error codes (33+) |
| On-demand | `onDemandRules` | `Unsupported` (always-on is a system setting) |

## Usage

```rust
use istmo_system_vpn::{
    Consent, Credentials, Ikev2Auth, Ikev2Config, NetworkOptions, Secret, SystemVpnClient,
    SystemVpnProfile,
};

let ikev2 = Ikev2Config::builder(
    "vpn.example.com",                  // server
    "vpn.example.com",                  // remote identity
    Ikev2Auth::UsernamePassword(Credentials::new("alice", Secret::text(password))),
)
.mtu(1400)
.build()?;                              // ConfigError before anything reaches the OS

let vpn = SystemVpnClient::acquire()?;
let profile = SystemVpnProfile::new("Example VPN", ikev2.into())
    .network(NetworkOptions { include_all_networks: true, ..NetworkOptions::default() });
if vpn.install(profile).await? == Consent::Granted {
    let session = vpn.start().await?;   // Some(key) on Android 13+
}
```

Credentials: `Secret::Value` is stored by the plugin in the iOS keychain
(the profile only takes persistent references) and passed as is on
Android. `Identity::Pkcs12` works on both; `Identity::KeychainRef` is iOS
only, `Identity::AndroidKeyChain` (an alias granted through
`KeyChain.choosePrivateKeyAlias`) Android only. A field one platform lacks
answers `SystemVpnError::Unsupported` there; the per-field docs say which.

## Platform notes

**iOS**: the plugin adds the *Personal VPN* entitlement
(`com.apple.developer.networking.vpn.api` = `allow-vpn`); enable that
capability for the app id. The first install shows "Add VPN
Configurations". iOS cannot take a server root CA per profile: install it
with a configuration profile (a set `server_root_ca` answers `Unsupported`).
One personal VPN per app.

**Android**: API 30+ and `FEATURE_IPSEC_TUNNELS` (`capabilities().ikev2`).
No permission; consent goes through the host activity. The local identity
is required (falls back to the EAP user name). DH groups, lifetimes and the
iOS-only knobs are ignored; proposals become `setAllowedAlgorithms`. The
plugin's manifest declares `IstmoVpnManagerEventService`, which the system
starts with `VpnManager` events (Android 13+). Google Play's VpnService
declaration covers `VpnService` apps; this plugin declares none.
