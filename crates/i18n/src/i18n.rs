//! The interface language and regional preferences, and who to tell
//! when they change.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use crate::Language;
use crate::format::{FormatPreferences, Formatter};

/// The interface language and regional preferences of an app, and a
/// feed of their changes.
///
/// The language is negotiated from, most preferred first, the app's
/// choice ([`set_language`](Self::set_language)) and the system's
/// preferred languages ([`set_system_languages`](Self::set_system_languages),
/// or `follow_system` with the `istmo` feature)
/// against the languages the app ships ([`set_supported`](Self::set_supported)),
/// ending at the default language. That ordered list is the fallback
/// chain every [`Catalog`](crate::Catalog) looks messages up through.
///
/// Cheap to clone: clones share state. [`I18n::global`] is the instance
/// [`t!`](crate::t) reads.
#[derive(Clone)]
pub struct I18n {
    inner: Arc<Inner>,
}

struct Inner {
    settings: Mutex<Settings>,
    snapshot: RwLock<Arc<Snapshot>>,
    generation: AtomicU64,
    watchers: Mutex<Vec<flume::Sender<()>>>,
}

#[derive(Clone)]
struct Settings {
    default: Language,
    supported: Vec<Language>,
    chosen: Option<Language>,
    system: Vec<Language>,
    system_formats: FormatPreferences,
    format_overrides: FormatPreferences,
}

/// Everything a lookup or a format reads, swapped whole on a change.
pub(crate) struct Snapshot {
    pub(crate) chain: Vec<Language>,
    pub(crate) formatter: Formatter,
    preferences: FormatPreferences,
}

impl fmt::Debug for I18n {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snapshot = self.snapshot();
        f.debug_struct("I18n")
            .field("chain", &snapshot.chain)
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}

impl Default for I18n {
    /// English as the default language.
    fn default() -> Self {
        Self::new("en".parse().expect("invariant: `en` is a language tag"))
    }
}

impl I18n {
    /// State with `default` as the last fallback and nothing else known.
    #[must_use]
    pub fn new(default: Language) -> Self {
        let settings = Settings {
            default,
            supported: Vec::new(),
            chosen: None,
            system: Vec::new(),
            system_formats: FormatPreferences::default(),
            format_overrides: FormatPreferences::default(),
        };
        let snapshot = settings.snapshot();
        Self {
            inner: Arc::new(Inner {
                settings: Mutex::new(settings),
                snapshot: RwLock::new(Arc::new(snapshot)),
                generation: AtomicU64::new(0),
                watchers: Mutex::new(Vec::new()),
            }),
        }
    }

    /// The process-wide instance (default language English), the one
    /// [`t!`](crate::t) and [`Catalog::text`](crate::Catalog::text) read.
    #[must_use]
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<I18n> = OnceLock::new();
        GLOBAL.get_or_init(Self::default)
    }

    /// The languages the app ships (usually its catalog's
    /// [`languages`](crate::Catalog::languages)). Until this is called
    /// any requested language is taken as is.
    pub fn set_supported(&self, languages: impl IntoIterator<Item = Language>) {
        let languages: Vec<_> = languages.into_iter().collect();
        self.update(|s| s.supported = languages);
    }

    /// The app's own choice (a language picker), over the system's;
    /// `None` follows the system again.
    pub fn set_language(&self, language: Option<Language>) {
        self.update(|s| s.chosen = language);
    }

    /// The app's choice, if any.
    #[must_use]
    pub fn chosen_language(&self) -> Option<Language> {
        self.settings().chosen
    }

    /// The system's preferred languages, most preferred first.
    pub fn set_system_languages(&self, languages: impl IntoIterator<Item = Language>) {
        let languages: Vec<_> = languages.into_iter().collect();
        self.update(|s| s.system = languages);
    }

    /// The system's regional settings.
    pub fn set_system_formats(&self, preferences: FormatPreferences) {
        self.update(|s| s.system_formats = preferences);
    }

    /// The app's regional choices (a unit picker), over the system's;
    /// fields left `None` follow the system.
    pub fn set_format_overrides(&self, preferences: FormatPreferences) {
        self.update(|s| s.format_overrides = preferences);
    }

    /// The app's regional choices.
    #[must_use]
    pub fn format_overrides(&self) -> FormatPreferences {
        self.settings().format_overrides
    }

    /// The interface language: the head of the fallback chain.
    #[must_use]
    pub fn language(&self) -> Language {
        self.snapshot()
            .chain
            .first()
            .cloned()
            .unwrap_or_else(|| self.settings().default)
    }

    /// The languages messages are looked up in, in order.
    #[must_use]
    pub fn fallback_chain(&self) -> Vec<Language> {
        self.snapshot().chain.clone()
    }

    /// Formatting for the interface language and the merged regional
    /// preferences (the app's over the system's).
    #[must_use]
    pub fn formatter(&self) -> Formatter {
        self.snapshot().formatter.clone()
    }

    /// The merged regional preferences.
    #[must_use]
    pub fn preferences(&self) -> FormatPreferences {
        self.snapshot().preferences.clone()
    }

    /// Counts changes of the language or the regional preferences: a key
    /// to remount localized views on.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    /// A feed that wakes after every change. Changes coalesce: a reader
    /// that falls behind gets one wake-up and reads the state then.
    #[must_use]
    pub fn changes(&self) -> Changes {
        let (tx, rx) = flume::bounded(1);
        self.inner
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);
        Changes {
            rx,
            i18n: self.clone(),
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.inner
            .snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn settings(&self) -> Settings {
        self.inner
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Apply `change`, rebuild the snapshot and wake the watchers when
    /// what lookups or formats see changed.
    #[expect(
        clippy::significant_drop_tightening,
        reason = "the settings lock is held until the snapshot is written so concurrent updates land in order"
    )]
    fn update(&self, change: impl FnOnce(&mut Settings)) {
        let snapshot = {
            let mut settings = self
                .inner
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            change(&mut settings);
            let next = settings.snapshot();
            let mut current = self
                .inner
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            if current.chain == next.chain && current.preferences == next.preferences {
                return;
            }
            *current = Arc::new(next);
            Arc::clone(&current)
        };
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
        tracing::debug!(target: "istmo_i18n", "language chain {:?}", snapshot.chain);
        self.inner
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|tx| match tx.try_send(()) {
                Ok(()) | Err(flume::TrySendError::Full(())) => true,
                Err(flume::TrySendError::Disconnected(())) => false,
            });
    }
}

impl Settings {
    fn requested(&self) -> Vec<Language> {
        let mut requested = Vec::with_capacity(self.system.len() + 1);
        for language in self.chosen.iter().chain(&self.system) {
            if !requested.contains(language) {
                requested.push(language.clone());
            }
        }
        requested
    }

    fn snapshot(&self) -> Snapshot {
        let requested = self.requested();
        let chain = if self.supported.is_empty() {
            let mut chain = requested;
            if !chain.contains(&self.default) {
                chain.push(self.default.clone());
            }
            chain
        } else {
            Language::negotiate(&requested, &self.supported, &self.default)
        };
        let preferences = self.format_overrides.clone().or(&self.system_formats);
        let language = chain.first().unwrap_or(&self.default);
        Snapshot {
            formatter: Formatter::new(language, &preferences),
            chain,
            preferences,
        }
    }
}

/// Wakes after changes of an [`I18n`]; see [`I18n::changes`].
#[derive(Debug)]
pub struct Changes {
    rx: flume::Receiver<()>,
    i18n: I18n,
}

impl Changes {
    /// Block until the next change; the generation after it.
    #[must_use]
    pub fn recv(&self) -> u64 {
        // The sender lives in the `I18n` this feed holds: never closed.
        let _ = self.rx.recv();
        self.i18n.generation()
    }

    /// Async variant of [`recv`](Self::recv).
    pub async fn recv_async(&self) -> u64 {
        let _ = self.rx.recv_async().await;
        self.i18n.generation()
    }

    /// The generation if a change happened since the last receive.
    #[must_use]
    pub fn try_recv(&self) -> Option<u64> {
        self.rx.try_recv().ok().map(|()| self.i18n.generation())
    }
}

#[cfg(test)]
mod tests {
    use super::I18n;
    use crate::Language;
    use crate::format::FormatPreferences;

    fn lang(tag: &str) -> Language {
        tag.parse().unwrap()
    }

    #[test]
    fn chain_negotiates_choice_system_and_default() {
        let i18n = I18n::default();
        assert_eq!(i18n.language(), lang("en"));
        i18n.set_supported([lang("en"), lang("es"), lang("fr")]);
        i18n.set_system_languages([lang("de-AT"), lang("es-AR")]);
        assert_eq!(i18n.fallback_chain(), [lang("es"), lang("en")]);
        i18n.set_language(Some(lang("fr")));
        assert_eq!(i18n.fallback_chain(), [lang("fr"), lang("es"), lang("en")]);
        i18n.set_language(None);
        assert_eq!(i18n.language(), lang("es"));
    }

    #[test]
    fn changes_wake_and_coalesce() {
        let i18n = I18n::default();
        let changes = i18n.changes();
        assert_eq!(changes.try_recv(), None);
        i18n.set_system_languages([lang("es")]);
        i18n.set_system_languages([lang("fr")]);
        assert_eq!(changes.try_recv(), Some(2));
        assert_eq!(changes.try_recv(), None);
        // No visible change, no wake-up.
        i18n.set_system_languages([lang("fr")]);
        assert_eq!(changes.try_recv(), None);
        i18n.set_format_overrides(FormatPreferences {
            uses_24h: Some(false),
            ..FormatPreferences::default()
        });
        assert_eq!(changes.try_recv(), Some(3));
        assert!(!i18n.formatter().uses_24h());
    }
}
