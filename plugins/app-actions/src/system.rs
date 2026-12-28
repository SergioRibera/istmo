//! Runs that come from the system: `AppFunctions` on Android and App Intents
//! on Apple platforms.
//!
//! What crosses is one JSON text each way, so the native side needs nothing
//! generated from this crate.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use istmo_core::CancelToken;
use istmo_core::sync::lock;
use serde_json::{Map, Value, json};

use crate::context::unless_cancelled;
use crate::service::{Call, Confirm};
use crate::{
    About, ActionError, ActionFile, Answer, AppActions, Asker, BoxFuture, Client, Outcome,
    Question, saved,
};

/// Lists the actions that are known only while the app runs, which the
/// system cannot know.
const LIST_MORE: &str = "list-more-actions";
/// Runs one of them.
const RUN_MORE: &str = "run-more-action";

/// How long a question of the system may wait for its answer.
const LONGEST_QUESTION: Duration = Duration::from_secs(5 * 60);

/// The actions of the app for the components that the system starts. Give it
/// to `istmo::runtime!`, as the system may start the app without a window:
///
/// ```ignore
/// istmo::runtime!(hosts: [istmo_app_actions::SystemActions => actions()]);
/// ```
#[istmo_macros::plugin(name = "istmo.app_actions", crate = "::istmo_core", remote = false)]
pub trait SystemActions {
    /// Runs an action or answers what one asked, as JSON.
    async fn run(&self, request: String, cancel: CancelToken) -> String;
}

impl SystemActions for AppActions {
    async fn run(&self, request: String, cancel: CancelToken) -> String {
        let step = match serde_json::from_str::<Value>(&request) {
            Ok(request) => self.0.system.step(self, request, &cancel).await,
            Err(error) => Err(ActionError::InvalidArguments(error.to_string())),
        };
        step.unwrap_or_else(
            |error| json!({"error": {"kind": error.kind(), "message": error.message()}}),
        )
        .to_string()
    }
}

/// The runs that wait for an answer of the system.
#[derive(Debug, Default)]
pub(crate) struct Paused(Mutex<Waiting>);

#[derive(Debug, Default)]
struct Waiting {
    last: u64,
    runs: HashMap<u64, Running>,
}

/// Ends the run when it is dropped.
struct Running {
    news: flume::Receiver<News>,
    answer: Option<flume::Sender<Answer>>,
    cancel: CancelToken,
    since: Instant,
}

impl fmt::Debug for Running {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Running").finish_non_exhaustive()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// What a run says while the system waits for it.
enum News {
    Asks(Question, flume::Sender<Answer>),
    Ended(Result<Outcome, ActionError>),
}

/// Hands the questions of a run to the system, which shows them.
struct SystemAsker(flume::Sender<News>);

impl Asker for SystemAsker {
    fn ask(&self, question: Question) -> BoxFuture<'_, Answer> {
        Box::pin(async move {
            let (answer, answered) = flume::bounded(1);
            if self.0.send(News::Asks(question, answer)).is_err() {
                return Answer::No;
            }
            answered.recv_async().await.unwrap_or(Answer::No)
        })
    }
}

impl Paused {
    async fn step(
        &self,
        actions: &AppActions,
        mut request: Value,
        cancel: &CancelToken,
    ) -> Result<Value, ActionError> {
        lock(&self.0)
            .runs
            .retain(|_, run| run.since.elapsed() < LONGEST_QUESTION);
        if request["action"] == LIST_MORE {
            actions.0.check_enabled()?;
            return Ok(json!({"ok": {"data": {"actions": actions.0.more_actions()}}}));
        }
        let answer = request.get("answer").cloned();
        let run = answer.map_or_else(
            || actions.start(request.take()),
            |answer| self.answer(&answer),
        )?;
        self.next(actions, run, cancel).await
    }

    fn answer(&self, answer: &Value) -> Result<Running, ActionError> {
        let id = answer["run"].as_u64().unwrap_or_default();
        let mut run = lock(&self.0)
            .runs
            .remove(&id)
            .ok_or_else(|| ActionError::Cancelled("nobody answered in time".to_owned()))?;
        let given = answer["choice"].as_u64().map_or(Answer::No, |place| {
            let places = usize::try_from(place).into_iter().collect();
            if answer["always"] == true {
                Answer::Always(places)
            } else {
                Answer::Once(places)
            }
        });
        if let Some(waiting) = run.answer.take() {
            // It is gone only if the run ended, which is seen next.
            let _sent = waiting.send(given);
        }
        Ok(run)
    }

    /// Waits until the run ends or asks something.
    async fn next(
        &self,
        actions: &AppActions,
        mut run: Running,
        cancel: &CancelToken,
    ) -> Result<Value, ActionError> {
        match unless_cancelled(cancel, run.news.recv_async()).await? {
            Ok(News::Asks(question, answer)) => {
                run.answer = Some(answer);
                run.since = Instant::now();
                let mut shown = actions.describe(&question);
                let mut waiting = lock(&self.0);
                waiting.last += 1;
                let id = waiting.last;
                waiting.runs.insert(id, run);
                drop(waiting);
                shown.insert("run".to_owned(), id.into());
                Ok(json!({"ask": shown}))
            }
            Ok(News::Ended(ended)) => ended_well(ended?),
            Err(flume::RecvError::Disconnected) => {
                Err(ActionError::Failed("the action broke".to_owned()))
            }
        }
    }
}

impl AppActions {
    fn start(&self, request: Value) -> Result<Running, ActionError> {
        let call = Request::read(self, request)?;
        let (tell, news) = flume::unbounded();
        let cancel = CancelToken::new();
        let client = Client {
            id: call.client_id.clone(),
            name: call.client_name,
        };
        // Without a way to ask of its own, the system leaves it to the app.
        let asker: Option<Arc<dyn Asker>> = if call.can_ask {
            Some(Arc::new(SystemAsker(tell.clone())))
        } else {
            self.0.asker()
        };
        let mut access = self.0.own_access(Some(call.client_id), &client);
        access.asker.clone_from(&asker);
        let shared = Arc::clone(&self.0);
        let run = Call {
            action: call.action,
            arguments: call.arguments,
            files: call.files,
            client,
            cancel: cancel.clone(),
            activation_token: None,
            report: None,
            access: Some(Arc::new(access)),
            confirm: Confirm::With(asker),
        };
        thread::Builder::new()
            .name("istmo-system-action".to_owned())
            .spawn(move || {
                // The system gave up when nobody receives it.
                let _sent = tell.send(News::Ended(pollster::block_on(shared.run(run))));
            })
            .map_err(|error| ActionError::Failed(format!("the action did not start: {error}")))?;
        Ok(Running {
            news,
            answer: None,
            cancel,
            since: Instant::now(),
        })
    }

    fn describe(&self, question: &Question) -> Map<String, Value> {
        let mut shown = Map::new();
        shown.insert("text".to_owned(), self.0.question_text(question).into());
        shown.insert("can_remember".to_owned(), question.can_remember.into());
        if let About::Access { offers, .. } = &question.about {
            let titles: Vec<&str> = offers.iter().map(|offer| offer.title.as_str()).collect();
            shown.insert("choices".to_owned(), titles.into());
        }
        shown
    }
}

/// What the system asks for.
struct Request {
    action: String,
    arguments: Value,
    files: Vec<ActionFile>,
    client_id: String,
    client_name: String,
    can_ask: bool,
}

impl Request {
    fn read(actions: &AppActions, mut request: Value) -> Result<Self, ActionError> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let mut action = text(&request["action"]);
        let client_id = text(&request["client"]["id"]);
        if client_id.is_empty() {
            return Err(ActionError::Failed("nobody says who asks".to_owned()));
        }
        let mut arguments = request["arguments"].take();
        if request["packed"] == true {
            arguments = actions.0.unpack(&action, arguments);
        }
        if action == RUN_MORE {
            action = text(&arguments["action"]);
            if !actions.0.is_dynamic(&action) {
                return Err(ActionError::NotFound(format!(
                    "{LIST_MORE} has no action “{action}”"
                )));
            }
            arguments = match arguments["arguments"].as_str() {
                None | Some("") => Value::Null,
                Some(more) => serde_json::from_str(more)
                    .map_err(|error| ActionError::InvalidArguments(error.to_string()))?,
            };
        }
        let files = request["files"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| {
                let path = text(&file["path"]);
                let given = ActionFile::open(Path::new(&path), text(&file["media_type"]))
                    .map_err(|error| ActionError::Failed(error.to_string()))?;
                Ok(ActionFile::new(
                    text(&file["name"]),
                    text(&file["media_type"]),
                    given.into_file(),
                ))
            })
            .collect::<Result<_, ActionError>>()?;
        Ok(Self {
            action,
            arguments,
            files,
            client_name: text(&request["client"]["name"]),
            client_id,
            can_ask: request["can_ask"] == true,
        })
    }
}

fn ended_well(outcome: Outcome) -> Result<Value, ActionError> {
    let folder = saved::default_folder();
    saved::remove_old(&folder);
    let media_types: Vec<String> = outcome
        .files
        .iter()
        .map(|file| file.media_type().to_owned())
        .collect();
    let paths = if outcome.files.is_empty() {
        Vec::new()
    } else {
        saved::save(outcome.files, &folder)
            .map_err(|error| ActionError::Failed(error.to_string()))?
    };
    let files: Vec<Value> = paths
        .iter()
        .zip(media_types)
        .map(|(path, media_type)| json!({"path": path.to_string_lossy(), "media_type": media_type}))
        .collect();
    let mut ok = Map::new();
    if let Some(text) = outcome.text {
        ok.insert("text".to_owned(), text.into());
    }
    if let Some(data) = outcome.data {
        ok.insert("data".to_owned(), data);
    }
    if !files.is_empty() {
        ok.insert("files".to_owned(), files.into());
    }
    Ok(json!({"ok": ok}))
}
