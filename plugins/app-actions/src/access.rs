//! Which part of the app a client may use.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::{fs, io};

use istmo_core::sync::lock;
use serde_json::{Map, Value};

use crate::ActionError;

/// A future that can go to another thread.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `Change` includes `Read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Access {
    /// To see it.
    Read,
    /// To see it and change it.
    Change,
}

impl Access {
    /// The name used on every transport.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change => "change",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "read" => Some(Self::Read),
            "change" => Some(Self::Change),
            _ => None,
        }
    }
}

/// Something of the app the person may let a client use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The app's own name for it, from 1 to 256 bytes. It has to last as
    /// long as what it names. The person does not see it.
    pub resource: String,
    /// What the client could do with it.
    pub access: Access,
    /// What the person sees, in their language.
    pub title: String,
}

/// What a client may use without another question.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    given: BTreeMap<String, Access>,
    all: bool,
}

impl Grants {
    /// Of who may use the whole app: see
    /// [`Builder::open_command_line`](crate::Builder::open_command_line).
    pub(crate) const fn all() -> Self {
        Self {
            given: BTreeMap::new(),
            all: true,
        }
    }

    /// Whether `resource` may be used in that way.
    #[must_use]
    pub fn allow(&self, resource: &str, access: Access) -> bool {
        self.all
            || self
                .given
                .get(resource)
                .is_some_and(|given| *given >= access)
    }

    /// Every resource that was named, with its access.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Access)> {
        self.given
            .iter()
            .map(|(resource, access)| (resource.as_str(), *access))
    }

    /// Adds one, and never takes away.
    pub fn add(&mut self, resource: String, access: Access) {
        let given = self.given.entry(resource).or_insert(access);
        *given = (*given).max(access);
    }
}

impl FromIterator<(String, Access)> for Grants {
    fn from_iter<I: IntoIterator<Item = (String, Access)>>(given: I) -> Self {
        let mut grants = Self::default();
        for (resource, access) in given {
            grants.add(resource, access);
        }
        grants
    }
}

/// Something the person has to answer in a window of the app: there is no
/// broker to ask, or it does not know how.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Question {
    /// The name the client gives itself. Nobody checked it.
    pub client: String,
    /// What it wants.
    pub about: About,
    /// Whether [`Answer::Always`] lasts. It does not when nothing tells who
    /// the client is: then it counts as [`Answer::Once`].
    pub can_remember: bool,
}

impl Question {
    pub(crate) fn in_english(&self) -> String {
        let client = &self.client;
        match &self.about {
            About::Run { title, .. } => format!("{client} wants to run “{title}”. Allow it?"),
            About::Access { offers, .. } => {
                let first = offers.first();
                let title = first.map_or("", |offer| offer.title.as_str());
                match first.map(|offer| offer.access) {
                    Some(Access::Change) => format!("Let {client} change “{title}”?"),
                    _ => format!("Let {client} read “{title}”?"),
                }
            }
        }
    }
}

/// What a client wants.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum About {
    /// To run an action that may destroy something.
    Run {
        /// Of the action, in English or in the first language it has.
        title: String,
        /// As JSON.
        arguments: String,
    },
    /// Part of what the app holds, from the least to the most.
    Access {
        /// What the person can choose from.
        offers: Vec<Offer>,
        /// Whether they may choose more than one.
        multiple: bool,
    },
}

/// What the person said. The numbers are the places of the offers chosen;
/// a question about an action has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// No, or nobody answered.
    No,
    /// Only for this call.
    Once(Vec<usize>),
    /// Until the person takes it back.
    Always(Vec<usize>),
}

/// Asks the person in a window of the app.
pub trait Asker: Send + Sync + 'static {
    /// Dropping the future has to close the question.
    fn ask(&self, question: Question) -> BoxFuture<'_, Answer>;
}

/// Grants the app keeps by itself, on this device, for the calls that do not
/// come from a broker.
#[derive(Debug)]
pub(crate) struct GrantFile {
    path: Option<PathBuf>,
    /// One change at a time.
    turn: Mutex<()>,
}

impl GrantFile {
    pub(crate) const fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            turn: Mutex::new(()),
        }
    }

    /// Whether what is added is there the next time.
    const fn keeps(&self) -> bool {
        self.path.is_some()
    }

    pub(crate) fn of(&self, client: &str) -> Grants {
        self.read()
            .get(client)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(resource, access)| {
                Some((resource.clone(), Access::parse(access.as_str()?)?))
            })
            .collect()
    }

    pub(crate) fn add(
        &self,
        client: &str,
        new: impl IntoIterator<Item = (String, Access)>,
    ) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let _turn = lock(&self.turn);
        let mut grants = self.of(client);
        for (resource, access) in new {
            grants.add(resource, access);
        }
        let mut all = self.read();
        let given: Map<String, Value> = grants
            .iter()
            .map(|(resource, access)| (resource.to_owned(), Value::from(access.as_str())))
            .collect();
        all.insert(client.to_owned(), Value::Object(given));
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let new = path.with_extension("new");
        fs::write(&new, Value::Object(all).to_string())?;
        fs::rename(&new, path)
    }

    /// Forgets what every client was given.
    pub(crate) fn clear(&self) -> io::Result<()> {
        let _turn = lock(&self.turn);
        match self.path.as_deref().map(fs::remove_file) {
            Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// A file that is damaged gives nothing: the person is asked again.
    fn read(&self) -> Map<String, Value> {
        let text = self
            .path
            .as_deref()
            .and_then(|path| fs::read_to_string(path).ok());
        match text.map(|text| serde_json::from_str(&text)) {
            Some(Ok(Value::Object(all))) => all,
            Some(_) => {
                tracing::warn!("the grants of the app actions are damaged and count as none");
                Map::new()
            }
            None => Map::new(),
        }
    }
}

/// Where the questions of one invocation go.
pub(crate) trait AccessBackend: Send + Sync {
    /// The resources granted.
    fn request<'a>(
        &'a self,
        offers: &'a [Offer],
        multiple: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, ActionError>>;
    fn list(&self) -> BoxFuture<'_, Result<Grants, ActionError>>;
    fn add(&self, created: Vec<(String, Access)>) -> BoxFuture<'_, Result<(), ActionError>>;
}

/// For the command line once the person opened it: nothing to ask.
#[derive(Debug)]
pub(crate) struct OpenAccess;

impl AccessBackend for OpenAccess {
    fn request<'a>(
        &'a self,
        offers: &'a [Offer],
        multiple: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, ActionError>> {
        Box::pin(async move {
            Ok(offers
                .iter()
                .take(if multiple { offers.len() } else { 1 })
                .map(|offer| offer.resource.clone())
                .collect())
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Grants, ActionError>> {
        Box::pin(async { Ok(Grants::all()) })
    }

    fn add(&self, _created: Vec<(String, Access)>) -> BoxFuture<'_, Result<(), ActionError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Asks in a window of the app and keeps the answers in a file.
pub(crate) struct OwnAccess {
    pub(crate) client_id: String,
    pub(crate) client_name: String,
    pub(crate) grants: Arc<GrantFile>,
    pub(crate) asker: Option<Arc<dyn Asker>>,
}

impl fmt::Debug for OwnAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnAccess")
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

impl OwnAccess {
    fn keep(&self, given: Vec<(String, Access)>) {
        if let Err(error) = self.grants.add(&self.client_id, given) {
            tracing::warn!(%error, "what the person allowed was not remembered");
        }
    }
}

impl AccessBackend for OwnAccess {
    fn request<'a>(
        &'a self,
        offers: &'a [Offer],
        multiple: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, ActionError>> {
        Box::pin(async move {
            let grants = self.grants.of(&self.client_id);
            let (held, missing): (Vec<&Offer>, Vec<&Offer>) = offers
                .iter()
                .partition(|offer| grants.allow(&offer.resource, offer.access));
            let mut granted: Vec<String> =
                held.iter().map(|offer| offer.resource.clone()).collect();
            if missing.is_empty() || (!multiple && !held.is_empty()) {
                return Ok(granted);
            }
            let Some(asker) = &self.asker else {
                return Ok(granted);
            };
            let question = Question {
                client: self.client_name.clone(),
                about: About::Access {
                    offers: missing.iter().copied().cloned().collect(),
                    multiple,
                },
                can_remember: !self.client_id.is_empty() && self.grants.keeps(),
            };
            let (places, always) = match asker.ask(question).await {
                Answer::No => return Ok(granted),
                Answer::Once(places) => (places, false),
                Answer::Always(places) => (places, true),
            };
            let chosen: Vec<&Offer> = places
                .iter()
                .filter_map(|place| missing.get(*place).copied())
                .take(if multiple { missing.len() } else { 1 })
                .collect();
            if always {
                self.keep(
                    chosen
                        .iter()
                        .map(|offer| (offer.resource.clone(), offer.access))
                        .collect(),
                );
            }
            granted.extend(chosen.iter().map(|offer| offer.resource.clone()));
            Ok(granted)
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Grants, ActionError>> {
        Box::pin(async move { Ok(self.grants.of(&self.client_id)) })
    }

    fn add(&self, created: Vec<(String, Access)>) -> BoxFuture<'_, Result<(), ActionError>> {
        Box::pin(async move {
            self.keep(created);
            Ok(())
        })
    }
}
