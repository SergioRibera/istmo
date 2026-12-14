//! Reading `systemctl show` and `launchctl print`. Compiled on Linux and
//! macOS so both parsers are tested on either.

use super::{SystemServiceState, SystemServiceStatus};

/// `systemctl show` `Key=value` lines.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "Linux only; tested on macOS too")
)]
pub(super) fn systemctl_show(text: &str) -> SystemServiceStatus {
    let mut load = "";
    let mut active = "";
    let mut pid = None;
    for line in text.lines() {
        match line.split_once('=') {
            Some(("LoadState", value)) => load = value,
            Some(("ActiveState", value)) => active = value,
            Some(("MainPID", value)) => pid = value.parse().ok().filter(|&pid| pid != 0),
            _ => {}
        }
    }
    if load == "not-found" {
        return SystemServiceStatus::NOT_INSTALLED;
    }
    let state = match active {
        "active" | "reloading" | "refreshing" => SystemServiceState::Running,
        "activating" => SystemServiceState::Starting,
        "deactivating" => SystemServiceState::Stopping,
        "failed" => SystemServiceState::Failed,
        _ => SystemServiceState::Stopped,
    };
    SystemServiceStatus { state, pid }
}

/// The top-level `state = …`, `pid = …` and `last exit code = …` lines
/// of `launchctl print`. Its format is not an interface; unknown states
/// read as stopped.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "macOS only; tested on Linux too")
)]
pub(super) fn launchctl_print(text: &str) -> SystemServiceStatus {
    let mut state = "";
    let mut pid = None;
    let mut failed = false;
    for line in text.lines() {
        // Nested dictionaries are indented further than the job's keys.
        if !line.starts_with('\t') || line.starts_with("\t\t") {
            continue;
        }
        match line.trim().split_once(" = ") {
            Some(("state", value)) => state = value,
            Some(("pid", value)) => pid = value.parse().ok(),
            Some(("last exit code", value)) => {
                failed = !matches!(value, "0" | "(never exited)");
            }
            _ => {}
        }
    }
    let state = match state {
        "running" => SystemServiceState::Running,
        "spawn scheduled" | "spawning" => SystemServiceState::Starting,
        _ if failed => SystemServiceState::Failed,
        _ => SystemServiceState::Stopped,
    };
    SystemServiceStatus {
        pid: pid.filter(|_| state == SystemServiceState::Running),
        state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_output() {
        assert_eq!(
            systemctl_show("LoadState=loaded\nActiveState=active\nMainPID=4242\n"),
            SystemServiceStatus {
                state: SystemServiceState::Running,
                pid: Some(4242),
            }
        );
        assert_eq!(
            systemctl_show("LoadState=loaded\nActiveState=failed\nMainPID=0\n"),
            SystemServiceStatus {
                state: SystemServiceState::Failed,
                pid: None,
            }
        );
        assert_eq!(
            systemctl_show("LoadState=not-found\nActiveState=inactive\nMainPID=0\n"),
            SystemServiceStatus::NOT_INSTALLED
        );
        assert_eq!(
            systemctl_show("LoadState=loaded\nActiveState=activating\nMainPID=7\n").state,
            SystemServiceState::Starting
        );
    }

    #[test]
    fn print_output() {
        let running = "system/dev.acequia.service = {\n\
                       \tactive count = 1\n\
                       \tpath = /Library/LaunchDaemons/dev.acequia.service.plist\n\
                       \tstate = running\n\
                       \tprogram = /usr/local/bin/acequia-service\n\
                       \tpid = 812\n\
                       \tlast exit code = (never exited)\n\
                       \tenvironment = {\n\
                       \t\tstate = nested\n\
                       \t}\n\
                       }\n";
        assert_eq!(
            launchctl_print(running),
            SystemServiceStatus {
                state: SystemServiceState::Running,
                pid: Some(812),
            }
        );
        let crashed = "system/x = {\n\tstate = not running\n\tlast exit code = 1\n}\n";
        assert_eq!(launchctl_print(crashed).state, SystemServiceState::Failed);
        let clean = "system/x = {\n\tstate = not running\n\tlast exit code = 0\n}\n";
        assert_eq!(launchctl_print(clean).state, SystemServiceState::Stopped);
    }
}
