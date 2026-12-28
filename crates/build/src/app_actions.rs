//! `[app.actions]`: the actions an app offers with the `istmo-app-actions`
//! plugin.
//!
//! ```toml
//! [app.actions]
//! trait = "NoteActions"
//! source = "src/actions.rs" # optional; default: the root of the crate
//! dynamic = true            # optional; the app adds others while it runs
//! ```
//!
//! The `#[app_actions]` trait in the source is the only place that says what
//! there is. From it this writes `app-actions/<app id>.json`, the manifest of
//! the App Actions specification, and hands its path to the crate as
//! `ISTMO_APP_ACTIONS_MANIFEST`. The file belongs in the repository of the
//! app: packagers install it, and a Nix flake sees only tracked files.
//!
//! An app with an `android/` project also gets the metadata of its
//! `AppFunctions` among the assets, and one with an `ios/` project its App
//! Intents in Swift.

mod android;
mod apple;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use syn::ext::IdentExt as _;
use syn::{
    Attribute, Expr, ExprLit, Fields, FnArg, GenericArgument, Item as RustItem, ItemTrait, Lit,
    LitStr, Meta, PathArguments, ReturnType, TraitItem, TraitItemFn, Type, token,
};
use toml_edit::Item;

use crate::extract::{ExtractError, crate_items};
use crate::manifest::{ManifestError, expect_bool, expect_string, expect_table};

const KNOWN_KEYS: &[&str] = &["trait", "source", "dynamic"];

/// Of the specification.
const LONGEST_ID: usize = 40;

/// The two actions through which the system reaches those that are known only
/// while the app runs, with what they do. The plugin has the same names.
const LIST_MORE: (&str, &str) = (
    "list-more-actions",
    "Lists the actions that the plugins of the app add, with the JSON Schema of their arguments.",
);
const RUN_MORE: (&str, &str) = (
    "run-more-action",
    "Runs one of the actions that list-more-actions gives.",
);

fn run_more_fields() -> Vec<Field> {
    let field = |name: &str, description: &str, optional| Field {
        name: name.to_owned(),
        description: description.to_owned(),
        shape: Shape::Text,
        optional,
    };
    vec![
        field("action", "The id that list-more-actions gives.", false),
        field(
            "arguments",
            "Its arguments, as the text of a JSON object.",
            true,
        ),
    ]
}

/// The native projects of the app, for the ones it has.
#[derive(Clone, Copy)]
pub(crate) struct NativeProjects<'a> {
    pub(crate) android_root: Option<&'a Path>,
    /// The folder of the generated Swift.
    pub(crate) ios_plugins: Option<&'a Path>,
}

/// Parsed `[app.actions]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppActionsConfig {
    /// Name of the `#[app_actions]` trait.
    pub trait_name: String,
    /// The file with the trait and its types, or the one whose modules have
    /// them, relative to the crate.
    pub source: Option<PathBuf>,
    /// Whether the app adds others while it runs.
    pub dynamic: bool,
}

impl AppActionsConfig {
    /// Parse the `app.actions` table.
    ///
    /// # Errors
    ///
    /// An unknown key, a value of another type, or no `trait`.
    pub fn parse(item: &Item) -> Result<Self, ManifestError> {
        let table = expect_table(item, "app.actions")?;
        for (name, _) in table.iter() {
            if !KNOWN_KEYS.contains(&name) {
                return Err(ManifestError::UnknownKey {
                    key: format!("app.actions.{name}"),
                });
            }
        }
        let trait_name = table.get("trait").ok_or(ManifestError::Missing {
            key: "app.actions.trait",
        })?;
        Ok(Self {
            trait_name: expect_string(trait_name, "app.actions.trait")?.to_owned(),
            source: table
                .get("source")
                .map(|item| expect_string(item, "app.actions.source").map(PathBuf::from))
                .transpose()?,
            dynamic: table
                .get("dynamic")
                .map(|item| expect_bool(item, "app.actions.dynamic"))
                .transpose()?
                .unwrap_or_default(),
        })
    }

    /// Writes the manifest, tells the crate where it is, and declares the
    /// actions to the systems of `projects`.
    pub(crate) fn emit(&self, root: &Path, app_id: Option<&str>, projects: NativeProjects<'_>) {
        let app_id = app_id.unwrap_or_else(|| {
            panic!("istmo-build: [app.actions] needs [app] id, the name of the app on the bus")
        });
        let source = self.source.clone().unwrap_or_else(|| {
            let library = PathBuf::from("src/lib.rs");
            if root.join(&library).is_file() {
                library
            } else {
                PathBuf::from("src/main.rs")
            }
        });
        crate::directive::rerun_if_exists(&root.join("src"));
        let actions = AppActionSet::extract(&root.join(&source), &self.trait_name)
            .unwrap_or_else(|err| panic!("istmo-build: {}: {err}", source.display()));
        let dest = root.join("app-actions").join(format!("{app_id}.json"));
        crate::fsx::write_generated(&dest, &actions.manifest(self.dynamic));
        println!(
            "cargo::rustc-env=ISTMO_APP_ACTIONS_MANIFEST={}",
            dest.display()
        );
        if let Some(android_root) = projects.android_root {
            android::emit(&actions, self.dynamic, android_root);
        }
        if let Some(plugins) = projects.ios_plugins {
            apple::emit(&actions, self.dynamic, plugins);
        }
    }
}

/// Why the actions of an app cannot be offered.
#[derive(Debug)]
#[non_exhaustive]
pub enum AppActionsError {
    /// The source cannot be read or parsed.
    Source(ExtractError),
    /// There is no such trait with `#[app_actions]`.
    TraitNotFound(String),
    /// Something a platform cannot show or pass.
    Unsupported {
        /// The action, or its field.
        site: String,
        /// What is wrong with it.
        problem: String,
    },
}

impl fmt::Display for AppActionsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(err) => err.fmt(f),
            Self::TraitNotFound(name) => {
                write!(f, "there is no `#[app_actions] trait {name}`")
            }
            Self::Unsupported { site, problem } => write!(f, "{site}: {problem}"),
        }
    }
}

impl std::error::Error for AppActionsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Source(err) => Some(err),
            Self::TraitNotFound(_) | Self::Unsupported { .. } => None,
        }
    }
}

impl From<ExtractError> for AppActionsError {
    fn from(err: ExtractError) -> Self {
        Self::Source(err)
    }
}

fn unsupported(site: &str, problem: impl Into<String>) -> AppActionsError {
    AppActionsError::Unsupported {
        site: site.to_owned(),
        problem: problem.into(),
    }
}

/// The actions of an app, read from their source.
#[derive(Debug, Clone, PartialEq)]
pub struct AppActionSet(Vec<ActionDef>);

#[derive(Debug, Clone, PartialEq)]
struct ActionDef {
    id: String,
    title: String,
    /// By language tag.
    titles: BTreeMap<String, String>,
    description: String,
    effect: &'static str,
    input: Vec<Field>,
    output: Option<Vec<Field>>,
    /// Whether what it is for is the files it gives back.
    files: bool,
    /// Whether it brings the app to the front.
    opens_app: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Field {
    name: String,
    description: String,
    shape: Shape,
    optional: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Shape {
    Text,
    Integer {
        min: i64,
        max: Option<i64>,
    },
    Number,
    Bool,
    File,
    Choice(Vec<String>),
    List(Box<Self>),
    /// Only in a result: the forms of Android and Apple have no place for it.
    Object(Vec<Field>),
}

/// Where a shape is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Input,
    Output,
}

impl AppActionSet {
    /// Reads the `#[app_actions]` trait `trait_name` and its types from the
    /// file `source` and the modules it declares.
    ///
    /// # Errors
    ///
    /// When the source has no such trait, or has something that not every
    /// platform can show or pass.
    pub fn extract(source: &Path, trait_name: &str) -> Result<Self, AppActionsError> {
        let items = crate_items(source)?;
        let declared = items
            .iter()
            .find_map(|item| match item {
                RustItem::Trait(found) if found.ident == trait_name && is_actions(found) => {
                    Some(found)
                }
                _ => None,
            })
            .ok_or_else(|| AppActionsError::TraitNotFound(trait_name.to_owned()))?;
        let types = Types(&items);
        declared
            .items
            .iter()
            .filter_map(|item| match item {
                TraitItem::Fn(method) => Some(ActionDef::read(method, types)),
                _ => None,
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// The manifest of the App Actions specification.
    #[must_use]
    pub fn manifest(&self, dynamic: bool) -> String {
        let actions: Vec<Value> = self.0.iter().map(ActionDef::to_json).collect();
        let mut manifest = Map::new();
        manifest.insert("actions".to_owned(), actions.into());
        if dynamic {
            manifest.insert("dynamic".to_owned(), true.into());
        }
        manifest.insert("version".to_owned(), 0.into());
        // A `Value` always has text form.
        format!("{:#}\n", Value::Object(manifest))
    }
}

fn is_actions(item: &ItemTrait) -> bool {
    item.attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|last| last.ident == "app_actions")
    })
}

impl ActionDef {
    fn read(method: &TraitItemFn, types: Types<'_>) -> Result<Self, AppActionsError> {
        let id = method.sig.ident.unraw().to_string().replace('_', "-");
        if id.len() > LONGEST_ID || !id.starts_with(|c: char| c.is_ascii_lowercase()) {
            return Err(unsupported(
                &id,
                format!("an id starts with a letter and has at most {LONGEST_ID} characters"),
            ));
        }
        let description = doc(&method.attrs);
        if description.is_empty() {
            return Err(unsupported(&id, "it needs a doc comment"));
        }
        let mut action = Self {
            title: String::new(),
            titles: BTreeMap::new(),
            description,
            effect: "destroy",
            input: Vec::new(),
            output: None,
            files: false,
            opens_app: false,
            id,
        };
        for attr in &method.attrs {
            if attr.path().is_ident("action") {
                action.read_attr(attr).map_err(ExtractError::from)?;
            }
        }
        if action.title.is_empty() {
            return Err(unsupported(&action.id, "it needs `#[action(title = …)]`"));
        }
        for argument in method.sig.inputs.iter().skip(1) {
            let FnArg::Typed(argument) = argument else {
                continue;
            };
            let (name, _) = named(&argument.ty).unwrap_or_default();
            if name != "ActionContext" {
                action.input = types.fields(&name, Place::Input, &action.id)?;
            }
        }
        let ReturnType::Type(_, output) = &method.sig.output else {
            return Err(unsupported(
                &action.id,
                "it returns `Result<_, ActionError>`",
            ));
        };
        action.output = match named(output) {
            Some((result, Some(success))) if result == "Result" => {
                types.output(success, &action.id)?
            }
            _ => {
                return Err(unsupported(
                    &action.id,
                    "it returns `Result<_, ActionError>`",
                ));
            }
        };
        Ok(action)
    }

    fn read_attr(&mut self, attr: &Attribute) -> syn::Result<()> {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("title") {
                if meta.input.peek(token::Paren) {
                    return meta.parse_nested_meta(|language| {
                        let tag = language.path.require_ident()?.to_string().replace('_', "-");
                        let title = language.value()?.parse::<LitStr>()?.value();
                        self.titles.insert(tag, title);
                        Ok(())
                    });
                }
                self.title = meta.value()?.parse::<LitStr>()?.value();
                return Ok(());
            }
            if meta.path.is_ident("effect") {
                let effect: LitStr = meta.value()?.parse()?;
                self.effect = match effect.value().as_str() {
                    "read" => "read",
                    "change" => "change",
                    "destroy" => "destroy",
                    _ => {
                        return Err(syn::Error::new(
                            effect.span(),
                            "an effect is `read`, `change` or `destroy`",
                        ));
                    }
                };
                return Ok(());
            }
            if meta.path.is_ident("files") {
                self.files = true;
                return Ok(());
            }
            if meta.path.is_ident("opens_app") {
                self.opens_app = true;
                return Ok(());
            }
            Err(meta.error("expected `title`, `effect`, `files` or `opens_app`"))
        })
    }

    fn to_json(&self) -> Value {
        // In alphabetical order: a crate of the app may turn on the feature
        // of `serde_json` that keeps the order, and the file has to be the
        // same with and without it.
        let mut action = Map::new();
        action.insert("description".to_owned(), self.description.clone().into());
        action.insert("effect".to_owned(), self.effect.into());
        action.insert("id".to_owned(), self.id.clone().into());
        if !self.input.is_empty() {
            let mut input = object(&self.input);
            input.insert("additionalProperties".to_owned(), false.into());
            action.insert("input".to_owned(), sorted(input).into());
        }
        if let Some(output) = &self.output {
            action.insert("output".to_owned(), object(output).into());
        }
        action.insert("title".to_owned(), self.title.clone().into());
        for (language, title) in &self.titles {
            action.insert(format!("title[{language}]"), title.clone().into());
        }
        action.into()
    }
}

fn sorted(object: Map<String, Value>) -> Map<String, Value> {
    object
        .into_iter()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .collect()
}

/// The JSON Schema of an object with `fields`.
fn object(fields: &[Field]) -> Map<String, Value> {
    let properties: Map<String, Value> = fields
        .iter()
        .map(|field| {
            let mut schema = field.shape.schema();
            if !field.description.is_empty() {
                schema.insert("description".to_owned(), field.description.clone().into());
            }
            (field.name.clone(), sorted(schema).into())
        })
        .collect();
    let required: Vec<&str> = fields
        .iter()
        .filter(|field| !field.optional)
        .map(|field| field.name.as_str())
        .collect();
    let mut object = Map::new();
    object.insert("properties".to_owned(), sorted(properties).into());
    if !required.is_empty() {
        object.insert("required".to_owned(), required.into());
    }
    object.insert("type".to_owned(), "object".into());
    object
}

impl Shape {
    fn has_file(&self) -> bool {
        match self {
            Self::File => true,
            Self::List(item) => item.has_file(),
            _ => false,
        }
    }

    fn choices(&self) -> Option<&[String]> {
        match self {
            Self::Choice(names) => Some(names),
            Self::List(item) => item.choices(),
            _ => None,
        }
    }

    fn schema(&self) -> Map<String, Value> {
        let schema = match self {
            Self::Text => json!({"type": "string"}),
            Self::Integer { min, max: None } => json!({"minimum": min, "type": "integer"}),
            Self::Integer {
                min,
                max: Some(max),
            } => json!({"maximum": max, "minimum": min, "type": "integer"}),
            Self::Number => json!({"type": "number"}),
            Self::Bool => json!({"type": "boolean"}),
            Self::File => json!({"format": "file", "type": "string"}),
            Self::Choice(names) => json!({"enum": names, "type": "string"}),
            Self::List(item) => json!({"items": item.schema(), "type": "array"}),
            Self::Object(fields) => return object(fields),
        };
        match schema {
            Value::Object(schema) => schema,
            _ => Map::new(),
        }
    }
}

/// The types of the source, by name.
#[derive(Clone, Copy)]
struct Types<'a>(&'a [RustItem]);

impl Types<'_> {
    /// The fields of the struct `name`.
    fn fields(self, name: &str, place: Place, site: &str) -> Result<Vec<Field>, AppActionsError> {
        let found = self.0.iter().find_map(|item| match item {
            RustItem::Struct(item) if item.ident == name => Some(item),
            _ => None,
        });
        let Some(Fields::Named(fields)) = found.map(|item| &item.fields) else {
            return Err(unsupported(
                site,
                format!("`{name}` is not a struct with named fields of the source"),
            ));
        };
        fields
            .named
            .iter()
            .filter_map(|field| Some((field.ident.as_ref()?, field)))
            .map(|(ident, field)| {
                let name = ident.unraw().to_string();
                let site = format!("{site}, `{name}`");
                let (ty, optional) = match named(&field.ty) {
                    Some((option, Some(inner))) if option == "Option" => (inner, true),
                    _ => (&field.ty, false),
                };
                Ok(Field {
                    shape: self.shape(ty, place, &site)?,
                    description: doc(&field.attrs),
                    name,
                    optional,
                })
            })
            .collect()
    }

    fn shape(self, ty: &Type, place: Place, site: &str) -> Result<Shape, AppActionsError> {
        let whole = |min, max| Ok(Shape::Integer { min, max });
        let Some((name, argument)) = named(ty) else {
            return Err(unsupported(site, "its type is not one an action can have"));
        };
        match (name.as_str(), argument) {
            ("String", None) => Ok(Shape::Text),
            ("bool", None) => Ok(Shape::Bool),
            ("f64", None) => Ok(Shape::Number),
            ("u8", None) => whole(0, Some(u8::MAX.into())),
            ("u16", None) => whole(0, Some(u16::MAX.into())),
            ("u32", None) => whole(0, Some(u32::MAX.into())),
            ("i8", None) => whole(i8::MIN.into(), Some(i8::MAX.into())),
            ("i16", None) => whole(i16::MIN.into(), Some(i16::MAX.into())),
            ("i32", None) => whole(i32::MIN.into(), Some(i32::MAX.into())),
            ("i64", None) => whole(i64::MIN, None),
            ("ActionFile", None) => Ok(match place {
                Place::Input => Shape::File,
                // There it is the name of one of the files of the result.
                Place::Output => Shape::Text,
            }),
            ("Vec", Some(item)) => match self.shape(item, place, site)? {
                Shape::List(_) => Err(unsupported(site, "a list of lists is too much")),
                item => Ok(Shape::List(Box::new(item))),
            },
            (_, None) => {
                if let Some(names) = self.choices(&name) {
                    return Ok(Shape::Choice(names));
                }
                if place == Place::Input {
                    return Err(unsupported(
                        site,
                        format!(
                            "`{name}` is not a text, a number, a bool, an `ActionFile`, an enum \
                             of the source or a list of them"
                        ),
                    ));
                }
                self.fields(&name, place, site).map(Shape::Object)
            }
            (_, Some(_)) => Err(unsupported(site, format!("`{name}<…>` is not supported"))),
        }
    }

    fn choices(self, name: &str) -> Option<Vec<String>> {
        self.0.iter().find_map(|item| match item {
            RustItem::Enum(item) if item.ident == name => Some(
                item.variants
                    .iter()
                    .map(|variant| kebab_case(&variant.ident.unraw().to_string()))
                    .collect(),
            ),
            _ => None,
        })
    }

    fn output(self, success: &Type, site: &str) -> Result<Option<Vec<Field>>, AppActionsError> {
        match named(success) {
            // `()`
            None => Ok(None),
            Some((name, None)) if name == "String" || name == "Outcome" => Ok(None),
            Some((name, Some(data))) if name == "Reply" => self.output(data, site),
            Some((name, _)) => self.fields(&name, Place::Output, site).map(Some),
        }
    }
}

/// The last name of a type and its first argument.
fn named(ty: &Type) -> Option<(String, Option<&Type>)> {
    let Type::Path(path) = ty else {
        return None;
    };
    let last = path.path.segments.last()?;
    let argument = match &last.arguments {
        PathArguments::AngleBracketed(arguments) => {
            arguments.args.iter().find_map(|argument| match argument {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
        }
        _ => None,
    };
    Some((last.ident.unraw().to_string(), argument))
}

/// The doc comment in one line per paragraph.
fn doc(attrs: &[Attribute]) -> String {
    let mut text = String::new();
    for attr in attrs {
        let Meta::NameValue(meta) = &attr.meta else {
            continue;
        };
        let Expr::Lit(ExprLit {
            lit: Lit::Str(line),
            ..
        }) = &meta.value
        else {
            continue;
        };
        if !meta.path.is_ident("doc") {
            continue;
        }
        let line = line.value();
        let line = line.trim();
        if line.is_empty() {
            text.push('\n');
        } else {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push(' ');
            }
            text.push_str(line);
        }
    }
    text.trim().to_owned()
}

/// As the derive of `ActionValue` names a variant.
fn kebab_case(name: &str) -> String {
    let mut kebab = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_uppercase() && !kebab.is_empty() {
            kebab.push('-');
        }
        kebab.push(c.to_ascii_lowercase());
    }
    kebab
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::app_config::AppConfig;

    fn extract(source: &str) -> Result<AppActionSet, AppActionsError> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let file = std::env::temp_dir().join(format!(
            "istmo-app-actions-{}-{}.rs",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&file, source).unwrap();
        let actions = AppActionSet::extract(&file, "Notes");
        std::fs::remove_file(&file).unwrap();
        actions
    }

    fn one(method: &str, types: &str) -> Result<AppActionSet, AppActionsError> {
        extract(&format!(
            "{types} #[app_actions] trait Notes {{ /// Does.\n #[action(title = \"A\")] {method} }}"
        ))
    }

    #[test]
    fn the_manifest_says_what_the_source_does() {
        let actions = extract(
            r#"
            /// What to add.
            struct AddPhotos {
                /// The id of the note.
                note: String,
                photos: Vec<ActionFile>,
                size: Option<Size>,
                r#type: Option<u8>,
            }
            enum Size { Small, VeryLarge }
            struct Added { notes: Vec<Note>, copy: ActionFile }
            struct Note { id: String, pages: Option<i64> }
            #[istmo_app_actions::app_actions]
            pub trait Notes {
                /// Adds photos to a note.
                /// They go at the end.
                ///
                /// One page each.
                #[action(title = "Add photos", title(es = "Agregar fotos", pt_br = "Adicionar"), effect = "change")]
                async fn add_photos(&self, input: AddPhotos, context: ActionContext)
                    -> Result<Reply<Added>, ActionError>;
                /// Erases all.
                #[action(title = "Erase")]
                async fn erase(&self) -> Result<(), ActionError>;
            }"#,
        )
        .unwrap();
        let manifest: Value = serde_json::from_str(&actions.manifest(true)).unwrap();
        assert_eq!(
            manifest,
            json!({"version": 0, "dynamic": true, "actions": [
                {
                    "id": "add-photos",
                    "title": "Add photos",
                    "title[es]": "Agregar fotos",
                    "title[pt-br]": "Adicionar",
                    "description": "Adds photos to a note. They go at the end.\nOne page each.",
                    "effect": "change",
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["note", "photos"],
                        "properties": {
                            "note": {"type": "string", "description": "The id of the note."},
                            "photos": {"type": "array", "items": {"type": "string", "format": "file"}},
                            "size": {"type": "string", "enum": ["small", "very-large"]},
                            "type": {"type": "integer", "minimum": 0, "maximum": 255},
                        },
                    },
                    "output": {
                        "type": "object",
                        "required": ["notes", "copy"],
                        "properties": {
                            "copy": {"type": "string"},
                            "notes": {"type": "array", "items": {
                                "type": "object",
                                "required": ["id"],
                                "properties": {
                                    "id": {"type": "string"},
                                    "pages": {"type": "integer", "minimum": i64::MIN},
                                },
                            }},
                        },
                    },
                },
                {"id": "erase", "title": "Erase", "description": "Erases all.", "effect": "destroy"},
            ]})
        );
    }

    /// The files are in `plugins/app-actions/tests/golden`, where the native
    /// code of the plugin is checked against them.
    #[test]
    fn each_system_gets_what_it_can_pass() {
        let actions = extract(
            r#"
            struct Add {
                /// The id of the note.
                note: String,
                photos: Option<Vec<ActionFile>>,
                size: Option<Size>,
                sizes: Vec<Size>,
                page_count: Option<u8>,
                ratio: f64,
                on: bool,
                title: Option<Vec<String>>,
            }
            enum Size { Small, VeryLarge }
            struct Bring { file: ActionFile }
            #[app_actions]
            trait Notes {
                /// Adds "photos" & more to a note.
                #[action(title = "Add photos", title(es = "Agregar fotos"), effect = "change")]
                async fn add_photos(&self, input: Add) -> Result<String, ActionError>;
                /// Needs a file.
                #[action(title = "Bring", effect = "change")]
                async fn bring(&self, input: Bring) -> Result<(), ActionError>;
                /// Gives files.
                #[action(title = "Export", effect = "read", files)]
                async fn export(&self) -> Result<Outcome, ActionError>;
                /// Opens.
                #[action(title = "Open", effect = "read", opens_app)]
                async fn open(&self) -> Result<(), ActionError>;
            }"#,
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!("istmo-app-intents-{}", std::process::id()));
        android::emit(&actions, true, &root);
        apple::emit(&actions, true, &root);
        let golden =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/app-actions/tests/golden");
        for (file, name) in [
            (
                "app/src/main/assets/istmo_app_functions.xml",
                "istmo_app_functions.xml",
            ),
            (
                "AppActions/Generated/AppActionIntents.swift",
                "AppActionIntents.swift",
            ),
            (
                "AppActions/Generated/AppActions.xcstrings",
                "AppActions.xcstrings",
            ),
        ] {
            let made = std::fs::read_to_string(root.join(file)).unwrap();
            let golden = golden.join(name);
            if std::env::var_os("ISTMO_BUILD_UPDATE_GOLDEN").is_some() {
                std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
                std::fs::write(&golden, &made).unwrap();
            }
            assert_eq!(made, std::fs::read_to_string(&golden).unwrap(), "{name}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_a_platform_cannot_pass_fails_the_build() {
        for (field, problem) in [
            ("a: Inner", "`Inner` is not a text"),
            ("a: u64", "`u64` is not a text"),
            ("a: Vec<Vec<String>>", "a list of lists"),
            ("a: HashMap<String, String>", "`HashMap<…>`"),
            ("a: (u8, u8)", "its type"),
        ] {
            let types = format!("struct Inner {{ b: bool }} struct Input {{ {field} }}");
            let error = one(
                "async fn a(&self, input: Input) -> Result<(), ActionError>;",
                &types,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("a, `a`") && error.contains(problem),
                "{error}"
            );
        }
        assert!(matches!(
            extract("trait Notes {}"),
            Err(AppActionsError::TraitNotFound(_))
        ));
        assert!(one("async fn a(&self);", "").is_err());
    }

    #[test]
    fn the_table_is_checked() {
        let parse = |table: &str| {
            AppConfig::parse(&format!("[app.actions]\n{table}")).map(|config| config.actions)
        };
        let config = parse("trait = \"Notes\"\ndynamic = true").unwrap().unwrap();
        assert!(config.dynamic && config.trait_name == "Notes" && config.source.is_none());
        assert!(matches!(
            parse("source = \"src/a.rs\""),
            Err(ManifestError::Missing { .. })
        ));
        assert!(matches!(
            parse("trait = \"Notes\"\nother = 1"),
            Err(ManifestError::UnknownKey { .. })
        ));
        assert!(AppConfig::parse("[app]\n").unwrap().actions.is_none());
    }
}
