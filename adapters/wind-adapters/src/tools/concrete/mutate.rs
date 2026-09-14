//! Mutation tools: `write_file`, `edit_file`, `apply_patch`, `preview_patch`
//! (G04-08, P20.7).
//!
//! Every mutation is optimistic: an existing file must match the expected hash
//! captured when the model read it. Stale hashes are conflicts, never silent
//! overwrites. Writes are atomic (temp file + replace). `preview_patch` shares
//! the same validation but writes nothing.

use crate::tools::concrete::object_schema;
use crate::tools::error::ToolError;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use wind_platform::filesystem::{read_relative, write_atomic_relative};
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::sha256_hex;

const MAX_CONTENT_BYTES: u64 = 10 * 1024 * 1024;

fn definition(tool_id: &str, description: &str, input_schema: Value) -> ToolDefinition {
    ToolDefinition {
        tool_id: tool_id.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema,
        output_schema: object_schema(
            json!({
                "ok": {"type": "boolean"},
                "path": {"type": "string"},
                "before_hash": {"type": "string"},
                "after_hash": {"type": "string"},
                "bytes_written": {"type": "integer"}
            }),
            &["ok"],
        ),
        side_effect_class: SideEffectClass::WorkspaceMutation,
        spawns_process: false,
        required_capabilities: vec!["fs.write".to_string()],
        default_policy_class: PolicyClass::Ask,
        timeout: ToolTimeoutPolicy::new(30_000, 120_000),
        output_limit: ToolOutputPolicy::new(64 * 1024, MAX_CONTENT_BYTES),
    }
}

pub struct WriteFile;

impl Tool for WriteFile {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            definition(
                "write_file",
                "Create or replace a workspace file. Replacing an existing file requires its expected content hash.",
                object_schema(
                    json!({
                        "path": {"type": "string", "minLength": 1},
                        "content": {"type": "string"},
                        "expected_hash": {"type": "string"},
                        "create": {"type": "boolean"}
                    }),
                    &["path", "content"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        paths(arguments, "path")
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let path = required_string(ctx.arguments(), "path")?;
        let content = ctx
            .arguments()
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("content must be a string".to_string()))?;
        if content.len() as u64 > MAX_CONTENT_BYTES {
            return Err(ToolError::OutputTooLarge);
        }
        let expected = ctx
            .arguments()
            .get("expected_hash")
            .and_then(Value::as_str)
            .map(str::to_string);
        let resolved = ctx.path_resolver().resolve_write(&path)?;
        let root = ctx.workspace.canonical_root.clone();
        // Every read and write below is handle-relative: a directory swapped
        // for a junction after path validation cannot redirect the mutation.
        let current = read_relative(&root, &resolved.relative)?;
        let before_hash = current.as_deref().map(sha256_hex);
        if current.is_some() {
            match (&before_hash, &expected) {
                (Some(hash), Some(want)) if hash == want => {}
                (Some(_), Some(_)) => {
                    return Err(ToolError::PreconditionChanged(format!(
                        "{path} changed since it was read (expected hash mismatch)"
                    )))
                }
                (Some(_), None) => {
                    return Err(ToolError::PreconditionChanged(format!(
                        "{path} already exists; expected_hash is required to replace it"
                    )))
                }
                _ => {}
            }
        } else if expected.is_some() {
            return Err(ToolError::PreconditionChanged(format!(
                "{path} does not exist but an expected_hash was supplied"
            )));
        }
        write_atomic_relative(&root, &resolved.relative, content.as_bytes())?;
        let after_hash = read_relative(&root, &resolved.relative)?
            .map(|bytes| sha256_hex(&bytes))
            .ok_or_else(|| ToolError::Io("file vanished after write".to_string()))?;
        Ok(ToolOutcome::new(
            json!({
                "ok": true,
                "path": path,
                "before_hash": before_hash,
                "after_hash": after_hash,
                "bytes_written": content.len(),
            }),
            format!("wrote {path} ({} bytes)", content.len()),
            EffectStatus::Committed,
        )
        .with_evidence("file_hash", json!(after_hash))
        .with_evidence(
            "file_change",
            json!({"path": path, "before": before_hash, "after": after_hash}),
        ))
    }
}

pub struct EditFile;

impl Tool for EditFile {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            definition(
                "edit_file",
                "Replace an exact snippet in an existing file after verifying its content hash.",
                object_schema(
                    json!({
                        "path": {"type": "string", "minLength": 1},
                        "expected_hash": {"type": "string", "minLength": 1},
                        "find": {"type": "string", "minLength": 1},
                        "replace": {"type": "string"},
                        "replace_all": {"type": "boolean"}
                    }),
                    &["path", "expected_hash", "find", "replace"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        paths(arguments, "path")
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let path = required_string(ctx.arguments(), "path")?;
        let expected = required_string(ctx.arguments(), "expected_hash")?;
        let find = required_string(ctx.arguments(), "find")?;
        let replace = ctx
            .arguments()
            .get("replace")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("replace must be a string".to_string()))?;
        let replace_all = ctx
            .arguments()
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let resolved = ctx.path_resolver().resolve_write(&path)?;
        let root = ctx.workspace.canonical_root.clone();
        let original_bytes = read_relative(&root, &resolved.relative)?
            .ok_or_else(|| ToolError::PreconditionChanged(format!("{path} does not exist")))?;
        let before_hash = sha256_hex(&original_bytes);
        if before_hash != expected {
            return Err(ToolError::PreconditionChanged(format!(
                "{path} changed since it was read (expected {expected}, found {before_hash})"
            )));
        }
        let original = String::from_utf8(original_bytes)
            .map_err(|error| ToolError::Io(format!("cannot read {path}: {error}")))?;
        let occurrences = original.matches(&find).count();
        if occurrences == 0 {
            return Err(ToolError::InvalidArguments(format!(
                "find snippet not present in {path}"
            )));
        }
        if occurrences > 1 && !replace_all {
            return Err(ToolError::InvalidArguments(format!(
                "find snippet occurs {occurrences} times in {path}; use replace_all or a unique snippet"
            )));
        }
        let updated = if replace_all {
            original.replace(&find, replace)
        } else {
            original.replacen(&find, replace, 1)
        };
        write_atomic_relative(&root, &resolved.relative, updated.as_bytes())?;
        let after_hash = read_relative(&root, &resolved.relative)?
            .map(|bytes| sha256_hex(&bytes))
            .ok_or_else(|| ToolError::Io("file vanished after edit".to_string()))?;
        Ok(ToolOutcome::new(
            json!({
                "ok": true,
                "path": path,
                "before_hash": before_hash,
                "after_hash": after_hash,
                "bytes_written": updated.len(),
                "replacements": if replace_all { occurrences } else { 1 },
            }),
            format!("edited {path} ({occurrences} replacement(s))"),
            EffectStatus::Committed,
        )
        .with_evidence("file_hash", json!(after_hash))
        .with_evidence(
            "file_change",
            json!({"path": path, "before": before_hash, "after": after_hash}),
        ))
    }
}

/// Multi-file structured patch. Every edit is prevalidated (identity, hash,
/// occurrence count) before any write; a failure between writes reports the
/// exact PARTIAL state instead of claiming atomicity.
pub struct ApplyPatch;

impl Tool for ApplyPatch {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            definition(
                "apply_patch",
                "Apply a structured multi-file patch with per-file preconditions.",
                object_schema(
                    json!({
                        "edits": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 50,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "path": {"type": "string", "minLength": 1},
                                    "expected_hash": {"type": "string"},
                                    "content": {"type": "string"},
                                    "find": {"type": "string"},
                                    "replace": {"type": "string"},
                                    "create": {"type": "boolean"}
                                },
                                "required": ["path"],
                                "additionalProperties": false
                            }
                        }
                    }),
                    &["edits"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        arguments
            .get("edits")
            .and_then(Value::as_array)
            .map(|edits| {
                edits
                    .iter()
                    .filter_map(|edit| edit.get("path").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let edits = ctx
            .arguments()
            .get("edits")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::InvalidArguments("edits must be an array".to_string()))?
            .clone();

        let root = ctx.workspace.canonical_root.clone();

        // Phase 1: prevalidate everything through handle-relative reads.
        let prepared = prepare_edits(ctx, &edits)?;

        // Phase 2: apply. Any failure is reported with the exact affected set.
        let mut applied = Vec::new();
        let mut failed: Option<(String, String)> = None;
        for item in &prepared {
            match write_atomic_relative(&root, &item.relative, item.content.as_bytes()) {
                Ok(()) => {
                    let after = read_relative(&root, &item.relative)?
                        .map(|bytes| sha256_hex(&bytes))
                        .unwrap_or_default();
                    applied.push(json!({
                        "path": item.path,
                        "before_hash": item.before_hash,
                        "after_hash": after,
                    }));
                }
                Err(error) => {
                    failed = Some((item.path.clone(), error.to_string()));
                    break;
                }
            }
        }
        let partial = failed.is_some();
        let mut output = json!({
            "ok": !partial,
            "partial": partial,
            "applied": applied,
            "edit_count": edits.len(),
        });
        if let Some((path, reason)) = &failed {
            output["failed_path"] = json!(path);
            output["reason"] = json!(reason);
        }
        let effect = if partial {
            EffectStatus::Unknown
        } else {
            EffectStatus::Committed
        };
        Ok(ToolOutcome::new(
            output,
            if partial {
                format!(
                    "patch partially applied ({} file(s) changed)",
                    applied.len()
                )
            } else {
                format!("applied patch to {} file(s)", applied.len())
            },
            effect,
        ))
    }
}

/// One edit resolved into the exact bytes it would write. Shared by
/// `apply_patch` (which writes them) and `preview_patch` (which does not).
struct PreparedEdit {
    path: String,
    relative: String,
    before_hash: Option<String>,
    content: String,
}

/// Prevalidate every edit through handle-relative reads: existence, expected
/// hash and `find` occurrence. Returns the exact resulting content per edit.
fn prepare_edits(
    ctx: &ToolRunContext<'_>,
    edits: &[Value],
) -> Result<Vec<PreparedEdit>, ToolError> {
    let root = ctx.workspace.canonical_root.clone();
    let mut prepared = Vec::new();
    for edit in edits {
        let path = required_string(edit, "path")?;
        let resolved = ctx.path_resolver().resolve_write(&path)?;
        let current_bytes = read_relative(&root, &resolved.relative)?;
        let before_hash = current_bytes.as_deref().map(sha256_hex);
        let content = if let Some(content) = edit.get("content").and_then(Value::as_str) {
            if current_bytes.is_some() {
                match (
                    &before_hash,
                    edit.get("expected_hash").and_then(Value::as_str),
                ) {
                    (Some(hash), Some(want)) if hash == want => {}
                    _ => {
                        return Err(ToolError::PreconditionChanged(format!(
                            "{path} changed since it was read"
                        )))
                    }
                }
            } else if edit.get("expected_hash").is_some() {
                return Err(ToolError::PreconditionChanged(format!(
                    "{path} does not exist but an expected_hash was supplied"
                )));
            }
            content.to_string()
        } else {
            let find = required_string(edit, "find")?;
            let replace = edit.get("replace").and_then(Value::as_str).ok_or_else(|| {
                ToolError::InvalidArguments("replace must be a string".to_string())
            })?;
            let expected = required_string(edit, "expected_hash")?;
            let bytes = current_bytes
                .clone()
                .ok_or_else(|| ToolError::PreconditionChanged(format!("{path} does not exist")))?;
            if before_hash.as_deref() != Some(expected.as_str()) {
                return Err(ToolError::PreconditionChanged(format!(
                    "{path} changed since it was read"
                )));
            }
            let original = String::from_utf8(bytes)
                .map_err(|error| ToolError::Io(format!("cannot read {path}: {error}")))?;
            if !original.contains(&find) {
                return Err(ToolError::InvalidArguments(format!(
                    "find snippet not present in {path}"
                )));
            }
            original.replacen(&find, replace, 1)
        };
        prepared.push(PreparedEdit {
            path,
            relative: resolved.relative,
            before_hash,
            content,
        });
    }
    Ok(prepared)
}

/// P20.7: validate a patch exactly like `apply_patch`, but never write. The
/// model sees the resulting hashes before deciding to apply it.
pub struct PreviewPatch;

impl Tool for PreviewPatch {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            let mut definition = definition(
                "preview_patch",
                "Validate a multi-file patch without applying it: per-file existence, \
                 expected-hash preconditions and resulting hashes.",
                object_schema(
                    json!({
                        "edits": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 50,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "path": {"type": "string", "minLength": 1},
                                    "expected_hash": {"type": "string"},
                                    "content": {"type": "string"},
                                    "find": {"type": "string"},
                                    "replace": {"type": "string"},
                                    "create": {"type": "boolean"}
                                },
                                "required": ["path"],
                                "additionalProperties": false
                            }
                        }
                    }),
                    &["edits"],
                ),
            );
            definition.side_effect_class = SideEffectClass::ReadOnly;
            definition.default_policy_class = PolicyClass::Allow;
            definition.description =
                "Preview a multi-file patch: preconditions and resulting hashes without writes."
                    .to_string();
            definition
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        arguments
            .get("edits")
            .and_then(Value::as_array)
            .map(|edits| {
                edits
                    .iter()
                    .filter_map(|edit| edit.get("path").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let edits = ctx
            .arguments()
            .get("edits")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::InvalidArguments("edits must be an array".to_string()))?
            .clone();
        let prepared = prepare_edits(ctx, &edits)?;
        let preview: Vec<Value> = prepared
            .iter()
            .map(|edit| {
                json!({
                    "path": edit.path,
                    "exists": edit.before_hash.is_some(),
                    "before_hash": edit.before_hash,
                    "after_hash": sha256_hex(edit.content.as_bytes()),
                    "bytes": edit.content.len(),
                })
            })
            .collect();
        Ok(ToolOutcome::new(
            json!({
                "ok": true,
                "preview": true,
                "applied": false,
                "edits": preview,
                "edit_count": edits.len(),
            }),
            format!("previewed patch for {} file(s)", prepared.len()),
            EffectStatus::NotApplied,
        ))
    }
}

fn required_string(arguments: &Value, field: &str) -> Result<String, ToolError> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::InvalidArguments(format!("missing {field}")))
}

fn paths(arguments: &Value, field: &str) -> Vec<String> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(|path| vec![path.to_string()])
        .unwrap_or_default()
}
