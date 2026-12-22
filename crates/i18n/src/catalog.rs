//! One crate's Fluent messages in every language it ships.

use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt;
use std::sync::OnceLock;

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::types::{FluentNumber, FluentNumberOptions, FluentNumberStyle};
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};

use crate::format::{FormatPreferences, Formatter, Fraction};
use crate::{I18n, Language};

/// What [`build::emit`](crate::build::emit) writes and
/// [`catalog!`](crate::catalog) embeds: the reference language and, per
/// language tag, `(file name, Fluent source)` pairs.
pub type Embedded = (
    &'static str,
    &'static [(&'static str, &'static [(&'static str, &'static str)])],
);

type Bundle = FluentBundle<FluentResource>;

/// One crate's messages in every language it ships, parsed on first use.
///
/// Usually declared by [`catalog!`](crate::catalog) and read through
/// [`t!`](crate::t).
pub struct Catalog {
    embedded: Embedded,
    bundles: OnceLock<Vec<(Language, Bundle)>>,
}

impl fmt::Debug for Catalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let languages: Vec<_> = self.embedded.1.iter().map(|(tag, _)| *tag).collect();
        f.debug_struct("Catalog")
            .field("reference", &self.embedded.0)
            .field("languages", &languages)
            .finish_non_exhaustive()
    }
}

/// A message argument: a number (plural selectors choose on it, and it
/// is shown with the user's separators) or text.
#[derive(Debug, Clone, PartialEq)]
pub struct Arg(FluentValue<'static>);

impl Arg {
    /// A number shown with up to three fraction digits.
    #[must_use]
    pub fn number(value: f64) -> Self {
        Self::number_with(value, Fraction::up_to(3))
    }

    /// A number shown with `fraction` digits; plural selection sees the
    /// digits shown (`1.0` is not `one` in English).
    #[must_use]
    pub fn number_with(value: f64, fraction: Fraction) -> Self {
        let options = FluentNumberOptions {
            minimum_fraction_digits: Some(usize::from(fraction.min())),
            maximum_fraction_digits: Some(usize::from(fraction.max())),
            ..FluentNumberOptions::default()
        };
        Self(FluentValue::Number(FluentNumber::new(value, options)))
    }

    /// Text shown as is.
    #[must_use]
    pub fn text(value: impl Into<String>) -> Self {
        Self(FluentValue::from(value.into()))
    }
}

impl From<&str> for Arg {
    fn from(value: &str) -> Self {
        Self::text(value)
    }
}

impl From<String> for Arg {
    fn from(value: String) -> Self {
        Self::text(value)
    }
}

impl From<f64> for Arg {
    fn from(value: f64) -> Self {
        Self::number(value)
    }
}

impl From<i64> for Arg {
    #[expect(
        clippy::cast_precision_loss,
        reason = "counts shown to people stay far below 2^53"
    )]
    fn from(value: i64) -> Self {
        Self::number_with(value as f64, Fraction::NONE)
    }
}

thread_local! {
    /// The formatter numbers inside messages use while a message of this
    /// thread is being formatted: fluent-bundle takes a plain `fn` as
    /// formatter, which cannot carry it.
    static NUMBERS: RefCell<Option<Formatter>> = const { RefCell::new(None) };
}

/// Sets [`NUMBERS`] for its lifetime, restoring the previous value (a
/// message formatted inside another one's argument).
struct NumbersScope(Option<Formatter>);

impl NumbersScope {
    fn enter(formatter: &Formatter) -> Self {
        Self(NUMBERS.with(|cell| cell.replace(Some(formatter.clone()))))
    }
}

impl Drop for NumbersScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        NUMBERS.with(|cell| *cell.borrow_mut() = previous);
    }
}

/// fluent-bundle formatter hook: numbers with the user's separators.
fn format_number<M>(value: &FluentValue<'_>, _memoizer: &M) -> Option<String> {
    let FluentValue::Number(number) = value else {
        return None;
    };
    let options = &number.options;
    let min = options.minimum_fraction_digits.unwrap_or(0);
    let max = options
        .maximum_fraction_digits
        .unwrap_or_else(|| min.max(3));
    let fraction = Fraction::between(
        u8::try_from(min).unwrap_or(u8::MAX),
        u8::try_from(max).unwrap_or(u8::MAX),
    );
    NUMBERS.with(|cell| {
        let formatter = cell.borrow();
        let formatter = formatter.as_ref()?;
        Some(match options.style {
            FluentNumberStyle::Percent => formatter.percent(number.value, fraction),
            FluentNumberStyle::Decimal | FluentNumberStyle::Currency => {
                formatter.number_with(number.value, fraction, options.use_grouping)
            }
        })
    })
}

impl Catalog {
    /// A catalog of `embedded` sources, parsed on first use.
    #[must_use]
    pub const fn new(embedded: Embedded) -> Self {
        Self {
            embedded,
            bundles: OnceLock::new(),
        }
    }

    /// The reference language: the last fallback of every lookup.
    #[must_use]
    pub fn reference(&self) -> Language {
        parse_tag(self.embedded.0)
    }

    /// Every language the catalog ships, the reference among them.
    #[must_use]
    pub fn languages(&self) -> Vec<Language> {
        self.bundles()
            .iter()
            .map(|(lang, _)| lang.clone())
            .collect()
    }

    /// The embedded sources, for [`check`](crate::check::check).
    #[must_use]
    pub const fn sources(&self) -> Embedded {
        self.embedded
    }

    /// Run the build-time checks again on the embedded sources.
    #[must_use]
    pub fn check(&self) -> crate::check::Report {
        crate::check::check(self.embedded.1, self.embedded.0)
    }

    /// Whether `language` has message `id` (no fallback).
    #[must_use]
    pub fn has(&self, language: &Language, id: &str) -> bool {
        self.bundle(language)
            .is_some_and(|bundle| bundle.has_message(id))
    }

    /// Message `id` in the language of the process-wide
    /// [`I18n::global`], through its fallback chain.
    #[must_use]
    pub fn text(&self, id: &str) -> String {
        self.text_in(I18n::global(), id, &[])
    }

    /// [`text`](Self::text) with `args` for the message's variables.
    #[must_use]
    pub fn text_with(&self, id: &str, args: &[(&str, Arg)]) -> String {
        self.text_in(I18n::global(), id, args)
    }

    /// Message `id` in the language of `i18n`, through its fallback
    /// chain, then this catalog's reference language; the id itself when
    /// no language has it.
    #[must_use]
    pub fn text_in(&self, i18n: &I18n, id: &str, args: &[(&str, Arg)]) -> String {
        let snapshot = i18n.snapshot();
        self.resolve(&snapshot.chain, &snapshot.formatter, id, args)
    }

    /// Message `id` in `language` (then its bare language, then the
    /// reference), formatting numbers with `language`'s defaults.
    #[must_use]
    pub fn text_for(&self, language: &Language, id: &str, args: &[(&str, Arg)]) -> String {
        let formatter = Formatter::new(language, &FormatPreferences::default());
        self.resolve(std::slice::from_ref(language), &formatter, id, args)
    }

    fn resolve(
        &self,
        chain: &[Language],
        formatter: &Formatter,
        id: &str,
        args: &[(&str, Arg)],
    ) -> String {
        let fluent_args = (!args.is_empty()).then(|| {
            let mut fluent = FluentArgs::with_capacity(args.len());
            for (name, Arg(value)) in args {
                fluent.set(*name, value.clone());
            }
            fluent
        });
        let reference = self.reference();
        let candidates = chain
            .iter()
            .flat_map(|lang| [Some(lang.clone()), lang.parent()])
            .flatten()
            .chain(std::iter::once(reference));
        let _numbers = NumbersScope::enter(formatter);
        for language in candidates {
            let Some(bundle) = self.bundle(&language) else {
                continue;
            };
            let Some(pattern) = bundle.get_message(id).and_then(|m| m.value()) else {
                continue;
            };
            let mut errors = Vec::new();
            let text = bundle.format_pattern(pattern, fluent_args.as_ref(), &mut errors);
            if !errors.is_empty() {
                tracing::warn!(target: "istmo_i18n", "formatting {id} in {language}: {errors:?}");
            }
            return Cow::into_owned(text);
        }
        tracing::warn!(target: "istmo_i18n", "no language has message {id}");
        id.to_owned()
    }

    fn bundle(&self, language: &Language) -> Option<&Bundle> {
        self.bundles()
            .iter()
            .find(|(lang, _)| lang == language)
            .map(|(_, bundle)| bundle)
    }

    fn bundles(&self) -> &[(Language, Bundle)] {
        self.bundles.get_or_init(|| {
            self.embedded
                .1
                .iter()
                .map(|(tag, files)| {
                    let language = parse_tag(tag);
                    (language.clone(), bundle(&language, files))
                })
                .collect()
        })
    }
}

/// Tags were checked at build time; a bad one (a hand-built
/// [`Embedded`]) still gets a bundle, under `und`.
fn parse_tag(tag: &str) -> Language {
    tag.parse().unwrap_or_else(|err| {
        tracing::warn!(target: "istmo_i18n", "{err}");
        Language::from(unic_langid::LanguageIdentifier::default())
    })
}

fn bundle(language: &Language, files: &[(&str, &str)]) -> Bundle {
    let mut bundle = Bundle::new_concurrent(vec![language.id().clone()]);
    // Isolation marks around placeables keep mixed-direction text in
    // order, but canvas text engines draw them as stray glyphs: only
    // right-to-left languages get them.
    bundle.set_use_isolating(language.is_rtl());
    bundle.set_formatter(Some(format_number));
    if let Err(err) = bundle.add_builtins() {
        tracing::warn!(target: "istmo_i18n", "adding NUMBER to {language}: {err:?}");
    }
    for (file, source) in files {
        // Syntax errors and duplicates were refused at build time;
        // whatever parsed is still served.
        let resource =
            FluentResource::try_new((*source).to_owned()).unwrap_or_else(|(resource, errors)| {
                tracing::warn!(target: "istmo_i18n", "{language}/{file}: {errors:?}");
                resource
            });
        bundle.add_resource_overriding(resource);
    }
    bundle
}
