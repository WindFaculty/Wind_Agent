//! Builtin tools (G04-03, G04-07, G04-08, P20).

pub mod batch;
pub mod delegate;
pub mod git;
pub mod mutate;
pub mod process_tools;
pub mod query;
pub mod read;
pub mod read_symbol;
pub mod symbols;
pub mod verify;
pub mod verify_targeted;

use crate::tools::registry::Tool;
use serde_json::{json, Value};
use std::sync::Arc;

/// Shared JSON-schema constructor for object arguments.
pub(crate) fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// The sentence every path-taking tool shows the model.
///
/// The absolute path is the spelling a model reaches for first: the workspace
/// root is in its prompt and tool results quote absolute paths back at it. The
/// resolver only accepts relative ones, so the schema names the right spelling
/// rather than leaving the model to discover the rule from a denial.
pub(crate) const PATH_HINT: &str = "Path relative to the workspace root, e.g. \"src/main.rs\".";

/// `PATH_HINT` for a directory argument that defaults to the workspace root.
pub(crate) const DIRECTORY_HINT: &str =
    "Directory relative to the workspace root, e.g. \"src\". Defaults to the workspace root.";

/// Shorten `text` to at most `cap` bytes, never splitting a character.
///
/// Process output is decoded with `String::from_utf8_lossy`, so a byte offset
/// is not necessarily a character boundary and `String::truncate` panics when
/// it is not. Every inline cap in this module is a byte budget, so every
/// truncation of decoded output goes through this instead of `truncate`.
pub(crate) fn truncate_inline(text: &mut String, cap: usize) {
    if text.len() <= cap {
        return;
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// All builtin tools.
///
/// `delegate` is appended from its own depth-gated roster rather than listed
/// here: the top-level agent gets it, an agent at or over the delegation cap
/// gets nothing, and an unregistered tool is neither dispatchable nor visible to
/// the model.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(read::ReadFile),
        Arc::new(read::SearchFiles),
        Arc::new(batch::ReadFiles),
        Arc::new(mutate::WriteFile),
        Arc::new(mutate::EditFile),
        Arc::new(mutate::ApplyPatch),
        Arc::new(mutate::PreviewPatch),
        Arc::new(process_tools::Exec),
        Arc::new(process_tools::Stdin),
        Arc::new(process_tools::ProcessStatus),
        Arc::new(git::GitStatus),
        Arc::new(git::GitDiff),
        Arc::new(query::RepositoryTree),
        Arc::new(query::GrepText),
        Arc::new(symbols::FindSymbol),
        Arc::new(symbols::FindDefinition),
        Arc::new(symbols::FindReferences),
        Arc::new(symbols::Callers),
        Arc::new(symbols::Callees),
        Arc::new(symbols::DependencyPath),
        Arc::new(symbols::FindTests),
        Arc::new(read_symbol::ReadSymbol),
        Arc::new(verify::Diagnostics),
        Arc::new(verify::FormatChanged),
        Arc::new(verify::CompileTarget),
        Arc::new(verify::LintChanged),
        Arc::new(verify_targeted::RunTargetedTests),
        Arc::new(verify_targeted::VerifyDiff),
    ];
    tools.extend(delegate::roster(delegate::ROOT_DEPTH));
    tools
}

#[cfg(test)]
mod tests {
    use super::truncate_inline;

    /// The inline caps are byte budgets on text decoded with
    /// `String::from_utf8_lossy`, so the offset can land inside a multi-byte
    /// character. This was a panic: `truncate` at byte 64 KiB on `exec` output
    /// that straddles the cap with a non-ASCII character killed the host.
    #[test]
    fn truncate_inline_never_splits_a_character() {
        let mut text = String::from("abệ"); // 'ệ' occupies bytes 2..5
        assert!(!text.is_char_boundary(4), "fixture must split a character");
        truncate_inline(&mut text, 4);
        assert_eq!(text, "ab");
    }

    #[test]
    fn truncate_inline_keeps_fitting_input_whole() {
        let mut short = String::from("abc");
        truncate_inline(&mut short, 8);
        assert_eq!(short, "abc");

        let mut exact = String::from("ab");
        truncate_inline(&mut exact, 2);
        assert_eq!(exact, "ab");
    }

    /// Sweep every alignment of a multi-byte character across the real cap so
    /// no boundary offset panics and the result is always a valid prefix.
    #[test]
    fn truncate_inline_at_the_process_cap_never_panics() {
        const CAP: usize = 64 * 1024;
        for shift in 0..3usize {
            let mut text = "x".repeat(CAP - shift);
            text.push('ệ');
            text.push_str(&"y".repeat(8));
            let original = text.clone();
            truncate_inline(&mut text, CAP);
            assert!(text.len() <= CAP);
            assert!(original.starts_with(&text));
        }
    }
}
