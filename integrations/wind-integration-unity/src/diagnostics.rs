//! Structured negative outcomes: C# compile diagnostics and Unity Test Runner
//! failures (WP13.5).
//!
//! A batchmode run is classified from its real output. A `CS####` error or a
//! failing test report is surfaced as a typed outcome; `succeeded` is never
//! hardcoded — it is only true when the run provably passed.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::UnityError;

/// Severity of one compiler diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

/// One structured C# compiler diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompileDiagnostic {
    /// Stable compiler code, e.g. `CS1002`.
    pub code: String,
    /// Project-relative file, when reported.
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    pub severity: DiagnosticSeverity,
}

/// One failing test from a Unity Test Runner report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestFailure {
    pub test_name: String,
    pub message: String,
    pub stack_trace: String,
    pub duration_ms: f64,
}

/// A parsed Unity Test Runner report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestRunReport {
    pub total: u32,
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub failures: Vec<TestFailure>,
}

impl TestRunReport {
    /// A run only succeeds when it ran tests and none failed.
    pub fn succeeded(&self) -> bool {
        self.failed == 0 && self.total > 0
    }
}

/// The classified outcome of one Unity batchmode run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UnityOperationOutcome {
    Succeeded { summary: String },
    CompileFailed { diagnostics: Vec<CompileDiagnostic> },
    TestsFailed { report: TestRunReport },
    Blocked { reason: String },
}

impl UnityOperationOutcome {
    /// Never a fake success: only a provably clean run is `true`.
    pub fn succeeded(&self) -> bool {
        matches!(self, UnityOperationOutcome::Succeeded { .. })
    }
}

/// Parse `CS####` diagnostics from compiler/editor output.
///
/// Recognizes `Assets/Foo.cs(12,34): error CS1002: ; expected` and the
/// location-less `error CS1002: ...` form.
pub fn parse_compile_output(raw: &str) -> Vec<CompileDiagnostic> {
    let mut diagnostics = Vec::new();
    for line in raw.lines() {
        let found = line
            .find("error CS")
            .map(|index| (DiagnosticSeverity::Error, index, "error CS".len()))
            .or_else(|| {
                line.find("warning CS")
                    .map(|index| (DiagnosticSeverity::Warning, index, "warning CS".len()))
            });
        let Some((severity, index, marker_len)) = found else {
            continue;
        };
        let after = &line[index + marker_len..];
        let digits_end = after
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(after.len());
        if digits_end == 0 {
            continue;
        }
        let code = format!("CS{}", &after[..digits_end]);
        let rest = after[digits_end..].trim_start();
        let message = rest
            .strip_prefix(':')
            .map(str::trim)
            .unwrap_or(rest)
            .to_string();
        let (file, line_number, column) = parse_location(&line[..index]);
        diagnostics.push(CompileDiagnostic {
            code,
            file,
            line: line_number,
            column,
            message,
            severity,
        });
    }
    diagnostics
}

fn parse_location(before: &str) -> (String, u32, u32) {
    let trimmed = before.trim_end_matches(':').trim();
    if let Some(open) = trimmed.rfind('(') {
        if let Some(close) = trimmed[open..].find(')') {
            let inner = &trimmed[open + 1..open + close];
            let mut parts = inner.split(',');
            let line = parts
                .next()
                .and_then(|part| part.trim().parse().ok())
                .unwrap_or(0);
            let column = parts
                .next()
                .and_then(|part| part.trim().parse().ok())
                .unwrap_or(0);
            return (trimmed[..open].trim().to_string(), line, column);
        }
    }
    (trimmed.to_string(), 0, 0)
}

/// Parse the Unity Test Runner JSON report.
pub fn parse_test_runner_json(raw: &str) -> Result<TestRunReport, UnityError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| UnityError::ProbeUnusable(format!("invalid test runner JSON: {error}")))?;
    let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0) as u32;

    let passed = number("testPassCount");
    let mut failed = number("testFailCount");
    let skipped = number("testSkipCount");
    let mut total = number("testCount");

    let results = value
        .get("results")
        .or_else(|| value.get("testResults"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut failures = Vec::new();
    for result in &results {
        let status = result
            .get("result")
            .or_else(|| result.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if status.eq_ignore_ascii_case("failed") || status.eq_ignore_ascii_case("failure") {
            failures.push(TestFailure {
                test_name: result
                    .get("name")
                    .or_else(|| result.get("fullName"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                message: result
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                stack_trace: result
                    .get("stackTrace")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                duration_ms: result
                    .get("duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    * 1000.0,
            });
        }
    }

    if total == 0 {
        total = passed + failed + skipped;
    }
    if failed == 0 && !failures.is_empty() {
        failed = failures.len() as u32;
    }
    Ok(TestRunReport {
        total,
        passed,
        failed,
        skipped,
        failures,
    })
}

/// Parse a Unity Test Runner NUnit XML report.
pub fn parse_nunit_xml(raw: &str) -> Result<TestRunReport, UnityError> {
    let run = element(raw, "test-run")
        .ok_or_else(|| UnityError::ProbeUnusable("NUnit report has no <test-run>".to_string()))?;
    let number = |key: &str| {
        attr_of(&run, key)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0u32)
    };
    let total = number("total");
    let passed = number("passed");
    let mut failed = number("failed");
    let skipped = number("skipped");

    let mut failures = Vec::new();
    for case in elements(raw, "test-case") {
        let result = attr_of(&case, "result").unwrap_or_default();
        if !result.eq_ignore_ascii_case("failed") {
            continue;
        }
        failures.push(TestFailure {
            test_name: attr_of(&case, "fullname")
                .or_else(|| attr_of(&case, "name"))
                .unwrap_or_default(),
            message: inner_of(&case, "message").unwrap_or_default(),
            stack_trace: inner_of(&case, "stack-trace").unwrap_or_default(),
            duration_ms: attr_of(&case, "duration")
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or(0.0)
                * 1000.0,
        });
    }
    if failed == 0 && !failures.is_empty() {
        failed = failures.len() as u32;
    }
    Ok(TestRunReport {
        total,
        passed,
        failed,
        skipped,
        failures,
    })
}

/// Classify one batchmode run from its exit code and output.
pub fn classify_unity_run(exit_code: i32, stdout: &str, stderr: &str) -> UnityOperationOutcome {
    let combined = format!("{stdout}\n{stderr}");
    let diagnostics = parse_compile_output(&combined);
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        return UnityOperationOutcome::CompileFailed { diagnostics };
    }

    if let Some(report) = embedded_report(stdout).or_else(|| embedded_report(stderr)) {
        if !report.succeeded() {
            return UnityOperationOutcome::TestsFailed { report };
        }
        return UnityOperationOutcome::Succeeded {
            summary: format!("{} test(s) passed", report.passed),
        };
    }

    if exit_code == 0 {
        UnityOperationOutcome::Succeeded {
            summary: "batchmode completed".to_string(),
        }
    } else {
        UnityOperationOutcome::Blocked {
            reason: format!("batchmode exited with code {exit_code}"),
        }
    }
}

fn embedded_report(raw: &str) -> Option<TestRunReport> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(report) = parse_test_runner_json(trimmed) {
            return Some(report);
        }
    }
    if trimmed.contains("<test-run") {
        if let Ok(report) = parse_nunit_xml(trimmed) {
            return Some(report);
        }
    }
    None
}

fn element(raw: &str, name: &str) -> Option<String> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let start = raw.find(&open)?;
    let end = raw[start..].find(&close)? + start + close.len();
    Some(raw[start..end].to_string())
}

fn elements(raw: &str, name: &str) -> Vec<String> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(relative) = raw[cursor..].find(&open) {
        let start = cursor + relative;
        let Some(relative_end) = raw[start..].find(&close) else {
            break;
        };
        let end = start + relative_end + close.len();
        out.push(raw[start..end].to_string());
        cursor = end;
    }
    out
}

fn attr_of(element: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = element.find(&needle)? + needle.len();
    let end = element[start..].find('"')? + start;
    Some(unescape(&element[start..end]))
}

fn inner_of(element: &str, name: &str) -> Option<String> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let open_start = element.find(&open)?;
    let body_start = element[open_start..].find('>')? + open_start + 1;
    let end = element[body_start..].find(&close)? + body_start;
    Some(unescape(element[body_start..end].trim()))
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_errors_are_structured() {
        let raw = "Assets/Scripts/Player.cs(12,34): error CS1002: ; expected\n\
                   Assets/Scripts/Player.cs(20,5): warning CS0219: variable unused\n";
        let diagnostics = parse_compile_output(raw);
        assert_eq!(diagnostics.len(), 2);
        let error = diagnostics.iter().find(|d| d.code == "CS1002").unwrap();
        assert_eq!(error.file, "Assets/Scripts/Player.cs");
        assert_eq!(error.line, 12);
        assert_eq!(error.column, 34);
        assert_eq!(error.severity, DiagnosticSeverity::Error);
        assert_eq!(error.message, "; expected");
    }

    #[test]
    fn a_compile_error_never_succeeds() {
        let outcome = classify_unity_run(1, "Assets/A.cs(1,1): error CS1002: bad", "");
        assert!(matches!(
            outcome,
            UnityOperationOutcome::CompileFailed { .. }
        ));
        assert!(!outcome.succeeded());
    }

    #[test]
    fn a_failing_test_report_is_structured() {
        let raw = r#"{"testCount":4,"testPassCount":3,"testFailCount":1,"testSkipCount":0,
            "results":[{"name":"WindAgent.Tests.HealthClamps","result":"Failed",
            "message":"Expected 0 but was -5","stackTrace":"at Player","duration":0.012}]}"#;
        let report = parse_test_runner_json(raw).unwrap();
        assert_eq!(report.total, 4);
        assert_eq!(report.failed, 1);
        assert!(!report.succeeded());
        assert_eq!(report.failures[0].test_name, "WindAgent.Tests.HealthClamps");
        assert!((report.failures[0].duration_ms - 12.0).abs() < 1e-6);
    }

    #[test]
    fn nunit_xml_failures_are_structured() {
        let raw = r#"<test-run total="2" passed="1" failed="1" skipped="0">
            <test-suite>
              <test-case name="Health" fullname="WindAgent.Tests.Health" result="Failed" duration="0.02">
                <failure><message>Expected 0 but was -5</message><stack-trace>at Player</stack-trace></failure>
              </test-case>
            </test-suite>
          </test-run>"#;
        let report = parse_nunit_xml(raw).unwrap();
        assert_eq!(report.total, 2);
        assert_eq!(report.failed, 1);
        assert_eq!(report.failures[0].test_name, "WindAgent.Tests.Health");
        assert_eq!(report.failures[0].message, "Expected 0 but was -5");
    }

    #[test]
    fn only_a_clean_run_succeeds() {
        let clean = classify_unity_run(
            0,
            r#"{"testCount":3,"testPassCount":3,"testFailCount":0}"#,
            "",
        );
        assert!(matches!(clean, UnityOperationOutcome::Succeeded { .. }));
        assert!(clean.succeeded());

        let failed = classify_unity_run(
            2,
            r#"{"testCount":3,"testPassCount":2,"testFailCount":1,"results":[{"name":"X","result":"Failed"}]}"#,
            "",
        );
        assert!(matches!(failed, UnityOperationOutcome::TestsFailed { .. }));
        assert!(!failed.succeeded());
    }
}
