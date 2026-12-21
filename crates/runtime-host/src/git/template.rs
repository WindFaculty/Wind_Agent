//! Prompt-template rendering for Git AI actions (TASK-ORCH-019).
//!
//! Variables use `{name}` syntax. A missing (`None`) or unsupported variable
//! renders as an empty string and adds a deduplicated warning; a present empty
//! string is a valid value without a warning.

use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateRender {
    pub text: String,
    pub warnings: Vec<String>,
}

fn valid_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Renders `template` with `variables`. Unknown names and `None` values are
/// replaced by the empty string and recorded in `warnings` once per name.
#[must_use]
pub fn render_template(
    template: &str,
    variables: &BTreeMap<&str, Option<String>>,
) -> TemplateRender {
    let mut text = String::with_capacity(template.len());
    let mut warnings = Vec::new();
    let mut warned: HashSet<String> = HashSet::new();
    let chars: Vec<char> = template.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '{' && chars.get(index + 1) == Some(&'{') {
            text.push_str("{{");
            index += 2;
            continue;
        }
        if chars[index] == '{'
            && let Some(offset) = chars[index + 1..].iter().position(|ch| *ch == '}')
        {
            let end = index + 1 + offset;
            let name: String = chars[index + 1..end].iter().collect();
            if valid_variable_name(&name) {
                match variables.get(name.as_str()) {
                    Some(Some(value)) => text.push_str(value),
                    Some(None) => {
                        if warned.insert(name.clone()) {
                            warnings.push(format!(
                                "Biến mẫu {{{name}}} thiếu giá trị nên được thay bằng rỗng."
                            ));
                        }
                    }
                    None => {
                        if warned.insert(name.clone()) {
                            warnings.push(format!(
                                "Biến mẫu {{{name}}} không được hỗ trợ nên được thay bằng rỗng."
                            ));
                        }
                    }
                }
                index = end + 1;
                continue;
            }
        }
        text.push(chars[index]);
        index += 1;
    }
    TemplateRender { text, warnings }
}

/// Extracts an issue number mentioned by the branch name (`issue-123`,
/// `gh-123`, `#123`, or a trailing `-123`). Never touches the network.
#[must_use]
pub fn linked_issue_from_branch(branch: &str) -> Option<String> {
    let lower = branch.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split(['/', '-', '_']).collect();
    for (index, segment) in segments.iter().enumerate() {
        let next_numeric = segments
            .get(index + 1)
            .filter(|next| !next.is_empty() && next.chars().all(|ch| ch.is_ascii_digit()));
        if (*segment == "issue" || *segment == "gh")
            && let Some(next) = next_numeric
        {
            return Some((*next).to_string());
        }
        let candidate = segment
            .strip_prefix("issue")
            .or_else(|| segment.strip_prefix("gh"))
            .filter(|rest| !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()));
        if let Some(rest) = candidate {
            return Some(rest.to_string());
        }
        if let Some(rest) = segment.strip_prefix('#')
            && !rest.is_empty()
            && rest.chars().all(|ch| ch.is_ascii_digit())
        {
            return Some(rest.to_string());
        }
        if index + 1 == segments.len()
            && !segment.is_empty()
            && segment.chars().all(|ch| ch.is_ascii_digit())
            && segments.len() > 1
        {
            return Some((*segment).to_string());
        }
    }
    None
}

/// Variable names documented for the commit template.
pub const COMMIT_TEMPLATE_VARIABLES: &[&str] = &[
    "basePrompt",
    "branch",
    "stagedFiles",
    "stagedPatch",
    "linkedIssue",
];

/// Variable names documented for the pull-request template.
pub const PR_TEMPLATE_VARIABLES: &[&str] = &[
    "basePrompt",
    "branch",
    "baseBranch",
    "currentTitle",
    "currentBody",
    "commitSummary",
    "changedFiles",
    "patch",
    "linkedIssue",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&'static str, Option<&str>)]) -> BTreeMap<&'static str, Option<String>> {
        pairs
            .iter()
            .map(|(key, value)| (*key, value.map(str::to_string)))
            .collect()
    }

    #[test]
    fn template_substitutes_values_and_keeps_empty_as_valid() {
        let rendered = render_template(
            "Branch {branch}\nIssue {linkedIssue}\nNote {currentTitle}\n{stagedPatch}",
            &vars(&[
                ("branch", Some("feat/x")),
                ("linkedIssue", None),
                ("currentTitle", Some("")),
                ("stagedPatch", Some("diff --git a/x b/x")),
            ]),
        );
        assert_eq!(
            rendered.text,
            "Branch feat/x\nIssue \nNote \ndiff --git a/x b/x"
        );
        assert_eq!(rendered.warnings.len(), 1);
        assert!(rendered.warnings[0].contains("linkedIssue"));
    }

    #[test]
    fn template_unknown_variable_is_empty_with_one_warning() {
        let rendered = render_template(
            "a {foo} b {foo} c {not a var} d {{bar}}",
            &vars(&[("branch", Some("main"))]),
        );
        assert_eq!(rendered.text, "a  b  c {not a var} d {{bar}}");
        assert_eq!(rendered.warnings.len(), 1);
        assert!(rendered.warnings[0].contains("foo"));
    }

    #[test]
    fn linked_issue_parses_common_branch_names() {
        assert_eq!(
            linked_issue_from_branch("feat/issue-123-demo").as_deref(),
            Some("123")
        );
        assert_eq!(linked_issue_from_branch("fix/gh-42").as_deref(), Some("42"));
        assert_eq!(linked_issue_from_branch("fix/#77").as_deref(), Some("77"));
        assert_eq!(
            linked_issue_from_branch("feature/task-88").as_deref(),
            Some("88")
        );
        assert_eq!(linked_issue_from_branch("feature/foo"), None);
        assert_eq!(linked_issue_from_branch("main"), None);
    }
}
