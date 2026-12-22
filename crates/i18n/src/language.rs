//! Language tags and negotiation.

use std::fmt;
use std::str::FromStr;

use fluent_langneg::NegotiationStrategy;
use unic_langid::LanguageIdentifier;

/// A BCP-47 language tag such as `es`, `es-AR` or `zh-Hans-CN`.
///
/// Parsing is lenient about what platforms report: POSIX locales
/// (`es_AR.UTF-8`, `de_DE@euro`) are read as their BCP-47 equivalent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Language(LanguageIdentifier);

/// A string that is not a language tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageError {
    tag: String,
}

impl fmt::Display for LanguageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a language tag", self.tag)
    }
}

impl std::error::Error for LanguageError {}

impl Language {
    /// The primary language subtag, lower case: `es` for `es-AR`.
    #[must_use]
    pub fn primary(&self) -> &str {
        self.0.language.as_str()
    }

    /// The region subtag, upper case, if any: `AR` for `es-AR`.
    #[must_use]
    pub fn region(&self) -> Option<&str> {
        self.0
            .region
            .as_ref()
            .map(unic_langid::subtags::Region::as_str)
    }

    /// Whether text in this language runs right to left.
    #[must_use]
    pub fn is_rtl(&self) -> bool {
        matches!(
            self.0.character_direction(),
            unic_langid::CharacterDirection::RTL
        )
    }

    /// The tag without region, script or variants (`es` for `es-AR`),
    /// `None` when it has none to drop.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        let bare = LanguageIdentifier::from_parts(self.0.language, None, None, &[]);
        (bare != self.0).then_some(Self(bare))
    }

    pub(crate) const fn id(&self) -> &LanguageIdentifier {
        &self.0
    }

    /// The languages of `available` to use for `requested` (most
    /// preferred first), best match first, then `default`. Matching
    /// ignores what the request does not specify (`es` takes `es-ES`
    /// when that is all there is) and falls back from a region to the
    /// bare language (`es-AR` takes `es`).
    #[must_use]
    pub fn negotiate(requested: &[Self], available: &[Self], default: &Self) -> Vec<Self> {
        let requested: Vec<_> = requested.iter().map(|l| l.0.clone()).collect();
        let available: Vec<_> = available.iter().map(|l| l.0.clone()).collect();
        let mut chosen: Vec<Self> = fluent_langneg::negotiate_languages(
            &requested,
            &available,
            Some(&default.0),
            NegotiationStrategy::Filtering,
        )
        .into_iter()
        .map(|id| Self(id.clone()))
        .collect();
        if !chosen.contains(default) {
            chosen.push(default.clone());
        }
        chosen
    }
}

impl FromStr for Language {
    type Err = LanguageError;

    fn from_str(tag: &str) -> Result<Self, Self::Err> {
        // POSIX: `language[_territory][.codeset][@modifier]`.
        let bcp47 = tag
            .split(['.', '@'])
            .next()
            .unwrap_or_default()
            .replace('_', "-");
        if bcp47.is_empty() || bcp47.eq_ignore_ascii_case("C") || bcp47 == "POSIX" {
            return Err(LanguageError {
                tag: tag.to_owned(),
            });
        }
        bcp47
            .parse::<LanguageIdentifier>()
            .ok()
            .filter(|id| id.language.as_str() != "und")
            .map(Self)
            .ok_or_else(|| LanguageError {
                tag: tag.to_owned(),
            })
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<LanguageIdentifier> for Language {
    fn from(id: LanguageIdentifier) -> Self {
        Self(id)
    }
}

#[cfg(test)]
mod tests {
    use super::Language;

    fn lang(tag: &str) -> Language {
        tag.parse().unwrap()
    }

    #[test]
    fn platform_tags_parse() {
        assert_eq!(lang("es_AR.UTF-8"), lang("es-AR"));
        assert_eq!(lang("de_DE@euro").region(), Some("DE"));
        assert_eq!(lang("pt-br").to_string(), "pt-BR");
        assert!("C".parse::<Language>().is_err());
        assert!("".parse::<Language>().is_err());
        assert!(lang("ar").is_rtl());
        assert_eq!(lang("es-AR").parent(), Some(lang("es")));
        assert_eq!(lang("es").parent(), None);
    }

    #[test]
    fn negotiation_falls_back_by_region_then_default() {
        let available = [lang("en"), lang("es"), lang("pt-BR")];
        let en = lang("en");
        assert_eq!(
            Language::negotiate(&[lang("es-AR"), lang("en")], &available, &en),
            [lang("es"), lang("en")]
        );
        assert_eq!(
            Language::negotiate(&[lang("pt")], &available, &en),
            [lang("pt-BR"), lang("en")]
        );
        assert_eq!(
            Language::negotiate(&[lang("ja")], &available, &en),
            [lang("en")]
        );
    }
}
