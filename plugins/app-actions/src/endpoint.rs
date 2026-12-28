//! The endpoint of the one process that has the data of the app: the window,
//! or the one without it. It answers the command line, and hands over to a
//! window that opens.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use istmo_core::CancelToken;
#[cfg(target_os = "linux")]
use istmo_core::sync::lock;
use istmo_plugins::{
    EndpointClaim, EndpointError, EndpointName, LocalEndpoint, LocalServer, OwnedEndpoint,
};
use serde_json::{Value, json};

use crate::service::{Call, Shared};
use crate::{ActionError, ActionFile, AppActions, Client, Outcome, saved};

#[cfg(target_os = "linux")]
use crate::linux::Provider;

/// An action may wait for the person.
const LONGEST_ACTION: Duration = Duration::from_secs(60 * 60);

/// More than a process that leaves takes: see `Work::wait`. What it saves on
/// its way out is not in that.
const LONGEST_HANDOVER: Duration = Duration::from_secs(15);

/// Why the app does not serve its actions.
#[derive(Debug)]
#[non_exhaustive]
pub enum ServeError {
    /// Another process of the app has them, and does not leave.
    AlreadyRunning,
    /// The endpoint of the app failed.
    Endpoint(EndpointError),
    /// The session bus refused.
    Bus(String),
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning => f.write_str("another process of this app has the actions"),
            Self::Endpoint(error) => write!(f, "the endpoint of the actions: {error}"),
            Self::Bus(error) => write!(f, "the session bus: {error}"),
        }
    }
}

impl std::error::Error for ServeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Endpoint(error) => Some(error),
            Self::AlreadyRunning | Self::Bus(_) => None,
        }
    }
}

impl From<EndpointError> for ServeError {
    fn from(error: EndpointError) -> Self {
        Self::Endpoint(error)
    }
}

/// Serves the actions until it is dropped.
#[derive(Debug)]
pub struct Serving {
    actions: AppActions,
    _server: LocalServer,
    #[cfg(target_os = "linux")]
    provider: Mutex<Option<Provider>>,
    #[cfg(target_os = "linux")]
    has_window: bool,
}

impl AppActions {
    /// Serves the actions from the process with the window, before it opens
    /// the data of the app: a process that runs actions without a window
    /// gives up its place first.
    ///
    /// # Errors
    ///
    /// When another process of the app does not leave, or the system refuses.
    pub fn serve(&self) -> Result<Serving, ServeError> {
        // It waits for the name of the app on the bus before the other
        // process frees it. Otherwise the bus could start a third one.
        #[cfg(target_os = "linux")]
        let provider = self.provider(true)?;
        let endpoint = endpoint(&self.0.app_id)?;
        let owned = take_over(&endpoint)?;
        Ok(Serving {
            actions: self.clone(),
            _server: serve(owned, Arc::clone(&self.0), true)?,
            #[cfg(target_os = "linux")]
            provider: Mutex::new(provider),
            #[cfg(target_os = "linux")]
            has_window: true,
        })
    }

    /// Serves the actions from a process without a window. Then
    /// [`Serving::wait`].
    ///
    /// # Errors
    ///
    /// [`ServeError::AlreadyRunning`] when another process has them.
    pub fn serve_without_window(&self) -> Result<Serving, ServeError> {
        let EndpointClaim::Owner(owned) = endpoint(&self.0.app_id)?.claim()? else {
            return Err(ServeError::AlreadyRunning);
        };
        Ok(Serving {
            actions: self.clone(),
            _server: serve(owned, Arc::clone(&self.0), false)?,
            #[cfg(target_os = "linux")]
            provider: Mutex::new(self.provider(false)?),
            #[cfg(target_os = "linux")]
            has_window: false,
        })
    }

    #[cfg(target_os = "linux")]
    fn provider(&self, has_window: bool) -> Result<Option<Provider>, ServeError> {
        self.0
            .is_enabled()
            .then(|| Provider::start(Arc::clone(&self.0), has_window))
            .transpose()
            .map_err(ServeError::Bus)
            .map(Option::flatten)
    }
}

impl Serving {
    /// Waits until a window opens and takes the place of this process, or
    /// until no action ran for `idle` while `is_busy` says no. Nothing starts
    /// after it: save what is left, drop this and end.
    pub fn wait(&self, idle: Duration, is_busy: impl Fn() -> bool) {
        self.actions.0.work.wait(idle, is_busy);
    }

    /// Tells that the person turned the actions on or off, or that there are
    /// other ones.
    ///
    /// # Errors
    ///
    /// When the session bus refuses.
    pub fn refresh(&self) -> Result<(), ServeError> {
        #[cfg(target_os = "linux")]
        {
            let mut provider = lock(&self.provider);
            if !self.actions.0.is_enabled() {
                *provider = None;
            } else if let Some(provider) = &*provider {
                provider.changed();
            } else {
                *provider = self.actions.provider(self.has_window)?;
            }
            drop(provider);
        }
        tracing::debug!(
            enabled = self.actions.0.is_enabled(),
            "the actions of the app changed"
        );
        Ok(())
    }
}

pub(crate) fn endpoint(app_id: &str) -> Result<LocalEndpoint, ServeError> {
    let name = EndpointName::try_from(format!("{app_id}.actions").as_str())?;
    Ok(LocalEndpoint::from(name).with_reply_wait(LONGEST_ACTION))
}

fn take_over(endpoint: &LocalEndpoint) -> Result<OwnedEndpoint, ServeError> {
    let started = Instant::now();
    let mut asked = false;
    loop {
        if let EndpointClaim::Owner(owned) = endpoint.claim()? {
            return Ok(owned);
        }
        if !asked {
            match endpoint
                .clone()
                .with_reply_wait(Duration::from_secs(2))
                .request(json!({"do": "leave"}).to_string().as_bytes())
            {
                Ok(reply) if parsed(&reply)["leaving"] == false => {
                    return Err(ServeError::AlreadyRunning);
                }
                Ok(_) => asked = true,
                // It may have ended meanwhile.
                Err(error) => tracing::debug!(%error, "asked the actions process to leave"),
            }
        }
        if started.elapsed() > LONGEST_HANDOVER {
            return Err(ServeError::AlreadyRunning);
        }
        thread::sleep(Duration::from_millis(30));
    }
}

pub(crate) fn serve(
    owned: OwnedEndpoint,
    shared: Arc<Shared>,
    has_window: bool,
) -> Result<LocalServer, EndpointError> {
    owned.serve(move |request| {
        let request = parsed(&request);
        let reply = match request["do"].as_str() {
            Some("leave") => {
                if !has_window {
                    shared.work.leave();
                }
                json!({"leaving": !has_window})
            }
            _ => pollster::block_on(answer(&shared, &request)),
        };
        Some(reply.to_string().into_bytes())
    })
}

/// What the process that has the data answers to the command line.
pub(crate) async fn answer(shared: &Arc<Shared>, request: &Value) -> Value {
    let answer = match request["do"].as_str() {
        Some("list") => shared.check_enabled().map(|()| shared.manifest().to_json()),
        Some("run") => match RunRequest::from_json(request) {
            Some(request) => run_here(shared, request).await,
            None => Err(ActionError::InvalidArguments("not a request".to_owned())),
        },
        _ => Err(ActionError::NotFound("no such request".to_owned())),
    };
    answer.unwrap_or_else(
        |error| json!({"error": {"kind": error.kind(), "message": error.message()}}),
    )
}

/// Any answer that is not JSON counts as empty.
pub(crate) fn parsed(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or_default()
}

/// An action the command line wants to run.
#[derive(Debug)]
pub(crate) struct RunRequest {
    pub(crate) action: String,
    pub(crate) arguments: Value,
    pub(crate) client: String,
    /// Name and path. Who asks is a program of the same user, outside a
    /// sandbox.
    pub(crate) files: Vec<(String, PathBuf)>,
    pub(crate) folder: PathBuf,
}

impl RunRequest {
    pub(crate) fn to_json(&self) -> Value {
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|(name, path)| json!([name, path.to_string_lossy()]))
            .collect();
        json!({
            "do": "run",
            "action": self.action,
            "arguments": self.arguments,
            "client": self.client,
            "files": files,
            "folder": self.folder.to_string_lossy(),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let text = |value: &Value| value.as_str().map(str::to_owned);
        Some(Self {
            action: text(&value["action"])?,
            arguments: value["arguments"].clone(),
            client: text(&value["client"])?,
            files: value["files"]
                .as_array()?
                .iter()
                .map(|file| Some((text(&file[0])?, PathBuf::from(file[1].as_str()?))))
                .collect::<Option<_>>()?,
            folder: PathBuf::from(value["folder"].as_str()?),
        })
    }

    pub(crate) fn open_files(&self) -> Result<Vec<ActionFile>, ActionError> {
        self.files
            .iter()
            .map(|(name, path)| {
                let file = ActionFile::open(path, "application/octet-stream").map_err(|error| {
                    ActionError::InvalidArguments(format!("{}: {error}", path.display()))
                })?;
                Ok(ActionFile::new(
                    name.clone(),
                    "application/octet-stream",
                    file.into_file(),
                ))
            })
            .collect()
    }
}

/// Runs an action for the command line, in the process that has the data.
async fn run_here(shared: &Arc<Shared>, request: RunRequest) -> Result<Value, ActionError> {
    let call = Call {
        files: request.open_files()?,
        action: request.action,
        arguments: request.arguments,
        client: Client {
            // It says so itself, and nobody can check it.
            id: format!("unverified:{}", request.client),
            name: request.client,
        },
        cancel: CancelToken::new(),
        activation_token: None,
        report: None,
        access: None,
    };
    let outcome = shared.run(call).await?;
    printed(outcome, &request.folder)
}

/// The result as the command line prints it, with its files saved.
pub(crate) fn printed(outcome: Outcome, folder: &Path) -> Result<Value, ActionError> {
    let mut result = serde_json::Map::new();
    if let Some(text) = outcome.text {
        result.insert("text".to_owned(), Value::String(text));
    }
    if let Some(data) = outcome.data {
        result.insert("data".to_owned(), data);
    }
    if !outcome.files.is_empty() {
        let paths = saved::save(outcome.files, folder).map_err(|error| {
            ActionError::Failed(format!(
                "the action ended, but its files were not saved: {error}"
            ))
        })?;
        let paths = paths.iter().map(|path| Value::from(path.to_string_lossy()));
        result.insert("files".to_owned(), Value::Array(paths.collect()));
    }
    Ok(Value::Object(result))
}
