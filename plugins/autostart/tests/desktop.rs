//! Public desktop surface: XDG autostart round trip (Linux), marker
//! stripping, the launch-reason lane and the unavailable host.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::ffi::OsString;
use std::sync::Arc;

use istmo_autostart::AutostartClient;
use istmo_autostart::{
    Autostart, AutostartConfig, AutostartError, AutostartOptions, AutostartPublisher,
    AutostartState, Detection, LaunchReason, LaunchReasonClient, UnavailableAutostart,
};
use istmo_core::Runtime;

fn runtime() -> Arc<Runtime> {
    Runtime::mock()
        .expects::<AutostartClient>()
        .finish()
        .runtime
}

#[test]
fn unavailable_host_reports_unsupported() {
    let host = UnavailableAutostart;
    assert_eq!(
        pollster::block_on(host.status()),
        Ok(AutostartState::Unsupported)
    );
    assert_eq!(
        pollster::block_on(host.enable(AutostartOptions::default())),
        Err(AutostartError::Unsupported)
    );
    assert_eq!(
        pollster::block_on(host.open_settings()),
        Err(AutostartError::Unsupported)
    );
}

#[test]
fn install_strips_the_marker_and_publishes_a_login_start() {
    let rt = runtime();
    let config = AutostartConfig::new("com.example.notes").with_marker("--autostart");
    let client = LaunchReasonClient::from_runtime(&rt).unwrap();
    assert_eq!(client.current().unwrap(), None);
    let args = AutostartPublisher::install(
        &rt,
        &config,
        ["--autostart", "notes.txt"].map(OsString::from),
    )
    .unwrap();
    assert_eq!(args, [OsString::from("notes.txt")]);
    // macOS publishes once `NSApplication` finishes launching; with the
    // marker present it does not wait.
    let reason = client.stream().recv().unwrap();
    assert!(
        matches!(
            reason,
            LaunchReason::Login(Detection::Marker | Detection::System)
        ),
        "{reason:?}"
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};

    use super::*;
    use istmo_autostart::{DesktopAutostart, KeepAlive};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("istmo-autostart-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn host(config_home: &Path, exe: &str) -> DesktopAutostart {
        DesktopAutostart::new(
            AutostartConfig::new("com.example.notes")
                .with_marker("--autostart")
                .with_display_name("Notes"),
        )
        .with_xdg_config_home(config_home)
        .with_executable(exe)
    }

    #[test]
    fn desktop_entry_round_trip() {
        let dir = TempDir::new("round-trip");
        let host = host(&dir.0, "/opt/My Notes/notes");
        let entry = dir.0.join("autostart/com.example.notes.desktop");

        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::Disabled)
        );
        let state = pollster::block_on(host.enable(AutostartOptions {
            args: vec!["--tray".to_owned()],
            ..AutostartOptions::default()
        }));
        assert_eq!(state, Ok(AutostartState::Enabled));
        let text = std::fs::read_to_string(&entry).unwrap();
        assert!(
            text.contains("Exec=\"/opt/My Notes/notes\" --tray --autostart\n"),
            "{text}"
        );
        assert!(text.contains("Name=Notes\n"), "{text}");
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::Enabled)
        );

        // The user turned it off (Plasma writes `Hidden=true`).
        std::fs::write(&entry, format!("{text}Hidden=true\n")).unwrap();
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::DisabledByUser)
        );

        assert_eq!(
            pollster::block_on(host.disable()),
            Ok(AutostartState::Disabled)
        );
        assert!(!entry.exists());
        assert_eq!(
            pollster::block_on(host.disable()),
            Ok(AutostartState::Disabled)
        );
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::Disabled)
        );
        assert_eq!(
            pollster::block_on(host.open_settings()),
            Err(AutostartError::Unsupported)
        );
    }

    #[test]
    fn enable_after_user_disable_rewrites_the_entry() {
        let dir = TempDir::new("re-enable");
        let host = host(&dir.0, "/usr/bin/notes");
        let entry = dir.0.join("autostart/com.example.notes.desktop");
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(
            &entry,
            "[Desktop Entry]\nExec=/usr/bin/notes\nX-GNOME-Autostart-enabled=false\n",
        )
        .unwrap();
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::DisabledByUser)
        );
        assert_eq!(
            pollster::block_on(host.enable(AutostartOptions::default())),
            Ok(AutostartState::Enabled)
        );
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::Enabled)
        );
    }

    /// A `systemctl` that logs its arguments and makes the `enable` link.
    fn fake_systemctl(dir: &Path) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let log = dir.join("systemctl.log");
        let units = dir.join("systemd/user");
        let script = dir.join("systemctl");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{log}'\nif [ \"$2\" = enable ]; then mkdir -p '{units}/graphical-session.target.wants' && ln -sf '{units}/'\"$3\" '{units}/graphical-session.target.wants/'\"$3\"; fi\n",
                log = log.display(),
                units = units.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, log)
    }

    fn calls(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn keep(keep_alive: KeepAlive) -> AutostartOptions {
        AutostartOptions {
            keep_alive,
            ..AutostartOptions::default()
        }
    }

    #[test]
    fn keep_alive_runs_under_a_user_unit() {
        let dir = TempDir::new("keep-alive");
        let (systemctl, log) = fake_systemctl(&dir.0);
        let host = host(&dir.0, "/usr/bin/notes").with_systemctl(&systemctl);
        let unit_name = "com.example.notes.istmo-autostart.service";
        let unit = dir.0.join("systemd/user").join(unit_name);
        let wants = dir
            .0
            .join("systemd/user/graphical-session.target.wants")
            .join(unit_name);
        let entry = dir.0.join("autostart/com.example.notes.desktop");

        // A plain login start first: the unit replaces it.
        pollster::block_on(host.enable(AutostartOptions::default())).unwrap();
        assert!(entry.exists());
        assert_eq!(pollster::block_on(host.keep_alive()), Ok(KeepAlive::Off));
        assert_eq!(calls(&log), Vec::<String>::new());

        let state = pollster::block_on(host.enable(keep(KeepAlive::Always)));
        assert_eq!(state, Ok(AutostartState::Enabled));
        assert!(!entry.exists());
        let text = std::fs::read_to_string(&unit).unwrap();
        assert!(text.contains("\nRestart=always\n"), "{text}");
        assert!(
            text.contains("\nExecStart=\"/usr/bin/notes\" \"--autostart\"\n"),
            "{text}"
        );
        assert_eq!(
            calls(&log),
            [
                "--user daemon-reload".to_owned(),
                format!("--user enable {unit_name}"),
                format!("--user start {unit_name}"),
            ]
        );
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::Enabled)
        );
        assert_eq!(pollster::block_on(host.keep_alive()), Ok(KeepAlive::Always));

        // The user ran `systemctl --user disable`.
        std::fs::remove_file(&wants).unwrap();
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::DisabledByUser)
        );
        assert_eq!(pollster::block_on(host.keep_alive()), Ok(KeepAlive::Off));

        // Asked again with another policy: rewritten and wanted again.
        pollster::block_on(host.enable(keep(KeepAlive::OnFailure))).unwrap();
        assert_eq!(
            pollster::block_on(host.keep_alive()),
            Ok(KeepAlive::OnFailure)
        );

        // Back to a plain start: the unit goes, never stopped.
        std::fs::remove_file(&log).unwrap();
        pollster::block_on(host.enable(AutostartOptions::default())).unwrap();
        assert!(!unit.exists());
        assert!(!wants.exists());
        assert!(entry.exists());
        assert_eq!(
            calls(&log),
            [
                format!("--user disable {unit_name}"),
                "--user daemon-reload".to_owned(),
            ]
        );
        assert_eq!(pollster::block_on(host.keep_alive()), Ok(KeepAlive::Off));

        pollster::block_on(host.enable(keep(KeepAlive::Always))).unwrap();
        assert_eq!(
            pollster::block_on(host.disable()),
            Ok(AutostartState::Disabled)
        );
        assert!(!unit.exists());
        assert!(!entry.exists());
        assert_eq!(
            pollster::block_on(host.status()),
            Ok(AutostartState::Disabled)
        );
    }

    #[test]
    fn keep_alive_without_a_user_manager_starts_at_login_only() {
        let dir = TempDir::new("no-manager");
        let host = host(&dir.0, "/usr/bin/notes");
        let state = pollster::block_on(host.enable(keep(KeepAlive::Always)));
        assert_eq!(state, Ok(AutostartState::Enabled));
        assert!(dir.0.join("autostart/com.example.notes.desktop").exists());
        assert_eq!(pollster::block_on(host.keep_alive()), Ok(KeepAlive::Off));
    }

    /// Against the session's own user manager:
    /// `ISTMO_AUTOSTART_SYSTEMD=1 cargo test -p istmo-autostart --test
    /// desktop -- --ignored real_user_manager`.
    #[test]
    #[ignore = "starts a unit in the running user manager"]
    fn real_user_manager_restarts_a_killed_app() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::{Duration, Instant};

        if std::env::var_os("ISTMO_AUTOSTART_SYSTEMD").is_none() {
            return;
        }
        let dir = TempDir::new("real-manager");
        let app = dir.0.join("app");
        std::fs::write(&app, "#!/bin/sh\nexec sleep 1000\n").unwrap();
        std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
        let id = format!("dev.istmo.autostart-test{}", std::process::id());
        let unit = format!("{id}.istmo-autostart.service");
        let host = DesktopAutostart::new(AutostartConfig::new(&id)).with_executable(&app);
        let main_pid = || -> u32 {
            let out = std::process::Command::new("systemctl")
                .args(["--user", "show", "-p", "MainPID", "--value", &unit])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse()
                .unwrap_or(0)
        };
        let wait_for = |what: &str, until: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !until() {
                assert!(Instant::now() < deadline, "timed out: {what}");
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let kill = |pid: u32| {
            std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status()
                .unwrap();
        };

        pollster::block_on(host.enable(keep(KeepAlive::Always))).unwrap();
        wait_for("first start", &|| main_pid() != 0);
        let first = main_pid();
        let environ = std::fs::read(format!("/proc/{first}/environ")).unwrap();
        assert!(
            environ
                .split(|b| *b == 0)
                .any(|var| var == b"ISTMO_AUTOSTART_SUPERVISED=1")
        );
        kill(first);
        wait_for("restart after SIGKILL", &|| {
            let pid = main_pid();
            pid != 0 && pid != first
        });

        // Keep-alive off: the running app stays, a later kill is final.
        pollster::block_on(host.disable()).unwrap();
        let running = main_pid();
        assert_ne!(running, 0);
        kill(running);
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(main_pid(), 0);
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "reset-failed", &unit])
            .status();
    }
}
