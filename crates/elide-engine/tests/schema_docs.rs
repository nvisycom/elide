//! The JSON schemas a deployment publishes carry each type's doc comment as its
//! description, so those comments hold no rustdoc link targets.

#![cfg(feature = "schema")]

use elide_core::recognition::Scope;
use elide_engine::certificate::Certificate;
use elide_engine::report::{AppliedReport, Artifacts, Report};
use elide_engine::review::Review;
use elide_redaction::operators::{Clamp, Cover, Keep, Mask, Remove, Replace, Truncate};
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::Value;

/// Every `description` in `value` that holds a rustdoc link target: a link
/// definition line (`[label]: path`) or an inline link to a path.
fn linked(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("description") {
                let definition = text.lines().any(|line| {
                    line.strip_prefix('[')
                        .and_then(|rest| rest.split_once("]: "))
                        .is_some_and(|(_, target)| !target.contains(' '))
                });
                let inline = text.split("](").skip(1).any(|target| {
                    !target.starts_with("http://") && !target.starts_with("https://")
                });
                if definition || inline {
                    found.push(text.clone());
                }
            }
            map.values().for_each(|value| linked(value, found));
        }
        Value::Array(items) => items.iter().for_each(|value| linked(value, found)),
        _ => {}
    }
}

/// The schema of `T` and every definition it references.
fn schema<T: JsonSchema>(generator: &mut SchemaGenerator) -> Value {
    generator.subschema_for::<T>().to_value()
}

#[test]
fn schema_descriptions_hold_no_rustdoc_links() {
    let mut generator = SchemaGenerator::default();
    let mut schemas = vec![
        schema::<Report>(&mut generator),
        schema::<AppliedReport>(&mut generator),
        schema::<Review>(&mut generator),
        schema::<Artifacts>(&mut generator),
        schema::<Certificate>(&mut generator),
        schema::<Scope>(&mut generator),
        schema::<Cover>(&mut generator),
        schema::<Keep>(&mut generator),
        schema::<Remove>(&mut generator),
        schema::<Mask>(&mut generator),
        schema::<Replace>(&mut generator),
        schema::<Truncate>(&mut generator),
        schema::<Clamp>(&mut generator),
    ];
    schemas.extend(generator.definitions().values().cloned());

    let mut found = Vec::new();
    schemas.iter().for_each(|value| linked(value, &mut found));
    assert!(
        found.is_empty(),
        "descriptions with rustdoc links: {found:#?}"
    );
}
