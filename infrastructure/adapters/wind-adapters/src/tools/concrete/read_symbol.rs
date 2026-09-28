//! P20.1/P20.3: `read_symbol` reads one indexed symbol's source with full
//! provenance. Split from `symbols.rs` so each unit stays reviewable.

use crate::tools::concrete::object_schema;
use crate::tools::concrete::symbols::{resolve_symbol, symbol_json};
use crate::tools::concrete::PATH_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::relativize;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wind_code_intelligence::SymbolRecord;
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::ResolvedWorkspaceContext;

const INLINE_CAP: u64 = 64 * 1024;
const TOTAL_CAP: u64 = 10 * 1024 * 1024;
const DEFAULT_SYMBOL_BYTES: u64 = 256 * 1024;
const MAX_SYMBOL_CONTEXT_LINES: u64 = 40;

pub struct ReadSymbol;

impl Tool for ReadSymbol {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "read_symbol".to_string(),
            version: 1,
            description: "Read one indexed symbol's source with full provenance (path, line \
                          range, content hash, truncation)."
                .to_string(),
            input_schema: object_schema(
                json!({
                    "symbol": {"type": "string", "minLength": 1},
                    "path": {"type": "string", "description": PATH_HINT},
                    "context_lines": {"type": "integer", "minimum": 0, "maximum": 40},
                    "max_bytes": {"type": "integer", "minimum": 1, "maximum": 1048576}
                }),
                &["symbol"],
            ),
            output_schema: object_schema(
                json!({
                    "symbol": {"type": "object"},
                    "path": {"type": "string"},
                    "line_start": {"type": "integer"},
                    "line_end": {"type": "integer"},
                    "content_hash": {"type": "string"},
                    "truncated": {"type": "boolean"},
                    "artifact_id": {"type": "string"},
                    "content": {"type": "string"}
                }),
                &[
                    "symbol",
                    "path",
                    "line_start",
                    "line_end",
                    "content_hash",
                    "truncated",
                ],
            ),
            side_effect_class: SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["fs.read".to_string()],
            default_policy_class: PolicyClass::Allow,
            timeout: ToolTimeoutPolicy::new(30_000, 120_000),
            output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let query = string_argument(ctx.arguments(), "symbol")?;
        let path = optional_string(ctx.arguments(), "path");
        let context_lines = ctx
            .arguments()
            .get("context_lines")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(MAX_SYMBOL_CONTEXT_LINES);
        let max_bytes = ctx
            .arguments()
            .get("max_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_SYMBOL_BYTES)
            .min(TOTAL_CAP);
        let index = ctx.intelligence_index()?;
        let Some(symbol) = resolve_symbol(&index, &query, path.as_deref()) else {
            return Ok(symbol_not_found(&query));
        };
        let symbol = symbol.clone();
        let symbol_path = symbol.path.clone();

        let full = ctx.read_file(&symbol_path)?;
        let content_hash = format!("{:x}", Sha256::digest(&full));
        let (start, end, start_line, end_line) = slice_bounds(&symbol, &full, context_lines);
        let span = end.saturating_sub(start) as u64;
        let slice = &full[start..start + (span.min(max_bytes) as usize).min(full.len() - start)];
        let truncated = span > max_bytes;
        let text = String::from_utf8_lossy(slice).to_string();

        let mut output = json!({
            "symbol": symbol_json(&symbol),
            "path": symbol_path.clone(),
            "line_start": start_line,
            "line_end": end_line,
            "content_hash": content_hash,
            "truncated": truncated,
        });
        if slice.len() > INLINE_CAP as usize {
            if let Some(artifact_id) = ctx.spill_output("symbol-content", slice.to_vec())? {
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
                "read_symbol {} ({} lines){}",
                symbol.qualified_name,
                end_line.saturating_sub(start_line) + 1,
                if truncated { ", truncated" } else { "" }
            ),
            EffectStatus::NotApplied,
        )
        .with_evidence("file_hash", json!(content_hash))
        .with_evidence(
            "file_range",
            json!({"path": symbol_path, "line_start": start_line, "line_end": end_line}),
        ))
    }
}

fn string_argument(arguments: &Value, field: &str) -> Result<String, ToolError> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::InvalidArguments(format!("missing {field}")))
}

fn optional_string(arguments: &Value, field: &str) -> Option<String> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn symbol_not_found(query: &str) -> ToolOutcome {
    ToolOutcome::new(
        json!({
            "ok": false,
            "error": "symbol resolution failed",
            "reason": format!("no indexed definition matches {query:?}"),
        }),
        format!("no definition for {query:?}"),
        EffectStatus::NotApplied,
    )
}

/// Byte bounds of a symbol plus `context_lines` around it, clamped to the file.
fn slice_bounds(
    symbol: &SymbolRecord,
    bytes: &[u8],
    context_lines: u64,
) -> (usize, usize, u32, u32) {
    let mut start = symbol.byte_range.start.min(bytes.len() as u64) as usize;
    let mut end = symbol.byte_range.end.min(bytes.len() as u64) as usize;
    let mut start_line = symbol.line_range.start;
    let mut end_line = symbol.line_range.end;
    if context_lines > 0 {
        for _ in 0..context_lines {
            if start == 0 {
                break;
            }
            let previous = bytes[..start - 1]
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            start = previous;
            start_line = start_line.saturating_sub(1);
        }
        for _ in 0..context_lines {
            if end >= bytes.len() {
                break;
            }
            // When the range ends on the line terminator itself, the next
            // context line starts after it.
            let search_from = if bytes[end] == b'\n' { end + 1 } else { end };
            if search_from >= bytes.len() {
                break;
            }
            let Some(next) = bytes[search_from..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|index| search_from + index + 1)
            else {
                break;
            };
            end = next;
            end_line += 1;
        }
    }
    (start, end, start_line, end_line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_code_intelligence::{
        ByteRange, FactOrigin, LineRange, SymbolId, SymbolKind, Visibility,
    };

    fn symbol(start: u64, end: u64, line_start: u32, line_end: u32) -> SymbolRecord {
        SymbolRecord {
            symbol_id: SymbolId::derive("a.rs", "f", SymbolKind::Function),
            kind: SymbolKind::Function,
            name: "f".to_string(),
            qualified_name: "f".to_string(),
            path: "a.rs".to_string(),
            byte_range: ByteRange::new(start, end).unwrap(),
            line_range: LineRange::new(line_start, line_end).unwrap(),
            signature: "fn f()".to_string(),
            parent: None,
            visibility: Visibility::Private,
            origin: FactOrigin::Source,
        }
    }

    #[test]
    fn context_lines_expand_without_leaving_the_file() {
        let bytes = b"one\ntwo\nthree\nfour\n";
        let bounds = slice_bounds(&symbol(8, 13, 3, 3), bytes, 1);
        assert_eq!(&bytes[bounds.0..bounds.1], b"two\nthree\nfour\n");
        assert_eq!((bounds.2, bounds.3), (2, 4));
        let bounds = slice_bounds(&symbol(0, 4, 1, 1), bytes, 2);
        assert_eq!(&bytes[bounds.0..bounds.1], b"one\ntwo\nthree\n");
        assert_eq!((bounds.2, bounds.3), (1, 3));
    }
}
