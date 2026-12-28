//! Runs that the system starts: one JSON text each way.

use std::sync::{Arc, Mutex};

use istmo_app_actions::serde_json::{Value, json};
use istmo_app_actions::{
    Access, ActionContext, ActionError, ActionFile, ActionValue, AppActions, Arguments, BoxFuture,
    DynamicAction, DynamicActions, Effect, Offer, Outcome, SystemActions, app_actions,
};
use istmo_core::CancelToken;

#[derive(ActionValue)]
struct ReadNote {
    note: String,
    tags: Vec<String>,
    count: Option<u32>,
}

#[derive(ActionValue)]
struct Attach {
    file: ActionFile,
}

#[app_actions]
trait NoteActions {
    /// Reads.
    #[action(title = "Read", effect = "read")]
    async fn read_note(
        &self,
        input: ReadNote,
        context: ActionContext,
    ) -> Result<String, ActionError>;
    /// Attaches.
    #[action(title = "Attach", effect = "change")]
    async fn attach(&self, input: Attach) -> Result<Outcome, ActionError>;
    /// Erases.
    #[action(title = "Erase", effect = "destroy")]
    async fn erase(&self) -> Result<String, ActionError>;
}

/// Counts what it erased.
struct Notes(Arc<Mutex<u32>>);

impl NoteActions for Notes {
    async fn read_note(
        &self,
        input: ReadNote,
        context: ActionContext,
    ) -> Result<String, ActionError> {
        let offer = Offer {
            resource: format!("note:{}", input.note),
            access: Access::Read,
            title: input.note.clone(),
        };
        context.request_access(&[offer]).await?;
        Ok(format!("{} {:?} {:?}", input.note, input.tags, input.count))
    }

    async fn attach(&self, mut input: Attach) -> Result<Outcome, ActionError> {
        let content = input.file.read(100).unwrap();
        Ok(Outcome {
            files: vec![ActionFile::from_bytes("copy.txt", "text/plain", &content).unwrap()],
            ..Outcome::default()
        })
    }

    async fn erase(&self) -> Result<String, ActionError> {
        *self.0.lock().unwrap() += 1;
        Ok("erased".to_owned())
    }
}

struct Plugin;

impl DynamicActions for Plugin {
    fn list(&self) -> Vec<DynamicAction> {
        vec![DynamicAction {
            id: "tidy".to_owned(),
            title: "Tidy".to_owned(),
            description: "Tidies.".to_owned(),
            effect: Effect::Read,
            input: json!({"type": "object"}),
        }]
    }

    fn run<'a>(
        &'a self,
        action: &'a str,
        arguments: Arguments,
        _context: ActionContext,
    ) -> BoxFuture<'a, Result<Outcome, ActionError>> {
        let text = format!("{action} {}", arguments.json());
        Box::pin(async move {
            Ok(Outcome {
                text: Some(text),
                ..Outcome::default()
            })
        })
    }
}

const MANIFEST: &str = r#"{"version": 0, "actions": [
    {"id": "read-note", "title": "Read", "effect": "read", "input": {"type": "object",
     "properties": {"note": {"type": "string"}, "tags": {"type": "array"}, "count": {"type": "integer"}}}},
    {"id": "attach", "title": "Attach", "effect": "change"},
    {"id": "erase", "title": "Erase", "effect": "destroy"}]}"#;

fn ask(actions: &AppActions, request: &Value) -> Value {
    let answer = pollster::block_on(actions.run(request.to_string(), CancelToken::new()));
    istmo_app_actions::serde_json::from_str(&answer).unwrap()
}

fn request(action: &str, arguments: &Value) -> Value {
    json!({
        "action": action,
        "arguments": arguments,
        "client": {"id": "android:org.example", "name": "Example"},
    })
}

#[test]
fn the_system_shows_the_question_and_the_answer_is_remembered() {
    let folder = tempfile::tempdir().unwrap();
    let actions = AppActions::builder(
        "org.example.Notes",
        MANIFEST,
        NoteActionsSet(Notes(Arc::default())),
    )
    .with_grants(folder.path().join("grants.json"))
    .build()
    .unwrap();
    let mut read = request(
        "read-note",
        &json!({"note": ["a"], "tags": ["x"], "count": [3]}),
    );
    read["packed"] = true.into();
    // Nobody can ask, so it is refused.
    assert_eq!(ask(&actions, &read)["error"]["kind"], "Denied");

    read["can_ask"] = true.into();
    let question = ask(&actions, &read);
    assert_eq!(question["ask"]["text"], "Let Example read “a”?");
    assert_eq!(question["ask"]["choices"], json!(["a"]));
    let run = &question["ask"]["run"];
    let yes = json!({"answer": {"run": run, "choice": 0, "always": true}});
    let text = json!({"ok": {"text": r#"a ["x"] Some(3)"#}});
    assert_eq!(ask(&actions, &yes), text);
    // An answer counts once, and lasts.
    assert_eq!(ask(&actions, &yes)["error"]["kind"], "Cancelled");
    read["can_ask"] = false.into();
    assert_eq!(ask(&actions, &read), text);
    // But only for that client.
    read["client"]["id"] = "android:org.other".into();
    assert_eq!(ask(&actions, &read)["error"]["kind"], "Denied");
}

#[test]
fn what_may_destroy_something_is_asked_each_time() {
    let erased = Arc::new(Mutex::new(0));
    let set = NoteActionsSet(Notes(Arc::clone(&erased)));
    let actions = AppActions::builder("org.example.Notes", MANIFEST, set)
        .build()
        .unwrap();
    let mut erase = request("erase", &json!({}));
    assert_eq!(ask(&actions, &erase)["error"]["kind"], "Denied");
    erase["can_ask"] = true.into();
    for (choice, times) in [(Value::Null, 0), (0.into(), 1)] {
        let run = ask(&actions, &erase)["ask"]["run"].clone();
        let _ended = ask(&actions, &json!({"answer": {"run": run, "choice": choice}}));
        assert_eq!(*erased.lock().unwrap(), times);
    }
}

#[test]
fn files_go_in_and_out_as_paths() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("in");
    std::fs::write(&path, "text").unwrap();
    let actions = AppActions::builder(
        "org.example.Notes",
        MANIFEST,
        NoteActionsSet(Notes(Arc::default())),
    )
    .build()
    .unwrap();
    let mut attach = request("attach", &json!({"file": "note.txt"}));
    attach["files"] = json!([{"name": "note.txt", "media_type": "text/plain", "path": path}]);
    let answer = ask(&actions, &attach);
    let copy = answer["ok"]["files"][0]["path"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), "text");
    std::fs::remove_file(copy).unwrap();
}

#[test]
fn the_actions_of_plugins_go_through_two_fixed_ones() {
    let actions = AppActions::builder(
        "org.example.Notes",
        MANIFEST,
        NoteActionsSet(Notes(Arc::default())),
    )
    .with_dynamic(Plugin)
    .build()
    .unwrap();
    let list = ask(&actions, &request("list-more-actions", &json!({})));
    assert_eq!(list["ok"]["data"]["actions"][0]["id"], "tidy");
    let more = |id: &str| {
        request(
            "run-more-action",
            &json!({"action": id, "arguments": "{\"a\":1}"}),
        )
    };
    assert_eq!(
        ask(&actions, &more("tidy")),
        json!({"ok": {"text": "tidy {\"a\":1}"}})
    );
    assert_eq!(ask(&actions, &more("erase"))["error"]["kind"], "NotFound");
}
