//! Tree-sitter extraction, one module per language family.

use windagent_protocol::v3::GraphLanguage;

use crate::facts::FileFacts;

/// Language of a path by extension, or `None` when it is not indexed.
#[must_use]
pub fn language_of(path: &str) -> Option<GraphLanguage> {
    let extension = path.rsplit_once('.')?.1;
    Some(match extension {
        "rs" => GraphLanguage::Rust,
        "ts" | "mts" | "cts" => GraphLanguage::Typescript,
        "tsx" => GraphLanguage::Tsx,
        "js" | "jsx" | "mjs" | "cjs" => GraphLanguage::Javascript,
        "py" | "pyi" => GraphLanguage::Python,
        _ => return None,
    })
}

/// Extracts the facts of one file. Never fails: a syntax error sets
/// [`FileFacts::partial`] and keeps what could be read.
#[must_use]
pub fn extract(_path: &str, _language: GraphLanguage, _text: &str) -> FileFacts {
    todo!("CG1")
}
