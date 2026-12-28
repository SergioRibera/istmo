//! The actions of an app on a private session bus, with the test in the place
//! of the broker, of the person and of the command line.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek};
use std::os::fd::OwnedFd as StdFd;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use futures_lite::StreamExt;
use istmo_app_actions::serde_json::{Value, json};
use istmo_app_actions::{
    About, Access, ActionContext, ActionError, ActionFile, ActionValue, Answer, AppActions,
    Arguments, Asker, BoxFuture, DynamicAction, DynamicActions, Effect, Offer, Outcome, Question,
    Reply, ServeError, app_actions,
};
use istmo_plugins::{EndpointName, LocalEndpoint};
use zbus::{Array, Connection, Fd, OwnedVariant, Signature, Structure, Variant, interface, proxy};
use zbus_xml::Node;

const APP: &str = "org.example.my-notes";
const PATH: &str = "/org/example/my_notes";
const BROKER: &str = "io.github.app_actions.Broker";
const BROKER_PATH: &str = "/io/github/app_actions/Broker";
const PATIENCE: Duration = Duration::from_secs(20);

const MANIFEST: &str = r#"{"version": 0, "dynamic": true, "actions": [
    {"id": "read-note", "title": "Read", "description": "Reads.", "effect": "read"},
    {"id": "join", "title": "Join", "description": "Joins.", "effect": "change"},
    {"id": "wait", "title": "Wait", "description": "Waits.", "effect": "read"},
    {"id": "erase", "title": "Erase", "description": "Erases."}]}"#;

#[derive(ActionValue)]
struct ReadNote {
    note: String,
    part: Option<Part>,
}

#[derive(Debug, ActionValue, PartialEq)]
enum Part {
    Title,
    WholeText,
}

#[derive(ActionValue)]
struct Join {
    files: Vec<ActionFile>,
}

#[derive(ActionValue)]
struct Text {
    text: String,
    client: String,
}

#[derive(ActionValue)]
struct Joined {
    result: ActionFile,
}

#[app_actions]
trait NoteActions {
    /// Reads.
    #[action(title = "Read", title(es = "Leer"), effect = "read")]
    async fn read_note(&self, input: ReadNote, context: ActionContext)
    -> Result<Text, ActionError>;

    /// Joins.
    #[action(title = "Join", effect = "change")]
    async fn join(&self, input: Join) -> Result<Reply<Joined>, ActionError>;

    /// Waits.
    #[action(title = "Wait", effect = "read")]
    async fn wait(&self, context: ActionContext) -> Result<(), ActionError>;

    /// Erases.
    #[action(title = "Erase")]
    async fn erase(&self) -> Result<String, ActionError>;
}

struct Notes;

fn offer(resource: &str, access: Access) -> Offer {
    Offer {
        resource: resource.to_owned(),
        access,
        title: format!("Title of {resource}"),
    }
}

impl NoteActions for Notes {
    async fn read_note(
        &self,
        input: ReadNote,
        context: ActionContext,
    ) -> Result<Text, ActionError> {
        if input.part == Some(Part::Title) {
            return Err(ActionError::NotFound("it has no title".to_owned()));
        }
        let resource = context
            .request_access(&[offer(&input.note, Access::Read), offer("all", Access::Read)])
            .await?;
        context
            .grant_created("copy".to_owned(), Access::Change)
            .await?;
        // Nothing is kept for a client that may be any program.
        assert_eq!(
            context.grants().await?.allow("copy", Access::Read),
            !context.client().id.starts_with("unverified:")
        );
        Ok(Text {
            text: resource,
            client: context.client().id.clone(),
        })
    }

    async fn join(&self, input: Join) -> Result<Reply<Joined>, ActionError> {
        let mut all = Vec::new();
        for mut file in input.files {
            all.extend(
                file.read(1 << 20)
                    .map_err(|e| ActionError::Failed(e.to_string()))?,
            );
        }
        let result = ActionFile::from_bytes("all.txt", "text/plain", &all)
            .map_err(|error| ActionError::Failed(error.to_string()))?;
        Ok(Reply::from(Joined { result }).with_text("Joined."))
    }

    async fn wait(&self, context: ActionContext) -> Result<(), ActionError> {
        context.progress(0.5, "waiting");
        context.cancel().cancelled().await;
        context.check()
    }

    async fn erase(&self) -> Result<String, ActionError> {
        Ok("Erased.".to_owned())
    }
}

struct Plugin;

impl DynamicActions for Plugin {
    fn list(&self) -> Vec<DynamicAction> {
        vec![DynamicAction {
            id: "echo".to_owned(),
            title: "Echo".to_owned(),
            description: "Repeats.".to_owned(),
            effect: Effect::Read,
            input: json!({"type": "object", "properties": {"say": {"type": "string"}}}),
        }]
    }

    fn run<'a>(
        &'a self,
        _action: &'a str,
        arguments: Arguments,
        _context: ActionContext,
    ) -> BoxFuture<'a, Result<Outcome, ActionError>> {
        Box::pin(async move {
            Ok(Outcome {
                data: Some(arguments.json().clone()),
                ..Outcome::default()
            })
        })
    }
}

/// Answers what the test put in it and keeps what it was asked.
#[derive(Clone, Default)]
struct Person(Arc<Mutex<(Vec<Question>, Vec<Answer>)>>);

impl Asker for Person {
    fn ask(&self, question: Question) -> BoxFuture<'_, Answer> {
        let mut person = self.0.lock().unwrap();
        person.0.push(question);
        let answer = person.1.pop().unwrap_or(Answer::No);
        drop(person);
        Box::pin(async move { answer })
    }
}

impl Person {
    fn will_say(&self, answer: Answer) {
        self.0.lock().unwrap().1.push(answer);
    }

    fn was_asked(&self) -> Vec<Question> {
        std::mem::take(&mut self.0.lock().unwrap().0)
    }
}

/// A broker that grants the last offer. An old one knows nothing of access.
#[derive(Default)]
struct Broker(Mutex<Vec<(String, String)>>);

type Offers = Vec<(String, String, String)>;

#[interface(name = "io.github.app_actions.Broker1")]
#[expect(
    clippy::unused_self,
    clippy::needless_pass_by_value,
    reason = "zbus gives the shape of the methods"
)]
impl Broker {
    fn request_access(
        &self,
        invocation: &str,
        offers: Offers,
        options: HashMap<String, OwnedVariant>,
    ) -> Vec<String> {
        assert_eq!(invocation, "7");
        assert_eq!(bool::try_from(&*options["multiple"]).ok(), Some(false));
        offers
            .into_iter()
            .next_back()
            .map(|offer| offer.0)
            .into_iter()
            .collect()
    }

    fn list_access(&self, invocation: &str) -> Vec<(String, String)> {
        assert_eq!(invocation, "7");
        self.0.lock().unwrap().clone()
    }

    fn add_access(&self, invocation: &str, created: Vec<(String, String)>) {
        assert_eq!(invocation, "7");
        self.0.lock().unwrap().extend(created);
    }
}

/// It has the interface, without the methods for access.
struct OldBroker(Mutex<Vec<String>>);

#[interface(name = "io.github.app_actions.Broker1")]
impl OldBroker {
    fn cancel(&self, invocation: String) {
        self.0.lock().unwrap().push(invocation);
    }
}

#[proxy(
    interface = "io.github.app_actions.Provider1",
    default_service = "org.example.my-notes",
    default_path = "/org/example/my_notes"
)]
trait Provider1 {
    fn get_manifest(&self) -> zbus::Result<String>;
    fn invoke(
        &self,
        invocation: &str,
        action: &str,
        arguments: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<HashMap<String, OwnedVariant>>;
    fn cancel(&self, invocation: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn progress(&self, invocation: String, fraction: f64, message: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn manifest_changed(&self) -> zbus::Result<()>;
}

struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs the test called `name` again in a process whose session is private.
/// Whether this is that process.
fn in_private_session(name: &str) -> bool {
    if std::env::var_os("ISTMO_TEST_SESSION").is_some() {
        return true;
    }
    // A folder others may enter is no place for the endpoint of the app.
    let folder = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = folder.path().join("bus.conf");
    fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:path={}/bus</listen>\
             <policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            folder.path().display()
        ),
    )
    .unwrap();
    let mut bus = Bus(Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon is installed"));
    let mut address = String::new();
    BufReader::new(bus.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture"])
        .env("ISTMO_TEST_SESSION", "1")
        .env("DBUS_SESSION_BUS_ADDRESS", address.trim())
        .env("XDG_RUNTIME_DIR", folder.path())
        .env("XDG_CACHE_HOME", folder.path().join("cache"))
        .status()
        .unwrap();
    assert!(status.success(), "{name} failed in its session");
    false
}

/// zbus needs a thread inside of its runtime.
fn on_the_bus(test: impl AsyncFnOnce(Connection)) {
    zbus::block_on(async { test(Connection::session().await.unwrap()).await });
}

fn actions(person: &Person, grants: &Path) -> AppActions {
    AppActions::builder(APP, MANIFEST, NoteActionsSet(Notes))
        .with_dynamic(Plugin)
        .with_asker(person.clone())
        .with_grants(grants.join("grants.json"))
        .build()
        .unwrap()
}

fn data(reply: &HashMap<String, OwnedVariant>) -> Value {
    let text = <&str>::try_from(&*reply["data"]).unwrap();
    istmo_app_actions::serde_json::from_str(text).unwrap()
}

fn members(xml: &str) -> Vec<String> {
    let node = Node::try_from(xml).unwrap();
    let interface = node
        .interfaces()
        .iter()
        .find(|found| found.name().as_str() == "io.github.app_actions.Provider1")
        .unwrap();
    let methods = interface.methods().map(|method| {
        let args: Vec<String> = method
            .args()
            .iter()
            .map(|arg| {
                let out = matches!(arg.direction(), Some(zbus_xml::ArgDirection::Out));
                format!("{} {} {out}", arg.name().unwrap(), arg.ty())
            })
            .collect();
        format!("{} {args:?}", method.name())
    });
    let signals = interface.signals().map(|signal| {
        let args: Vec<String> = signal
            .args()
            .iter()
            .map(|arg| format!("{} {}", arg.name().unwrap(), arg.ty()))
            .collect();
        format!("{} {args:?}", signal.name())
    });
    let mut members: Vec<String> = methods.chain(signals).collect();
    members.sort();
    members
}

#[test]
fn the_broker_runs_the_actions_and_nobody_else() {
    if !in_private_session("the_broker_runs_the_actions_and_nobody_else") {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let person = Person::default();
    let serving = actions(&person, folder.path()).serve().unwrap();
    on_the_bus(async |bus| {
        let served = zbus::fdo::IntrospectableProxy::builder(&bus)
            .destination(APP)
            .path(PATH)
            .build()
            .await
            .unwrap()
            .introspect()
            .await
            .unwrap();
        let published = include_str!("../interfaces/io.github.app_actions.Provider1.xml");
        assert_eq!(members(published), members(&served));

        let app = Provider1Proxy::new(&bus).await.unwrap();
        let refused = app.get_manifest().await.unwrap_err().to_string();
        assert!(refused.contains("Error.Denied"), "{refused}");

        bus.object_server()
            .at(BROKER_PATH, Broker::default())
            .await
            .unwrap();
        bus.request_name(BROKER).await.unwrap();
        let manifest: Value =
            istmo_app_actions::serde_json::from_str(&app.get_manifest().await.unwrap()).unwrap();
        assert_eq!(manifest["actions"].as_array().unwrap().len(), 5);

        let who = || {
            HashMap::from([
                ("client-name", Variant::from("Agent")),
                ("client-id", Variant::from("agent-id")),
                ("unknown", Variant::from(1_u32)),
            ])
        };
        let run = async |action: &str, arguments: Value| {
            app.invoke("7", action, &arguments.to_string(), who()).await
        };
        let read = run("read-note", json!({"note": "a", "part": "whole-text"})).await;
        assert_eq!(
            data(&read.unwrap()),
            json!({"text": "all", "client": "agent-id"})
        );
        for (wrong, problem) in [
            (json!({}), "“note”: is required"),
            (json!({"note": 1}), "“note”: expected a text"),
            (
                json!({"note": "a", "part": "x"}),
                "expected one of: title, whole-text",
            ),
            (
                json!({"note": "a", "other": 1}),
                "“other”: there is no such argument",
            ),
        ] {
            let error = run("read-note", wrong).await.unwrap_err().to_string();
            assert!(
                error.contains("InvalidArguments") && error.contains(problem),
                "{error}"
            );
        }
        assert_eq!(
            data(&run("echo", json!({"say": "hi"})).await.unwrap()),
            json!({"say": "hi"})
        );
        // The broker already asked before what destroys.
        run("erase", json!({})).await.unwrap();
        assert_eq!(person.was_asked().len(), 0);

        let mut steps = app.receive_progress().await.unwrap();
        let (waited, ()) = futures_lite::future::zip(run("wait", json!({})), async {
            let step = steps.next().await.unwrap();
            assert_eq!(step.args().unwrap().message, "waiting");
            app.cancel("7").await.unwrap();
        })
        .await;
        let cancelled = waited.unwrap_err().to_string();
        assert!(cancelled.contains("Error.Cancelled"), "{cancelled}");
        let ended = app.cancel("7").await.unwrap_err().to_string();
        assert!(ended.contains("Error.NotFound"), "{ended}");

        let mut changes = app.receive_manifest_changed().await.unwrap();
        serving.refresh().unwrap();
        changes.next().await.unwrap();
    });
}

#[test]
fn files_go_in_and_out_as_descriptors() {
    if !in_private_session("files_go_in_and_out_as_descriptors") {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let _serving = actions(&Person::default(), folder.path()).serve().unwrap();
    on_the_bus(async |bus| {
        bus.request_name(BROKER).await.unwrap();
        let app = Provider1Proxy::new(&bus).await.unwrap();
        let mut files = Array::new(&Signature::try_from("(ssh)").unwrap());
        for name in ["a", "b"] {
            fs::write(folder.path().join(name), name).unwrap();
            let file = StdFd::from(File::open(folder.path().join(name)).unwrap());
            let file = Structure::from((name.to_owned(), "text/plain".to_owned(), Fd::from(file)));
            files.append(file.into()).unwrap();
        }
        let options = HashMap::from([("files", Variant::from(files))]);
        let mut reply = app
            .invoke("1", "join", r#"{"files": ["b", "a"]}"#, options)
            .await
            .unwrap();
        assert_eq!(data(&reply), json!({"result": "all.txt"}));
        let files: Vec<Structure<'static>> = reply.remove("files").unwrap().try_into().unwrap();
        let (_, _, file): (String, String, Fd<'static>) =
            files.into_iter().next().unwrap().try_into().unwrap();
        let mut file = File::from(StdFd::try_from(file).unwrap());
        file.rewind().unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "ba");
    });
}

#[test]
fn an_older_broker_leaves_the_question_to_the_app() {
    if !in_private_session("an_older_broker_leaves_the_question_to_the_app") {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let person = Person::default();
    let _serving = actions(&person, folder.path()).serve().unwrap();
    on_the_bus(async |bus| {
        bus.object_server()
            .at(BROKER_PATH, OldBroker(Mutex::default()))
            .await
            .unwrap();
        bus.request_name(BROKER).await.unwrap();
        let app = Provider1Proxy::new(&bus).await.unwrap();
        let read = async |id: Option<&str>| {
            let mut options = HashMap::from([("client-name", Variant::from("Agent"))]);
            if let Some(id) = id {
                options.insert("client-id", Variant::from(id));
            }
            app.invoke("7", "read-note", r#"{"note": "a"}"#, options)
                .await
        };
        let refused = read(None).await.unwrap_err().to_string();
        assert!(refused.contains("Error.Denied"), "{refused}");
        let asked = person.was_asked();
        assert!(
            matches!(&asked[..], [Question { client, about: About::Access { offers, multiple: false, .. }, .. }]
                if client == "Agent" && offers.len() == 2),
            "{asked:?}"
        );
        // Any program can have that name, so nothing is remembered for it.
        for _ in 0..2 {
            person.will_say(Answer::Always(vec![0]));
            read(None).await.unwrap();
            assert_ne!(person.was_asked().len(), 0);
        }
        person.will_say(Answer::Always(vec![0]));
        read(Some("agent-id")).await.unwrap();
        person.was_asked();
        read(Some("agent-id")).await.unwrap();
        assert_eq!(person.was_asked().len(), 0);
        read(Some("other-id")).await.unwrap_err();
    });
}

fn call(request: &Value) -> Value {
    let name = EndpointName::try_from(format!("{APP}.actions").as_str()).unwrap();
    let reply = LocalEndpoint::from(name)
        .with_reply_wait(PATIENCE)
        .request(request.to_string().as_bytes())
        .unwrap();
    istmo_app_actions::serde_json::from_slice(&reply).unwrap()
}

#[test]
fn a_window_takes_the_place_of_the_process_without_one() {
    if !in_private_session("a_window_takes_the_place_of_the_process_without_one") {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let person = Person::default();
    let hidden = actions(&person, folder.path());
    let without_window = hidden.serve_without_window().unwrap();
    assert!(matches!(
        hidden.serve_without_window(),
        Err(ServeError::AlreadyRunning)
    ));

    // The command line asks in the app before what destroys.
    let request = |action: &str, arguments: Value| {
        json!({"do": "run", "action": action, "arguments": arguments, "client": "me",
            "files": [], "folder": folder.path()})
    };
    let refused = call(&request("erase", json!({})));
    assert_eq!(refused["error"]["kind"], "Denied");
    person.will_say(Answer::Once(Vec::new()));
    assert_eq!(call(&request("erase", json!({})))["text"], "Erased.");
    assert_eq!(person.was_asked().len(), 2);

    // Nor is an answer remembered for a name that any program can take.
    for _ in 0..2 {
        person.will_say(Answer::Always(vec![0]));
        let read = call(&request("read-note", json!({"note": "a"})));
        assert_eq!(read["data"]["text"], "a", "{read}");
        assert!(matches!(
            &person.was_asked()[..],
            [Question {
                can_remember: false,
                ..
            }]
        ));
    }

    // What runs is cancelled when it takes too long.
    let running = thread::spawn({
        let request = request("wait", Value::Null);
        move || call(&request)
    });
    let ended = thread::spawn(move || {
        without_window.wait(Duration::from_secs(60), || false);
        drop(without_window);
    });
    thread::sleep(Duration::from_millis(200));
    let window = actions(&person, folder.path()).serve().unwrap();
    ended.join().unwrap();
    assert_eq!(running.join().unwrap()["error"]["kind"], "Cancelled");

    // A second window does not take it from the first.
    assert!(matches!(
        actions(&person, folder.path()).serve(),
        Err(ServeError::AlreadyRunning)
    ));
    on_the_bus(async |bus| {
        let owned = zbus::fdo::DBusProxy::new(&bus)
            .await
            .unwrap()
            .name_has_owner(APP.try_into().unwrap())
            .await;
        assert!(owned.unwrap());
    });
    drop(window);
}

#[test]
fn an_open_command_line_asks_nothing() {
    if !in_private_session("an_open_command_line_asks_nothing") {
        return;
    }
    let _serving = AppActions::builder(APP, MANIFEST, NoteActionsSet(Notes))
        .open_command_line(|| true)
        .build()
        .unwrap()
        .serve_without_window()
        .unwrap();
    let request = |action: &str, arguments: Value| {
        json!({"do": "run", "action": action, "arguments": arguments, "client": "me",
            "files": [], "folder": "/"})
    };
    assert_eq!(call(&request("erase", json!({})))["text"], "Erased.");
}

#[test]
fn a_process_without_work_ends() {
    if !in_private_session("a_process_without_work_ends") {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let serving = actions(&Person::default(), folder.path())
        .serve_without_window()
        .unwrap();
    let busy = Mutex::new(2);
    serving.wait(Duration::from_millis(50), || {
        let mut left = busy.lock().unwrap();
        *left -= i32::from(*left > 0);
        *left > 0
    });
    assert_eq!(*busy.lock().unwrap(), 0);
}

/// Never answers, and tells when the question is over.
struct Silent(flume::Sender<()>);

impl Asker for Silent {
    fn ask(&self, _: Question) -> BoxFuture<'_, Answer> {
        let over = self.0.clone();
        Box::pin(async move {
            struct Over(flume::Sender<()>);
            impl Drop for Over {
                fn drop(&mut self) {
                    let _ = self.0.send(());
                }
            }
            let _over = Over(over);
            std::future::pending().await
        })
    }
}

#[test]
fn a_question_closes_when_the_command_that_waits_for_it_ends() {
    if !in_private_session("a_question_closes_when_the_command_that_waits_for_it_ends") {
        return;
    }
    let (sender, over) = flume::unbounded();
    let _serving = AppActions::builder(APP, MANIFEST, NoteActionsSet(Notes))
        .with_asker(Silent(sender))
        .build()
        .unwrap()
        .serve()
        .unwrap();
    for (action, arguments) in [("erase", json!({})), ("read-note", json!({"note": "a"}))] {
        let running = std::thread::spawn(move || {
            call(
                &json!({"do": "run", "run": action, "action": action, "arguments": arguments,
                "client": "me", "files": [], "folder": "/"}),
            )
        });
        // Longer than an action goes on for a command that says nothing.
        for _ in 0..11 {
            std::thread::sleep(Duration::from_millis(500));
            call(&json!({"do": "wait", "run": action}));
        }
        assert!(over.is_empty(), "{action}");
        over.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(running.join().unwrap()["error"]["kind"], "Cancelled");
    }
}
