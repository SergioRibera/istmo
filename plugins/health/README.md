# istmo-health

Health and fitness data for [istmo](https://github.com/SergioRibera/istmo)
apps through Android Health Connect and Apple HealthKit: workouts, heart
rate, resting heart rate, body mass, body fat, height, steps, active
energy, sleep, menstrual flow and periods.

| Platform | Backend |
|---|---|
| Android 9+ (minSdk 26) | Jetpack Health Connect 1.1.0 |
| iOS, iPadOS 17+ | HealthKit |
| Desktop, web | `UnavailableHealth`: reported as unavailable |

- Integer quantities in one unit each (`Mass` grams, `Energy` joules, ...).
- Read / write permissions per record kind, with the states each platform
  discloses.
- `changes`: an incremental per-kind feed with an opaque anchor the app
  stores; deletions included.
- Idempotent writes under the app's client id and version; records read
  back say whether the app wrote them.

```toml
[dependencies]
# Each feature adds one record group's Health Connect permissions.
istmo-health = { version = "0.1.1-alpha.14", features = ["read-activity", "write-activity", "read-body", "write-body"] }
```

```rust
use istmo_health::{HealthClient, Permission, RecordKind};

let health = HealthClient::from_runtime(&runtime)?;
health
    .request_permissions(vec![Permission::Read(RecordKind::Workout)])
    .await?;
```

Android apps set their privacy policy URL in the
`istmo_health_privacy_policy_url` string resource; it is shown from Health
Connect's permission screen. Desktop and web apps register the
unavailable host:

```rust
runtime.register_host(istmo_health::HealthHost::new(istmo_health::UnavailableHealth));
```

Guide: <https://sergioribera.rs/istmo/plugins/health/>.
