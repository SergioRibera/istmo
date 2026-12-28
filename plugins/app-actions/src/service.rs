//! The actions of the app and the runs in progress.

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod leaving;

use std::collections::HashMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

use istmo_core::CancelToken;
use istmo_core::sync::lock;
use serde_json::{Map, Value};

use crate::access::{AccessBackend, GrantFile, OpenAccess, OwnAccess};
use crate::context::{Reporter, unless_cancelled};
use crate::manifest::{Manifest, effect_of};
use crate::system::Paused;
use crate::{
    About, ActionContext, ActionError, ActionFile, ActionFiles, Answer, Asker, BoxFuture, Client,
    DynamicAction, Effect, ManifestError, Outcome, Question,
};

/// Runs at once. A client that sends more has to wait for one to end.
const MOST_RUNS: usize = 16;

/// The arguments of one run.
#[derive(Debug)]
pub struct Arguments {
    value: Value,
    files: ActionFiles,
}

impl Arguments {
    /// The arguments as a type of the app.
    ///
    /// # Errors
    ///
    /// [`ActionError::InvalidArguments`] when they have another shape.
    pub fn read<T: crate::ActionValue>(&self) -> Result<T, ActionError> {
        Ok(T::from_json(&self.value, &self.files)?)
    }

    /// Refuses any argument, for an action that takes none.
    ///
    /// # Errors
    ///
    /// [`ActionError::InvalidArguments`] when there is one.
    pub fn nothing(&self) -> Result<(), ActionError> {
        crate::Fields::new(&self.value, &self.files, &[])?;
        Ok(())
    }

    /// The arguments as they came.
    #[must_use]
    pub const fn json(&self) -> &Value {
        &self.value
    }
}

/// The actions an app declares. `#[app_actions]` implements it.
pub trait ActionSet: Send + Sync + 'static {
    /// Runs `action`, on a thread that it may block.
    fn run<'a>(
        &'a self,
        action: &'a str,
        arguments: Arguments,
        context: ActionContext,
    ) -> BoxFuture<'a, Result<Outcome, ActionError>>;
}

/// The actions known only while the app runs.
pub trait DynamicActions: Send + Sync + 'static {
    /// All of them.
    fn list(&self) -> Vec<DynamicAction>;

    /// Runs one, on a thread that it may block.
    fn run<'a>(
        &'a self,
        action: &'a str,
        arguments: Arguments,
        context: ActionContext,
    ) -> BoxFuture<'a, Result<Outcome, ActionError>>;
}

/// The actions of an app, ready to be served or run.
#[derive(Debug, Clone)]
pub struct AppActions(pub(crate) Arc<Shared>);

/// Sets up [`AppActions`].
pub struct Builder {
    app_id: String,
    manifest: String,
    actions: Arc<dyn ActionSet>,
    dynamic: Option<Arc<dyn DynamicActions>>,
    asker: Option<Arc<dyn Asker>>,
    grants: Option<PathBuf>,
    enabled: Box<dyn Fn() -> bool + Send + Sync>,
    command_line_is_open: Box<dyn Fn() -> bool + Send + Sync>,
    question_text: Box<dyn Fn(&Question) -> String + Send + Sync>,
}

impl fmt::Debug for Builder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Builder")
            .field("app_id", &self.app_id)
            .finish_non_exhaustive()
    }
}

impl Builder {
    /// Also offers the actions of `dynamic`.
    #[must_use]
    pub fn with_dynamic(mut self, dynamic: impl DynamicActions) -> Self {
        self.dynamic = Some(Arc::new(dynamic));
        self
    }

    /// Who asks the person when there is no broker to do it. Without one,
    /// what needs a question is refused.
    #[must_use]
    pub fn with_asker(mut self, asker: impl Asker) -> Self {
        self.asker = Some(Arc::new(asker));
        self
    }

    /// The file that remembers what each client may use when there is no
    /// broker to do it. Without one the person is asked every time.
    #[must_use]
    pub fn with_grants(mut self, file: PathBuf) -> Self {
        self.grants = Some(file);
        self
    }

    /// Whether the person lets other programs run actions at all, read
    /// before each one. Always, when it is not set.
    #[must_use]
    pub fn enabled(mut self, enabled: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.enabled = Box::new(enabled);
        self
    }

    /// Whether the person lets the command line use the whole app without a
    /// question, read before each run. Never, when it is not set.
    ///
    /// There is no telling which program is behind it, so what the person
    /// answers there is not remembered, and without a window there is nobody
    /// to ask. This is how it can still work then: offer it as a choice that
    /// says that any program of theirs gets in. With a broker, which knows
    /// who calls, the command line goes through it instead.
    #[must_use]
    pub fn open_command_line(mut self, open: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.command_line_is_open = Box::new(open);
        self
    }

    /// The words of a question that the system shows instead of the app, as
    /// Siri and Shortcuts do, in the language of the person. A yes there is
    /// a yes to the first offer. In English, when it is not set.
    #[must_use]
    pub fn with_question_text(
        mut self,
        text: impl Fn(&Question) -> String + Send + Sync + 'static,
    ) -> Self {
        self.question_text = Box::new(text);
        self
    }

    /// # Errors
    ///
    /// When the manifest is not one.
    pub fn build(self) -> Result<AppActions, ManifestError> {
        Ok(AppActions(Arc::new(Shared {
            app_id: self.app_id,
            manifest: Manifest::parse(&self.manifest)?,
            actions: self.actions,
            dynamic: self.dynamic,
            asker: self.asker,
            grants: Arc::new(GrantFile::new(self.grants)),
            enabled: self.enabled,
            command_line_is_open: self.command_line_is_open,
            question_text: self.question_text,
            system: Paused::default(),
            work: Work::default(),
        })))
    }
}

impl AppActions {
    /// `manifest` is the one `istmo-build` made: see
    /// [`manifest!`](crate::manifest!).
    #[must_use]
    pub fn builder(
        app_id: impl Into<String>,
        manifest: impl Into<String>,
        actions: impl ActionSet,
    ) -> Builder {
        Builder {
            app_id: app_id.into(),
            manifest: manifest.into(),
            actions: Arc::new(actions),
            dynamic: None,
            asker: None,
            grants: None,
            enabled: Box::new(|| true),
            command_line_is_open: Box::new(|| false),
            question_text: Box::new(Question::in_english),
        }
    }

    /// Forgets what each client was given while there was no broker.
    ///
    /// # Errors
    ///
    /// When the file cannot be removed.
    pub fn forget_grants(&self) -> std::io::Result<()> {
        self.0.grants.clear()
    }
}

/// One run, as a transport asks for it.
pub(crate) struct Call {
    pub(crate) action: String,
    pub(crate) arguments: Value,
    pub(crate) files: Vec<ActionFile>,
    pub(crate) client: Client,
    pub(crate) cancel: CancelToken,
    pub(crate) activation_token: Option<String>,
    pub(crate) report: Option<Reporter>,
    /// `None` for the command line: then the app itself asks, also before
    /// what may destroy something.
    pub(crate) access: Option<Arc<dyn AccessBackend>>,
    /// Whether the app asks before what may destroy something, when
    /// `access` is given.
    pub(crate) confirm: Confirm,
}

/// Who asks before what may destroy something.
pub(crate) enum Confirm {
    /// The broker did, or the person needs no question.
    Done,
    /// The app does, with this. Without one it is refused.
    With(Option<Arc<dyn Asker>>),
}

pub(crate) struct Shared {
    pub(crate) app_id: String,
    manifest: Manifest,
    actions: Arc<dyn ActionSet>,
    dynamic: Option<Arc<dyn DynamicActions>>,
    asker: Option<Arc<dyn Asker>>,
    grants: Arc<GrantFile>,
    enabled: Box<dyn Fn() -> bool + Send + Sync>,
    command_line_is_open: Box<dyn Fn() -> bool + Send + Sync>,
    question_text: Box<dyn Fn(&Question) -> String + Send + Sync>,
    pub(crate) system: Paused,
    pub(crate) work: Work,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("app_id", &self.app_id)
            .finish_non_exhaustive()
    }
}

impl Shared {
    pub(crate) fn is_enabled(&self) -> bool {
        (self.enabled)()
    }

    pub(crate) fn check_enabled(&self) -> Result<(), ActionError> {
        if self.is_enabled() {
            Ok(())
        } else {
            Err(ActionError::Denied(
                "the person has not turned on the actions of this app".to_owned(),
            ))
        }
    }

    /// Every action there is now.
    pub(crate) fn manifest(&self) -> Manifest {
        let more = self.dynamic.as_ref().map(|dynamic| dynamic.list());
        self.manifest.with(more.unwrap_or_default())
    }

    pub(crate) fn asker(&self) -> Option<Arc<dyn Asker>> {
        self.asker.clone()
    }

    pub(crate) fn question_text(&self, question: &Question) -> String {
        (self.question_text)(question)
    }

    /// The actions that the manifest of the app does not have.
    pub(crate) fn more_actions(&self) -> Vec<Value> {
        let all = self.manifest();
        all.actions()
            .filter(|action| {
                let id = action["id"].as_str().unwrap_or_default();
                self.manifest.action(id).is_none()
            })
            .cloned()
            .collect()
    }

    pub(crate) fn is_dynamic(&self, id: &str) -> bool {
        self.manifest.action(id).is_none() && self.manifest().action(id).is_some()
    }

    /// Takes each argument out of the list that Android puts it in, unless
    /// the action takes a list.
    pub(crate) fn unpack(&self, id: &str, arguments: Value) -> Value {
        let Value::Object(arguments) = arguments else {
            return arguments;
        };
        let action = self.manifest.action(id);
        arguments
            .into_iter()
            .filter_map(|(name, value)| {
                let is_list = action
                    .is_some_and(|action| action["input"]["properties"][&name]["type"] == "array");
                match value {
                    Value::Array(values) if !is_list => Some((name, values.into_iter().next()?)),
                    value => Some((name, value)),
                }
            })
            .collect::<Map<_, _>>()
            .into()
    }

    /// Asks in the app. Without a `key`, which tells who the client is, it
    /// remembers nothing: any program can take the name of another.
    pub(crate) fn own_access(&self, key: Option<String>, client: &Client) -> OwnAccess {
        OwnAccess {
            grants: if key.is_some() {
                Arc::clone(&self.grants)
            } else {
                Arc::new(GrantFile::new(None))
            },
            client_id: key.unwrap_or_default(),
            client_name: client.name.clone(),
            asker: self.asker.clone(),
        }
    }

    pub(crate) async fn run(self: &Arc<Self>, call: Call) -> Result<Outcome, ActionError> {
        self.check_enabled()?;
        let run = self.work.begin(call.cancel.clone())?;
        let declared = self.manifest.action(&call.action).is_some();
        let manifest = self.manifest();
        let action = manifest.action(&call.action).ok_or_else(|| {
            ActionError::NotFound(format!("there is no action “{}”", call.action))
        })?;
        let arguments = match call.arguments {
            Value::Null => Value::Object(Map::new()),
            Value::Object(_) => call.arguments,
            _ => {
                return Err(ActionError::InvalidArguments(
                    "the arguments are not a JSON object".to_owned(),
                ));
            }
        };
        let (access, confirm): (Arc<dyn AccessBackend>, _) = match call.access {
            Some(access) => (access, call.confirm),
            None if (self.command_line_is_open)() => (Arc::new(OpenAccess), Confirm::Done),
            None => (
                Arc::new(self.own_access(None, &call.client)),
                Confirm::With(self.asker.clone()),
            ),
        };
        if let Confirm::With(asker) = confirm
            && effect_of(action) == Effect::Destroy
        {
            let confirmed = Self::confirm(asker.as_deref(), &call.client, action, &arguments);
            unless_cancelled(&call.cancel, confirmed).await??;
        }
        let context = ActionContext {
            client: call.client,
            cancel: call.cancel,
            activation_token: call.activation_token,
            report: call.report,
            access,
        };
        context.check()?;
        let arguments = Arguments {
            value: arguments,
            files: ActionFiles::from(call.files),
        };
        let shared = Arc::clone(self);
        let id = call.action;
        let (done, outcome) = flume::bounded(1);
        thread::Builder::new()
            .name("istmo-action".to_owned())
            .spawn(move || {
                let _run = run;
                let ended = catch_unwind(AssertUnwindSafe(|| {
                    pollster::block_on(match &shared.dynamic {
                        Some(dynamic) if !declared => dynamic.run(&id, arguments, context),
                        _ => shared.actions.run(&id, arguments, context),
                    })
                }));
                let ended = ended
                    .unwrap_or_else(|_| Err(ActionError::Failed("the action broke".to_owned())));
                // Nobody waits when the client left.
                let _sent = done.send(ended);
            })
            .map_err(|error| ActionError::Failed(format!("the action did not start: {error}")))?;
        outcome
            .recv_async()
            .await
            .unwrap_or_else(|_| Err(ActionError::Failed("the action ended early".to_owned())))
    }

    /// Asks before an action that may destroy something. That answer is
    /// never remembered here.
    async fn confirm(
        asker: Option<&dyn Asker>,
        client: &Client,
        action: &Value,
        arguments: &Value,
    ) -> Result<(), ActionError> {
        let asker = asker.ok_or_else(ActionError::not_allowed)?;
        let title = action["title"].as_str().unwrap_or_default().to_owned();
        let question = Question {
            client: client.name.clone(),
            about: About::Run {
                title,
                arguments: arguments.to_string(),
            },
            can_remember: false,
        };
        match asker.ask(question).await {
            Answer::No => Err(ActionError::not_allowed()),
            Answer::Once(_) | Answer::Always(_) => Ok(()),
        }
    }
}

/// The runs in progress, and whether more may start.
#[derive(Debug)]
pub(crate) struct Work(Arc<(Mutex<Runs>, Condvar)>);

#[derive(Debug)]
struct Runs {
    cancels: HashMap<u64, CancelToken>,
    started: u64,
    /// When the last one ended, or when the app started.
    ended: Instant,
    leaving: bool,
}

/// Counts as a run until it is dropped.
#[derive(Debug)]
struct Run {
    work: Arc<(Mutex<Runs>, Condvar)>,
    id: u64,
}

impl Default for Work {
    fn default() -> Self {
        let runs = Runs {
            cancels: HashMap::new(),
            started: 0,
            ended: Instant::now(),
            leaving: false,
        };
        Self(Arc::new((Mutex::new(runs), Condvar::new())))
    }
}

impl Work {
    fn begin(&self, cancel: CancelToken) -> Result<Run, ActionError> {
        let mut runs = lock(&self.0.0);
        if runs.leaving {
            return Err(ActionError::Failed(
                "the app is closing; try again".to_owned(),
            ));
        }
        if runs.cancels.len() >= MOST_RUNS {
            return Err(ActionError::Failed(format!(
                "{MOST_RUNS} actions are running; try again when one ends"
            )));
        }
        runs.started += 1;
        let id = runs.started;
        runs.cancels.insert(id, cancel);
        drop(runs);
        Ok(Run {
            work: Arc::clone(&self.0),
            id,
        })
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let mut runs = lock(&self.work.0);
        runs.cancels.remove(&self.id);
        runs.ended = Instant::now();
        drop(runs);
        self.work.1.notify_all();
    }
}
