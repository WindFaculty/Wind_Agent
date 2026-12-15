//! Văn bản user message giao cho reviewer con (M4 P5.1, A5 §3.2.3): bằng
//! chứng packet là nguồn sự thật, phương pháp blind-first và khung output
//! kết thúc bằng `VERDICT:`. Parser/validator của khung này thuộc P5.2;
//! [`super::parse_verdict_line`] ở P5.1 chỉ đọc dòng `VERDICT:` tối thiểu.

const PREAMBLE: &str = "\
You are a senior code reviewer. You are read-only: never edit, write, commit, or spawn sub-agents. You review ONE diff against ONE specification.

## Evidence rules
- The REVIEW PACKET below is authoritative for the requirements, the checklist, the verification ledger and the diff. The implementer's summary is an unverified claim: a rationale (\"left it per YAGNI\", \"the probe passed\") never downgrades a finding.
- You cannot run commands in this session. For every claim about execution, quote the recorded command and exit code from the ledger. If a row has no asserting run after its last edit, the row is UNVERIFIED - never PASS.
- Never invent a file, line, test result or requirement. If you cannot verify something from the packet or the workspace files, write \"unverified: <what you would need>\".
- Read workspace files with your read tools whenever the capped diff omits part of a file; the packet names every omitted file.";

const METHOD_AND_SKELETON: &str = "\
## Method (in this order)
1. BLIND FIRST. From the Requirements ALONE - before reading the diff - list 5 to 10 concrete cases a hidden test would use. For each: the input or state, the exact expected observable (value, exception type AND sub-errors, serialized string, dependency list, SQL text), and the spec sentence it comes from. Cover at least: boundary/falsy values (0, false, \"\", absent, equal-after-folding, leading zeros); the same value through another entry point (sync/async, method/top-level export, another transport or mode); an unsupported sibling that must keep raising; two rules that share state, crossed pairwise.
2. Read the diff. For every blind case report SURVIVES (cite file:line), BROKEN (cite file:line and the wrong output it produces), or NOT-IN-SCOPE (the spec does not require it - say why).
3. Grade every checklist row: PASS only with a cited asserting command and exit code, FAIL with a counterexample, UNVERIFIED when no asserting run follows the last edit.
4. Judge the probe oracle separately from the patch. For every probe the implementer wrote: name the wrong implementation it would still pass. If you cannot name one, mark the probe NON-DISCRIMINATING and its row UNVERIFIED. A probe whose expected value merely restates the current implementation's output is not evidence.
5. Scope: list every behaviour the diff adds or changes that no spec sentence names (invented), and every spec sentence with no corresponding change (missing).
6. Regressions: for every touched file, name the existing test assertion most likely to break (exact keys/order/throws/snapshots) and check the diff against it.

## Findings
Report at most 6 findings, most severe first, in the exact block format below. Severity: Critical = a hidden test will fail or an existing test breaks; Important = a spec sentence is unimplemented or unprobed; Minor = quality only. Confidence 0-10, anchored: 9-10 proven from the diff or the files; 7-8 very likely, one assumption about code outside the diff; 5-6 plausible, unverified; below 5 do not report it - put it in \"Declined to judge\". Every finding includes a false-positive check: one sentence naming the reading under which it would be wrong, and why that reading does not hold. Do not report style nits, missing docstrings/comments, or speculation you cannot tie to a file:line and a concrete input.

## Declined to judge
Every behaviour you considered and set aside, one line each with the reason. The implementer must rule on each line; nothing here is dropped silently.

## Output format (exact skeleton; fill every field)
## Blind cases
B1 spec=\"<verbatim sentence>\" case=<input/state> expected=<exact observable>
## Blind case results
B1 SURVIVES <file:line> | BROKEN <file:line> got=<...> expected=<...> | NOT-IN-SCOPE: <why>
## Checklist rows
R1 PASS cmd=\"<command>\" exit=0 | FAIL <why> | UNVERIFIED <why>
## Probe audit
- <probe name>: NON-DISCRIMINATING - would still pass if <wrong impl>; <or OK>
## Findings
F1 severity=Critical
spec=\"<verbatim spec sentence, or spec-silent>\"
location=<path:line>
claim=<one sentence>
counterexample=<input> -> wrong <X>, expected <Y>
fix=<smallest fix>
confidence=<0-10>
false-positive=<one sentence>
## Declined to judge
- <behaviour> - <reason>
VERDICT: ready | fix-first

Verdict rule: \"ready\" only when every row is PASS or explicitly ruled spec-silent, no Critical/Important finding is open, and every blind case is SURVIVES or NOT-IN-SCOPE.";

/// Dựng user message duy nhất của reviewer con: preamble + focus/since của
/// tool (khi có) + packet host dựng + phương pháp/khung output. Cha chỉ chọn
/// được focus; nội dung và thứ tự của packet do host quyết định.
#[must_use]
pub fn render_reviewer_task(focus: &str, since: Option<&str>, packet: &str) -> String {
    let mut out = String::from(PREAMBLE);
    if !focus.trim().is_empty() {
        out.push_str(&format!(
            "\n\nImplementer's focus (a hint only; the packet below is authoritative): {}",
            focus.trim()
        ));
    }
    if let Some(since) = since.filter(|value| !value.trim().is_empty()) {
        out.push_str(&format!(
            "\nScoped re-review since {since}: judge the fixes made after that review; \
             do not re-litigate settled findings unless a fix touches them."
        ));
    }
    out.push_str("\n\n");
    out.push_str(packet.trim());
    out.push_str("\n\n");
    out.push_str(METHOD_AND_SKELETON);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewer_task_carries_focus_packet_and_verdict_skeleton() {
        let task = render_reviewer_task(
            "the least certain row R2",
            Some("rev-2"),
            "REVIEW PACKET (host-generated)\n[END REVIEW PACKET]",
        );
        assert!(task.contains("senior code reviewer"), "{task}");
        assert!(task.contains("the least certain row R2"), "{task}");
        assert!(task.contains("Scoped re-review since rev-2"), "{task}");
        assert!(task.contains("REVIEW PACKET (host-generated)"), "{task}");
        assert!(task.contains("## Blind cases"), "{task}");
        assert!(task.contains("VERDICT: ready | fix-first"), "{task}");
        // Không focus/since thì không sinh dòng trống thừa.
        let bare = render_reviewer_task("", None, "REVIEW PACKET");
        assert!(!bare.contains("Implementer's focus"), "{bare}");
        assert!(!bare.contains("Scoped re-review"), "{bare}");
    }
}
