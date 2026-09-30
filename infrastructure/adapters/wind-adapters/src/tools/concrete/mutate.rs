//! Mutation tools: `write_file`, `edit_file`, `apply_patch`, `preview_patch`
//! (G04-08, P20.7).
//!
//! Every mutation is optimistic: an existing file must match the expected hash
//! captured when the model read it. Stale hashes are conflicts, never silent
//! overwrites. Writes are atomic (temp file + replace). `preview_patch` shares
//! the same validation but writes nothing.

use crate::tools::concrete::object_schema;
use crate::tools::concrete::PATH_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::{relativize, relativize_each};
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::{sha256_hex, ResolvedWorkspaceContext};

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

/// The precondition `write_file` enforces before it writes anything.
///
/// Split out of `execute` so the rule is testable without a capability broker,
/// and so the message the model reads when it trips lives next to the rule that
/// produced it.
///
/// **Why the message carries the way out.** P1.1: a scripted run had the model
/// call `write_file` on a file it had just created, once per revision, 22 times
/// -- every call ending in `PRECONDITION_MISMATCH` with the message *"expected
/// hash is required to replace it"*. That sentence states the rule and not the
/// remedy, so the model had nothing to act on and kept refining a file that was
/// never replaced. The remedy is one tool call away (`read_file` returns
/// `content_hash`), so the message now names it, and a stale hash carries the
/// current one so the retry is a copy-paste rather than a re-read.
fn check_write_precondition(
    path: &str,
    before_hash: Option<&str>,
    expected: Option<&str>,
) -> Result<(), ToolError> {
    match (before_hash, expected) {
        // Absent file: writing is a create and needs no precondition. A
        // supplied hash for a file that does not exist is a stale *read* --
        // somebody deleted it -- so it is a conflict, not a create.
        (None, None) => Ok(()),
        (None, Some(_)) => Err(ToolError::PreconditionChanged(format!(
            "{path} does not exist; the expected_hash was for a file that has since been deleted. \
             Re-read it if you meant to create it, or write without expected_hash."
        ))),
        (Some(hash), Some(want)) if hash == want => Ok(()),
        (Some(hash), Some(_)) => Err(ToolError::PreconditionChanged(format!(
            "{path} changed since you read it (its content_hash is now {hash}). \
             Pass that as expected_hash to overwrite it, or re-read the file first."
        ))),
        (Some(_), None) => Err(ToolError::PreconditionChanged(format!(
            "{path} already exists. Call read_file and pass its content_hash as expected_hash \
             to replace it, or use edit_file to change a snippet in place."
        ))),
    }
}

impl Tool for WriteFile {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            definition(
                "write_file",
                "Create or replace a workspace file. Writing a file that does not exist needs no \
                 precondition. Replacing one that does requires expected_hash: call read_file and \
                 pass its content_hash, or use edit_file to change a snippet in place.",
                object_schema(
                    json!({
                        "path": {"type": "string", "minLength": 1, "description": PATH_HINT},
                        "content": {"type": "string"},
                        "expected_hash": {"type": "string", "description": "Content hash of the \
                            existing file, as returned by read_file. Required to replace an existing \
                            file; omit it only to create a file that does not exist."}
                    }),
                    &["path", "content"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        paths(arguments, "path")
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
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
            .and_then(Value::as_str);
        let current = ctx.read_file_optional(&path)?;
        let before_hash = current.as_deref().map(sha256_hex);
        check_write_precondition(&path, before_hash.as_deref(), expected)?;
        ctx.write_file(&path, content.as_bytes())?;
        let after_hash = ctx
            .read_file_optional(&path)?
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
                        "path": {"type": "string", "minLength": 1, "description": PATH_HINT},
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

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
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

        let original_bytes = ctx
            .read_file_optional(&path)?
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
        ctx.write_file(&path, updated.as_bytes())?;
        let after_hash = ctx
            .read_file_optional(&path)?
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
                patch_schema(),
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

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize_each(arguments, "edits", "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let edits = ctx
            .arguments()
            .get("edits")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::InvalidArguments("edits must be an array".to_string()))?
            .clone();

        let prepared = prepare_edits(ctx, &edits)?;

        let mut applied = Vec::new();
        let mut failed: Option<(String, String)> = None;
        for item in &prepared {
            match ctx.write_file(&item.path, item.content.as_bytes()) {
                Ok(()) => {
                    let after = ctx
                        .read_file_optional(&item.path)?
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

/// The `edits` argument schema, shared verbatim by `apply_patch` and
/// `preview_patch`.
///
/// They are two tools with different effects and one contract: `preview_patch`
/// exists to tell the model what `apply_patch` would do, and a preview that
/// validated a different shape than the thing it previews would be worse than
/// no preview. One function is the cheapest way to keep that true.
///
/// P1.1: the schema used to advertise `create`, which no code path read. The
/// flag is gone because creating a file needs no flag here -- an edit whose
/// path does not exist is applied as a create, and one whose path does exist
/// requires `expected_hash` whether or not the model asked to "create" it.
/// Advertising an escape that silently did nothing cost a real run 22 identical
/// failures.
fn patch_schema() -> Value {
    object_schema(
        json!({
            "edits": {
                "type": "array",
                "minItems": 1,
                "maxItems": 50,
                "items": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "minLength": 1, "description": PATH_HINT},
                        "expected_hash": {"type": "string", "description": "Content hash of the \
                            existing file, as returned by read_file. Required to replace an existing \
                            file; omit it only to create a file that does not exist."},
                        "content": {"type": "string", "description": "Full new file content. Mutually \
                            exclusive with find/replace."},
                        "find": {"type": "string", "description": "Snippet to replace. Pairs with \
                            replace; requires expected_hash."},
                        "replace": {"type": "string", "description": "Replacement for find. The first \
                            occurrence is replaced."}
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }
            }
        }),
        &["edits"],
    )
}

/// One edit resolved into the exact bytes it would write. Shared by
/// `apply_patch` (which writes them) and `preview_patch` (which does not).
struct PreparedEdit {
    path: String,
    before_hash: Option<String>,
    content: String,
}

/// Prevalidate every edit through handle-relative reads: existence, expected
/// hash and `find` occurrence. Returns the exact resulting content per edit.
fn prepare_edits(
    ctx: &ToolRunContext<'_>,
    edits: &[Value],
) -> Result<Vec<PreparedEdit>, ToolError> {
    let mut prepared = Vec::new();
    for edit in edits {
        let path = required_string(edit, "path")?;
        let current_bytes = ctx.read_file_optional(&path)?;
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
                patch_schema(),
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

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize_each(arguments, "edits", "path", workspace);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn schema_keys(schema: &Value) -> Vec<String> {
        let mut keys: Vec<String> = schema["properties"]
            .as_object()
            .expect("object_schema always emits a properties map")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    fn patch_edit_keys() -> Vec<String> {
        let schema = patch_schema();
        let mut keys: Vec<String> = schema["properties"]["edits"]["items"]["properties"]
            .as_object()
            .expect("patch_schema always emits an items schema")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    /// P1.1 gate: every key a mutation tool advertises is one its code reads.
    ///
    /// The lists below are the contract, written out. `create` was advertised
    /// by all three schemas and read by none, and the failure was silent and
    /// expensive: a run looped the same failing `write_file` 22 times. A key
    /// added to a schema without a read shows up here as a test failure; a
    /// key added here without a read is a lie the next reader has to debug.
    #[test]
    fn every_advertised_write_file_key_is_read() {
        let mut expected = vec![
            "content",          // WriteFile::execute
            "expected_hash",    // WriteFile::execute -> check_write_precondition
            "path",             // WriteFile::execute
        ];
        expected.sort();
        assert_eq!(schema_keys(&WriteFile.definition().input_schema), expected);
    }

    #[test]
    fn every_advertised_patch_edit_key_is_read() {
        let mut expected = vec![
            "content",   // prepare_edits: full-content branch
            "expected_hash", // prepare_edits: both branches
            "find",      // prepare_edits: find/replace branch
            "path",      // prepare_edits
            "replace",   // prepare_edits: find/replace branch
        ];
        expected.sort();
        assert_eq!(patch_edit_keys(), expected);
    }

    /// The regression that named P1.1, kept as a test: a model refining a file
    /// it created must be told how to proceed, not merely that it failed.
    #[test]
    fn a_create_escape_is_not_advertised_by_any_mutation_schema() {
        for schema in [
            &WriteFile.definition().input_schema,
            &patch_schema(),
        ] {
            let blob = schema.to_string();
            assert!(
                !blob.contains("\"create\""),
                "no mutation schema may advertise a `create` flag: nothing reads it"
            );
        }
    }

    #[test]
    fn writing_a_file_that_does_not_exist_needs_no_precondition() {
        assert!(check_write_precondition("new.txt", None, None).is_ok());
    }

    #[test]
    fn replacing_a_file_without_a_hash_names_the_way_out() {
        let error = check_write_precondition("regex.txt", Some("abc"), None)
            .expect_err("a replace without a hash is a conflict");
        let message = error.to_string();
        // The 22-call loop stopped on a message that stated the rule and not
        // the remedy. These two are the remedy, in the words the model must
        // act on.
        assert!(message.contains("read_file"), "message was: {message}");
        assert!(message.contains("content_hash"), "message was: {message}");
        assert!(message.contains("edit_file"), "message was: {message}");
    }

    #[test]
    fn a_stale_hash_carries_the_current_one_so_the_retry_is_a_copy() {
        let error = check_write_precondition("a.txt", Some("current"), Some("stale"))
            .expect_err("a stale hash is a conflict");
        let message = error.to_string();
        assert!(
            message.contains("current"),
            "the retry needs the live hash, message was: {message}"
        );
    }

    #[test]
    fn a_matching_hash_passes() {
        assert!(check_write_precondition("a.txt", Some("same"), Some("same")).is_ok());
    }

    #[test]
    fn a_hash_for_a_deleted_file_is_a_conflict_not_a_create() {
        let error =
            check_write_precondition("gone.txt", None, Some("somehash")).expect_err("stale read");
        let message = error.to_string();
        assert!(
            message.contains("deleted"),
            "the model must learn the file vanished, message was: {message}"
        );
    }
}
