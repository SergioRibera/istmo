//! macOS: the system's own tools, whose output is not translated.

#[cfg(target_os = "macos")]
pub(super) use probe::{disk_encrypted, firewall, screen_lock, updated_at};

#[cfg(target_os = "macos")]
mod probe {
    use std::os::unix::fs::MetadataExt as _;
    use std::process::Command;
    use std::time::{Duration, SystemTime};

    use super::super::command::run;

    const TOOL_WAIT: Duration = Duration::from_secs(5);

    pub(in super::super) fn disk_encrypted() -> Option<bool> {
        let status = run(Command::new("/usr/bin/fdesetup").arg("status"), TOOL_WAIT)?;
        super::file_vault(&status.stdout)
    }

    pub(in super::super) fn firewall() -> Option<bool> {
        let mut tool = Command::new("/usr/libexec/ApplicationFirewall/socketfilterfw");
        super::firewall_state(&run(tool.arg("--getglobalstate"), TOOL_WAIT)?.stdout)
    }

    /// The setting is the person's, and only answers in their session.
    pub(in super::super) fn screen_lock() -> Option<bool> {
        // Whoever is at the console owns it; root when nobody is.
        let person = std::fs::metadata("/dev/console").ok()?.uid();
        if person == 0 {
            return None;
        }
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let us = unsafe { libc::geteuid() };
        let mut tool = if us == person {
            Command::new("/usr/sbin/sysadminctl")
        } else {
            let mut tool = Command::new("/bin/launchctl");
            tool.args(["asuser", &person.to_string(), "/usr/bin/sudo", "-n", "-u"])
                .arg(format!("#{person}"))
                .arg("/usr/sbin/sysadminctl");
            tool
        };
        let answer = run(tool.args(["-screenLock", "status"]), TOOL_WAIT)?;
        super::requires_password(&answer.stderr)
            .or_else(|| super::requires_password(&answer.stdout))
    }

    pub(in super::super) fn updated_at() -> Option<SystemTime> {
        let mut defaults = Command::new("/usr/bin/defaults");
        defaults.args([
            "export",
            "/Library/Preferences/com.apple.SoftwareUpdate",
            "-",
        ]);
        let checked = run(&mut defaults, TOOL_WAIT)
            .and_then(|settings| super::nothing_to_install(&settings.stdout));
        let mut plutil = Command::new("/usr/bin/plutil");
        plutil.args(["-convert", "xml1", "-o", "-"]);
        plutil.arg("/Library/Receipts/InstallHistory.plist");
        let installed = run(&mut plutil, TOOL_WAIT)
            .and_then(|history| super::system_installed(&history.stdout));
        checked.max(installed)
    }
}

use std::time::SystemTime;

use super::iso_date;

/// `FileVault is On.`
fn file_vault(status: &str) -> Option<bool> {
    if status.contains("FileVault is On") {
        Some(true)
    } else if status.contains("FileVault is Off") {
        Some(false)
    } else {
        None
    }
}

/// `Firewall is enabled. (State = 1)`: 0 off, 1 on, 2 refusing everything.
fn firewall_state(answer: &str) -> Option<bool> {
    let (_, state) = answer.split_once("State = ")?;
    let digits = state.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse::<u32>().ok().map(|state| state > 0)
}

/// `screenLock delay is immediate`, `screenLock delay is 300 seconds` or
/// `screenLock is off`.
fn requires_password(answer: &str) -> Option<bool> {
    let (_, status) = answer.rsplit_once("screenLock ")?;
    if status.starts_with("is off") {
        Some(false)
    } else if status.starts_with("delay is") {
        Some(true)
    } else {
        None
    }
}

/// When Software Update last looked, if it found nothing to install.
fn nothing_to_install(settings: &str) -> Option<SystemTime> {
    if value(settings, "LastUpdatesAvailable")? != "0" {
        return None;
    }
    ["LastFullSuccessfulDate", "LastSuccessfulDate"]
        .into_iter()
        .filter_map(|key| iso_date(value(settings, key)?))
        .max()
}

/// When a version of macOS was last installed; the history also has apps
/// and the lists of known malware, which come on their own.
fn system_installed(history: &str) -> Option<SystemTime> {
    history
        .split("<dict>")
        .filter(|entry| value(entry, "displayName").is_some_and(|name| name.starts_with("macOS")))
        .filter_map(|entry| iso_date(value(entry, "date")?))
        .max()
}

/// The text of `key`'s value in an XML property list.
fn value<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let (_, after) = plist.split_once(&format!("<key>{key}</key>"))?;
    let (_, value) = after.split_once('>')?;
    value.split_once('<').map(|(value, _)| value.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_answers_are_read() {
        assert_eq!(file_vault("FileVault is On.\n"), Some(true));
        assert_eq!(file_vault("FileVault is Off.\n"), Some(false));
        assert_eq!(file_vault("fdesetup: error\n"), None);

        assert_eq!(
            firewall_state("Firewall is enabled. (State = 1)"),
            Some(true)
        );
        assert_eq!(
            firewall_state("Firewall is disabled. (State = 0)"),
            Some(false)
        );
        assert_eq!(firewall_state("Blocking all. (State = 2)\n"), Some(true));
        assert_eq!(firewall_state(""), None);

        let line = |status: &str| {
            format!("2026-12-01 10:00:00.000 sysadminctl[81:9] screenLock {status}\n")
        };
        assert_eq!(requires_password(&line("delay is immediate")), Some(true));
        assert_eq!(requires_password(&line("delay is 300 seconds")), Some(true));
        assert_eq!(requires_password(&line("is off")), Some(false));
        assert_eq!(requires_password("usage"), None);
    }

    #[test]
    fn a_check_that_found_nothing_counts_as_up_to_date() {
        let settings = |available: u32| {
            format!(
                "<dict>\n<key>LastSuccessfulDate</key>\n<date>2026-12-20T08:00:00Z</date>\n\
                 <key>LastUpdatesAvailable</key>\n<integer>{available}</integer>\n</dict>"
            )
        };
        assert_eq!(nothing_to_install(&settings(0)), iso_date("2026-12-20"));
        assert_eq!(nothing_to_install(&settings(2)), None);
        assert_eq!(nothing_to_install(""), None);
    }

    #[test]
    fn only_macos_itself_counts_in_the_history() {
        let history = "<array><dict><key>date</key><date>2026-11-02T08:00:00Z</date>\
             <key>displayName</key><string>macOS 27.1</string></dict>\
             <dict><key>date</key><date>2026-12-22T08:00:00Z</date>\
             <key>displayName</key><string>XProtectPlistConfigData</string></dict></array>";
        assert_eq!(system_installed(history), iso_date("2026-11-02"));
    }
}
