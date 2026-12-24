//! What workers leave in their worktree for the company to read.

use std::path::{Path, PathBuf};

use windagent_types::CompanyTaskId;

/// Newest `.windagent/plans/*.md` content. Plan mode's `write_plan`
/// lands there (there is no direct file-write tool in Plan mode), so
/// the executor reads CEO/reviewer output back from that location.
fn latest_plan_text(worktree_root: &Path, require_fenced_json: bool) -> String {
    let dir = worktree_root.join(".windagent/plans");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return String::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
            Some((modified, path))
        })
        .collect();
    files.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (_, path) in files {
        if let Ok(text) = std::fs::read_to_string(&path)
            && (!require_fenced_json || text.contains("```json"))
        {
            return text;
        }
    }
    String::new()
}

pub fn read_ceo_plan(worktree_root: &Path) -> String {
    let direct = worktree_root.join(".windagent/out/ceo-plan.md");
    if let Ok(text) = std::fs::read_to_string(&direct) {
        return text;
    }
    latest_plan_text(worktree_root, true)
}

pub fn read_review_output(
    worktree_root: &Path,
    review_task_id: &CompanyTaskId,
    started_at_ms: i64,
) -> String {
    // Only a review-task-keyed artifact written during this review run can
    // be trusted; maker-written work-task-keyed files and stale files from
    // earlier rounds are ignored.
    let path = worktree_root
        .join(".windagent/review")
        .join(format!("{}.json", review_task_id.as_str()));
    let Ok(metadata) = std::fs::metadata(&path) else {
        return String::new();
    };
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    if modified_ms < started_at_ms {
        return String::new();
    }
    std::fs::read_to_string(&path).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_clock::now_ms;

    #[test]
    fn review_output_ignores_maker_keyed_and_stale_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let review_dir = root.join(".windagent/review");
        std::fs::create_dir_all(&review_dir).unwrap();
        let approved =
            "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}";
        // A maker-planted work-task-keyed artifact is never read.
        std::fs::write(review_dir.join("work-1.json"), approved).unwrap();
        let ignored = read_review_output(root, &CompanyTaskId::from("review-1"), 0);
        assert!(ignored.is_empty());
        let fallback = crate::review::resolve_review_for_run(
            None,
            false,
            &windagent_types::EmployeeId::from("reviewer"),
            None,
            &ignored,
            10,
        );
        assert_eq!(
            fallback.verdict,
            windagent_company_api::ReviewVerdict::ChangesRequested
        );

        // A review-keyed artifact written before the review run started is stale.
        std::fs::write(review_dir.join("review-1.json"), approved).unwrap();
        let stale = read_review_output(root, &CompanyTaskId::from("review-1"), now_ms() + 60_000);
        assert!(stale.is_empty());
        // A review-keyed artifact written during the run is accepted.
        let fresh = read_review_output(root, &CompanyTaskId::from("review-1"), 0);
        assert!(fresh.contains("approved"));
    }
}
