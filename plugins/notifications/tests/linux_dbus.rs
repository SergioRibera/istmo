//! The Linux freedesktop backend against a fake notification server on a
//! private session bus.
//!
//! The parent test starts its own `dbus-daemon` and runs the real check
//! in a child copy of this binary whose `DBUS_SESSION_BUS_ADDRESS` points
//! at it (no process-wide `set_var`). Skipped when `dbus-daemon` is not
//! installed. `ISTMO_NOTIF_TEST_LIVE=1` also runs a smoke test against the
//! real session bus (a notification appears for a few seconds).

#![cfg(target_os = "linux")]
#![allow(
    missing_docs,
    reason = "the zbus interface macro emits undocumented methods for the fake servers"
)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use istmo_core::Runtime;
use istmo_notifications::DesktopNotifications;
use istmo_notifications::desktop::linux::{LinuxOptions, LinuxRoute, take_activation_token};
use istmo_notifications::{
    Action, DismissReason, Dismissal, Feature, Interruption, Notification, NotificationEvent,
    NotificationId, NotificationImage, NotificationResponseStream, NotificationResponses,
    Notifications, NotificationsClient, NotificationsHost, Progress, ReplyOptions, Response, Sound,
    Support,
};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, OwnedVariant, Variant, interface};

const CHILD: &str = "ISTMO_NOTIF_DBUS_CHILD";
const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
enum Call {
    Notify {
        replaces: u32,
        app: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire: i32,
    },
    Close(u32),
}

struct Fake {
    name: &'static str,
    caps: Vec<String>,
    next: Mutex<u32>,
    calls: flume::Sender<Call>,
}

#[allow(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    clippy::unused_self,
    clippy::used_underscore_binding,
    clippy::missing_const_for_fn,
    reason = "the D-Bus method shapes of the spec"
)]
#[interface(name = "org.freedesktop.Notifications")]
impl Fake {
    fn get_capabilities(&self) -> Vec<String> {
        self.caps.clone()
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            self.name.to_owned(),
            "istmo".to_owned(),
            "1.9".to_owned(),
            "1.2".to_owned(),
        )
    }

    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> u32 {
        drop(app_icon);
        let id = if replaces_id == 0 {
            let mut next = self.next.lock().unwrap();
            *next += 1;
            *next
        } else {
            replaces_id
        };
        let _sent = self.calls.send(Call::Notify {
            replaces: replaces_id,
            app: app_name,
            summary,
            body,
            actions,
            hints,
            expire: expire_timeout,
        });
        id
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let _sent = self.calls.send(Call::Close(id));
        let _ = Self::notification_closed(&emitter, id, 3).await;
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, key: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        token: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn notification_replied(
        emitter: &SignalEmitter<'_>,
        id: u32,
        text: &str,
    ) -> zbus::Result<()>;
}

fn fake_server(name: &'static str, caps: &[&str]) -> (Connection, flume::Receiver<Call>) {
    let (tx, rx) = flume::unbounded();
    let fake = Fake {
        name,
        caps: caps.iter().map(|c| (*c).to_owned()).collect(),
        next: Mutex::new(0),
        calls: tx,
    };
    let conn = zbus::block_on(
        zbus::connection::Builder::session()
            .serve_at(PATH, fake)
            .name(NAME)
            .build(),
    )
    .unwrap();
    (conn, rx)
}

fn emit(conn: &Connection, f: impl FnOnce(&SignalEmitter<'_>) -> zbus::Result<()>) {
    let iface = zbus::block_on(conn.object_server().interface::<_, Fake>(PATH)).unwrap();
    f(iface.signal_emitter()).unwrap();
}

fn run_child(test: &str) {
    run_child_from(&std::env::current_exe().expect("test binary"), test);
}

fn run_child_from(exe: &std::path::Path, test: &str) {
    let Ok(mut daemon) = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        eprintln!("dbus-daemon not installed: {test} skipped");
        return;
    };
    let mut address = String::new();
    let stdout = daemon.stdout.take().expect("piped stdout");
    BufReader::new(stdout)
        .read_line(&mut address)
        .expect("bus address");
    let status = Command::new(exe)
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .env("DBUS_SESSION_BUS_ADDRESS", address.trim())
        .env_remove("FLATPAK_ID")
        .status()
        .expect("run child");
    let _ = daemon.kill();
    let _ = daemon.wait();
    assert!(status.success(), "child failed: {status}");
}

struct Setup {
    host: DesktopNotifications,
    client: NotificationsClient,
    responses: NotificationResponseStream,
    _rt: Arc<Runtime>,
    dir: std::path::PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _cleanup = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup(options: LinuxOptions) -> Setup {
    setup_with(options, None)
}

fn setup_with(options: LinuxOptions, sounds: Option<&std::path::Path>) -> Setup {
    let dir = std::env::temp_dir().join(format!("istmo-notif-linux-{}", std::process::id()));
    let host = DesktopNotifications::builder(options.start())
        .without_store()
        .with_sound_dir(sounds)
        .images_in(dir.join("images"))
        .build();
    let rt = Runtime::mock()
        .host(NotificationsHost::new(host.clone()))
        .runtime;
    host.attach(&rt);
    let client = NotificationsClient::from_runtime(&rt).unwrap();
    let responses = NotificationResponses::from_runtime(&rt).unwrap().stream();
    Setup {
        host,
        client,
        responses,
        _rt: rt,
        dir,
    }
}

fn next_call(calls: &flume::Receiver<Call>) -> Call {
    calls.recv_timeout(TIMEOUT).expect("a call to the server")
}

fn next_response(stream: &NotificationResponseStream) -> istmo_notifications::NotificationResponse {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(response) = stream.try_recv() {
            return response.unwrap();
        }
        assert!(Instant::now() < deadline, "no response");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn next_dismissal(events: &flume::Receiver<NotificationEvent>) -> Dismissal {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let NotificationEvent::Dismissed(dismissal) =
            events.recv_timeout(left).expect("a dismissal")
        {
            return dismissal;
        }
    }
}

fn int(hints: &HashMap<String, OwnedVariant>, key: &str) -> Option<i64> {
    let value = hints.get(key)?;
    u8::try_from(value)
        .map(i64::from)
        .or_else(|_| i32::try_from(value).map(i64::from))
        .ok()
}

fn text(hints: &HashMap<String, OwnedVariant>, key: &str) -> Option<String> {
    hints
        .get(key)
        .and_then(|v| String::try_from(v.clone()).ok())
}

fn boolean(hints: &HashMap<String, OwnedVariant>, key: &str) -> Option<bool> {
    hints.get(key).and_then(|v| bool::try_from(v).ok())
}

fn id(value: &str) -> NotificationId {
    NotificationId::try_from(value).unwrap()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario against one server, step by step"
)]
fn fdo_backend_against_a_fake_server() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("fdo_backend_against_a_fake_server");
    }
    let (server, calls) = fake_server(
        "mako",
        &[
            "actions",
            "body",
            "body-markup",
            "inline-reply",
            "persistence",
        ],
    );
    let s = setup(
        LinuxOptions::new()
            .with_app_id("dev.istmo.notif_test")
            .with_app_name("Notif test")
            .with_route(LinuxRoute::Server),
    );
    let events = s.host.events();

    // Capabilities follow the server.
    let caps = pollster::block_on(s.client.capabilities()).unwrap();
    assert_eq!(caps.backend, "fdo:mako 1.9");
    assert_eq!(caps.support(Feature::ProgressBar), Support::Native);
    assert_eq!(caps.support(Feature::InlineReply), Support::Native);
    assert_eq!(caps.support(Feature::Actions), Support::Native);

    // Show: summary, escaped body with the progress label, actions with
    // the reply field, hints.
    let mut n =
        Notification::new("dl", "Report")
            .unwrap()
            .with_body("a <b> & c")
            .with_progress(Progress::fraction(0.5).with_label("Downloading"))
            .with_sound(Sound::Silent)
            .with_action(Action::reply("reply", "Reply").unwrap().with_reply_options(
                ReplyOptions {
                    placeholder: Some("Say something".to_owned()),
                    submit_title: Some("Send".to_owned()),
                    suggestions: Vec::new(),
                },
            ))
            .with_action(Action::button("pause", "Pause").unwrap());
    n.interruption = Some(Interruption::Urgent);
    pollster::block_on(s.client.show_checked(n)).unwrap();
    let Call::Notify {
        replaces,
        app,
        summary,
        body,
        actions,
        hints,
        expire,
    } = next_call(&calls)
    else {
        panic!("expected Notify");
    };
    assert_eq!(replaces, 0);
    assert_eq!(app, "Notif test");
    assert_eq!(summary, "Report");
    assert_eq!(body, "a &lt;b&gt; &amp; c\nDownloading");
    assert_eq!(
        actions,
        ["default", "", "inline-reply", "Reply", "pause", "Pause"]
    );
    assert_eq!(int(&hints, "urgency"), Some(2));
    assert_eq!(int(&hints, "value"), Some(50));
    assert_eq!(boolean(&hints, "suppress-sound"), Some(true));
    assert_eq!(
        text(&hints, "desktop-entry").as_deref(),
        Some("dev.istmo.notif_test")
    );
    assert_eq!(
        text(&hints, "x-kde-reply-placeholder-text").as_deref(),
        Some("Say something")
    );
    assert_eq!(
        text(&hints, "x-kde-reply-submit-button-text").as_deref(),
        Some("Send")
    );
    assert_eq!(expire, -1);

    // A progress update replaces in place, silently.
    pollster::block_on(
        s.client
            .set_progress(id("dl"), Some(Progress::fraction(0.75))),
    )
    .unwrap();
    let Call::Notify {
        replaces, hints, ..
    } = next_call(&calls)
    else {
        panic!("expected Notify");
    };
    assert_eq!(replaces, 1);
    assert_eq!(int(&hints, "value"), Some(75));
    assert_eq!(boolean(&hints, "suppress-sound"), Some(true));

    // A button, with its activation token.
    emit(&server, |e| {
        zbus::block_on(Fake::activation_token(e, 1, "token-1"))?;
        zbus::block_on(Fake::action_invoked(e, 1, "pause"))
    });
    let response = next_response(&s.responses);
    assert_eq!(response.id, id("dl"));
    assert_eq!(response.kind(), Response::Action("pause"));
    assert_eq!(take_activation_token().as_deref(), Some("token-1"));

    // The inline reply.
    emit(&server, |e| {
        zbus::block_on(Fake::notification_replied(e, 1, "on my way"))
    });
    let response = next_response(&s.responses);
    assert_eq!(response.kind(), Response::Reply("on my way"));

    // The default action is the notification itself.
    emit(&server, |e| {
        zbus::block_on(Fake::action_invoked(e, 1, "default"))
    });
    assert_eq!(next_response(&s.responses).kind(), Response::Open);

    // The close after an action is no user dismissal.
    emit(&server, |e| {
        zbus::block_on(Fake::notification_closed(e, 1, 2))
    });
    assert_eq!(
        next_dismissal(&events),
        Dismissal {
            id: id("dl"),
            reason: DismissReason::Other
        }
    );

    // A second notification: dismissed by the user, then one that times out.
    pollster::block_on(s.client.show_checked(Notification::new("b", "B").unwrap())).unwrap();
    let Call::Notify { replaces: 0, .. } = next_call(&calls) else {
        panic!("expected a new Notify");
    };
    emit(&server, |e| {
        zbus::block_on(Fake::notification_closed(e, 2, 2))
    });
    assert_eq!(next_dismissal(&events).reason, DismissReason::User);
    pollster::block_on(
        s.client.show_checked(
            Notification::new("c", "C")
                .unwrap()
                .with_timeout(Duration::from_secs(4)),
        ),
    )
    .unwrap();
    let Call::Notify { expire, hints, .. } = next_call(&calls) else {
        panic!("expected Notify");
    };
    assert_eq!(expire, 4000);
    assert_eq!(boolean(&hints, "transient"), Some(true));
    emit(&server, |e| {
        zbus::block_on(Fake::notification_closed(e, 3, 1))
    });
    assert_eq!(next_dismissal(&events).reason, DismissReason::Timeout);

    // Cancel closes it on the server.
    pollster::block_on(s.client.show_checked(Notification::new("d", "D").unwrap())).unwrap();
    let _notify = next_call(&calls);
    pollster::block_on(s.client.cancel(id("d"))).unwrap();
    assert!(matches!(next_call(&calls), Call::Close(4)));

    // Signals from anyone but the server are ignored.
    pollster::block_on(s.client.show_checked(Notification::new("e", "E").unwrap())).unwrap();
    let _notify = next_call(&calls);
    let (spoof, _spoof_calls) = {
        let (tx, rx) = flume::unbounded();
        let conn = zbus::block_on(
            zbus::connection::Builder::session()
                .serve_at(
                    PATH,
                    Fake {
                        name: "spoof",
                        caps: Vec::new(),
                        next: Mutex::new(0),
                        calls: tx,
                    },
                )
                .build(),
        )
        .unwrap();
        (conn, rx)
    };
    emit(&spoof, |e| {
        zbus::block_on(Fake::action_invoked(e, 5, "default"))
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(s.responses.try_recv().is_none(), "spoofed signal accepted");

    // The server restarts with other capabilities: what it showed is
    // gone, the new capabilities are read.
    drop(server);
    assert_eq!(
        next_dismissal(&events),
        Dismissal {
            id: id("e"),
            reason: DismissReason::Other
        }
    );
    // The host reads the info again once the backend sees the new owner
    // (a bus signal, then a queued report). Until then the old server's
    // info may still be cached, so wait for the new one by value.
    let (_server, calls) = fake_server("Plain", &["body"]);
    let deadline = Instant::now() + TIMEOUT;
    let caps = loop {
        s.host.settle();
        let caps = pollster::block_on(s.client.capabilities()).unwrap();
        if caps.backend == "fdo:Plain 1.9" {
            break caps;
        }
        assert!(
            Instant::now() < deadline,
            "info not read again: {}",
            caps.backend
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(caps.support(Feature::InlineReply), Support::Unsupported);
    assert_eq!(caps.support(Feature::Actions), Support::Unsupported);
    // No `value` support: progress is text; no actions.
    pollster::block_on(
        s.client.show_checked(
            Notification::new("f", "F")
                .unwrap()
                .with_progress(Progress::fraction(0.25)),
        ),
    )
    .unwrap();
    let Call::Notify {
        body,
        actions,
        hints,
        ..
    } = next_call(&calls)
    else {
        panic!("expected Notify");
    };
    assert_eq!(body, "25%");
    assert_eq!(actions, Vec::<String>::new());
    assert_eq!(int(&hints, "value"), None);
}

/// A fake `org.kde.JobViewServer`: hands out view paths.
struct FakeJobs {
    next: Mutex<u32>,
    views: flume::Sender<String>,
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the D-Bus method shape of JobViewServerV2"
)]
#[interface(name = "org.kde.JobViewServerV2")]
impl FakeJobs {
    #[zbus(name = "requestView")]
    fn request_view(
        &self,
        desktop_entry: String,
        capabilities: i32,
        hints: HashMap<String, OwnedVariant>,
    ) -> zbus::OwnedObjectPath {
        drop((desktop_entry, capabilities, hints));
        let number = {
            let mut next = self.next.lock().unwrap();
            *next += 1;
            *next
        };
        let path = format!("/JobView/{number}");

        let _sent = self.views.send(path.clone());
        zbus::OwnedObjectPath::try_from(path).unwrap()
    }
}

fn fake_jobs() -> (Connection, flume::Receiver<String>) {
    let (tx, rx) = flume::unbounded();
    let conn = zbus::block_on(
        zbus::connection::Builder::session()
            .serve_at(
                "/JobViewServer",
                FakeJobs {
                    next: Mutex::new(0),
                    views: tx,
                },
            )
            .name("org.kde.JobViewServer")
            .build(),
    )
    .unwrap();
    (conn, rx)
}

fn cancel_requested(conn: &Connection, path: &str) {
    zbus::block_on(conn.emit_signal(
        None::<&str>,
        path,
        "org.kde.JobViewV3",
        "cancelRequested",
        &(),
    ))
    .unwrap();
}

#[test]
fn kde_job_views_follow_their_server() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("kde_job_views_follow_their_server");
    }
    let (_server, _calls) = fake_server("Plasma", &["actions", "body"]);
    let (jobs, views) = fake_jobs();
    let s = setup(
        LinuxOptions::new()
            .with_app_id("dev.istmo.notif_test")
            .with_route(LinuxRoute::Server),
    );
    let events = s.host.events();
    let progress = |name: &str| {
        Notification::new(name, "Copying")
            .unwrap()
            .with_progress(Progress::fraction(0.5))
    };
    pollster::block_on(s.client.show_checked(progress("j1"))).unwrap();
    let view = views.recv_timeout(TIMEOUT).expect("a job view");
    // A cancel from anyone but the job server is ignored.
    let spoofer = zbus::block_on(Connection::session()).unwrap();
    cancel_requested(&spoofer, &view);
    std::thread::sleep(Duration::from_millis(300));
    s.host.settle();
    assert!(
        !events
            .try_iter()
            .any(|e| matches!(e, NotificationEvent::Dismissed(_))),
        "a spoofed cancel ended the job"
    );
    cancel_requested(&jobs, &view);
    let dismissal = next_dismissal(&events);
    assert_eq!(dismissal.id, id("j1"));
    assert_eq!(dismissal.reason, DismissReason::User);

    // The job server goes away: its views are gone, the host hears so.
    pollster::block_on(s.client.show_checked(progress("j2"))).unwrap();
    let _second = views.recv_timeout(TIMEOUT).expect("a second job view");
    drop(jobs);
    let dismissal = next_dismissal(&events);
    assert_eq!(dismissal.id, id("j2"));
    assert_eq!(dismissal.reason, DismissReason::Other);
}

/// A valid 1x1 PNG: the real portal validates icons.
const ONE_PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0x60, 0xf8, 0x5f,
    0x0f, 0x00, 0x02, 0x87, 0x01, 0x80, 0xeb, 0x47, 0xba, 0x92, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn live_session_smoke() {
    // `1`: the automatic route; `portal`: the notification portal.
    let route = match std::env::var("ISTMO_NOTIF_TEST_LIVE").as_deref() {
        Ok("portal") => LinuxRoute::Portal,
        Ok(_) => LinuxRoute::Auto,
        Err(_) => return,
    };
    // `ISTMO_NOTIF_TEST_SOUNDS`: a directory holding `message-new-instant.oga`
    // (e.g. the freedesktop sound theme's `stereo/`), played as a bundled
    // sound (portal: a sealed memfd).
    let sounds = std::env::var_os("ISTMO_NOTIF_TEST_SOUNDS").map(std::path::PathBuf::from);
    let s = setup_with(
        LinuxOptions::new()
            .with_app_id("dev.istmo.notif_live")
            .with_route(route),
        sounds.as_deref(),
    );
    let caps = pollster::block_on(s.client.capabilities()).unwrap();
    eprintln!("live backend: {} {:?}", caps.backend, caps.features);
    let n = Notification::new("live", "istmo notifications")
        .unwrap()
        .with_body("Linux backend smoke test")
        .with_progress(Progress::fraction(0.1).with_label("Working"))
        .with_icon(NotificationImage::png(ONE_PIXEL_PNG.to_vec()))
        .with_sound(Sound::Named("message-new-instant".into()))
        .with_action(Action::button("ok", "OK").unwrap());
    pollster::block_on(s.client.show_checked(n)).unwrap();
    for step in 2..=9_u8 {
        std::thread::sleep(Duration::from_millis(300));
        pollster::block_on(
            s.client
                .set_progress(id("live"), Some(Progress::fraction(f32::from(step) / 10.0))),
        )
        .unwrap();
    }
    std::thread::sleep(Duration::from_secs(1));
    pollster::block_on(s.client.cancel(id("live"))).unwrap();
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

type Dict = HashMap<String, OwnedVariant>;

struct FakePortal {
    version: u32,
    calls: flume::Sender<(String, Option<Dict>)>,
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    clippy::used_underscore_binding,
    clippy::missing_const_for_fn,
    reason = "the D-Bus method shapes of the portal"
)]
#[interface(name = "org.freedesktop.portal.Notification")]
impl FakePortal {
    fn add_notification(&self, id: String, notification: Dict) {
        let _sent = self.calls.send((id, Some(notification)));
    }

    fn remove_notification(&self, id: String) {
        let _sent = self.calls.send((id, None));
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        self.version
    }

    #[zbus(property, name = "SupportedOptions")]
    fn supported_options(&self) -> Dict {
        let list = |items: &[&str]| {
            OwnedVariant::try_from(Variant::from(
                items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            ))
            .unwrap()
        };
        HashMap::from([
            (
                "category".to_owned(),
                list(&["im.received", "call.incoming"]),
            ),
            ("button-purpose".to_owned(), list(&["im.reply-with-text"])),
        ])
    }

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: &str,
        action: &str,
        parameter: Vec<OwnedVariant>,
    ) -> zbus::Result<()>;
}

fn dict_of(value: &OwnedVariant) -> Dict {
    Dict::try_from(value.try_clone().unwrap()).unwrap()
}

#[test]
fn portal_backend_against_a_fake_portal() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("portal_backend_against_a_fake_portal");
    }
    let (portal, calls) = fake_portal(2);
    let app_id = "dev.istmo.portal_test";
    let s = setup(
        LinuxOptions::new()
            .with_app_id(app_id)
            .with_route(LinuxRoute::Portal),
    );
    let caps = pollster::block_on(s.client.capabilities()).unwrap();
    assert_eq!(caps.backend, "portal:2");
    assert_eq!(caps.support(Feature::InlineReply), Support::Native);
    assert_eq!(caps.support(Feature::TapWhenClosed), Support::Native);

    let n = Notification::new("chat", "Ana")
        .unwrap()
        .with_body("Lunch?")
        .with_user_data("thread=7")
        .with_action(Action::reply("reply", "Reply").unwrap())
        .with_action(Action::button("later", "Later").unwrap());
    pollster::block_on(s.client.show_checked(n)).unwrap();
    let (id_sent, dict) = calls.recv_timeout(TIMEOUT).unwrap();
    let dict = dict.expect("AddNotification");
    assert_eq!(id_sent, "chat");
    assert_eq!(
        String::try_from(dict["title"].try_clone().unwrap()).unwrap(),
        "Ana"
    );
    assert_eq!(
        String::try_from(dict["default-action"].try_clone().unwrap()).unwrap(),
        "app.istmo-notification"
    );
    assert_eq!(
        String::try_from(dict["category"].try_clone().unwrap()).unwrap(),
        "im.received"
    );
    let buttons = Vec::<Dict>::try_from(dict["buttons"].try_clone().unwrap()).expect("buttons");
    assert_eq!(buttons.len(), 2);
    assert_eq!(
        String::try_from(buttons[0]["purpose"].try_clone().unwrap()).unwrap(),
        "im.reply-with-text"
    );
    assert!(!buttons[1].contains_key("purpose"));
    let target = buttons[0]["target"].try_clone().unwrap();
    assert_eq!(
        String::try_from(dict_of(&target)["istmo-user-data"].try_clone().unwrap()).unwrap(),
        "thread=7"
    );

    // An exported action: the portal calls ActivateAction on the app id.
    let observer = zbus::block_on(Connection::session()).unwrap();
    let platform: HashMap<&str, Variant<'_>> =
        HashMap::from([("activation-token", Variant::from("tok-2"))]);
    zbus::block_on(observer.call_method(
        Some(app_id),
        "/dev/istmo/portal_test",
        Some("org.freedesktop.Application"),
        "ActivateAction",
        &(
            "istmo-notification",
            vec![target, OwnedVariant::from(zbus::Str::from("see you"))],
            platform,
        ),
    ))
    .unwrap();
    let response = next_response(&s.responses);
    assert_eq!(response.kind(), Response::Reply("see you"));
    assert_eq!(response.user_data.as_deref(), Some("thread=7"));
    assert!(!response.launched_app);
    assert_eq!(take_activation_token().as_deref(), Some("tok-2"));

    // A non-exported activation (signal): the default action.
    let default_target = dict["default-action-target"].try_clone().unwrap();
    let iface = zbus::block_on(
        portal
            .object_server()
            .interface::<_, FakePortal>(PORTAL_PATH),
    )
    .unwrap();
    zbus::block_on(FakePortal::action_invoked(
        iface.signal_emitter(),
        "chat",
        "istmo-notification",
        vec![default_target],
    ))
    .unwrap();
    assert_eq!(next_response(&s.responses).kind(), Response::Open);

    pollster::block_on(s.client.cancel(id("chat"))).unwrap();
    assert_eq!(
        calls.recv_timeout(TIMEOUT).unwrap(),
        ("chat".to_owned(), None)
    );
}

type PortalCalls = flume::Receiver<(String, Option<Dict>)>;

fn fake_portal(version: u32) -> (Connection, PortalCalls) {
    let (tx, calls) = flume::unbounded();
    let portal = zbus::block_on(
        zbus::connection::Builder::session()
            .serve_at(PORTAL_PATH, FakePortal { version, calls: tx })
            .name(PORTAL)
            .build(),
    )
    .unwrap();
    (portal, calls)
}

fn added(calls: &PortalCalls, id: &str) -> Dict {
    let (sent, dict) = calls.recv_timeout(TIMEOUT).expect("a call to the portal");
    assert_eq!(sent, id);
    dict.expect("AddNotification")
}

/// A serialized `(sv)` portal value: its kind and the value inside its
/// variant.
fn serialized(value: &OwnedVariant) -> (String, OwnedVariant) {
    let (kind, inner) =
        <(String, OwnedVariant)>::try_from(value.try_clone().unwrap()).expect("an (sv) value");
    let Variant::Variant(inner) = &*inner else {
        panic!("the second field is not a variant: {inner:?}");
    };
    (kind, OwnedVariant::try_from(&**inner).unwrap())
}

/// The bytes behind a `file-descriptor` value, after checking the fd is a
/// sealed memfd the portal can trust.
fn sealed_bytes(value: &OwnedVariant) -> Vec<u8> {
    use std::io::Read;
    use std::os::fd::AsFd;

    let Variant::Fd(fd) = &**value else {
        panic!("not an fd: {value:?}");
    };
    let fd = fd.as_fd().try_clone_to_owned().unwrap();
    let seals = rustix::fs::fcntl_get_seals(&fd).expect("a sealable fd (memfd)");
    let needed =
        rustix::fs::SealFlags::WRITE | rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW;
    assert!(seals.contains(needed), "seals {seals:?}");
    // What xdg-desktop-portal does next: re-add the seals (EPERM under
    // F_SEAL_SEAL).
    rustix::fs::fcntl_add_seals(&fd, needed).expect("the portal can re-add the seals");
    let mut bytes = Vec::new();
    std::fs::File::from(fd).read_to_end(&mut bytes).unwrap();
    bytes
}

fn text_of(value: &OwnedVariant) -> String {
    String::try_from(value.try_clone().unwrap()).unwrap()
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n istmo test icon";

#[test]
fn portal_v2_sends_sealed_memfds() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("portal_v2_sends_sealed_memfds");
    }
    let (_portal, calls) = fake_portal(2);
    let sounds = std::env::temp_dir().join(format!("istmo-notif-sounds-{}", std::process::id()));
    std::fs::create_dir_all(&sounds).unwrap();
    std::fs::write(sounds.join("ding.ogg"), b"OggS istmo test sound").unwrap();
    let s = setup_with(
        LinuxOptions::new()
            .with_app_id("dev.istmo.portal_fd")
            .with_route(LinuxRoute::Portal),
        Some(&sounds),
    );

    // A bundled sound and an icon from bytes: both as sealed memfds.
    let n = Notification::new("fd", "Ana")
        .unwrap()
        .with_icon(NotificationImage::png(PNG.to_vec()))
        .with_sound(Sound::Named("ding".into()));
    pollster::block_on(s.client.show_checked(n)).unwrap();
    let dict = added(&calls, "fd");
    let (kind, icon) = serialized(&dict["icon"]);
    assert_eq!(kind, "file-descriptor");
    assert_eq!(sealed_bytes(&icon), PNG);
    let (kind, sound) = serialized(&dict["sound"]);
    assert_eq!(kind, "file-descriptor");
    assert_eq!(sealed_bytes(&sound), b"OggS istmo test sound");

    // A theme icon name stays themed; a sound name without a bundled
    // file plays the default sound (the portal has no sound names).
    let n = Notification::new("named", "Ana")
        .unwrap()
        .with_icon(NotificationImage::Named("mail-unread".into()))
        .with_sound(Sound::Named("message-new-instant".into()));
    pollster::block_on(s.client.show_checked(n)).unwrap();
    let dict = added(&calls, "named");
    let (kind, icon) = serialized(&dict["icon"]);
    assert_eq!(kind, "themed");
    assert_eq!(
        Vec::<String>::try_from(icon).unwrap(),
        vec!["mail-unread".to_owned()]
    );
    assert_eq!(text_of(&dict["sound"]), "default");

    let n = Notification::new("quiet", "Ana")
        .unwrap()
        .with_sound(Sound::Silent);
    pollster::block_on(s.client.show_checked(n)).unwrap();
    assert_eq!(text_of(&added(&calls, "quiet")["sound"]), "silent");
    drop(s);
    let _cleanup = std::fs::remove_dir_all(&sounds);
}

#[test]
fn portal_v1_sends_icon_bytes() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("portal_v1_sends_icon_bytes");
    }
    let (_portal, calls) = fake_portal(1);
    let s = setup(
        LinuxOptions::new()
            .with_app_id("dev.istmo.portal_v1")
            .with_route(LinuxRoute::Portal),
    );
    assert_eq!(
        pollster::block_on(s.client.capabilities()).unwrap().backend,
        "portal:1"
    );
    let n = Notification::new("v1", "Ana")
        .unwrap()
        .with_icon(NotificationImage::png(PNG.to_vec()))
        .with_sound(Sound::Default);
    pollster::block_on(s.client.show_checked(n)).unwrap();
    let dict = added(&calls, "v1");
    let (kind, icon) = serialized(&dict["icon"]);
    assert_eq!(kind, "bytes");
    assert_eq!(Vec::<u8>::try_from(icon).unwrap(), PNG);
    // `sound` is a v2 option.
    assert!(!dict.contains_key("sound"));
}

/// nixpkgs' `wrapProgram` runs `bin/acme` from `bin/.acme-wrapped`.
#[test]
fn a_wrapped_program_notifies_by_its_own_name() {
    const TEST: &str = "a_wrapped_program_notifies_by_its_own_name";
    if std::env::var_os(CHILD).is_none() {
        let dir = std::env::temp_dir().join(format!("istmo-notif-wrapped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(".acme-wrapped");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        run_child_from(&exe, TEST);
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    }
    let (_server, calls) = fake_server("mako", &["body"]);
    let s = setup(LinuxOptions::new().with_route(LinuxRoute::Server));
    pollster::block_on(s.client.show(Notification::new("hello", "Hello").unwrap())).unwrap();
    let Call::Notify { app, hints, .. } = next_call(&calls) else {
        panic!("not a notification");
    };
    assert_eq!(app, "acme");
    assert_eq!(text(&hints, "desktop-entry").as_deref(), Some("acme"));
}

/// What an app offers under its own id, next to its notifications.
struct Greeter;

#[allow(
    clippy::unused_self,
    clippy::missing_const_for_fn,
    reason = "the D-Bus method shape"
)]
#[interface(name = "dev.istmo.Greeter")]
impl Greeter {
    fn greet(&self) -> &'static str {
        "hello"
    }
}

const SHARED_ID: &str = "dev.istmo.shared-test";
const SHARED_PATH: &str = "/dev/istmo/shared_test";

/// The connection of an app that serves [`Greeter`] and leaves its name to
/// the backend.
fn app_connection() -> Connection {
    zbus::block_on(
        zbus::connection::Builder::session()
            .serve_at(SHARED_PATH, Greeter)
            .build(),
    )
    .unwrap()
}

/// What another program gets when it calls the app by its name.
fn greeting() -> zbus::Result<String> {
    zbus::block_on(async {
        Connection::session()
            .await?
            .call_method(
                Some(SHARED_ID),
                SHARED_PATH,
                Some("dev.istmo.Greeter"),
                "Greet",
                &(),
            )
            .await?
            .body()
            .deserialize()
    })
}

fn owner_of(name: &str) -> Option<String> {
    zbus::block_on(async {
        let conn = Connection::session().await.unwrap();
        let bus = zbus::fdo::DBusProxy::new(&conn).await.unwrap();
        bus.get_name_owner(name.try_into().unwrap())
            .await
            .ok()
            .map(|owner| owner.to_string())
    })
}

#[test]
fn the_app_and_the_portal_reach_one_name() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("the_app_and_the_portal_reach_one_name");
    }
    let (_portal, calls) = fake_portal(2);
    let conn = app_connection();
    let own = conn.unique_name().unwrap().to_string();
    let s = setup(
        LinuxOptions::new()
            .with_app_id(SHARED_ID)
            .with_route(LinuxRoute::Portal)
            .with_connection(conn),
    );
    assert_eq!(owner_of(SHARED_ID), Some(own));
    assert_eq!(greeting().unwrap(), "hello");

    // Taps still reach the app when it is closed: the action is exported.
    let caps = pollster::block_on(s.client.capabilities()).unwrap();
    assert_eq!(caps.support(Feature::TapWhenClosed), Support::Native);
    pollster::block_on(
        s.client
            .show_checked(Notification::new("chat", "Ana").unwrap()),
    )
    .unwrap();
    let dict = added(&calls, "chat");
    assert_eq!(text_of(&dict["default-action"]), "app.istmo-notification");
    let target = dict["default-action-target"].try_clone().unwrap();
    zbus::block_on(async {
        Connection::session()
            .await
            .unwrap()
            .call_method(
                Some(SHARED_ID),
                SHARED_PATH,
                Some("org.freedesktop.Application"),
                "ActivateAction",
                &("istmo-notification", vec![target], Dict::new()),
            )
            .await
            .unwrap();
    });
    assert_eq!(next_response(&s.responses).kind(), Response::Open);
    assert_eq!(greeting().unwrap(), "hello");
}

#[test]
fn an_app_that_took_its_name_first_keeps_exported_actions() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("an_app_that_took_its_name_first_keeps_exported_actions");
    }
    let (_portal, _calls) = fake_portal(2);
    let conn = app_connection();
    zbus::block_on(conn.request_name(SHARED_ID)).unwrap();
    let s = setup(
        LinuxOptions::new()
            .with_app_id(SHARED_ID)
            .with_route(LinuxRoute::Portal)
            .with_connection(conn),
    );
    let caps = pollster::block_on(s.client.capabilities()).unwrap();
    assert_eq!(caps.support(Feature::TapWhenClosed), Support::Native);
    assert_eq!(greeting().unwrap(), "hello");
}

#[test]
fn a_name_of_another_program_leaves_plain_actions() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("a_name_of_another_program_leaves_plain_actions");
    }
    let (_portal, calls) = fake_portal(2);
    let other = zbus::block_on(Connection::session()).unwrap();
    zbus::block_on(other.request_name(SHARED_ID)).unwrap();
    let s = setup(
        LinuxOptions::new()
            .with_app_id(SHARED_ID)
            .with_route(LinuxRoute::Portal)
            .with_connection(app_connection()),
    );
    pollster::block_on(
        s.client
            .show_checked(Notification::new("chat", "Ana").unwrap()),
    )
    .unwrap();
    let dict = added(&calls, "chat");
    assert_eq!(text_of(&dict["default-action"]), "istmo-notification");
    assert_eq!(
        owner_of(SHARED_ID).as_deref(),
        other.unique_name().map(|n| n.as_str())
    );
}

#[test]
fn the_server_route_takes_the_name_of_a_given_connection() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("the_server_route_takes_the_name_of_a_given_connection");
    }
    let (server, calls) = fake_server("mako", &["body", "actions"]);
    let s = setup(
        LinuxOptions::new()
            .with_app_id(SHARED_ID)
            .with_connection(app_connection()),
    );
    assert_eq!(greeting().unwrap(), "hello");
    pollster::block_on(
        s.client
            .show_checked(Notification::new("chat", "Ana").unwrap()),
    )
    .unwrap();
    assert!(matches!(next_call(&calls), Call::Notify { .. }));
    emit(&server, |e| {
        zbus::block_on(Fake::action_invoked(e, 1, "default"))
    });
    assert_eq!(next_response(&s.responses).kind(), Response::Open);
}

/// `zbus::block_on` panics inside another one, and inside a Tokio task in a
/// build with that feature: the backend must not depend on where it is
/// called from.
#[test]
fn notifications_show_from_inside_a_runtime() {
    if std::env::var_os(CHILD).is_none() {
        return run_child("notifications_show_from_inside_a_runtime");
    }
    let (_server, calls) = fake_server("mako", &["body"]);
    let s = setup(LinuxOptions::new().with_route(LinuxRoute::Server));
    zbus::block_on(async {
        s.client
            .show_checked(Notification::new("chat", "Ana").unwrap())
            .await
    })
    .unwrap();
    assert!(matches!(next_call(&calls), Call::Notify { .. }));
}
