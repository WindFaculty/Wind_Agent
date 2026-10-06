//! P20.1 repository-level intelligence tools: `repository_tree` answers from
//! the indexed file facts, `grep_text` performs a deterministic literal text
//! search. Neither parses source; grep only reads bytes.

use crate::tools::concrete::object_schema;
use crate::tools::concrete::read::glob_match;
use crate::tools::concrete::DIRECTORY_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::relativize;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use std::path::Path;
use wind_code_intelligence::language::normalize_path;
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::ResolvedWorkspaceContext;

const INLINE_CAP: u64 = 64 * 1024;
const TOTAL_CAP: u64 = 10 * 1024 * 1024;
const DEFAULT_TREE_ENTRIES: usize = 500;
const MAX_TREE_ENTRIES: usize = 2_000;
const DEFAULT_GREP_RESULTS: usize = 100;
const MAX_GREP_RESULTS: usize = 500;
const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const MAX_LINE_CHARS: usize = 400;
const SKIPPED_DIRECTORIES: &[&str] = &[
    ".git",
    ".wind",
    ".windagent",
    "config",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    ".pytest_cache",
];

fn control_plane_path(path: &str) -> bool {
    path.split('/')
        .any(|part| matches!(part, ".wind" | ".windagent" | "config"))
}

fn query_definition(
    tool_id: &str,
    description: &str,
    input: Value,
    output: Value,
) -> ToolDefinition {
    ToolDefinition {
        tool_id: tool_id.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema: input,
        output_schema: output,
        side_effect_class: SideEffectClass::ReadOnly,
        spawns_process: false,
        required_capabilities: vec!["fs.read".to_string()],
        default_policy_class: PolicyClass::Allow,
        timeout: ToolTimeoutPolicy::new(30_000, 120_000),
        output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
    }
}

// ---------------------------------------------------------------------------
// repository_tree
// ---------------------------------------------------------------------------

pub struct RepositoryTree;

impl Tool for RepositoryTree {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "repository_tree",
                "Indexed repository layout under a root: files with language and \
                 parse status, plus the directories they live in.",
                object_schema(
                    json!({
                        "root": {"type": "string", "description": DIRECTORY_HINT},
                        "depth": {"type": "integer", "minimum": 1, "maximum": 32},
                        "max_entries": {"type": "integer", "minimum": 1, "maximum": 2000}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "root": {"type": "string"},
                        "files": {"type": "array"},
                        "directories": {"type": "array"},
                        "truncated": {"type": "boolean"},
                        "total": {"type": "integer"}
                    }),
                    &["root", "files", "directories", "truncated", "total"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        match arguments.get("root").and_then(Value::as_str) {
            // `.` and empty mean the workspace root itself (see `execute`);
            // the resolver rejects them as empty input, so they add no path.
            None | Some("") | Some(".") => Vec::new(),
            Some(path) => vec![path.to_string()],
        }
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "root", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let root_input = ctx
            .arguments()
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or(".");
        let root = if root_input == "." || root_input.is_empty() {
            String::new()
        } else {
            let resolved = ctx.path_resolver().resolve_read(root_input)?;
            if !resolved.canonical.is_dir() {
                return Err(ToolError::Io(format!("{root_input} is not a directory")));
            }
            normalize_path(&resolved.relative)
        };
        let depth = ctx
            .arguments()
            .get("depth")
            .and_then(Value::as_u64)
            .unwrap_or(32)
            .clamp(1, 32) as usize;
        let max_entries = ctx
            .arguments()
            .get("max_entries")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(DEFAULT_TREE_ENTRIES)
            .clamp(1, MAX_TREE_ENTRIES);

        let index = ctx.intelligence_index()?;
        let prefix = if root.is_empty() {
            String::new()
        } else {
            format!("{root}/")
        };
        let mut files = Vec::new();
        let mut directories = std::collections::BTreeSet::new();
        let mut truncated = false;
        let mut total = 0usize;
        for file in index.snapshot().files() {
            if control_plane_path(&file.path) {
                continue;
            }
            if !ctx.file_allowed(&file.path, wind_security::Capability::FileRead) {
                continue;
            }
            let Some(suffix) = file.path.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let depth_of_file = suffix.matches('/').count() + 1;
            if depth_of_file > depth {
                continue;
            }
            total += 1;
            let mut parts: Vec<&str> = suffix.split('/').collect();
            parts.pop();
            let mut parent = root.clone();
            for part in parts {
                parent = if parent.is_empty() {
                    part.to_string()
                } else {
                    format!("{parent}/{part}")
                };
                directories.insert(parent.clone());
            }
            if files.len() >= max_entries {
                truncated = true;
                break;
            }
            files.push(json!({
                "path": file.path,
                "language": file.language.map(|language| language.as_str()),
                "parse_status": file.parse_status.as_str(),
            }));
        }
        let directories: Vec<String> = directories.into_iter().collect();
        Ok(ToolOutcome::new(
            json!({
                "root": if root.is_empty() { "." } else { root.as_str() },
                "files": files,
                "directories": directories,
                "truncated": truncated,
                "total": total,
            }),
            format!("repository_tree: {total} indexed file(s)"),
            EffectStatus::NotApplied,
        ))
    }
}

// ---------------------------------------------------------------------------
// grep_text
// ---------------------------------------------------------------------------

pub struct GrepText;

impl Tool for GrepText {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "grep_text",
                "Literal text search across workspace files, with line numbers and \
                 an optional glob filter. Deterministic order; binary files skipped.",
                object_schema(
                    json!({
                        "pattern": {"type": "string", "minLength": 1},
                        "glob": {"type": "string", "description": "Workspace-relative glob: *.rs matches root files only; **/*.rs searches Rust files recursively. Omit to search all eligible files."},
                        "case_insensitive": {"type": "boolean"},
                        "max_results": {"type": "integer", "minimum": 1, "maximum": 500}
                    }),
                    &["pattern"],
                ),
                object_schema(
                    json!({
                        "matches": {"type": "array"},
                        "truncated": {"type": "boolean"},
                        "files_scanned": {"type": "integer"}
                    }),
                    &["matches", "truncated", "files_scanned"],
                ),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let pattern = ctx
            .arguments()
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|pattern| !pattern.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments("missing pattern".to_string()))?
            .to_string();
        let glob = ctx
            .arguments()
            .get("glob")
            .and_then(Value::as_str)
            .map(str::to_string);
        let case_insensitive = ctx
            .arguments()
            .get("case_insensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_results = ctx
            .arguments()
            .get("max_results")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(DEFAULT_GREP_RESULTS)
            .clamp(1, MAX_GREP_RESULTS);

        let mut search = Search {
            needle: if case_insensitive {
                pattern.to_ascii_lowercase()
            } else {
                pattern.clone()
            },
            case_insensitive,
            glob,
            max_results,
            matches: Vec::new(),
            files_scanned: 0,
            truncated: false,
        };
        search.directory(&ctx.workspace.canonical_root, "", ctx);
        Ok(ToolOutcome::new(
            json!({
                "matches": search.matches,
                "truncated": search.truncated,
                "files_scanned": search.files_scanned,
            }),
            format!(
                "grep_text {:?}: {} match(es) in {} file(s){}",
                pattern,
                search.matches.len(),
                search.files_scanned,
                if search.truncated { ", truncated" } else { "" }
            ),
            EffectStatus::NotApplied,
        ))
    }
}

struct Search {
    needle: String,
    case_insensitive: bool,
    glob: Option<String>,
    max_results: usize,
    matches: Vec<Value>,
    files_scanned: u64,
    truncated: bool,
}

impl Search {
    fn directory(&mut self, directory: &Path, relative: &str, ctx: &ToolRunContext<'_>) {
        if self.truncated {
            return;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if self.truncated {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIPPED_DIRECTORIES.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            let child = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if metadata.is_dir() {
                self.directory(&path, &child, ctx);
            } else if metadata.is_file() {
                self.file(&path, &child, ctx);
            }
        }
    }

    fn file(&mut self, path: &Path, relative: &str, ctx: &ToolRunContext<'_>) {
        if let Some(glob) = &self.glob {
            if !glob_match(glob, relative, false) {
                return;
            }
        }
        let Ok(metadata) = std::fs::metadata(path) else {
            return;
        };
        if metadata.len() > MAX_GREP_FILE_BYTES {
            return;
        }
        let Ok(bytes) = ctx.read_file(relative) else {
            return;
        };
        let sniff = bytes.len().min(BINARY_SNIFF_BYTES);
        if bytes[..sniff].contains(&0) {
            return;
        }
        self.files_scanned += 1;
        let text = String::from_utf8_lossy(&bytes);
        for (index, line) in text.lines().enumerate() {
            let haystack = if self.case_insensitive {
                line.to_ascii_lowercase()
            } else {
                line.to_string()
            };
            if !haystack.contains(&self.needle) {
                continue;
            }
            if self.matches.len() >= self.max_results {
                self.truncated = true;
                return;
            }
            let mut excerpt: String = line.chars().take(MAX_LINE_CHARS).collect();
            if line.chars().count() > MAX_LINE_CHARS {
                excerpt.push('…');
            }
            self.matches.push(json!({
                "path": relative,
                "line": index + 1,
                "text": excerpt,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_directories_stay_conventional() {
        assert!(SKIPPED_DIRECTORIES.contains(&".git"));
        assert!(SKIPPED_DIRECTORIES.contains(&"target"));
    }
}
