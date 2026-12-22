//! What the tunnel process can read about the device's own protection,
//! for apps that report device posture to a policy (a mesh VPN's
//! coordinator asking whether the phone has a screen lock).

use istmo_macros::message;

/// The device's protection as the OS reports it to an unprivileged app
/// ([`Tunnel::device_security`](crate::Tunnel::device_security)). Every
/// field is `None` when the platform does not say; nothing is guessed.
///
/// | Field | Android | iOS |
/// |---|---|---|
/// | `secure_lock` | `KeyguardManager.isDeviceSecure` (API 23+) | `LAContext.canEvaluatePolicy(.deviceOwnerAuthentication)`: `false` on `passcodeNotSet` |
/// | `storage_encrypted` | `DevicePolicyManager.getStorageEncryptionStatus`: `true` for `ACTIVE` and `ACTIVE_PER_USER`, `false` for `ACTIVE_DEFAULT_KEY` (keys not protected by the person's credential), `INACTIVE` and `UNSUPPORTED` | Data Protection: storage is always encrypted, and its keys are protected by the passcode, so this is `secure_lock` |
/// | `os_version` | `Build.VERSION.RELEASE` (`14`) | `ProcessInfo.operatingSystemVersion` (`17.2.1`) |
/// | `security_patch` | `Build.VERSION.SECURITY_PATCH` (`2026-11-05`, API 23+) | `None`: iOS has no patch level apart from its version |
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct DeviceSecurity {
    /// A screen lock with a PIN, pattern, password or passcode (and
    /// biometrics on top) protects the device.
    pub secure_lock: Option<bool>,
    /// The device's storage is encrypted with keys its lock protects.
    pub storage_encrypted: Option<bool>,
    /// The OS version as the platform shows it.
    pub os_version: Option<String>,
    /// Android's security patch level, `YYYY-MM-DD`.
    pub security_patch: Option<String>,
}

/// How an earlier run of one of the app's processes ended, as the OS
/// recorded it ([`Tunnel::process_exits`](crate::Tunnel::process_exits)):
/// Android's `ApplicationExitInfo` (API 30+). iOS records none for apps.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ProcessExit {
    /// When the process ended, in milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    /// The process (`com.example.app`, `com.example.app:tunnel`).
    pub process: String,
    /// Why, as a short English phrase: `crash`, `native crash`, `anr`,
    /// `low memory`, `signaled`, `exit self`, `user requested`,
    /// `user stopped`, `permission change`, `excessive resource usage`,
    /// `initialization failure`, `dependency died`, `freezer`,
    /// `package state change`, `package updated`, `other` or `unknown`.
    pub reason: String,
    /// The OS's own description, when it gives one.
    pub description: Option<String>,
    /// The exit status, or the signal for `signaled`.
    pub status: i32,
}
