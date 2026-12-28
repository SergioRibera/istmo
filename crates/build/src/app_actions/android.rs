//! The actions as Android `AppFunctions`: the metadata that the system reads
//! from the package. The service that runs them comes with the
//! `istmo-app-actions` plugin.

use std::fmt::Write as _;
use std::path::Path;

use super::{ActionDef, AppActionSet, Field, LIST_MORE, RUN_MORE, Shape};
use crate::fsx::write_generated;
use crate::xml::escape;

/// Named by the manifest of the plugin.
const FUNCTIONS: &str = "istmo_app_functions.xml";
const SCHEMA: &str = "app_functions_schema.xsd";

/// Of `AppFunctionDataTypeMetadata`.
const BOOLEAN: u8 = 1;
const DOUBLE: u8 = 4;
const LONG: u8 = 6;
const STRING: u8 = 8;
const ARRAY: u8 = 10;

pub(super) fn emit(actions: &AppActionSet, dynamic: bool, android_root: &Path) {
    let assets = android_root.join("app/src/main/assets");
    write_generated(
        &assets.join(SCHEMA),
        include_str!("app_functions_schema.xsd"),
    );
    write_generated(&assets.join(FUNCTIONS), &functions(actions, dynamic));
}

fn functions(actions: &AppActionSet, dynamic: bool) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<appfunctions>\n");
    for action in actions.0.iter().filter(|action| fits(action)) {
        // A file cannot be passed.
        let fields = action
            .input
            .iter()
            .filter(|field| !field.shape.has_file())
            .collect::<Vec<_>>();
        let about = format!("{}. {}", action.title, action.description);
        function(&mut xml, &action.id, &about, &fields);
    }
    if dynamic {
        function(&mut xml, LIST_MORE.0, LIST_MORE.1, &[]);
        let fields = super::run_more_fields();
        function(
            &mut xml,
            RUN_MORE.0,
            RUN_MORE.1,
            &fields.iter().collect::<Vec<_>>(),
        );
    }
    xml.push_str("</appfunctions>\n");
    xml
}

/// Whether it can do its work from there: it needs no file, gives none back
/// and does not bring up the app, which Android refuses in the background.
fn fits(action: &ActionDef) -> bool {
    !action.files
        && !action.opens_app
        && action
            .input
            .iter()
            .all(|field| field.optional || !field.shape.has_file())
}

fn function(xml: &mut String, id: &str, about: &str, fields: &[&Field]) {
    let id = escape(id);
    let _ = write!(
        xml,
        "    <appfunction>\n        <id>{id}</id>\n        \
         <enabledByDefault>true</enabledByDefault>\n        \
         <description>{}</description>\n",
        escape(about)
    );
    for field in fields {
        let _ = write!(
            xml,
            "        <parameters>\n            <dataTypeMetadata>\n                \
             <id>unused</id>\n                <isNullable>{}</isNullable>\n",
            field.optional
        );
        data_type(xml, &field.shape);
        let _ = write!(
            xml,
            "            </dataTypeMetadata>\n            <id>unused</id>\n            \
             <isRequired>{}</isRequired>\n            <name>{}</name>\n            \
             <description>{}</description>\n        </parameters>\n",
            !field.optional,
            escape(&field.name),
            escape(&field.description)
        );
    }
    let _ = write!(
        xml,
        "        <response>\n            <id>unused</id>\n            <valueType>\n                \
         <id>unused</id>\n                <isNullable>false</isNullable>\n                \
         <type>{STRING}</type>\n            </valueType>\n            \
         <description>The result as JSON or as text.</description>\n        </response>\n        \
         <functionId>{id}</functionId>\n    </appfunction>\n"
    );
}

fn data_type(xml: &mut String, shape: &Shape) {
    let indent = "                ";
    if let Shape::Choice(names) = shape {
        for name in names {
            let _ = writeln!(xml, "{indent}<enumValues>{}</enumValues>", escape(name));
        }
    }
    if let Shape::List(item) = shape {
        let _ = writeln!(
            xml,
            "{indent}<itemType>\n{indent}    <id>unused</id>\n{indent}    \
             <isNullable>false</isNullable>"
        );
        data_type(xml, item);
        let _ = writeln!(xml, "{indent}</itemType>");
    }
    let kind = match shape {
        Shape::Bool => BOOLEAN,
        Shape::Number => DOUBLE,
        Shape::Integer { .. } => LONG,
        Shape::List(_) => ARRAY,
        // Neither files nor objects get here.
        Shape::Text | Shape::Choice(_) | Shape::File | Shape::Object(_) => STRING,
    };
    let _ = writeln!(xml, "{indent}<type>{kind}</type>");
}
