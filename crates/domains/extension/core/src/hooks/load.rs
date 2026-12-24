//! Reads hooks from the profile settings and from `.claude/settings.json`.

use std::path::Path;
use std::{fs, io};

use regex::Regex;
use serde_json::Value;
use windagent_extension_api::{HookDecl, HookKind, HookOnFailure, HookSource, HooksSettings};

use windagent_types::SafeU64;

use super::hook::{HookEvent, NormalizedHook};

/// Relative path to Claude-compatible workspace hooks config (DES-G5-109).
pub const WORKSPACE_SETTINGS_REL: &str = ".claude/settings.json";

/// Result of loading hooks from one or more sources.
#[derive(Debug, Clone, Default)]
pub struct LoadedHooks {
    pub hooks: Vec<NormalizedHook>,
    pub warnings: Vec<String>,
}

/// Loads profile hooks from the profile settings.
#[must_use]
pub fn load_profile_hooks(settings: Option<&HooksSettings>) -> LoadedHooks {
    let mut result = LoadedHooks::default();
    let Some(hooks_settings) = settings else {
        return result;
    };
    for decl in &hooks_settings.profile_hooks {
        parse_profile_decl(decl, &mut result);
    }
    result
}

fn parse_profile_decl(decl: &HookDecl, out: &mut LoadedHooks) {
    let Some(event) = HookEvent::parse(&decl.event) else {
        out.warnings.push(format!(
            "Sự kiện hook profile '{}' không được hỗ trợ trong M3a; đã bỏ qua.",
            decl.event
        ));
        return;
    };
    if decl.command.trim().is_empty() {
        out.warnings.push(format!(
            "Hook profile cho {} có lệnh rỗng; đã bỏ qua.",
            event.as_str()
        ));
        return;
    }
    if event.is_tool_event()
        && let Some(pattern) = decl.matcher.as_deref().map(str::trim)
        && !pattern.is_empty()
        && pattern != "*"
        && let Err(error) = Regex::new(pattern)
    {
        out.warnings.push(format!(
            "Matcher '{pattern}' của hook profile {} không biên dịch được ({error}); đã bỏ qua.",
            event.as_str()
        ));
        return;
    }
    out.hooks.push(NormalizedHook {
        source: HookSource::Profile,
        event,
        matcher: decl.matcher.clone(),
        kind: decl.kind,
        command: decl.command.clone(),
        command_windows: decl.command_windows.clone(),
        timeout_secs: decl.timeout_secs.map(SafeU64::get),
        on_failure: decl.on_failure,
    });
}

/// Loads workspace hooks from `<workspace_root>/.claude/settings.json`
/// (DES-G5-109). A missing file returns an empty list with no warnings; a
/// malformed file returns an empty workspace list plus a warning.
#[must_use]
pub fn load_workspace_hooks(workspace_root: &Path) -> LoadedHooks {
    let mut out = LoadedHooks::default();
    let path = workspace_root.join(".claude").join("settings.json");
    // SEC-G5-003: a symlinked/junctioned settings file must not pull hook
    // declarations from outside the workspace into the trusted list.
    if let (Ok(canonical_root), Ok(canonical_path)) =
        (fs::canonicalize(workspace_root), fs::canonicalize(&path))
        && !canonical_path.starts_with(&canonical_root)
    {
        out.warnings
            .push(".claude/settings.json trỏ ra ngoài workspace, bỏ qua".to_string());
        return out;
    }
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return out,
        Err(error) => {
            out.warnings
                .push(format!("Không đọc được {WORKSPACE_SETTINGS_REL}: {error}"));
            return out;
        }
    };
    let root: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => {
            out.warnings.push(format!(
                "Tệp {WORKSPACE_SETTINGS_REL} không phải JSON hợp lệ: {error}"
            ));
            return out;
        }
    };
    let Some(root_obj) = root.as_object() else {
        out.warnings.push(format!(
            "Tệp {WORKSPACE_SETTINGS_REL} phải có gốc là JSON object."
        ));
        return out;
    };
    let Some(hooks_value) = root_obj.get("hooks") else {
        return out;
    };
    if hooks_value.is_null() {
        return out;
    }
    let Some(hooks_map) = hooks_value.as_object() else {
        out.warnings.push(format!(
            "Mục 'hooks' trong {WORKSPACE_SETTINGS_REL} phải là JSON object."
        ));
        return out;
    };

    for (event_name, groups_value) in hooks_map {
        let Some(event) = HookEvent::parse(event_name) else {
            out.warnings.push(format!(
                "Sự kiện hook '{event_name}' trong {WORKSPACE_SETTINGS_REL} không được hỗ trợ trong M3a; đã bỏ qua."
            ));
            continue;
        };
        let Some(groups) = groups_value.as_array() else {
            out.warnings.push(format!(
                "Danh sách nhóm hook cho sự kiện {event_name} trong {WORKSPACE_SETTINGS_REL} phải là mảng."
            ));
            continue;
        };
        for group in groups {
            let Some(group_obj) = group.as_object() else {
                out.warnings.push(format!(
                    "Một nhóm hook của {event_name} trong {WORKSPACE_SETTINGS_REL} không phải JSON object; đã bỏ qua."
                ));
                continue;
            };
            let matcher = match group_obj.get("matcher") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => {
                    out.warnings.push(format!(
                        "Trường matcher của {event_name} phải là chuỗi; đã bỏ qua cả nhóm."
                    ));
                    continue;
                }
            };
            if event.is_tool_event()
                && let Some(pattern) = matcher.as_deref().map(str::trim)
                && !pattern.is_empty()
                && pattern != "*"
                && let Err(error) = Regex::new(pattern)
            {
                out.warnings.push(format!(
                    "Matcher '{pattern}' của sự kiện {event_name} không biên dịch được ({error}); đã bỏ qua cả nhóm."
                ));
                continue;
            }
            let Some(entries) = group_obj.get("hooks").and_then(Value::as_array) else {
                out.warnings.push(format!(
                    "Nhóm hook của {event_name} thiếu mảng 'hooks'; đã bỏ qua."
                ));
                continue;
            };
            for entry in entries {
                let Some(entry_obj) = entry.as_object() else {
                    out.warnings.push(format!(
                        "Khai báo hook của {event_name} không phải JSON object; đã bỏ qua."
                    ));
                    continue;
                };
                match entry_obj.get("type").and_then(Value::as_str) {
                    Some("command") => {}
                    Some(other) => {
                        out.warnings.push(format!(
                            "Loại hook '{other}' của {event_name} không được hỗ trợ trong M3a; đã bỏ qua."
                        ));
                        continue;
                    }
                    None => {
                        out.warnings.push(format!(
                            "Khai báo hook của {event_name} thiếu trường type='command'; đã bỏ qua."
                        ));
                        continue;
                    }
                }
                let Some(command) = entry_obj
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|cmd| !cmd.trim().is_empty())
                else {
                    out.warnings.push(format!(
                        "Khai báo hook của {event_name} thiếu trường 'command' hợp lệ; đã bỏ qua."
                    ));
                    continue;
                };
                let command_windows = match entry_obj.get("commandWindows") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(text)) => Some(text.clone()),
                    Some(_) => {
                        out.warnings.push(format!(
                            "Trường commandWindows của {event_name} không phải chuỗi; đã bỏ qua hook."
                        ));
                        continue;
                    }
                };
                let timeout_raw = entry_obj
                    .get("timeout")
                    .or_else(|| entry_obj.get("timeout_secs"));
                let timeout_secs = match timeout_raw {
                    None | Some(Value::Null) => None,
                    Some(Value::Number(num)) => match num.as_u64() {
                        Some(secs) => Some(secs),
                        None => {
                            out.warnings.push(format!(
                                "Trường timeout của {event_name} phải là số nguyên không âm; đã bỏ qua hook."
                            ));
                            continue;
                        }
                    },
                    Some(_) => {
                        out.warnings.push(format!(
                            "Trường timeout của {event_name} không phải số; đã bỏ qua hook."
                        ));
                        continue;
                    }
                };
                let on_failure_raw = entry_obj
                    .get("onFailure")
                    .or_else(|| entry_obj.get("on_failure"));
                let on_failure = match on_failure_raw {
                    None | Some(Value::Null) => None,
                    Some(Value::String(value)) if value == "ignore" => Some(HookOnFailure::Ignore),
                    Some(Value::String(value)) if value == "block" => Some(HookOnFailure::Block),
                    Some(_) => {
                        out.warnings.push(format!(
                            "Trường onFailure của {event_name} phải là 'ignore' hoặc 'block'; đã bỏ qua hook."
                        ));
                        continue;
                    }
                };
                out.hooks.push(NormalizedHook {
                    source: HookSource::Workspace,
                    event,
                    matcher: matcher.clone(),
                    kind: HookKind::Command,
                    command: command.to_string(),
                    command_windows,
                    timeout_secs,
                    on_failure,
                });
            }
        }
    }
    out
}

/// Loads and merges profile hooks first, then workspace hooks (DES-G5-109).
#[must_use]
pub fn load_merged_hooks(
    settings: Option<&HooksSettings>,
    workspace_root: Option<&Path>,
) -> LoadedHooks {
    let mut merged = load_profile_hooks(settings);
    if let Some(root) = workspace_root {
        let ws = load_workspace_hooks(root);
        merged.hooks.extend(ws.hooks);
        merged.warnings.extend(ws.warnings);
    }
    merged
}
