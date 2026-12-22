# istmo-secure-storage

Small secrets at rest from Rust, for the
[istmo](https://github.com/SergioRibera/istmo) framework: tokens, keys
and passwords the app stores and reads back **without asking the user**,
in the platform's secret store, never in backups and never on another
device.

| Platform | Backend | Store |
| --- | --- | --- |
| Android | `native/android/SecureStorageBackendImpl.kt` | AES-256-GCM key in the Android Keystore, one encrypted file per value under `getNoBackupFilesDir()` |
| iOS | `native/ios/SecureStorageBackendImpl.swift` | keychain generic passwords, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` |
| macOS | `DesktopSecureStorage` | the same items in the data-protection keychain (signed app with a keychain access group) |
| Windows | `DesktopSecureStorage` | DPAPI (`CryptProtectData`) for the signed-in user, files under istmo's local data directory |
| Linux | `DesktopSecureStorage` | Secret Service default collection (GNOME Keyring, KWallet, KeePassXC) |
| Web | `UnavailableSecureStorage` | none |

Android API 23 and iOS 14.0 are the plugin's `[min_versions]`.

## Install

```toml
[dependencies]
istmo-secure-storage = "0.1.1-alpha.14"
```

## Usage

```rust,ignore
use istmo_secure_storage::{Namespace, SecretKey, SecureStorageClient};

let storage = SecureStorageClient::from_runtime(&runtime)?;
let account = Namespace::new("account-1")?;
let refresh = SecretKey::new("refresh_token")?;

storage.store(&account, &refresh, token.as_bytes()).await?;
let token: Option<Vec<u8>> = storage.load(&account, &refresh).await?;
storage.clear(account).await?; // sign-out: every value of the namespace
```

Names are 1–64 ASCII letters, digits, `.`, `_` and `-`, not starting with
`.`; values are at most 16 KiB. `SecretValue`'s `Debug` prints
`<redacted>` and the plugin never logs values.

No call shows UI. When the store needs the user first (an iPhone not
unlocked since it restarted, a locked Linux keyring) the call fails with
`SecureStorageError::Locked`; secrets that need the user's presence on
every read belong in `istmo-biometric`'s vault.

The mobile backends are registered by the generated
`IstmoPluginRegistry`; desktop apps register
`SecureStorageHost::new(DesktopSecureStorage::default())` and web apps
`SecureStorageHost::new(UnavailableSecureStorage)` themselves.

Full guide: <https://sergioribera.rs/istmo/plugins/secure-storage/>
