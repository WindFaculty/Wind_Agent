//! P20.2 batch reads: `read_files` reads many files or symbols in one model
//! round. Reads are parallelized (they are read-only), while the result order
//! always follows the request order, so the model sees a deterministic list.
//!
//! P20.3: every entry carries its own provenance: path, line/byte range,
//! content hash, symbol identity, truncation and artifact reference.

use crate::tools::concrete::object_schema;
use crate::tools::concrete::symbols::{resolve_symbol, symbol_json};
use crate::tools::error::ToolError;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use std::path::PathBuf;
use wind_code_intelligence::language::normalize_path;
use wind_code_intelligence::SymbolRecord;
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};

const INLINE_CAP: u64 = 64 * 1024;
const TOTAL_CAP: u64 = 10 * 1024 * 1024;
const MAX_BATCH_FILES: usize = 20;
const DEFAULT_FILE_BYTES: u64 = 64 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

pub struct ReadFiles;

impl Tool for ReadFiles {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "read_files".to_string(),
            version: 1,
            description: "Read several files or symbols in one call. Results keep the \
                          request order; every entry carries path, range, hash and \
                          truncation provenance."
                .to_string(),
            input_schema: object_schema(
                json!({
                    "files": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 20,
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {"type": "string", "minLength": 1},
                                "symbol": {"type": "string", "minLength": 1},
                                "start_line": {"type": "integer", "minimum": 1},
                                "max_bytes": {"type": "integer", "minimum": 1, "maximum": 1048576}
                            },
                            "required": ["path"],
                            "additionalProperties": false
                        }
                    }
                }),
                &["files"],
            ),
            output_schema: object_schema(
                json!({
                    "results": {"type": "array"},
                    "truncated": {"type": "boolean"}
                }),
                &["results", "truncated"],
            ),
            side_effect_class: SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["fs.read".to_string()],
            default_policy_class: PolicyClass::Allow,
            timeout: ToolTimeoutPolicy::new(60_000, 300_000),
            output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        arguments
            .get("files")
            .and_then(Value::as_array)
            .map(|files| {
                files
                    .iter()
                    .filter_map(|entry| entry.get("path").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let requests = ctx
            .arguments()
            .get("files")
            .and_then(Value::as_array)
            .filter(|files| !files.is_empty())
            .cloned()
            .ok_or_else(|| ToolError::InvalidArguments("files must not be empty".to_string()))?;
        if requests.len() > MAX_BATCH_FILES {
            return Err(ToolError::InvalidArguments(format!(
                "read_files accepts at most {MAX_BATCH_FILES} files per call"
            )));
        }

        // Resolution is sequential (it borrows the workspace context);
        // the byte reads below are parallel because they are read-only.
        let prepared: Vec<PreparedRead> = requests
            .iter()
            .map(|request| prepare(ctx, request))
            .collect();
        let results: Vec<Value> = std::thread::scope(|scope| {
            let handles: Vec<_> = prepared
                .into_iter()
                .map(|entry| scope.spawn(move || read_prepared(entry)))
                .collect();
            handles
                .into_iter()
                .map(|handle| match handle.join() {
                    Ok(Ok(value)) => value,
                    Ok(Err(message)) => json!({"ok": false, "error": message}),
                    Err(_) => json!({"ok": false, "error": "read panicked"}),
                })
                .collect()
        });
        let truncated = results.iter().any(|result| {
            result
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        });
        let ok_count = results
            .iter()
            .filter(|result| result.get("error").is_none())
            .count();
        Ok(ToolOutcome::new(
            json!({"results": results, "truncated": truncated}),
            format!(
                "read_files: {ok_count}/{} entries{}",
                requests.len(),
                if truncated { ", truncated" } else { "" }
            ),
            EffectStatus::NotApplied,
        ))
    }
}

/// One resolved batch entry: all the context borrows happen here, so the
/// parallel phase only needs owned data.
struct PreparedRead {
    relative: String,
    canonical: Option<PathBuf>,
    symbol: Option<SymbolRecord>,
    start: Option<usize>,
    end: Option<usize>,
    start_line: u32,
    end_line: Option<u32>,
    max_bytes: u64,
    start_line_requested: u64,
    error: Option<String>,
}

fn prepare(ctx: &ToolRunContext<'_>, request: &Value) -> PreparedRead {
    let mut prepared = PreparedRead {
        relative: String::new(),
        canonical: None,
        symbol: None,
        start: None,
        end: None,
        start_line: 1,
        end_line: None,
        max_bytes: request
            .get("max_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_FILE_BYTES)
            .clamp(1, TOTAL_CAP),
        start_line_requested: request
            .get("start_line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1),
        error: None,
    };
    let Some(path) = request.get("path").and_then(Value::as_str) else {
        prepared.error = Some("missing path".to_string());
        return prepared;
    };
    prepared.relative = normalize_path(path);
    let resolved = match ctx.path_resolver().resolve_read(path) {
        Ok(resolved) => resolved,
        Err(error) => {
            prepared.error = Some(error.to_string());
            return prepared;
        }
    };
    prepared.canonical = Some(resolved.canonical);

    if let Some(query) = request.get("symbol").and_then(Value::as_str) {
        let index = match ctx.intelligence_index() {
            Ok(index) => index,
            Err(error) => {
                prepared.error = Some(error.message_safe());
                return prepared;
            }
        };
        match resolve_symbol(&index, query, Some(path)) {
            Some(symbol) => {
                prepared.start = Some(symbol.byte_range.start as usize);
                prepared.end = Some(symbol.byte_range.end as usize);
                prepared.start_line = symbol.line_range.start;
                prepared.end_line = Some(symbol.line_range.end);
                prepared.symbol = Some(symbol.clone());
            }
            None => {
                prepared.error = Some(format!("no indexed definition matches {query:?} in {path}"));
            }
        }
    }
    prepared
}

fn read_prepared(prepared: PreparedRead) -> Result<Value, String> {
    if let Some(error) = prepared.error {
        return Err(error);
    }
    let canonical = prepared
        .canonical
        .ok_or_else(|| "path was not resolved".to_string())?;
    let full = std::fs::read(&canonical).map_err(|error| format!("cannot read file: {error}"))?;
    let total_bytes = full.len();
    let content_hash = wind_workspace::hash_file(&canonical)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "file disappeared during read".to_string())?;
    let sniff = full.len().min(BINARY_SNIFF_BYTES);
    if full[..sniff].contains(&0) {
        return Ok(json!({
            "ok": true,
            "path": prepared.relative,
            "binary": true,
            "bytes": 0,
            "total_bytes": total_bytes,
            "truncated": false,
            "content_hash": content_hash,
        }));
    }

    let (start, end, start_line, end_line) = match (prepared.start, prepared.end) {
        (Some(start), Some(end)) => (
            start,
            end,
            prepared.start_line,
            prepared.end_line.unwrap_or(prepared.start_line),
        ),
        _ => {
            let (_, offset) = slice_from_line(&full, prepared.start_line_requested);
            (
                offset,
                total_bytes,
                prepared.start_line_requested as u32,
                total_bytes_to_line(&full),
            )
        }
    };
    let start = start.min(total_bytes);
    let end = end.min(total_bytes).max(start);
    let span = (end - start) as u64;
    let take = span.min(prepared.max_bytes) as usize;
    let slice = &full[start..start + take];
    let truncated = span > prepared.max_bytes;
    let mut result = json!({
        "ok": true,
        "path": prepared.relative,
        "binary": false,
        "line_start": start_line,
        "line_end": end_line,
        "bytes": take,
        "total_bytes": total_bytes,
        "truncated": truncated,
        "content_hash": content_hash,
        "content": String::from_utf8_lossy(slice),
    });
    if let Some(symbol) = &prepared.symbol {
        result["symbol"] = symbol_json(symbol);
    }
    Ok(result)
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

fn total_bytes_to_line(bytes: &[u8]) -> u32 {
    (bytes.iter().filter(|byte| **byte == b'\n').count() + 1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_slices_are_one_based() {
        let bytes = b"one\ntwo\nthree\n";
        let (slice, offset) = slice_from_line(bytes, 2);
        assert_eq!(offset, 4);
        assert_eq!(std::str::from_utf8(slice).unwrap(), "two\nthree\n");
        assert_eq!(total_bytes_to_line(bytes), 4);
    }
}
