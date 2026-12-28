//! Linux notifications over the session bus.
//!
//! `org.freedesktop.Notifications` (the notification server) or
//! `org.freedesktop.portal.Notification` (sandboxed apps, and host apps
//! the portal's registry accepts), with KDE `kuiserver` job views for
//! progress on Plasma.
//!
//! Route ([`LinuxRoute::Auto`]):
//!
//! * Inside Flatpak or Snap (`/.flatpak-info`, `container=flatpak`,
//!   `SNAP`): the portal when it serves the Notification interface, the
//!   server otherwise (a sandbox allowed to talk to it).
//! * On the host: the portal when
//!   `org.freedesktop.host.portal.Registry.Register` accepts the app id
//!   (an installed `.desktop` file with that basename), the server
//!   otherwise.
//!
//! App id: `FLATPAK_ID`, else [`LinuxOptions::with_app_id`], else the
//! executable's file name (the launcher-actions rule). It is the
//! `desktop-entry` hint, the portal registration and the bus name of the
//! exported portal actions.
//!
//! One session-bus connection per backend, its own or the app's
//! ([`LinuxOptions::with_connection`]); signals are read on named
//! threads (`istmo-notif-*`) that hold the backend weakly and call the
//! host's sink without holding a backend lock.

mod app_activation;
mod fdo;
mod kde_job;
mod portal;
mod sealed;

use std::path::Path;
use std::sync::{Arc, Mutex};

use istmo_bus::Bus;
use istmo_core::sync::lock;
use zbus::Connection;

use super::{Backend, BackendSink, ImageFiles, ImageSlot, StartBackend};
use crate::{Notification, NotificationError, NotificationImage, PlatformError, Style};

/// Which Linux service shows the notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum LinuxRoute {
    /// The portal when sandboxed or registered, else the server.
    #[default]
    Auto,
    /// `org.freedesktop.Notifications`, also inside a sandbox.
    Server,
    /// `org.freedesktop.portal.Notification`; fails to start without it.
    Portal,
}

/// Linux options of [`super::DesktopNotifications`]:
/// `DesktopNotifications::builder(LinuxOptions::new().with_app_id(id).start())`.
#[derive(Debug, Clone, Default)]
pub struct LinuxOptions {
    app_id: Option<String>,
    app_name: Option<String>,
    route: LinuxRoute,
    connection: Option<Connection>,
}

impl LinuxOptions {
    /// Defaults: [`LinuxRoute::Auto`], app id from the environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The app id (`<id>.desktop` as installed), usually `[app] id`.
    /// `FLATPAK_ID` still wins inside Flatpak.
    #[must_use]
    pub fn with_app_id(mut self, id: impl Into<String>) -> Self {
        self.app_id = Some(id.into());
        self
    }

    /// The name the notification server shows for the app; the app id
    /// without one. The portal takes it from the `.desktop` file instead.
    #[must_use]
    pub fn with_app_name(mut self, name: impl Into<String>) -> Self {
        self.app_name = Some(name.into());
        self
    }

    /// Forces a route.
    #[must_use]
    pub const fn with_route(mut self, route: LinuxRoute) -> Self {
        self.route = route;
        self
    }

    /// The session-bus connection to use, for an app that serves
    /// interfaces of its own under its app id.
    ///
    /// A bus name has one owner, and with the portal that has to be the
    /// backend, for a click to start the app when it is closed. On the
    /// app's connection both are served under the one name:
    ///
    /// ```no_run
    /// # use istmo_notifications::DesktopNotifications;
    /// # use istmo_notifications::desktop::linux::LinuxOptions;
    /// # struct Player;
    /// # #[zbus::interface(name = "org.example.Player")]
    /// # impl Player {}
    /// # fn main() -> zbus::Result<()> {
    /// let connection = zbus::block_on(
    ///     zbus::connection::Builder::session()
    ///         .serve_at("/org/example/Player", Player)
    ///         .build(),
    /// )?;
    /// let notifications = DesktopNotifications::builder(
    ///     LinuxOptions::new()
    ///         .with_app_id("org.example.Player")
    ///         .with_connection(connection)
    ///         .start(),
    /// )
    /// .build();
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Serve the interfaces first and leave the name to the backend: it
    /// takes the app id once everything is served, whichever route it uses,
    /// so that the call that made D-Bus start the app finds them. Make no
    /// portal call on the connection before: the portal only lets an app
    /// say who it is in the first one. A served method must not wait for a
    /// notification call, whose answer comes on the same connection.
    #[must_use]
    pub fn with_connection(mut self, connection: Connection) -> Self {
        self.connection = Some(connection);
        self
    }

    /// The start function for [`super::DesktopNotifications::builder`].
    #[must_use = "the backend only starts when the builder calls the returned function"]
    pub fn start(self) -> StartBackend {
        Box::new(move |sink| self.open(sink))
    }

    fn open(&self, sink: BackendSink) -> Result<Arc<dyn Backend>, NotificationError> {
        let app_id = app_id(
            std::env::var("FLATPAK_ID").ok().as_deref(),
            self.app_id.as_deref(),
        );
        let given = self.connection.clone();
        let bus = Bus::open("istmo-notif-bus", async move {
            match given {
                Some(conn) => Ok(conn),
                None => Connection::session().await,
            }
        })
        .map_err(platform)?;
        let backend = self.route(&bus, &app_id, sink);
        // Also without a backend: the interfaces of the app do not depend
        // on it.
        if self.connection.is_some() && !bus.claim(&app_id) {
            tracing::warn!("notifications: another program owns the app id on the session bus");
        }
        backend
    }

    fn route(
        &self,
        bus: &Bus,
        app_id: &str,
        sink: BackendSink,
    ) -> Result<Arc<dyn Backend>, NotificationError> {
        let fdo = |sink| {
            let name = self.app_name.as_deref().unwrap_or(app_id);
            fdo::Fdo::open(bus.clone(), app_id.to_owned(), name.to_owned(), sink)
        };
        match self.route {
            LinuxRoute::Server => Ok(fdo(sink)?),
            LinuxRoute::Portal => {
                portal::Portal::open(bus.clone(), app_id, sink)?.ok_or_else(|| {
                    NotificationError::Platform(PlatformError {
                        code: 0,
                        message: "the notification portal is not available".to_owned(),
                    })
                })
            }
            LinuxRoute::Auto => {
                let use_portal = sandboxed() || portal::register_host(bus, app_id);
                if use_portal
                    && let Some(portal) = portal::Portal::open(bus.clone(), app_id, sink.clone())?
                {
                    return Ok(portal);
                }
                Ok(fdo(sink)?)
            }
        }
    }
}

/// The backend of `DesktopNotifications::default()` on Linux.
pub(super) fn platform_backend(sink: BackendSink) -> Result<Arc<dyn Backend>, NotificationError> {
    LinuxOptions::new().open(sink)
}

/// The XDG activation token of the latest activation, taken once.
///
/// It comes from the fdo `ActivationToken` signal or the portal's
/// `activation-token`. Pass it to the toolkit (`xdg_activation_v1`, `XDG_ACTIVATION_TOKEN`) when the
/// response raises a window, so the compositor lets it take focus.
#[must_use]
pub fn take_activation_token() -> Option<String> {
    lock(&TOKEN).take()
}

static TOKEN: Mutex<Option<String>> = Mutex::new(None);

fn set_activation_token(token: String) {
    if !token.is_empty() {
        *lock(&TOKEN) = Some(token);
    }
}

/// Inside Flatpak or Snap.
fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
        || std::env::var_os("container").is_some_and(|c| c == "flatpak")
        || std::env::var_os("SNAP").is_some()
}

/// `FLATPAK_ID`, else the configured id, else the executable's name.
fn app_id(flatpak: Option<&str>, configured: Option<&str>) -> String {
    flatpak
        .filter(|id| !id.is_empty())
        .or_else(|| configured.filter(|id| !id.is_empty()))
        .map(|id| id.strip_suffix(".desktop").unwrap_or(id).to_owned())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| program_name(&exe))
        })
        .unwrap_or_else(|| "istmo-app".to_owned())
}

/// The program's name: the executable's, without what nixpkgs'
/// `wrapProgram` adds (`bin/foo` is moved to `bin/.foo-wrapped`, once per
/// wrap).
fn program_name(exe: &Path) -> Option<String> {
    let mut name = exe.file_name()?.to_str()?;
    while let Some(inner) = name
        .strip_prefix('.')
        .and_then(|n| n.strip_suffix("-wrapped"))
        .filter(|n| !n.is_empty())
    {
        name = inner;
    }
    Path::new(name).file_stem()?.to_str().map(str::to_owned)
}

#[expect(clippy::needless_pass_by_value, reason = "used as `map_err(platform)`")]
fn platform(err: zbus::Error) -> NotificationError {
    let code = match &err {
        zbus::Error::MethodError(..) | zbus::Error::FDO(_) => 1,
        zbus::Error::InputOutput(_) => 2,
        _ => 0,
    };
    NotificationError::Platform(PlatformError {
        code,
        message: err.to_string(),
    })
}

/// The image the notification shows: a file (from the host's cache or
/// as given) or an icon-theme name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picked<'a> {
    File(&'a Path),
    Named(&'a str),
}

/// The participant whose avatar stands for the notification.
fn avatar_of(n: &Notification) -> Option<(&str, Option<&NotificationImage>)> {
    match &n.style {
        Style::Call(call) => Some((call.caller.key.as_str(), call.caller.avatar.as_ref())),
        Style::Messaging(conversation) => conversation
            .messages
            .iter()
            .rev()
            .find_map(|m| m.sender.as_ref())
            .map(|p| (p.key.as_str(), p.avatar.as_ref())),
        _ => None,
    }
}

/// Picks one image: `picture` first when asked, then the icon, then the
/// avatar of the caller / last sender.
fn pick_image<'a>(n: &'a Notification, files: &'a ImageFiles, picture: bool) -> Option<Picked<'a>> {
    let one = |slot: ImageSlot, image: Option<&'a NotificationImage>| {
        files.get(&slot).map(Picked::File).or(match image {
            Some(NotificationImage::Named(name)) => Some(Picked::Named(name.as_str())),
            _ => None,
        })
    };
    let pic = match &n.style {
        Style::Picture(image) if picture => one(ImageSlot::Picture, Some(image)),
        _ => None,
    };
    pic.or_else(|| one(ImageSlot::Icon, n.icon.as_ref()))
        .or_else(|| {
            let (key, image) = avatar_of(n)?;
            one(ImageSlot::Avatar(key.to_owned()), image)
        })
}

/// `file://` URI of an absolute path, percent-encoding every byte outside
/// the RFC 3986 unreserved set and `/`.
fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity(7 + bytes.len());
    out.push_str("file://");
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}

/// The unique name owning a well-known name, cached: signals are
/// accepted only from it.
#[derive(Debug)]
struct Owner {
    name: &'static str,
    unique: Mutex<Option<String>>,
}

impl Owner {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            unique: Mutex::new(None),
        }
    }

    /// Whether `sender` owns the name; asks the bus again on a mismatch
    /// (the owner may have changed since it was cached).
    fn is(&self, bus: &Bus, sender: &str) -> bool {
        if lock(&self.unique).as_deref() == Some(sender) {
            return true;
        }
        let owner = bus.owner_of(self.name);
        let same = owner.as_deref() == Some(sender);
        *lock(&self.unique) = owner;
        same
    }

    fn forget(&self) {
        *lock(&self.unique) = None;
    }
}

/// Runs `f` on a named thread.
fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> Result<(), NotificationError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(f)
        .map(drop)
        .map_err(|err| {
            NotificationError::Platform(PlatformError {
                code: 0,
                message: format!("cannot start {name}: {err}"),
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapped_program_goes_by_its_own_name() {
        for (exe, name) in [
            ("/usr/bin/foo", "foo"),
            ("/nix/store/x-foo/bin/.foo-wrapped", "foo"),
            ("/nix/store/x-foo/bin/..foo-wrapped-wrapped", "foo"),
            ("/opt/gift-wrapped", "gift-wrapped"),
            ("/opt/.hidden", ".hidden"),
        ] {
            assert_eq!(program_name(Path::new(exe)).as_deref(), Some(name), "{exe}");
        }
    }

    #[test]
    fn app_id_prefers_flatpak_then_configured_then_exe() {
        assert_eq!(app_id(Some("org.x.App"), Some("dev.y")), "org.x.App");
        assert_eq!(app_id(Some(""), Some("dev.y.desktop")), "dev.y");
        assert_ne!(app_id(None, None), "");
    }

    #[test]
    fn file_uri_escapes() {
        assert_eq!(
            file_uri(Path::new("/tmp/a b/ü.png")),
            "file:///tmp/a%20b/%C3%BC.png"
        );
    }
}
