use super::*;

#[test]
fn event_metadata_extracts_repo_pr_and_check_ids() {
    assert_eq!(parse_repo("check_failed:owner/repo:12345"), "owner/repo");
    assert_eq!(
        parse_pr_number("pr_opened:owner/repo:7:abc123", "pr_opened", None),
        Some(SafeU64::new(7))
    );
    assert_eq!(
        parse_pr_number(
            "mention:owner/repo:comment:99:2026-01-01",
            "mention",
            Some("Mention by alice on https://github.com/owner/repo/pull/12#issuecomment-99")
        ),
        Some(SafeU64::new(12))
    );
    assert_eq!(
        parse_pr_number("mention:owner/repo:pr:15:2026-01-02", "mention", None),
        Some(SafeU64::new(15))
    );
    assert_eq!(
        parse_pr_number("mention:owner/repo:issue:15:2026-01-02", "mention", None),
        None
    );
    assert_eq!(
        parse_check_id("check_failed:owner/repo:12345", "check_failed"),
        Some("12345".to_string())
    );
    assert_eq!(
        parse_check_id(
            "check_failed:owner/repo:check_run:check_9:failure",
            "check_failed"
        ),
        Some("check_9".to_string())
    );
    assert_eq!(
        parse_check_id("pr_opened:owner/repo:7:sha", "pr_opened"),
        None
    );
}
