//! The screen lock of the people signed in.
//!
//! There is no single setting to read: each desktop locks its own way.
//! logind tells the graphical sessions; each session's own bus tells
//! whether something in it locks the screen (GNOME, KDE Plasma, Cinnamon,
//! MATE, Xfce and shells such as `DankMaterialShell` offer a `Lock`
//! method); idle daemons that run a locker (`swayidle`, `hypridle`,
//! `xss-lock`) are found among the person's processes. An account without
//! a password unlocks with nothing, so it does not count as locked.

use std::collections::HashMap;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use istmo_bus::Bus;
use zbus::connection::Builder;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

use super::super::command::run;

/// How long one session may take to answer.
const SESSION_WAIT: Duration = Duration::from_secs(3);
/// Largest settings file read.
const MAX_FILE: u64 = 256 << 10;

/// Where screen lockers listen, name and object.
const LOCKERS: [(&str, &str); 7] = [
    ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
    (
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
    ),
    ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
    ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
    ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
    ("org.mate.ScreenSaver", "/"),
    ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
];

/// Daemons whose job is to lock the screen when idle or before sleeping,
/// as the kernel names them (15 characters).
const IDLE_LOCKERS: [&str; 6] = [
    "swayidle",
    "hypridle",
    "xss-lock",
    "xautolock",
    "light-locker",
    "xscreensaver",
];

pub(in super::super) fn screen_lock() -> Option<bool> {
    let people = async_io::block_on(within(SESSION_WAIT, people()))?;
    let locks: Vec<Option<bool>> = people.iter().map(Person::locks).collect();
    all(&locks)
}

/// One without a lock is enough to say no; one unknown, not to say yes.
/// Unknown when there is nobody.
fn all(locks: &[Option<bool>]) -> Option<bool> {
    if locks.contains(&Some(false)) {
        Some(false)
    } else if locks.is_empty() || locks.contains(&None) {
        None
    } else {
        Some(true)
    }
}

async fn within<T>(limit: Duration, work: impl Future<Output = Option<T>>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let mut timer = async_io::Timer::after(limit);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(done) = work.as_mut().poll(cx) {
            return std::task::Poll::Ready(done);
        }
        std::pin::Pin::new(&mut timer).poll(cx).map(|_| None)
    })
    .await
}

/// Someone with a graphical session.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Person {
    name: String,
    uid: u32,
    gid: u32,
    /// `/run/user/1000`, where the session's bus is.
    runtime: PathBuf,
}

/// Everyone signed in to a graphical session, once each.
async fn people() -> Option<Vec<Person>> {
    let bus = Bus::open_async("istmo-vpn-logind-bus", Connection::system())
        .await
        .ok()?;
    let sessions: Vec<(String, u32, String, String, OwnedObjectPath)> = bus
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "ListSessions",
            &(),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    let mut people: Vec<Person> = Vec::new();
    for (_, uid, name, _, path) in sessions {
        let Some(session) = properties(&bus, path.as_str(), "Session").await else {
            continue;
        };
        if !graphical(
            &text(&session, "Class").unwrap_or_default(),
            &text(&session, "Type").unwrap_or_default(),
            &text(&session, "State").unwrap_or_default(),
        ) || people.iter().any(|person| person.uid == uid)
        {
            continue;
        }
        let user = format!("/org/freedesktop/login1/user/_{uid}");
        let user = properties(&bus, &user, "User").await?;
        people.push(Person {
            name,
            uid,
            gid: user.get("GID").and_then(|gid| u32::try_from(gid).ok())?,
            runtime: PathBuf::from(text(&user, "RuntimePath")?),
        });
    }
    Some(people)
}

/// The greeter of the login screen and sessions ending do not count.
fn graphical(class: &str, kind: &str, state: &str) -> bool {
    matches!(class, "user" | "user-early")
        && matches!(kind, "wayland" | "x11" | "mir")
        && state != "closing"
}

async fn properties(
    bus: &Connection,
    path: &str,
    interface: &str,
) -> Option<HashMap<String, OwnedVariant>> {
    bus.call_method(
        Some("org.freedesktop.login1"),
        path,
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &format!("org.freedesktop.login1.{interface}"),
    )
    .await
    .ok()?
    .body()
    .deserialize()
    .ok()
}

fn text(properties: &HashMap<String, OwnedVariant>, name: &str) -> Option<String> {
    <&str>::try_from(properties.get(name)?)
        .ok()
        .map(str::to_owned)
}

impl Person {
    fn locks(&self) -> Option<bool> {
        // Readable by root only; the account is then taken to have one.
        if std::fs::read_to_string("/etc/shadow")
            .is_ok_and(|shadow| without_password(&shadow, &self.name))
        {
            return Some(false);
        }
        let desktop = self.session_bus().and_then(|stream| {
            async_io::block_on(within(SESSION_WAIT, Desktop::read(stream, self.uid)))
        });
        let desktop = desktop.unwrap_or_default();
        if !desktop.locker && !self.runs_idle_locker() {
            return None;
        }
        let turned_off =
            (desktop.gnome && self.gnome_lock_off()) || (desktop.plasma && self.plasma_lock_off());
        Some(!turned_off)
    }

    /// The session's bus lets only its own person in, root included.
    fn session_bus(&self) -> Option<UnixStream> {
        let path = self.runtime.join("bus");
        self.as_them(move || UnixStream::connect(path).ok())
    }

    fn home(&self) -> Option<PathBuf> {
        home_of(&std::fs::read_to_string("/etc/passwd").ok()?, self.uid)
    }

    fn gnome_lock_off(&self) -> bool {
        let mut gsettings = Command::new("gsettings");
        gsettings
            .args(["get", "org.gnome.desktop.screensaver", "lock-enabled"])
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", self.runtime.join("bus").display()),
            );
        if let Some(home) = self.home() {
            gsettings.env("HOME", home);
        }
        if !self.is_us() {
            gsettings.uid(self.uid).gid(self.gid);
        }
        run(&mut gsettings, SESSION_WAIT).is_some_and(|output| output.stdout.trim() == "false")
    }

    fn plasma_lock_off(&self) -> bool {
        let Some(home) = self.home() else {
            return false;
        };
        self.as_them(move || read_file(&home.join(".config/kscreenlockerrc")))
            .is_some_and(|settings| autolock_off(&settings))
    }

    fn runs_idle_locker(&self) -> bool {
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return false;
        };
        processes.filter_map(Result::ok).any(|process| {
            let path = process.path();
            process
                .metadata()
                .is_ok_and(|metadata| metadata.uid() == self.uid)
                && std::fs::read_to_string(path.join("comm")).is_ok_and(|name| idle_locker(&name))
        })
    }

    fn is_us(&self) -> bool {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        unsafe { libc::geteuid() == self.uid }
    }

    /// Runs `work` with this person's rights and nothing more: on a thread
    /// of its own whose identity is changed with the raw system calls,
    /// which (unlike libc's) leave the rest of the process alone.
    fn as_them<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Option<T> {
        if self.is_us() {
            return work();
        }
        let (uid, gid) = (self.uid, self.gid);
        std::thread::Builder::new()
            .name("istmo-vpn-session".into())
            .spawn(move || become_person(uid, gid).then(work).flatten())
            .ok()?
            .join()
            .ok()
            .flatten()
    }
}

/// Changes the calling thread's identity for good.
fn become_person(uid: u32, gid: u32) -> bool {
    #[cfg(not(any(target_arch = "x86", target_arch = "arm")))]
    use libc::{
        SYS_setgroups as SETGROUPS, SYS_setresgid as SETRESGID, SYS_setresuid as SETRESUID,
    };
    #[cfg(any(target_arch = "x86", target_arch = "arm"))]
    use libc::{
        SYS_setgroups32 as SETGROUPS, SYS_setresgid32 as SETRESGID, SYS_setresuid32 as SETRESUID,
    };
    // SAFETY: the calls take integers and, for `setgroups`, an empty list
    // whose pointer is never read. Groups go first: the rights to change
    // them are lost with the user.
    unsafe {
        libc::syscall(SETGROUPS, 0usize, std::ptr::null::<libc::gid_t>()) == 0
            && libc::syscall(SETRESGID, gid, gid, gid) == 0
            && libc::syscall(SETRESUID, uid, uid, uid) == 0
    }
}

/// A regular file of a person's, read without trusting what it is: a pipe
/// or a device in its place is not waited on.
fn read_file(path: &Path) -> Option<String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut content = String::new();
    file.take(MAX_FILE).read_to_string(&mut content).ok()?;
    Some(content)
}

/// What a session's bus says about its desktop.
#[derive(Debug, Default, Clone, Copy)]
struct Desktop {
    locker: bool,
    gnome: bool,
    plasma: bool,
}

impl Desktop {
    async fn read(stream: UnixStream, uid: u32) -> Option<Self> {
        let connect = Builder::unix_stream(stream).user_id(uid).build();
        let bus = Bus::open_async("istmo-vpn-session-bus", connect)
            .await
            .inspect_err(|error| tracing::debug!(%error, uid, "session bus unreachable"))
            .ok()?;
        let mut desktop = Self {
            gnome: owned(&bus, "org.gnome.Shell").await,
            plasma: owned(&bus, "org.kde.ksmserver").await
                || owned(&bus, "org.kde.plasmashell").await,
            locker: false,
        };
        for (name, path) in LOCKERS {
            // Asking first keeps the bus from starting a service only
            // because it was asked about.
            if owned(&bus, name).await && offers_lock(&bus, name, path).await {
                desktop.locker = true;
                break;
            }
        }
        Some(desktop)
    }
}

async fn owned(bus: &Connection, name: &str) -> bool {
    let answer = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &name,
        )
        .await;
    answer.is_ok_and(|answer| answer.body().deserialize::<bool>().unwrap_or(false))
}

/// Compositors own these names too, only to let videos keep the screen
/// on; those have no `Lock`.
async fn offers_lock(bus: &Connection, name: &str, path: &str) -> bool {
    let answer = bus
        .call_method(
            Some(name),
            path,
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )
        .await;
    answer.is_ok_and(|answer| {
        answer
            .body()
            .deserialize::<String>()
            .is_ok_and(|interfaces| has_lock(&interfaces))
    })
}

fn has_lock(interfaces: &str) -> bool {
    ["<method name=\"Lock\"", "<method name='Lock'"]
        .iter()
        .any(|method| interfaces.contains(method))
}

/// Whether `/etc/shadow` holds an empty password for `name`. Locked
/// accounts (`!`, `*`) sign in some other way and do not count.
fn without_password(shadow: &str, name: &str) -> bool {
    shadow.lines().any(|line| {
        let mut fields = line.split(':');
        fields.next() == Some(name) && fields.next() == Some("")
    })
}

fn home_of(passwd: &str, uid: u32) -> Option<PathBuf> {
    passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.get(2)?.parse() == Ok(uid)).then(|| fields.get(5).map(PathBuf::from))?
    })
}

/// `Autolock=false` in `[Daemon]`; on when it says nothing.
fn autolock_off(settings: &str) -> bool {
    let mut daemon = false;
    for line in settings.lines().map(str::trim) {
        if line.starts_with('[') {
            daemon = line == "[Daemon]";
        } else if daemon
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "Autolock"
        {
            return value.trim().eq_ignore_ascii_case("false");
        }
    }
    false
}

/// Wrappers (NixOS) run `.swayidle-wrapped`, cut to 15 characters.
fn idle_locker(comm: &str) -> bool {
    let name = comm.trim().trim_start_matches('.');
    IDLE_LOCKERS.iter().any(|locker| {
        name.strip_prefix(locker)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("-w"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_open_session_is_enough_to_say_no() {
        assert_eq!(all(&[]), None);
        assert_eq!(all(&[Some(true), Some(true)]), Some(true));
        assert_eq!(all(&[Some(true), None]), None);
        assert_eq!(all(&[None, Some(false)]), Some(false));
    }

    #[test]
    fn only_people_at_a_screen_count() {
        assert!(graphical("user", "wayland", "active"));
        assert!(graphical("user", "x11", "online"));
        assert!(!graphical("greeter", "wayland", "active"));
        assert!(!graphical("user", "tty", "active"));
        assert!(!graphical("user", "wayland", "closing"));
        assert!(!graphical("manager", "unspecified", "active"));
    }

    #[test]
    fn keeping_the_screen_on_is_not_locking_it() {
        assert!(has_lock(
            r#"<interface name="org.gnome.ScreenSaver"><method name="Lock"/></interface>"#
        ));
        assert!(!has_lock(
            r#"<interface name="org.freedesktop.ScreenSaver"><method name="Inhibit"></method></interface>"#
        ));
    }

    #[test]
    fn an_empty_password_is_told_from_a_locked_account() {
        let shadow = "root:!:1::::::\nana:$y$j9T$x:1::::::\nkiosk::1::::::\n";
        assert!(without_password(shadow, "kiosk"));
        assert!(!without_password(shadow, "ana"));
        assert!(!without_password(shadow, "root"));
        assert!(!without_password(shadow, "nobody"));
    }

    #[test]
    fn homes_come_from_passwd() {
        let passwd = "root:x:0:0:root:/root:/bin/sh\nana:x:1000:100::/home/ana:/bin/nu\n";
        assert_eq!(home_of(passwd, 1000), Some(PathBuf::from("/home/ana")));
        assert_eq!(home_of(passwd, 7), None);
    }

    #[test]
    fn plasma_locks_unless_told_not_to() {
        assert!(autolock_off("[Daemon]\nAutolock=false\nTimeout=5\n"));
        assert!(!autolock_off("[Daemon]\nTimeout=5\n"));
        assert!(!autolock_off("[Greeter]\nAutolock=false\n"));
    }

    #[test]
    fn idle_daemons_are_told_by_name() {
        assert!(idle_locker("swayidle\n"));
        assert!(idle_locker(".hypridle-wrapp\n"));
        assert!(!idle_locker("swayidle2\n"));
        assert!(!idle_locker("bash\n"));
    }

    /// Root's threads keep their rights when one of them gives its up.
    #[test]
    fn asking_as_oneself_changes_nothing() {
        // SAFETY: no preconditions.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let person = Person {
            name: String::new(),
            uid,
            gid,
            runtime: PathBuf::from("/nonexistent"),
        };
        assert_eq!(person.as_them(|| Some(7)), Some(7));
        assert!(person.session_bus().is_none());
    }

    /// Needs root, and somebody else's bus at `ISTMO_SESSION_RUNTIME`/bus.
    #[test]
    #[ignore = "needs root and another person's session bus"]
    fn root_enters_somebody_elses_bus() {
        let var = |name: &str| std::env::var(name).expect(name);
        let person = Person {
            name: String::new(),
            uid: var("ISTMO_SESSION_UID").parse().expect("uid"),
            gid: var("ISTMO_SESSION_UID").parse().expect("gid"),
            runtime: PathBuf::from(var("ISTMO_SESSION_RUNTIME")),
        };
        let stream = person.session_bus().expect("bus");
        assert!(async_io::block_on(Desktop::read(stream, person.uid)).is_some());
        // SAFETY: no preconditions.
        assert_eq!(unsafe { libc::geteuid() }, 0, "the process is still root");
    }
}
