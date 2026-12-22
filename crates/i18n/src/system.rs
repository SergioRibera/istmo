//! Following istmo's system info: preferred languages, locale and
//! regional formats.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::thread::JoinHandle;

use istmo_core::IstmoError;
use istmo_plugins::{Formats, Locale, PreferredLanguages, SystemInfoClient};

use crate::calendar::Weekday;
use crate::format::{FormatPreferences, MeasurementSystem};
use crate::{I18n, Language};

/// The last value of each system info stream.
#[derive(Debug, Clone, Default)]
struct Latest {
    languages: Option<PreferredLanguages>,
    locale: Option<Locale>,
    formats: Option<Formats>,
}

impl Latest {
    fn apply(&self, i18n: &I18n) {
        i18n.set_system_languages(system_languages(
            self.languages.as_ref(),
            self.locale.as_ref(),
        ));
        i18n.set_system_formats(FormatPreferences::from_system(
            self.formats.as_ref(),
            self.locale.as_ref(),
        ));
    }
}

/// The languages the system asks for: its preferred languages, or the
/// locale's language on runtimes that publish no list. Tags that do not
/// parse are skipped.
#[must_use]
pub fn system_languages(
    languages: Option<&PreferredLanguages>,
    locale: Option<&Locale>,
) -> Vec<Language> {
    let tags: Vec<&str> = match (languages, locale) {
        (Some(languages), _) if !languages.tags.is_empty() => {
            languages.tags.iter().map(String::as_str).collect()
        }
        (_, Some(locale)) => vec![locale.bcp47.as_str()],
        _ => Vec::new(),
    };
    tags.into_iter()
        .filter_map(|tag| tag.parse().ok())
        .collect()
}

impl FormatPreferences {
    /// The preferences istmo's `Formats` and `Locale` report; separators
    /// the system leaves empty fall back to the language's.
    #[must_use]
    pub fn from_system(formats: Option<&Formats>, locale: Option<&Locale>) -> Self {
        let mut preferences = Self {
            region: locale.and_then(|l| l.region.clone()),
            ..Self::default()
        };
        if let Some(formats) = formats {
            let separator = |s: &str| (!s.is_empty()).then(|| s.to_owned());
            preferences.uses_24h = Some(formats.uses_24h);
            preferences.first_day_of_week = Weekday::from_iso(formats.first_day_of_week);
            preferences.decimal_separator = separator(&formats.decimal_separator);
            preferences.group_separator = separator(&formats.group_separator);
            preferences.measurement = Some(match formats.measurement {
                istmo_plugins::MeasurementSystem::Metric => MeasurementSystem::Metric,
                istmo_plugins::MeasurementSystem::UsCustomary => MeasurementSystem::UsCustomary,
                istmo_plugins::MeasurementSystem::UkImperial => MeasurementSystem::UkImperial,
            });
        }
        preferences
    }
}

/// Keeps an [`I18n`] in step with the system until dropped; see
/// [`I18n::follow_system`].
#[derive(Debug)]
pub struct SystemFollower {
    stop: Option<flume::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for SystemFollower {
    fn drop(&mut self) {
        // Closing the channel wakes the thread, which then returns.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!(target: "istmo_i18n", "system follower thread panicked");
        }
    }
}

impl I18n {
    /// Apply what `client` holds now, then follow its preferred
    /// languages, locale and formats on a thread (`istmo-i18n-system`)
    /// until the returned follower is dropped or the runtime shuts down.
    ///
    /// On desktop the values come from istmo's `SystemInfoPublisher`,
    /// which the app ticks; on Android and iOS the runtime publishes them.
    ///
    /// # Errors
    ///
    /// When the thread cannot be spawned.
    pub fn follow_system(&self, client: &SystemInfoClient) -> std::io::Result<SystemFollower> {
        let latest = Latest {
            languages: client.current_languages().ok().flatten(),
            locale: client.current_locale().ok().flatten(),
            formats: client.current_formats().ok().flatten(),
        };
        latest.apply(self);
        let (stop, stopped) = flume::bounded(1);
        let i18n = self.clone();
        let client = client.clone();
        let thread = std::thread::Builder::new()
            .name("istmo-i18n-system".to_owned())
            .spawn(move || pollster::block_on(follow(&i18n, &client, latest, &stopped)))?;
        Ok(SystemFollower {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

enum Event {
    Stop,
    Languages(Result<PreferredLanguages, IstmoError>),
    Locale(Result<Locale, IstmoError>),
    Formats(Result<Formats, IstmoError>),
}

type Next<'a, T> = Pin<Box<dyn Future<Output = Result<T, IstmoError>> + Send + 'a>>;

async fn follow(
    i18n: &I18n,
    client: &SystemInfoClient,
    mut latest: Latest,
    stopped: &flume::Receiver<()>,
) {
    let languages = client.languages_stream();
    let locales = client.locale_stream();
    let formats = client.formats_stream();
    let mut stop = Box::pin(stopped.recv_async());
    let mut next_languages: Next<'_, PreferredLanguages> = Box::pin(languages.recv_async());
    let mut next_locale: Next<'_, Locale> = Box::pin(locales.recv_async());
    let mut next_formats: Next<'_, Formats> = Box::pin(formats.recv_async());
    loop {
        let event = std::future::poll_fn(|cx| {
            if stop.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Event::Stop);
            }
            if let Poll::Ready(value) = next_languages.as_mut().poll(cx) {
                return Poll::Ready(Event::Languages(value));
            }
            if let Poll::Ready(value) = next_locale.as_mut().poll(cx) {
                return Poll::Ready(Event::Locale(value));
            }
            if let Poll::Ready(value) = next_formats.as_mut().poll(cx) {
                return Poll::Ready(Event::Formats(value));
            }
            Poll::Pending
        })
        .await;
        let outcome = match event {
            Event::Stop => return,
            Event::Languages(value) => {
                next_languages = Box::pin(languages.recv_async());
                value.map(|v| latest.languages = Some(v))
            }
            Event::Locale(value) => {
                next_locale = Box::pin(locales.recv_async());
                value.map(|v| latest.locale = Some(v))
            }
            Event::Formats(value) => {
                next_formats = Box::pin(formats.recv_async());
                value.map(|v| latest.formats = Some(v))
            }
        };
        match outcome {
            Ok(()) => latest.apply(i18n),
            // The runtime is gone: nothing more will come.
            Err(IstmoError::ChannelClosed) => return,
            Err(err) => tracing::warn!(target: "istmo_i18n", "system info: {err}"),
        }
    }
}
