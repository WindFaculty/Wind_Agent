//! Read-only filesystem tools: `read_file`, `search_files` (G04-03).

use crate::tools::concrete::object_schema;
use crate::tools::concrete::{DIRECTORY_HINT, PATH_HINT};
use crate::tools::error::ToolError;
use crate::tools::paths::relativize;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::ResolvedWorkspaceContext;

const INLINE_CAP: u64 = 64 * 1024;
const TOTAL_CAP: u64 = 10 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

pub struct ReadFile;

impl Tool for ReadFile {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "read_file".to_string(),
            version: 1,
            // P3.2: this description is the only place the model is told the
            // batch tool exists. Measured on the real pipeline
            // (`tests/tool_pipeline.rs`,
            // `the_cost_of_a_read_only_call_is_measured_against_the_cost_of_overlapping_it`):
            // four separate `read_file` calls cost 7.675 ms, the same four paths
            // through one `read_files` cost 3.186 ms. Nothing else in the
            // prompt pointed at `read_files`, so that 2.4x was reachable and
            // unused. Whether the model actually batches more afterwards is
            // NOT measured — see T.15; this only makes the option legible.
            description: "Read a workspace file with byte range, hash and truncation metadata. \
                          To read more than one file, use read_files: one call carries up to 20 \
                          paths and costs less than the same number of separate read_file calls."
                .to_string(),
            input_schema: object_schema(
                json!({
                    "path": {
                        "type": "string",
                        "minLength": 1,
                        "description": PATH_HINT
                    },
                    "start_line": {"type": "integer", "minimum": 1},
                    "max_bytes": {"type": "integer", "minimum": 1, "maximum": TOTAL_CAP}
                }),
                &["path"],
            ),
            output_schema: object_schema(
                json!({
                    "path": {"type": "string"},
                    "bytes": {"type": "integer"},
                    "total_bytes": {"type": "integer"},
                    "truncated": {"type": "boolean"},
                    "binary": {"type": "boolean"},
                    "content_hash": {"type": "string"},
                    "artifact_id": {"type": "string"},
                    "content": {"type": "string"}
                }),
                &[
                    "path",
                    "bytes",
                    "total_bytes",
                    "truncated",
                    "binary",
                    "content_hash",
                ],
            ),
            side_effect_class: SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["fs.read".to_string()],
            default_policy_class: PolicyClass::Allow,
            timeout: ToolTimeoutPolicy::new(30_000, 300_000),
            output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        arguments
            .get("path")
            .and_then(Value::as_str)
            .map(|path| vec![path.to_string()])
            .unwrap_or_default()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let path = argument_string(ctx.arguments(), "path")?;
        let full = ctx.read_file(&path)?;
        let total_bytes = full.len() as u64;
        let max_bytes = ctx
            .arguments()
            .get("max_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(INLINE_CAP)
            .min(TOTAL_CAP);
        let content_hash = hash_bytes(&full);

        let start_line = ctx
            .arguments()
            .get("start_line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let sniff_len = full.len().min(BINARY_SNIFF_BYTES);
        let binary = full[..sniff_len].contains(&0);
        if binary {
            return Ok(ToolOutcome::new(
                json!({
                    "path": path,
                    "bytes": 0,
                    "total_bytes": total_bytes,
                    "truncated": false,
                    "binary": true,
                    "content_hash": content_hash,
                }),
                format!("read {path}: binary file ({total_bytes} bytes)"),
                EffectStatus::NotApplied,
            )
            .with_evidence("file_hash", json!(content_hash)));
        }

        let (slice, slice_start) = if start_line > 1 {
            slice_from_line(&full, start_line)
        } else {
            (full.as_slice(), 0usize)
        };
        let limited = &slice[..slice.len().min(max_bytes as usize)];
        let was_truncated = limited.len() < slice.len() || (limited.len() as u64) < total_bytes;
        let text = String::from_utf8_lossy(limited).to_string();

        let mut output = json!({
            "path": path,
            "bytes": limited.len(),
            "total_bytes": total_bytes,
            "truncated": was_truncated,
            "binary": false,
            "content_hash": content_hash,
        });
        if limited.len() > INLINE_CAP as usize {
            let spilled = full[slice_start..].to_vec();
            if let Some(artifact_id) = ctx.spill_output("file-content", spilled)? {
                output["artifact_id"] = json!(artifact_id.as_str());
                output["truncated"] = json!(true);
            } else {
                output["content"] = json!(text);
            }
        } else {
            output["content"] = json!(text);
        }
        Ok(ToolOutcome::new(
            output,
            format!(
                "read {path} ({} of {} bytes{})",
                limited.len(),
                total_bytes,
                if was_truncated { ", truncated" } else { "" }
            ),
            EffectStatus::NotApplied,
        )
        .with_evidence("file_hash", json!(content_hash)))
    }
}

fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn argument_string(arguments: &Value, field: &str) -> Result<String, ToolError> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::InvalidArguments(format!("missing {field}")))
}

fn slice_from_line(bytes: &[u8], start_line: u64) -> (&[u8], usize) {
    let mut line = 1u64;
    let mut index = 0usize;
    while index < bytes.len() && line < start_line {
        if bytes[index] == b'\n' {
            line += 1;
        }
        index += 1;
    }
    (&bytes[index.min(bytes.len())..], index)
}

// ---------------------------------------------------------------------------
// search_files
// ---------------------------------------------------------------------------

pub struct SearchFiles;

impl Tool for SearchFiles {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "search_files".to_string(),
            version: 1,
            description: "Search workspace paths by glob pattern without following links."
                .to_string(),
            input_schema: object_schema(
                json!({
                    "pattern": {"type": "string", "minLength": 1},
                    "root": {"type": "string", "description": DIRECTORY_HINT},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 500},
                    "case_insensitive": {"type": "boolean"}
                }),
                &["pattern"],
            ),
            output_schema: object_schema(
                json!({
                    "matches": {"type": "array", "items": {"type": "string"}},
                    "truncated": {"type": "boolean"},
                    "scanned": {"type": "integer"}
                }),
                &["matches", "truncated", "scanned"],
            ),
            side_effect_class: SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["fs.read".to_string()],
            default_policy_class: PolicyClass::Allow,
            timeout: ToolTimeoutPolicy::new(30_000, 300_000),
            output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        arguments
            .get("root")
            .and_then(Value::as_str)
            .map(|path| vec![path.to_string()])
            .unwrap_or_default()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "root", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let pattern = argument_string(ctx.arguments(), "pattern")?;
        let root_input = ctx
            .arguments()
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or(".")
            .to_string();
        let case_insensitive = ctx
            .arguments()
            .get("case_insensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_results = ctx
            .arguments()
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 500) as usize;

        let (root_path, root_relative) = resolve_root(ctx.workspace, &root_input)?;
        let root_resource = if root_relative.is_empty() {
            ctx.workspace.canonical_root.display().to_string()
        } else {
            root_relative.clone()
        };
        if !ctx.file_allowed(&root_resource, wind_security::Capability::FileRead) {
            return Err(ToolError::PolicyDenied(
                "search root is outside the broker read policy".to_string(),
            ));
        }
        let mut matches = Vec::new();
        let mut scanned = 0u64;
        let mut truncated = false;
        walk(
            &root_path,
            &root_relative,
            &pattern,
            case_insensitive,
            max_results,
            &mut matches,
            &mut scanned,
            &mut truncated,
            ctx,
        );
        Ok(ToolOutcome::new(
            json!({
                "matches": matches,
                "truncated": truncated,
                "scanned": scanned,
            }),
            format!(
                "search {pattern:?}: {} match(es){}",
                matches.len(),
                if truncated { ", truncated" } else { "" }
            ),
            EffectStatus::NotApplied,
        ))
    }
}

fn resolve_root(
    workspace: &ResolvedWorkspaceContext,
    input: &str,
) -> Result<(std::path::PathBuf, String), ToolError> {
    if input == "." || input.is_empty() {
        return Ok((workspace.canonical_root.clone(), String::new()));
    }
    let resolved = workspace.resolve_read(input)?;
    if !resolved.canonical.is_dir() {
        return Err(ToolError::Io(format!("{input} is not a directory")));
    }
    Ok((resolved.canonical.clone(), resolved.relative.clone()))
}

#[allow(clippy::too_many_arguments)]
fn walk(
    directory: &Path,
    relative: &str,
    pattern: &str,
    case_insensitive: bool,
    max_results: usize,
    matches: &mut Vec<String>,
    scanned: &mut u64,
    truncated: &mut bool,
    ctx: &ToolRunContext<'_>,
) {
    if *truncated {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *truncated {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" || name == ".wind" || name == ".windagent" || name == "config" {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        // Never follow links: their targets are validated elsewhere.
        if metadata.file_type().is_symlink() {
            continue;
        }
        let child_relative = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        if !ctx.file_allowed(&child_relative, wind_security::Capability::FileRead) {
            continue;
        }
        if metadata.is_dir() {
            walk(
                &path,
                &child_relative,
                pattern,
                case_insensitive,
                max_results,
                matches,
                scanned,
                truncated,
                ctx,
            );
        } else {
            *scanned += 1;
            if glob_match(pattern, &child_relative, case_insensitive) {
                if matches.len() >= max_results {
                    *truncated = true;
                    return;
                }
                matches.push(child_relative);
            }
        }
    }
}

/// Glob matcher with `*`, `?` and `**`, matching `/`-separated paths.
pub fn glob_match(pattern: &str, text: &str, case_insensitive: bool) -> bool {
    let pattern = normalize_case(pattern, case_insensitive);
    let text = normalize_case(text, case_insensitive);
    let pattern_parts: Vec<&str> = pattern.split('/').collect();
    let text_parts: Vec<&str> = text.split('/').collect();
    match_parts(&pattern_parts, &text_parts)
}

fn normalize_case(value: &str, case_insensitive: bool) -> String {
    if case_insensitive {
        value.to_ascii_lowercase()
    } else {
        value.to_string()
    }
}

fn match_parts(pattern: &[&str], text: &[&str]) -> bool {
    if pattern.is_empty() {
        return text.is_empty();
    }
    if pattern[0] == "**" {
        for skip in 0..=text.len() {
            if match_parts(&pattern[1..], &text[skip..]) {
                return true;
            }
        }
        return false;
    }
    if text.is_empty() {
        return false;
    }
    if !match_segment(pattern[0], text[0]) {
        return false;
    }
    match_parts(&pattern[1..], &text[1..])
}

fn match_segment(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_patterns() {
        assert!(glob_match("*.rs", "main.rs", false));
        assert!(!glob_match("*.rs", "dir/main.rs", false));
        assert!(glob_match("src/**/*.rs", "src/a/b/main.rs", false));
        assert!(glob_match("src/**", "src/a/b", false));
        assert!(glob_match("Main.RS", "main.rs", true));
        assert!(!glob_match("Main.RS", "main.rs", false));
    }

    #[test]
    fn line_slice_starts_at_requested_line() {
        let bytes = b"one\ntwo\nthree\n";
        let (slice, start) = slice_from_line(bytes, 2);
        assert_eq!(start, 4);
        assert_eq!(std::str::from_utf8(slice).unwrap(), "two\nthree\n");
    }
}
