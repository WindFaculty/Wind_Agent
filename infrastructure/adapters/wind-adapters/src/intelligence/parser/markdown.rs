//! Markdown documentation extraction (P17.7/P18.4): headings, the routing
//! table rows of `README.md` / `ARCHITECTURE.md` (label + targets) and the
//! list items under an `Invariants` heading. These are *documentation* facts
//! and never outrank source facts; L3 turns them into responsibilities and
//! invariants.

use wind_code_intelligence::{language, DocumentationRecord, RoutingRowRecord};

pub fn parse_documentation(path: &str, content: &str) -> DocumentationRecord {
    let path = language::normalize_path(path);
    let mut headings = Vec::new();
    let mut routing_targets = Vec::new();
    let mut routing_rows: Vec<RoutingRowRecord> = Vec::new();
    let mut invariants = Vec::new();
    let mut in_routing = false;
    let mut in_invariants = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim().to_string();
            let upper = heading.to_ascii_uppercase();
            let top_level = trimmed.starts_with("# ") || trimmed.starts_with("## ");
            if upper.contains("IF YOU NEED TO CHANGE") {
                in_routing = true;
                in_invariants = false;
            } else if upper.contains("INVARIANT") {
                in_routing = false;
                in_invariants = true;
            } else if top_level {
                in_routing = false;
                in_invariants = false;
            }
            if !heading.is_empty() {
                headings.push(heading);
            }
            continue;
        }
        if in_routing && trimmed.starts_with('|') {
            let cells: Vec<&str> = trimmed.trim_matches('|').split('|').collect();
            if cells.len() < 2 {
                continue;
            }
            let label = cells[0].trim().to_string();
            if label.is_empty()
                || label == "IF YOU NEED TO CHANGE"
                || label.chars().all(|c| c == '-' || c == ':' || c == ' ')
            {
                continue;
            }
            let targets = backticked(cells[1]);
            for target in &targets {
                if !routing_targets.contains(target) {
                    routing_targets.push(target.clone());
                }
            }
            if !routing_rows.iter().any(|row| row.label == label) {
                routing_rows.push(RoutingRowRecord { label, targets });
            }
            continue;
        }
        if in_invariants {
            if let Some(item) = invariant_item(trimmed) {
                if !invariants.contains(&item) {
                    invariants.push(item);
                }
            }
        }
    }

    DocumentationRecord {
        path: language::normalize_path(&path),
        kind: language::documentation_kind(&path),
        headings,
        routing_targets,
        routing_rows,
        invariants,
    }
}

/// One numbered/bulleted list item under `## Invariants`, with the leading
/// marker stripped. Prose outside a list is not an invariant.
fn invariant_item(line: &str) -> Option<String> {
    let rest = if let Some(rest) = line.strip_prefix("- ") {
        rest
    } else if let Some(rest) = line.strip_prefix("* ") {
        rest
    } else {
        let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        line[digits.len()..]
            .strip_prefix('.')
            .unwrap_or("")
            .trim_start()
    };
    let rest = rest.trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

fn backticked(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(|span| span.trim().to_string())
        .filter(|span| !span.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_code_intelligence::DocumentationKind;

    #[test]
    fn extracts_headings_and_routing_targets() {
        let content = "# wind-x\n\n## IF YOU NEED TO CHANGE\n\n| IF YOU NEED TO CHANGE | Open |\n|---|---|\n| Loop | `src/execution/execution_loop.rs` |\n| Tools | `src/execution/tool_step.rs` |\n\n## Ownership\n\nNo more targets `src/ignored.rs`.\n";
        let record = parse_documentation("core/agent/README.md", content);
        assert_eq!(record.kind, DocumentationKind::Readme);
        assert_eq!(
            record.headings,
            vec!["wind-x", "IF YOU NEED TO CHANGE", "Ownership"]
        );
        assert_eq!(
            record.routing_targets,
            vec![
                "src/execution/execution_loop.rs",
                "src/execution/tool_step.rs"
            ]
        );
        assert_eq!(record.routing_rows.len(), 2);
        assert_eq!(record.routing_rows[0].label, "Loop");
        assert_eq!(
            record.routing_rows[1].targets,
            vec!["src/execution/tool_step.rs"]
        );
        assert!(record.invariants.is_empty());
    }

    #[test]
    fn extracts_invariant_list_items() {
        let content = "# wind-x\n\n## Invariants\n\n1. **Exactly one system message** — instructions render once.\n2. No guessing.\n\n## Test\n\n1. not an invariant\n";
        let record = parse_documentation("core/context/ARCHITECTURE.md", content);
        assert_eq!(record.kind, DocumentationKind::Architecture);
        assert_eq!(
            record.invariants,
            vec![
                "**Exactly one system message** — instructions render once.",
                "No guessing."
            ]
        );
    }
}
