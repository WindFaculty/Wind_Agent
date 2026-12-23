//! API v4: the contract between user interfaces and the host.
//!
//! The Rust types here are the only source. `bun run gen:api` turns them into
//! `schema/api.v4.json` and the TypeScript client in `packages/api-client`.
//! To add a method, add its types and one line in the `methods!` block of its
//! namespace, then regenerate.

pub mod error;
pub mod frame;
pub mod method;
pub mod ns;
pub mod value;

pub use windagent_api_macros::dto;

use schemars::generate::SchemaSettings;
use schemars::{Schema, SchemaGenerator, transform::Transform};
use serde_json::Value;

/// Collects every namespace.
#[must_use]
pub fn registry() -> method::Registry {
    let settings = SchemaSettings::draft2020_12().with_transform(OmittedNotNull);
    let mut registry = method::Registry::new(SchemaGenerator::new(settings));
    ns::register(&mut registry);
    registry
}

/// Turns `Option<T>` schemas into plain `T`: optional fields are omitted, never
/// `null`. Writes [`value::SafeU64`] as the integer it is instead of a reference.
#[derive(Debug, Clone)]
struct OmittedNotNull;

impl Transform for OmittedNotNull {
    fn transform(&mut self, schema: &mut Schema) {
        if let Some(object) = schema.as_object_mut() {
            if let Some(Value::Array(types)) = object.get_mut("type") {
                types.retain(|value| value != "null");
                if let [only] = types.as_slice() {
                    let only = only.clone();
                    object.insert("type".into(), only);
                }
            }
            if let Some(Value::Array(values)) = object.get_mut("enum") {
                values.retain(|value| !value.is_null());
            }
            if let Some(Value::Array(branches)) = object.get_mut("anyOf") {
                branches.retain(|branch| branch.get("type").is_none_or(|kind| kind != "null"));
                if let [only] = branches.as_slice()
                    && let Value::Object(only) = only.clone()
                {
                    object.remove("anyOf");
                    object.extend(only);
                }
            }
            if object
                .get("$ref")
                .is_some_and(|target| target == "#/$defs/SafeU64")
            {
                object.remove("$ref");
                object.insert("type".into(), "integer".into());
                object.insert("minimum".into(), 0.into());
                object.insert("maximum".into(), value::SafeU64::MAX.into());
            }
        }
        schemars::transform::transform_subschemas(self, schema);
    }
}
