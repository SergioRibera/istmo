//! Build-script half: find a crate's Fluent files, check them and write
//! the list [`catalog!`](crate::catalog) embeds.
//!
//! ```toml
//! [build-dependencies]
//! istmo-i18n = { version = "…", default-features = false }
//! ```
//!
//! ```no_run
//! // build.rs, inside `fn main`:
//! istmo_i18n::build::emit();
//! ```

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// File the generated list is written to, under `OUT_DIR`.
pub const OUTPUT: &str = "istmo_i18n_catalog.rs";

/// Where the catalogs are and which language is the reference.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Options {
    /// Folder holding `<language>/*.ftl`, relative to the crate manifest.
    pub dir: PathBuf,
    /// Language every other one is checked against, and the last
    /// fallback of every lookup.
    pub reference: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("locales"),
            reference: "en".to_owned(),
        }
    }
}

impl Options {
    /// Catalogs under `dir` instead of `locales`.
    #[must_use]
    pub fn with_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = dir.into();
        self
    }

    /// `reference` instead of `en` as the reference language.
    #[must_use]
    pub fn with_reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = reference.into();
        self
    }
}

/// [`emit_with`] the default [`Options`]: `locales/`, reference `en`.
///
/// # Panics
///
/// As [`emit_with`].
pub fn emit() {
    emit_with(&Options::default());
}

/// Check `<dir>/<language>/*.ftl` and write the list
/// [`catalog!`](crate::catalog) embeds. Call from `build.rs`.
///
/// # Panics
///
/// Fails the build when the folder is missing or unreadable, a folder is
/// not a language tag, a file does not parse, a message is defined
/// twice, or a language misses messages of the reference language, has
/// messages it lacks, or reads other variables in one.
pub fn emit_with(options: &Options) {
    let manifest =
        std::env::var_os("CARGO_MANIFEST_DIR").expect("invariant: cargo sets CARGO_MANIFEST_DIR");
    let out = std::env::var_os("OUT_DIR").expect("invariant: cargo sets OUT_DIR");
    let root = Path::new(&manifest).join(&options.dir);
    println!("cargo::rerun-if-changed={}", root.display());

    let list = prepare(&root, options);
    std::fs::write(Path::new(&out).join(OUTPUT), list).expect("invariant: OUT_DIR is writable");
}

/// Check the catalogs under `root` and render the list to embed.
fn prepare(root: &Path, options: &Options) -> String {
    let languages = discover(root);
    let texts: Vec<(String, Vec<(String, String)>)> = languages
        .iter()
        .map(|(tag, files)| {
            let texts = files
                .iter()
                .map(|file| {
                    println!("cargo::rerun-if-changed={}", file.display());
                    let text = fs::read_to_string(file)
                        .unwrap_or_else(|err| panic!("{}: {err}", file.display()));
                    (file_name(file), text)
                })
                .collect();
            (tag.clone(), texts)
        })
        .collect();
    let borrowed: Vec<Vec<(&str, &str)>> = texts
        .iter()
        .map(|(_, files)| {
            files
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_str()))
                .collect()
        })
        .collect();
    let sources: Vec<crate::check::LanguageSources<'_>> = texts
        .iter()
        .zip(&borrowed)
        .map(|((tag, _), files)| (tag.as_str(), files.as_slice()))
        .collect();
    let report = crate::check::check(&sources, &options.reference);
    assert!(
        report.is_clean(),
        "{}: translations out of step:\n{report}",
        root.display()
    );
    render(&options.reference, &languages)
}

/// Every `<tag>/` folder and its `.ftl` files, sorted.
fn discover(root: &Path) -> Vec<(String, Vec<PathBuf>)> {
    let entries = fs::read_dir(root).unwrap_or_else(|err| {
        panic!(
            "{}: {err}; the Fluent catalogs are missing from the build sources",
            root.display()
        )
    });
    let mut languages: Vec<(String, Vec<PathBuf>)> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let tag = entry.file_name().to_string_lossy().into_owned();
            let mut files: Vec<PathBuf> = fs::read_dir(entry.path())
                .unwrap_or_else(|err| panic!("{}: {err}", entry.path().display()))
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "ftl"))
                .collect();
            files.sort();
            (tag, files)
        })
        .collect();
    languages.sort();
    languages
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn render(reference: &str, languages: &[(String, Vec<PathBuf>)]) -> String {
    let mut code = format!("({reference:?}, &[");
    for (tag, files) in languages {
        let _ = write!(code, "({tag:?}, &[");
        for file in files {
            let _ = write!(
                code,
                "({:?}, include_str!({:?})),",
                file_name(file),
                file.display().to_string()
            );
        }
        code.push_str("] as &[(&str, &str)]),");
    }
    code.push_str("])");
    code
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Options, prepare};

    fn locales(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("istmo-i18n-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn lists_every_language_and_file() {
        let root = locales(
            "ok",
            &[
                ("en/b.ftl", "b = B\n"),
                ("en/a.ftl", "a = A\n"),
                ("es/a.ftl", "a = A\nb = B\n"),
                ("es/notes.txt", "ignored"),
            ],
        );
        let list = prepare(&root, &Options::default());
        assert!(
            list.starts_with("(\"en\", &[(\"en\", &[(\"a.ftl\""),
            "{list}"
        );
        assert!(list.contains("(\"es\", &[(\"a.ftl\""), "{list}");
        assert!(!list.contains("notes.txt"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[should_panic(expected = "es: `b` is missing")]
    fn refuses_missing_messages() {
        let root = locales(
            "missing",
            &[("en/a.ftl", "a = A\nb = B\n"), ("es/a.ftl", "a = A\n")],
        );
        let _ = prepare(&root, &Options::default());
    }

    #[test]
    #[should_panic(expected = "reads")]
    fn refuses_other_variables() {
        let root = locales(
            "args",
            &[
                ("en/a.ftl", "a = { $n } A\n"),
                ("es/a.ftl", "a = { $m } A\n"),
            ],
        );
        let _ = prepare(&root, &Options::default().with_reference("en"));
    }
}
