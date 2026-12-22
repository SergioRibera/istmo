//! Catalog checks shared by the build script and tests.
//!
//! Every file parses, no message is defined twice, and every language
//! has exactly the messages of the reference language, each reading the
//! same variables.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};

/// Fluent sources of one language: its tag and `(file name, text)` pairs.
pub type LanguageSources<'a> = (&'a str, &'a [(&'a str, &'a str)]);

/// One thing wrong with a set of catalogs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Problem {
    /// The reference language has no folder.
    NoReference {
        /// The reference tag.
        reference: String,
    },
    /// A folder name is not a language tag.
    BadLanguage {
        /// The folder name.
        tag: String,
    },
    /// A file does not parse.
    Syntax {
        /// Language of the file.
        language: String,
        /// The file.
        file: String,
        /// The parser's messages.
        errors: Vec<String>,
    },
    /// A message or term is defined twice in one language.
    Duplicate {
        /// Language of the file.
        language: String,
        /// The second file defining it.
        file: String,
        /// The id (terms start with `-`).
        id: String,
    },
    /// A message of the reference language is missing.
    Missing {
        /// Language lacking it.
        language: String,
        /// The message id.
        id: String,
    },
    /// A message the reference language does not have.
    Extra {
        /// Language having it.
        language: String,
        /// The message id.
        id: String,
    },
    /// A message reads other variables than in the reference language.
    Arguments {
        /// Language that differs.
        language: String,
        /// The message id.
        id: String,
        /// Variables of the reference message.
        expected: BTreeSet<String>,
        /// Variables of this language's message.
        found: BTreeSet<String>,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoReference { reference } => {
                write!(f, "reference language `{reference}` has no catalog")
            }
            Self::BadLanguage { tag } => write!(f, "`{tag}` is not a language tag"),
            Self::Syntax {
                language,
                file,
                errors,
            } => write!(f, "{language}/{file}: {}", errors.join("; ")),
            Self::Duplicate { language, file, id } => {
                write!(f, "{language}/{file}: `{id}` is defined twice")
            }
            Self::Missing { language, id } => write!(f, "{language}: `{id}` is missing"),
            Self::Extra { language, id } => {
                write!(f, "{language}: `{id}` is not in the reference language")
            }
            Self::Arguments {
                language,
                id,
                expected,
                found,
            } => write!(
                f,
                "{language}: `{id}` reads {found:?}, the reference reads {expected:?}"
            ),
        }
    }
}

/// Every [`Problem`] found in a set of catalogs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// The problems, in the order found.
    pub problems: Vec<Problem>,
}

impl Report {
    /// Whether nothing is wrong.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }

    /// `Ok` when clean.
    ///
    /// # Errors
    ///
    /// The report itself when it has problems.
    pub fn into_result(self) -> Result<(), Self> {
        if self.is_clean() { Ok(()) } else { Err(self) }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for problem in &self.problems {
            writeln!(f, "{problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Report {}

/// Messages of one language: id → variables read.
pub(crate) type Messages = BTreeMap<String, BTreeSet<String>>;

/// Check `languages` against `reference`.
#[must_use]
pub fn check(languages: &[LanguageSources<'_>], reference: &str) -> Report {
    let mut report = Report::default();
    let mut parsed = Vec::with_capacity(languages.len());
    for (tag, files) in languages {
        if tag.parse::<crate::Language>().is_err() {
            report.problems.push(Problem::BadLanguage {
                tag: (*tag).to_owned(),
            });
        }
        parsed.push((*tag, messages(tag, files, &mut report.problems)));
    }
    let Some((_, expected)) = parsed.iter().find(|(tag, _)| *tag == reference) else {
        report.problems.push(Problem::NoReference {
            reference: reference.to_owned(),
        });
        return report;
    };
    for (tag, found) in parsed.iter().filter(|(tag, _)| *tag != reference) {
        let language = (*tag).to_owned();
        for (id, vars) in expected {
            match found.get(id) {
                None => report.problems.push(Problem::Missing {
                    language: language.clone(),
                    id: id.clone(),
                }),
                Some(other) if other != vars => report.problems.push(Problem::Arguments {
                    language: language.clone(),
                    id: id.clone(),
                    expected: vars.clone(),
                    found: other.clone(),
                }),
                Some(_) => {}
            }
        }
        for id in found.keys().filter(|id| !expected.contains_key(*id)) {
            report.problems.push(Problem::Extra {
                language: language.clone(),
                id: id.clone(),
            });
        }
    }
    report
}

/// Messages (and terms, as `-id`) of one language with their variables.
pub(crate) fn messages(
    language: &str,
    files: &[(&str, &str)],
    problems: &mut Vec<Problem>,
) -> Messages {
    let mut out = Messages::new();
    for (file, source) in files {
        let resource = match fluent_syntax::parser::parse(*source) {
            Ok(resource) => resource,
            Err((resource, errors)) => {
                problems.push(Problem::Syntax {
                    language: language.to_owned(),
                    file: (*file).to_owned(),
                    errors: errors.iter().map(|e| format!("{e:?}")).collect(),
                });
                resource
            }
        };
        for entry in resource.body {
            let (id, value, attributes) = match entry {
                Entry::Message(message) => (
                    message.id.name.to_owned(),
                    message.value,
                    message.attributes,
                ),
                Entry::Term(term) => (
                    format!("-{}", term.id.name),
                    Some(term.value),
                    term.attributes,
                ),
                _ => continue,
            };
            let mut vars = BTreeSet::new();
            if let Some(value) = &value {
                pattern_vars(value, &mut vars);
            }
            for attribute in &attributes {
                pattern_vars(&attribute.value, &mut vars);
            }
            if out.insert(id.clone(), vars).is_some() {
                problems.push(Problem::Duplicate {
                    language: language.to_owned(),
                    file: (*file).to_owned(),
                    id,
                });
            }
        }
    }
    out
}

fn pattern_vars(pattern: &Pattern<&str>, vars: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_vars(expression, vars);
        }
    }
}

fn expression_vars(expression: &Expression<&str>, vars: &mut BTreeSet<String>) {
    match expression {
        Expression::Select { selector, variants } => {
            inline_vars(selector, vars);
            for variant in variants {
                pattern_vars(&variant.value, vars);
            }
        }
        Expression::Inline(inline) => inline_vars(inline, vars),
    }
}

fn inline_vars(inline: &InlineExpression<&str>, vars: &mut BTreeSet<String>) {
    match inline {
        InlineExpression::VariableReference { id } => {
            vars.insert(id.name.to_owned());
        }
        InlineExpression::Placeable { expression } => expression_vars(expression, vars),
        InlineExpression::FunctionReference { arguments, .. } => {
            for argument in &arguments.positional {
                inline_vars(argument, vars);
            }
            for argument in &arguments.named {
                inline_vars(&argument.value, vars);
            }
        }
        // Variables passed to a term are local to it, not the message's.
        InlineExpression::StringLiteral { .. }
        | InlineExpression::NumberLiteral { .. }
        | InlineExpression::MessageReference { .. }
        | InlineExpression::TermReference { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{Problem, check};

    const EN: &str = "hello = Hello, { $name }!\nitems = { $count ->\n [one] One item\n *[other] { $count } items\n}\nonly-en = Only here\n";
    const ES: &str = "hello = ¡Hola, { $nombre }!\nitems = { $count ->\n [one] Un elemento\n *[other] { $count } elementos\n}\nextra = Extra\n";

    #[test]
    fn missing_extra_and_argument_mismatches_are_reported() {
        let report = check(
            &[("en", &[("app.ftl", EN)]), ("es", &[("app.ftl", ES)])],
            "en",
        );
        assert!(report.problems.contains(&Problem::Missing {
            language: "es".into(),
            id: "only-en".into()
        }));
        assert!(report.problems.contains(&Problem::Extra {
            language: "es".into(),
            id: "extra".into()
        }));
        assert!(
            report
                .problems
                .iter()
                .any(|p| matches!(p, Problem::Arguments { id, .. } if id == "hello"))
        );
        assert_eq!(report.problems.len(), 3, "{report}");
    }

    #[test]
    fn syntax_duplicates_and_bad_tags() {
        let report = check(
            &[
                (
                    "en",
                    &[("a.ftl", "a = A\n"), ("b.ftl", "a = B\nbroken = {\n")],
                ),
                ("not a tag", &[]),
            ],
            "en",
        );
        assert!(
            report
                .problems
                .iter()
                .any(|p| matches!(p, Problem::Duplicate { id, .. } if id == "a"))
        );
        assert!(
            report
                .problems
                .iter()
                .any(|p| matches!(p, Problem::Syntax { .. }))
        );
        assert!(
            report
                .problems
                .iter()
                .any(|p| matches!(p, Problem::BadLanguage { .. }))
        );
        assert!(!check(&[("es", &[])], "en").is_clean());
    }
}
