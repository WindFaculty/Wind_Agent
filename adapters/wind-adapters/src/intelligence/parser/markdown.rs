//! Markdown documentation extraction (P17.7): headings and the routing table
//! targets of `README.md` / `ARCHITECTURE.md`. These are *documentation* facts
//! and never outrank source facts.

use wind_code_intelligence::{language, DocumentationRecord};

pub fn parse_documentation(path: &str, content: &str) -> DocumentationRecord {
    let path = language::normalize_path(path);
    let mut headings = Vec::new();
    let mut routing_targets = Vec::new();
    let mut in_routing = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim().to_string();
            let upper = heading.to_ascii_uppercase();
            if upper.contains("IF YOU NEED TO CHANGE") {
                in_routing = true;
            } else if trimmed.starts_with("# ") || trimmed.starts_with("## ") {
                in_routing = false;
            }
            if !heading.is_empty() {
                headings.push(heading);
            }
            continue;
        }
        if !in_routing || !trimmed.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = trimmed.trim_matches('|').split('|').collect();
        if cells.len() < 2 {
            continue;
        }
        for target in backticked(cells[1]) {
            if !routing_targets.contains(&target) {
                routing_targets.push(target);
            }
        }
    }

    DocumentationRecord {
        path: language::normalize_path(&path),
        kind: language::documentation_kind(&path),
        headings,
        routing_targets,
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
    }
}
