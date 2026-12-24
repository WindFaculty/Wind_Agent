//! What an evaluation suite must look like before it is stored.

use std::collections::HashSet;
use std::path::{Component, Path};

use windagent_company_api::EvalSuite;

/// A path below the workspace that means the same file on Windows.
pub fn validate_relative_path(value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err("path must not be empty".to_string());
    }
    if value.trim() != value {
        return Err(format!(
            "path '{value}' must not have surrounding whitespace"
        ));
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!("path '{value}' must be relative without '..'"));
    }
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(format!("path '{value}' must be relative without '..'"));
        };
        let name = name
            .to_str()
            .ok_or_else(|| format!("path '{value}' is not valid UTF-8"))?;
        // Win32 strips trailing dots/spaces, treats `:` as an alternate data
        // stream separator and resolves device names; refuse all of them.
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.contains(':')
            || name.chars().any(|ch| {
                ch.is_control() || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*' | '/' | '\\')
            })
            || windagent_platform::fs::is_device_name(name)
        {
            return Err(format!(
                "path '{value}' contains an unsafe path component '{name}'"
            ));
        }
    }
    Ok(())
}

pub fn validate(suite: &EvalSuite) -> Result<(), String> {
    if suite.id.trim().is_empty() {
        return Err("eval suite id must not be empty".to_string());
    }
    if suite.name.trim().is_empty() {
        return Err("eval suite name must not be empty".to_string());
    }
    let mut ids = HashSet::new();
    for case in &suite.cases {
        if case.id.trim().is_empty() {
            return Err("eval case id must not be empty".to_string());
        }
        if !ids.insert(case.id.as_str()) {
            return Err(format!("duplicate eval case id {}", case.id));
        }
        if case.prompt.trim().is_empty() {
            return Err(format!("eval case {} prompt must not be empty", case.id));
        }
        if let Some(fixture) = &case.fixture {
            validate_relative_path(fixture)
                .map_err(|error| format!("eval case {} fixture: {error}", case.id))?;
        }
        if case
            .expect
            .must_pass_tests
            .iter()
            .any(|command| command.trim().is_empty())
        {
            return Err(format!("eval case {} has an empty test command", case.id));
        }
        for path in &case.expect.must_touch {
            validate_relative_path(path)
                .map_err(|error| format!("eval case {} must_touch: {error}", case.id))?;
        }
        for tool in &case.expect.forbidden_tools {
            let trimmed = tool.trim();
            if trimmed.is_empty() {
                return Err(format!("eval case {} has an empty forbidden tool", case.id));
            }
            if trimmed.chars().any(char::is_whitespace) {
                return Err(format!(
                    "eval case {} forbidden tool '{tool}' must not contain whitespace",
                    case.id
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn normalized(suite: &EvalSuite) -> EvalSuite {
    let mut normalized = suite.clone();
    for case in &mut normalized.cases {
        for tool in &mut case.expect.forbidden_tools {
            *tool = tool.trim().to_string();
        }
    }
    normalized
}
