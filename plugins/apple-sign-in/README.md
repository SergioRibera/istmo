# istmo-apple-sign-in

Native Sign in with Apple for [istmo](https://github.com/SergioRibera/istmo)
apps: the identity token, authorization code and user id your server
needs, the name and email Apple shares on the first sign-in, credential
state checks and revocation events.

| Platform | Backend |
|---|---|
| iOS | Swift `AppleSignInBackendImpl` over `ASAuthorizationAppleIDProvider` / `ASAuthorizationController`; entitlement `com.apple.developer.applesignin` merged from `native/ios/App.entitlements.fragment` |
| macOS | `DesktopAppleSignIn` (Rust over AuthenticationServices), in a signed `.app` bundle with the capability |
| Android, Linux, Windows, web | `UnavailableAppleSignIn`: no native API; use `istmo-web-auth` with Apple's web flow |

```toml
[dependencies]
istmo-apple-sign-in = "0.1.1-alpha.14"
```

```rust
use istmo_apple_sign_in::{AppleIdRequest, AppleIdScope, AppleSignInClient};

let apple = AppleSignInClient::from_runtime(&runtime)?;
let request = AppleIdRequest::default()
    .with_scope(AppleIdScope::Email)
    .with_nonce(&raw_nonce_from_server); // sent as its SHA-256, lowercase hex
let credential = apple.sign_in_checked(request).await?;
// Verify credential.identity_token on the server (signature, iss, aud,
// exp, nonce) and exchange credential.authorization_code there.
```

The generated `IstmoPluginRegistry` registers the iOS backend. macOS
apps register `DesktopAppleSignIn`, other targets
`UnavailableAppleSignIn`:

```rust
runtime.register_host(istmo_apple_sign_in::AppleSignInHost::new(
    istmo_apple_sign_in::UnavailableAppleSignIn,
));
```

Guide: <https://sergioribera.rs/istmo/plugins/apple-sign-in/>.
