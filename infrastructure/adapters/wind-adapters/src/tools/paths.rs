//! Workspace-relative path arguments.
//!
//! The path resolver only ever accepts workspace-relative input: `resolve`
//! rejects anything rooted before it touches the filesystem
//! (`PathError::AbsoluteOrRooted`, `wind-workspace/src/path.rs:185`), and the
//! same holds for drives, device prefixes and `..` (`path.rs:188`, `:212`).
//! A model, however, routinely answers with the absolute path it was shown -
//! the workspace root is in its prompt, and tool results quote absolute paths
//! back at it.
//!
//! Such a call is refused by `hard.deny.outside_workspace`, because
//! `ToolPipeline::paths_in_scope` resolves the declared resource paths and an
//! unresolvable path is reported as out of scope. The denial is
//! indistinguishable from a genuine escape attempt, so the model retries with
//! the same spelling and the run makes no progress.
//!
//! These helpers re-spell an absolute path that lies inside the workspace root
//! as its relative form. They grant no authority: the rewritten value still
//! goes through `resolve_read`/`resolve_write`, which enforce `read_roots`,
//! `write_roots`, protected paths and parent traversal exactly as before. A
//! path outside the root, or one the resolver would refuse anyway, is left
//! untouched so it keeps failing closed.

use serde_json::Value;
use std::path::{Component, Path};
use wind_workspace::{path_under, ResolvedWorkspaceContext};

/// The workspace-relative spelling of `path`, or `None` when the input must be
/// left exactly as the model wrote it.
pub(crate) fn workspace_relative(
    path: &str,
    workspace: &ResolvedWorkspaceContext,
) -> Option<String> {
    let trimmed = path.trim();
    if !trimmed.starts_with('/') && !trimmed.starts_with('\\') {
        return None;
    }
    // Everything the resolver refuses outright stays refused: NUL bytes, drive
    // letters, alternate data streams, UNC and device prefixes.
    if trimmed.contains('\0') || trimmed.contains(':') {
        return None;
    }
    let candidate = Path::new(trimmed);
    if !candidate.is_absolute() {
        return None;
    }
    // `..` is rejected by the resolver, so an absolute path carrying it is not
    // rewritten either - that would only move the rejection one step later.
    if candidate
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return None;
    }
    // Component-wise containment, the same test the scope check applies. A
    // sibling like `/application` is not under `/app` and is not rewritten.
    if !path_under(workspace.canonical_root.as_path(), candidate) {
        return None;
    }
    let relative = candidate
        .strip_prefix(workspace.canonical_root.as_path())
        .ok()?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    Some(if relative.is_empty() {
        // The root itself. The directory-taking tools read `.` as "the
        // workspace root" (`read::resolve_root`, and the same special case in
        // `query` and `process_tools`), so `.` is the spelling they expect.
        // A file-taking tool still refuses it, because the root is a directory
        // and not a file - which is the correct outcome for such a call.
        ".".to_string()
    } else {
        relative
    })
}

/// Rewrite `field` in place when it holds an absolute path inside the workspace.
pub(crate) fn relativize(arguments: &mut Value, field: &str, workspace: &ResolvedWorkspaceContext) {
    let Some(current) = arguments.get(field).and_then(Value::as_str) else {
        return;
    };
    let Some(relative) = workspace_relative(current, workspace) else {
        return;
    };
    if let Some(map) = arguments.as_object_mut() {
        map.insert(field.to_string(), Value::String(relative));
    }
}

/// Rewrite `field` on every element of the array `container`, for the
/// `{"edits": [{"path": ...}]}` shape.
pub(crate) fn relativize_each(
    arguments: &mut Value,
    container: &str,
    field: &str,
    workspace: &ResolvedWorkspaceContext,
) {
    let Some(entries) = arguments.get_mut(container).and_then(Value::as_array_mut) else {
        return;
    };
    for entry in entries {
        relativize(entry, field, workspace);
    }
}

/// Rewrite every string element of the array `field`, for the
/// `{"paths": [...]}` shape.
pub(crate) fn relativize_all(
    arguments: &mut Value,
    field: &str,
    workspace: &ResolvedWorkspaceContext,
) {
    let Some(entries) = arguments.get_mut(field).and_then(Value::as_array_mut) else {
        return;
    };
    for entry in entries.iter_mut() {
        let Some(current) = entry.as_str() else {
            continue;
        };
        let Some(relative) = workspace_relative(current, workspace) else {
            continue;
        };
        *entry = Value::String(relative);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_kernel::{PrincipalId, Timestamp, WorkspaceId};
    use wind_workspace::FilesystemScope;

    /// A context rooted at `/app`, matching the layout a task container uses.
    /// The tests only exercise the string rewriting, so no directory has to
    /// exist for the root to be usable here.
    fn workspace() -> ResolvedWorkspaceContext {
        let root = Path::new("/app");
        ResolvedWorkspaceContext {
            principal_id: PrincipalId::new("prn_1").expect("principal id"),
            workspace_id: WorkspaceId::new("wsp_1").expect("workspace id"),
            workspace_root: "/app".to_string(),
            canonical_root: root.to_path_buf(),
            allowed_capabilities: Default::default(),
            workspace_policy: "default".to_string(),
            filesystem_scope: FilesystemScope::workspace_root(root, true),
            resolution_version: 1,
            resolved_at: Timestamp::from_unix_seconds(0).expect("timestamp"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn an_absolute_path_inside_the_root_becomes_relative() {
        let workspace = workspace();
        assert_eq!(
            workspace_relative("/app/regex.txt", &workspace).as_deref(),
            Some("regex.txt")
        );
        assert_eq!(
            workspace_relative("/app/src/deep/main.rs", &workspace).as_deref(),
            Some("src/deep/main.rs")
        );
    }

    #[test]
    #[cfg(unix)]
    fn the_root_itself_becomes_the_current_directory() {
        let workspace = workspace();
        assert_eq!(workspace_relative("/app", &workspace).as_deref(), Some("."));
    }

    /// A prefix that merely looks like the root is not containment:
    /// `path_under` compares component by component.
    #[test]
    #[cfg(unix)]
    fn a_sibling_of_the_root_is_not_rewritten() {
        let workspace = workspace();
        assert_eq!(workspace_relative("/application/x", &workspace), None);
        assert_eq!(workspace_relative("/etc/passwd", &workspace), None);
        assert_eq!(workspace_relative("/app/../etc/passwd", &workspace), None);
    }

    /// A path the resolver rejects for its own reasons must keep being
    /// rejected; rewriting it would only postpone the refusal.
    #[test]
    #[cfg(unix)]
    fn inputs_the_resolver_refuses_are_left_alone() {
        let workspace = workspace();
        for input in [
            "/app/C:/windows",
            "\\\\server\\share\\app\\x",
            "/app/a\0b",
            // Already relative: nothing to do, and the value must not change.
            "src/main.rs",
            ".",
            "",
        ] {
            assert_eq!(workspace_relative(input, &workspace), None, "{input:?}");
        }
    }

    /// On Windows every absolute path carries a drive letter, which `path.rs`
    /// rejects as `AbsoluteOrRooted` and which this rewrite deliberately does
    /// not touch: there is no spelling of a rooted Windows path that the
    /// resolver would accept, so the denial stays visible instead of being
    /// quietly reshaped.
    #[test]
    #[cfg(windows)]
    fn windows_absolute_paths_are_left_alone() {
        let workspace = workspace();
        for input in [
            r"C:\app\regex.txt",
            r"\app\regex.txt",
            r"\\server\share\app\x",
            "src/main.rs",
        ] {
            assert_eq!(workspace_relative(input, &workspace), None, "{input:?}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn only_the_named_field_is_rewritten() {
        let workspace = workspace();
        let mut arguments = serde_json::json!({
            "path": "/app/regex.txt",
            // Same spelling as the path, in a field that is not a path. If
            // this were rewritten the file would silently be written with
            // different bytes.
            "content": "/app/regex.txt",
        });
        relativize(&mut arguments, "path", &workspace);
        assert_eq!(arguments["path"], "regex.txt");
        assert_eq!(arguments["content"], "/app/regex.txt");
    }

    #[test]
    #[cfg(unix)]
    fn array_shapes_are_rewritten_element_by_element() {
        let workspace = workspace();
        let mut edits = serde_json::json!({
            "edits": [
                {"path": "/app/a.rs", "find": "x"},
                {"path": "b.rs", "find": "y"},
                {"path": "/etc/hosts", "find": "z"},
            ],
        });
        relativize_each(&mut edits, "edits", "path", &workspace);
        assert_eq!(edits["edits"][0]["path"], "a.rs");
        assert_eq!(edits["edits"][1]["path"], "b.rs");
        assert_eq!(edits["edits"][2]["path"], "/etc/hosts");

        let mut many = serde_json::json!({"paths": ["/app/a.py", "b.py", 7]});
        relativize_all(&mut many, "paths", &workspace);
        assert_eq!(many["paths"][0], "a.py");
        assert_eq!(many["paths"][1], "b.py");
        assert_eq!(many["paths"][2], 7);
    }

    /// A missing or non-string field is a no-op, not a panic: these helpers run
    /// before the tool itself has looked at its arguments.
    #[test]
    fn absent_and_mistyped_fields_are_left_alone() {
        let workspace = workspace();
        let mut arguments = serde_json::json!({"path": 12});
        relativize(&mut arguments, "path", &workspace);
        relativize(&mut arguments, "absent", &workspace);
        relativize_each(&mut arguments, "absent", "path", &workspace);
        relativize_all(&mut arguments, "absent", &workspace);
        assert_eq!(arguments["path"], 12);
    }
}
