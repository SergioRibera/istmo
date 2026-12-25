//! How the computer is protected: disk encryption, firewall, screen lock
//! and how recent its updates are, for services that report device
//! posture to a policy.
//!
//! The desktop counterpart of [`DeviceSecurity`](crate::DeviceSecurity).
//! Nothing is guessed: a value the system does not tell is `None`, which
//! is not the same as `false`.
//!
//! | Value | Linux | macOS | Windows |
//! | ----- | ----- | ----- | ------- |
//! | [`disk_encrypted`](HostSecurity::disk_encrypted) | dm-crypt anywhere under `/`, native ZFS encryption | `FileVault` | `BitLocker` or device encryption protecting the system volume |
//! | [`firewall`](HostSecurity::firewall) | ufw, or an nftables or iptables input chain that refuses what no rule accepts | the application firewall | Windows Firewall on for every profile, policies included |
//! | [`screen_lock`](HostSecurity::screen_lock) | every graphical session has a locker and its person a password | "Require password" of the person at the console | sign-in required on wake, a secure screen saver or an inactivity limit, for everyone signed in |
//! | [`updated_at`](HostSecurity::updated_at) | the package database or the system generation last changed | last time Software Update looked and had nothing to install | newest installed Windows update |
//!
//! # Privileges
//!
//! A root (Linux, macOS) or `LocalSystem` (Windows) service sees all of
//! it. Without them the firewall and other people's sessions on Linux and
//! `BitLocker` on Windows are unknown.

#[cfg(any(target_os = "linux", test))]
mod firewall;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as imp;

mod command;

use std::time::{Duration, SystemTime};

/// Reads how this computer is protected, one value at a time so a caller
/// pays only for what it needs.
///
/// Every method blocks: it reads files or the registry, asks the system
/// over D-Bus or runs one of its tools (a few seconds at most, then the
/// value is unknown). Call them on a thread that may wait.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostSecurity;

impl HostSecurity {
    /// Whether the system volume is encrypted.
    #[must_use]
    pub fn disk_encrypted(self) -> Option<bool> {
        imp::disk_encrypted()
    }

    /// Whether a firewall refuses incoming traffic nothing accepted.
    #[must_use]
    pub fn firewall(self) -> Option<bool> {
        imp::firewall()
    }

    /// Whether the screen locks with the person's password (or what
    /// stands for it: a PIN, biometrics). Unknown when nobody is signed
    /// in to a graphical session.
    #[must_use]
    pub fn screen_lock(self) -> Option<bool> {
        imp::screen_lock()
    }

    /// When the system last was up to date, as closely as it tells (see
    /// the table in the module's documentation).
    #[must_use]
    pub fn updated_at(self) -> Option<SystemTime> {
        imp::updated_at()
    }
}

/// Midnight UTC of a day of the calendar.
fn date(year: i64, month: i64, day: i64) -> Option<SystemTime> {
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Howard Hinnant's days-from-civil: the year starts in March.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = (month + 9) % 12;
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = u64::try_from(era * 146_097 + day_of_era - 719_468).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(days * 86_400))
}

/// `2026-12-01`, with or without a time after it.
#[cfg(any(not(target_os = "linux"), test))]
fn iso_date(text: &str) -> Option<SystemTime> {
    let mut parts = text.trim().get(..10)?.splitn(3, '-');
    date(
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_days_since_1970() {
        let days = |text: &str| {
            iso_date(text).map(|at| {
                at.duration_since(SystemTime::UNIX_EPOCH)
                    .expect("after 1970")
                    .as_secs()
                    / 86_400
            })
        };
        assert_eq!(days("1970-01-01"), Some(0));
        assert_eq!(days("2000-02-29"), Some(11_016));
        assert_eq!(days("2026-12-01T10:20:30Z"), Some(20_788));
        assert_eq!(days("2026-13-01"), None);
        assert_eq!(days("soon"), None);
    }

    /// The real host answers something for each value without failing; run
    /// with `--nocapture` to see what it says of the machine.
    #[test]
    fn the_host_answers() {
        let host = HostSecurity;
        let age = host
            .updated_at()
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .map(|age| age.as_secs() / 86_400);
        eprintln!(
            "disk_encrypted={:?} firewall={:?} screen_lock={:?} updated_days_ago={age:?}",
            host.disk_encrypted(),
            host.firewall(),
            host.screen_lock(),
        );
    }
}
