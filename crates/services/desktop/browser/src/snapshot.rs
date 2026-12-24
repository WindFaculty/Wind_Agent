//! Accessibility-tree snapshot with `[eN]` refs, pruning of ignored and
//! duplicate generic/static-text nodes, and 80/20 head/tail capping (DES-G4-053).

use std::collections::HashMap;
use std::time::Instant;

use chromiumoxide::cdp::browser_protocol::accessibility::{
    AxNode, AxProperty, AxValue, GetFullAxTreeParams,
};
use chromiumoxide::page::Page;

use crate::error::BrowserError;

pub const DEFAULT_MAX_SNAPSHOT_CHARS: usize = 20_000;

#[derive(Debug, Clone)]
pub struct SnapEntry {
    pub label: String,
    pub role: String,
    pub name: String,
    pub backend: i64,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub text: String,
    pub refs: HashMap<String, i64>,
    pub entries: Vec<SnapEntry>,
    pub total_nodes: usize,
    pub emitted_nodes: usize,
    pub chars_before: usize,
    pub chars_after: usize,
    pub ax_ms: u128,
    pub build_ms: u128,
}

impl Snapshot {
    #[must_use]
    pub fn find(&self, role: &str, name_contains: &str) -> Option<&SnapEntry> {
        let needle = name_contains.to_lowercase();
        self.entries.iter().find(|entry| {
            (role.is_empty() || entry.role.eq_ignore_ascii_case(role))
                && entry.name.to_lowercase().contains(&needle)
        })
    }

    #[must_use]
    pub fn resolve_ref(&self, element_ref: &str) -> Option<&SnapEntry> {
        let normalized = element_ref
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        self.entries.iter().find(|entry| entry.label == normalized)
    }
}

pub async fn take_snapshot(
    page: &Page,
    max_chars: Option<usize>,
) -> Result<Snapshot, BrowserError> {
    let started = Instant::now();
    let nodes = page
        .execute(GetFullAxTreeParams::default())
        .await
        .map_err(|error| BrowserError::Cdp(format!("Accessibility.getFullAXTree: {error}")))?
        .result
        .nodes;
    let ax_ms = started.elapsed().as_millis();

    let build_started = Instant::now();
    let cap_limit = max_chars.unwrap_or(DEFAULT_MAX_SNAPSHOT_CHARS).max(128);
    Ok(format_ax_nodes(&nodes, cap_limit, ax_ms, build_started))
}

#[must_use]
pub fn format_ax_nodes(
    nodes: &[AxNode],
    max_chars: usize,
    ax_ms: u128,
    build_started: Instant,
) -> Snapshot {
    let total_nodes = nodes.len();

    // Index parent relationships so we can prune redundant StaticText children
    // whose text merely duplicates their parent's accessible name.
    let mut by_id: HashMap<&str, &AxNode> = HashMap::with_capacity(nodes.len());
    let mut parent_of: HashMap<&str, &str> = HashMap::with_capacity(nodes.len());
    for node in nodes {
        by_id.insert(node.node_id.as_ref(), node);
        if let Some(parent_id) = node.parent_id.as_ref() {
            parent_of.insert(node.node_id.as_ref(), parent_id.as_ref());
        }
        if let Some(children) = node.child_ids.as_ref() {
            for child in children {
                parent_of
                    .entry(child.as_ref())
                    .or_insert(node.node_id.as_ref());
            }
        }
    }

    let mut lines = Vec::new();
    let mut refs = HashMap::new();
    let mut entries = Vec::new();

    for node in nodes {
        if node.ignored {
            continue;
        }
        let Some(backend) = node.backend_dom_node_id.as_ref() else {
            continue;
        };
        let role = value_string(node.role.as_ref());
        if role.is_empty() {
            continue;
        }
        let role_lc = role.to_lowercase();
        if matches!(
            role_lc.as_str(),
            "none" | "generic" | "inlinetextbox" | "linebreak"
        ) {
            continue;
        }

        let name = clean(&value_string(node.name.as_ref()));
        let value = clean(&value_string(node.value.as_ref()));
        if name.is_empty() && value.is_empty() && !is_structural(&role_lc) {
            continue;
        }

        if role_lc == "statictext"
            && !name.is_empty()
            && is_duplicate_of_ancestor(node.node_id.as_ref(), &name, &by_id, &parent_of)
        {
            continue;
        }

        let label = format!("e{}", entries.len() + 1);
        let backend_id = *backend.inner();
        refs.insert(label.clone(), backend_id);
        entries.push(SnapEntry {
            label: label.clone(),
            role: role.clone(),
            name: name.clone(),
            backend: backend_id,
        });

        let states = states(node);
        let mut line = format!("[{label}] {role} \"{}\"", quote(&name));
        if !value.is_empty() {
            line.push_str(&format!(" value=\"{}\"", quote(&clip(&value, 160))));
        }
        if !states.is_empty() {
            line.push_str(&format!(" [{}]", states.join(",")));
        }
        lines.push(line);
    }

    let emitted_nodes = entries.len();
    let raw_text = lines.join("\n");
    let chars_before = raw_text.chars().count();
    let text = cap_text(&raw_text, max_chars);
    let chars_after = text.chars().count();
    let build_ms = build_started.elapsed().as_millis();

    Snapshot {
        text,
        refs,
        entries,
        total_nodes,
        emitted_nodes,
        chars_before,
        chars_after,
        ax_ms,
        build_ms,
    }
}

fn is_duplicate_of_ancestor(
    node_id: &str,
    name: &str,
    by_id: &HashMap<&str, &AxNode>,
    parent_of: &HashMap<&str, &str>,
) -> bool {
    let mut cur = node_id;
    for _ in 0..4 {
        let Some(&parent_id) = parent_of.get(cur) else {
            return false;
        };
        let Some(&parent) = by_id.get(parent_id) else {
            return false;
        };
        if !parent.ignored {
            let parent_role = value_string(parent.role.as_ref()).to_lowercase();
            if !matches!(parent_role.as_str(), "none" | "generic") {
                let parent_name = clean(&value_string(parent.name.as_ref()));
                if !parent_name.is_empty() && parent_name == name {
                    return true;
                }
                return false;
            }
        }
        cur = parent_id;
    }
    false
}

fn is_structural(role: &str) -> bool {
    matches!(
        role,
        "rootwebarea"
            | "heading"
            | "paragraph"
            | "statictext"
            | "link"
            | "button"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "listbox"
            | "option"
            | "checkbox"
            | "radio"
            | "slider"
            | "spinbutton"
            | "switch"
            | "tab"
            | "menuitem"
            | "form"
            | "search"
            | "navigation"
            | "main"
            | "banner"
            | "contentinfo"
            | "list"
            | "listitem"
            | "table"
            | "row"
            | "cell"
            | "dialog"
            | "alert"
            | "status"
            | "image"
            | "figure"
    )
}

fn states(node: &AxNode) -> Vec<String> {
    let mut out = Vec::new();
    let Some(props) = &node.properties else {
        return out;
    };
    for prop in props {
        if let Some(state) = state_of(prop) {
            out.push(state);
        }
    }
    out
}

fn state_of(prop: &AxProperty) -> Option<String> {
    let name = prop.name.as_ref();
    let value = prop.value.value.as_ref();
    match name {
        "focused" | "disabled" | "selected" | "expanded" | "required" | "readonly" | "editable"
        | "focusable" | "pressed" | "busy" => truthy(value).then(|| name.to_string()),
        "checked" => match value {
            Some(serde_json::Value::Bool(false)) | None => None,
            Some(serde_json::Value::Bool(true)) => Some("checked".into()),
            Some(serde_json::Value::String(s)) if s == "mixed" => Some("checked=mixed".into()),
            Some(v) => Some(format!("checked={v}")),
        },
        "invalid" => match value {
            None | Some(serde_json::Value::Bool(false)) => None,
            Some(serde_json::Value::String(s)) if s == "false" => None,
            Some(v) => Some(format!("invalid={v}")),
        },
        "level" => value.map(|v| format!("level={v}")),
        "url" => value.map(|_| format!("url={}", clip(&value_string(Some(&prop.value)), 80))),
        _ => None,
    }
}

fn truthy(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "true",
        _ => false,
    }
}

fn value_string(value: Option<&AxValue>) -> String {
    let Some(v) = value.and_then(|v| v.value.as_ref()) else {
        return String::new();
    };
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

fn quote(s: &str) -> String {
    clip(s, 200).replace('\\', "\\\\").replace('"', "\\\"")
}

/// Caps `text` at `max` characters, preserving 80% head and 20% tail.
#[must_use]
pub fn cap_text(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    let omitted = chars.len() - max;
    let marker = format!("\n... [{omitted} chars truncated] ...\n");
    let marker_len = marker.chars().count();
    let avail = max.saturating_sub(marker_len);
    let head_len = avail * 80 / 100;
    let tail_len = avail - head_len;
    let mut out = String::new();
    out.extend(chars.iter().take(head_len));
    out.push_str(&marker);
    out.extend(chars.iter().skip(chars.len() - tail_len));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_text_preserves_80_20_head_tail_and_respects_max() {
        let long = (0..30_000)
            .map(|i| if i < 15_000 { 'A' } else { 'Z' })
            .collect::<String>();
        let capped = cap_text(&long, DEFAULT_MAX_SNAPSHOT_CHARS);
        assert!(capped.chars().count() <= DEFAULT_MAX_SNAPSHOT_CHARS);
        assert!(capped.starts_with("AAAA"));
        assert!(capped.ends_with("ZZZZ"));
        assert!(capped.contains("chars truncated"));

        let small = cap_text(&long, 1_000);
        assert!(small.chars().count() <= 1_000);
        assert!(small.starts_with("AAAA"));
        assert!(small.ends_with("ZZZZ"));
    }
}
