"""Host-owned source-question contracts and executable Rust behavioral probes.

This corpus measures source identifier questions, not code repair or real editors.
Scenario metadata remains a separate historical contract. Nothing here is copied
into an agent workspace. Dispositions are fixed before observing model outputs.
"""
from __future__ import annotations

import hashlib
import json
import re
import subprocess
import tomllib
from pathlib import Path

VERSION = "source-qa-v2"

# domain: (answer identifiers, source crates, Rust package/target/filter probes)
# A filter is checked against actual libtest output; an empty suite cannot pass.
CASES = {
    "adapter": (["BlenderError::VersionLocked"], ["wind-integration-blender"],
                [("wind-integration-blender", "lib", "a_non_locked_series_is_reported")]),
    "arbitration": (["ResourceConflict::HeldBy"], ["wind-workspace"],
                    [("wind-workspace", "lib", "two_writers_on_one_editor_are_serialized")]),
    "browser": (["BrowserError::Navigation"], ["wind-integration-browser"],
                [("wind-integration-browser", "lib", "non_http_navigation_is_refused_before_effect")]),
    "capture": (["SegmentState::Writing", "SegmentRecord.recovery_required", "CaptureError::RecoveryRequired"], ["wind-capture"],
                [("wind-capture", "lib", "a_crashed_tail_is_recovery_required_and_finalized_segments_survive"),
                 ("wind-capture", "lib", "export_refuses_a_recovery_required_source")]),
    "cli": (["exit::INVALID"], ["wind-cli"],
            [("wind-cli", "p22_cli_contract", "p22_unknown_subcommand_is_usage_error")]),
    # The prompt and its inputs ask for the history share, not the whole input
    # budget. context_builder::history_ceiling reads PackBudget::history_cap.
    "compaction": (["TruncationStrategy::DropOldestHistory", "ContextUnit::ToolExchange", "ToolExchange::pair", "PackBudget::history_cap"], ["wind-context"],
                   [("wind-context", "lib", "dropping_units_never_splits_a_tool_exchange"),
                    ("wind-context", "lib", "b2_over_budget_rejects_or_drops_deterministically"),
                    ("wind-context", "context_pack", "history_never_exceeds_its_declared_share")]),
    "desktop": (["ResyncOutcome::ResnapshotRequired", "ResyncReason::HostGenerationChanged"], ["wind-desktop"],
                [("wind-desktop", "lib", "a_changed_host_generation_requires_a_resnapshot")]),
    "evolution": (["CandidateState::gated_method"], ["wind-evolution"],
                  [("wind-evolution", "lib", "every_evidence_bearing_edge_is_owned_by_its_gated_method")]),
    "host": (["IntegrationError::UnsupportedOperation", "PluginState::Stopped"], ["wind-integration-host", "wind-integration-sdk"],
             [("wind-integration-sdk", "lib", "an_unsupported_operation_is_typed"),
              ("wind-integration-host", "lib", "stopping_a_running_plugin_records_stopped")]),
    "isolation": (["ChannelSeparation.separated", "WriteOutcome::Allowed"], ["wind-platform"],
                  [("wind-platform", "lib", "two_channels_never_share_a_namespace"),
                   ("wind-platform", "lib", "an_unprotected_channel_root_allows_its_owner")]),
    "kernel": (["IdError::BadPrefix"], ["wind-kernel"],
               [("wind-kernel", "lib", "rejects_empty_oversized_malformed_and_wrong_prefix")]),
    "lease": (["LeaseError::StaleGeneration", "LeaseState::Expired"], ["wind-agent"],
              [("wind-agent", "lib", "late_result_after_expiry_is_fenced_and_winner_survives")]),
    "mcp": (["McpError::ToolNotFound"], ["wind-integration-mcp"],
            [("wind-integration-mcp", "lib", "an_unadvertised_tool_is_refused_before_write")]),
    "memory": (["Exclusion::OutOfScope"], ["wind-memory"],
               [("wind-memory", "lib", "a_project_lesson_never_reaches_another_project")]),
    "model": (["ProviderErrorKind::ServiceUnavailable"], ["wind-adapters", "wind-model"],
              [("wind-adapters", "lib", "http_errors_map_to_canonical_kinds")]),
    "protocol": (["FrameError::Oversized"], ["wind-platform"],
                 [("wind-platform", "lib", "oversized_frame_is_rejected_before_reading_body")]),
    "research": (["Verdict::Failed", "Verdict::Passed", "AdapterOutcome::Blocked"], ["wind-integration-research", "wind-integration-sdk"],
                 [("wind-integration-research", "lib", "a_trading_request_is_blocked"),
                  ("wind-integration-research", "lib", "verifying_a_report_returns_a_verdict"),
                  ("wind-integration-research", "lib", "a_sound_report_passes_against_the_captured_corpus")]),
    "restore": (["RestoreError::Integrity", "RestoreReport.integrity_ok"], ["wind-platform"],
                [("wind-platform", "lib", "restore_invalidates_leases_and_rebuilds_the_index_in_isolation"),
                 ("wind-platform", "lib", "a_tampered_backup_is_rejected_before_any_write")]),
    "router": (["RouterProgress::SwitchingKey"], ["wind-router"],
               [("wind-router", "router_dispatch_wait", "rate_limit_switches_key_waits_and_then_succeeds")]),
    "sandbox": (["hard.deny.sandbox_unavailable"], ["wind-security"],
                [("wind-security", "policy", "sandbox_unavailable_fails_closed")]),
    "sdk": (["IntegrationError::UnsupportedApplication"], ["wind-integration-sdk"],
            [("wind-integration-sdk", "lib", "version_mismatch_and_app_mismatch_are_typed")]),
    "security": (["CapabilityOutcome::Deny", "GrantDecision::Denied"], ["wind-security"],
                 [("wind-security", "policy", "authorize_request_audits_decisions_and_fails_closed"),
                  ("wind-security", "lib", "an_exclusive_requirement_needs_an_exclusive_grant")]),
    "session": (["SnapshotLoad::Valid"], ["wind-session"],
                [("wind-adapters", "session_recovery", "valid_snapshot_accelerates_and_corruption_rebuilds_from_authority")]),
    "skills": (["PermissionOutcome::Denied", "PermissionOutcome::RequiresUserGrant", "SkillError::DependencyCycle", "SkillError::HashMismatch", "SkillError::IncompatibleVersion", "SkillError::MissingSkill", "SkillError::MissingTool"], ["wind-skills"],
               [("wind-skills", "lib", "a_cycle_reports_the_dependency_path"),
                ("wind-skills", "lib", "a_missing_tool_reports_the_dependency_path"),
                ("wind-skills", "lib", "a_tool_hash_mismatch_is_reported"),
                ("wind-skills", "lib", "an_incompatible_dependency_version_is_reported"),
                ("wind-skills", "lib", "a_missing_dependency_is_reported_as_a_missing_skill_with_its_path"),
                ("wind-skills", "lib", "a_new_permission_needs_a_user_grant_and_is_not_auto_granted"),
                ("wind-skills", "lib", "a_denied_permission_blocks_the_package")]),
    "soak": (["SoakReport.bounded"], ["wind-evaluation"],
             [("wind-evaluation", "lib", "a_resource_breach_or_unfinished_compaction_is_not_bounded")]),
    "storage": (["Durability::Full", "FrameError::Truncated"], ["wind-platform"],
                [("wind-platform", "lib", "full_durability_uses_the_stronger_synchronous_profile"),
                 ("wind-platform", "lib", "truncated_and_empty_frames_are_typed_errors")]),
    "tooling": (["ToolError::SchemaInvalid"], ["wind-tooling", "wind-adapters"],
                [("wind-adapters", "lib", "a_write_without_path_is_a_schema_refusal")]),
    "unity": (["UnityError::DomainReload", "AdapterOutcome::Reconcile", "AdapterOutcome::Completed", "OperationQuery::Applied", "OperationQuery::Absent", "OperationQuery::Unknown"], ["wind-integration-unity", "wind-integration-sdk"],
              [("wind-integration-unity", "lib", "a_domain_reload_becomes_a_reconcile_not_a_replay")]),
    "unreal": (["CrashReconnectTracker"], ["wind-integration-unreal"],
               [("wind-integration-unreal", "lib", "a_crash_advances_the_generation")]),
    "upgrade": (["BundleUpgradeOutcome.rolled_back"], ["wind-supervisor"],
                [("wind-supervisor", "lib", "a_failed_health_check_rolls_back_version_schema_and_data")]),
    "workspace": (["PathError::OutsideScope", "PathError::ParentTraversal"], ["wind-workspace"],
                  [("wind-workspace", "path_authority", "traversal_and_absolute_inputs_are_denied"),
                   ("wind-workspace", "path_authority", "junction_to_outside_is_denied")]),
}

# These prompts describe paths absent from the code, not difficult questions.
# Keep them visible in discovery and exclude them before any model is observed.
INVALID = {
    "codeintel": "The prompt asks for symbol-identity revalidation. The only revalidate implementation handles GenericFact source revisions, not symbol identities (domain/generic/retrieval.rs).",
    "promotion": "The prompt asserts automatic rollback after a post-promotion behavior regression. Supervisor rollback handles activation health; PROMOTED/ROLLED_BACK tokens and the described observation-window path are absent.",
}
INVALID_TASK_PINS = {
    "codeintel": ("WA06-CODEINTEL-01", "b67a0c7ef332e9bd142b02ed620b05cdd637c5fb296e1c95974d7d32582135d0"),
    "promotion": ("WA09-PROMOTION-01", "9edf5748e16caaf68b3d021fac150663c8a394fb06750b676da8cc493ed7338d"),
}


def contract(domain: str) -> dict | None:
    if domain in INVALID:
        return {"version": VERSION, "status": "INVALID_TASK", "reason": INVALID[domain], "expected": []}
    if domain not in CASES:
        return None
    expected, crates, probes = CASES[domain]
    return {"version": VERSION, "status": "VALID", "expected": expected,
            "source_crates": crates, "probes": probes}


def classify_invalid(task_dir: Path, repo: Path):
    import admission
    reason = admission.classify_invalid(task_dir, repo)
    if reason:
        return reason
    task = tomllib.loads((task_dir / "task.toml").read_text(encoding="utf-8"))
    spec = contract(task.get("domain", ""))
    if spec and spec["status"] == "INVALID_TASK":
        expected_id, expected_digest = INVALID_TASK_PINS[task["domain"]]
        if (task["task_id"] != expected_id or
                hashlib.sha256((task_dir / "task.toml").read_bytes()).hexdigest() != expected_digest):
            raise ValueError("INVALID_TASK disposition is stale; audit the changed question again")
        return admission.Reason(admission.INVALID_TASK, task_dir.name,
                                spec["reason"], task["task_id"])
    return None


def attest(repo: Path, spec: dict, crate_index: dict) -> tuple[list, list]:
    """Locate answer tokens only in the Rust sources available to this task."""
    files = []
    for crate in spec["source_crates"]:
        manifest = crate_index.get(crate)
        if not manifest:
            return [], [f"source crate {crate} is missing"]
        root = (repo / manifest).parent / "src"
        files.extend(sorted(root.rglob("*.rs")))
    evidence, problems = [], []
    for expected in spec["expected"]:
        parts = re.split(r"::|\.", expected)
        found = None
        for path in files:
            text = path.read_text(encoding="utf-8")
            # Rule strings are literals; qualified Rust names can be spelled as
            # an impl plus a bare variant/method/field at their definition.
            if expected in text:
                position = text.index(expected)
            elif all(re.search(r"\b" + re.escape(p) + r"\b", text) for p in parts):
                position = re.search(r"\b" + re.escape(parts[-1]) + r"\b", text).start()
            else:
                continue
            found = {"identifier": expected, "path": path.relative_to(repo).as_posix(),
                     "line": text[:position].count("\n") + 1,
                     "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
            break
        if found:
            evidence.append(found)
        else:
            problems.append(f"answer {expected!r} is absent from the task's source scope")
    return evidence, problems


def run(entries: list[dict], repo: Path, crate_index: dict, log_dir: Path) -> dict:
    """Run host Rust tests serially. Cache only within this oracle invocation."""
    log_dir.mkdir(parents=True, exist_ok=True)
    cache, per_task = {}, []
    for entry in entries:
        domain = entry["domain"]
        spec = contract(domain)
        evidence, problems = ([], ["no source QA contract"]) if not spec or spec["status"] != "VALID" else attest(repo, spec, crate_index)
        probes = []
        if not problems:
            for package, target, selector in spec["probes"]:
                key = (package, target, selector)
                if key not in cache:
                    argv = ["cargo", "test", "-p", package, "--locked"]
                    argv += ["--lib"] if target == "lib" else ["--test", target]
                    argv += [selector, "--", "--test-threads=1"]
                    log = log_dir / f"{len(cache)+1:02d}-{package}-{target}.log"
                    log_name = str(log.relative_to(repo)) if log.is_relative_to(repo) else str(log)
                    print(f"[behavioral] {domain}: {package}/{target}/{selector}", flush=True)
                    try:
                        proc = subprocess.run(argv, cwd=repo, capture_output=True, encoding="utf-8", errors="replace", timeout=900)
                        output = proc.stdout + proc.stderr
                        matched = re.findall(r"^test ([\w:]+) \.\.\. ok$", proc.stdout, re.MULTILINE)
                        passed = proc.returncode == 0 and bool(matched) and all(selector in name for name in matched)
                        cache[key] = {"argv": argv, "exit_code": proc.returncode, "passed": passed,
                                      "tests": matched, "log": log_name,
                                      "reason": None if passed else "Rust probe failed or ran zero selected tests"}
                        log.write_text(output, encoding="utf-8")
                    except (OSError, subprocess.SubprocessError) as exc:
                        cache[key] = {"argv": argv, "passed": False, "tests": [],
                                      "reason": type(exc).__name__, "log": log_name}
                        log.write_text(type(exc).__name__ + "\n", encoding="utf-8")
                probes.append(cache[key])
            problems.extend(p["reason"] for p in probes if not p["passed"])
        per_task.append({"task_id": entry["task_id"], "domain": domain,
                         "passed": not problems, "problems": problems,
                         "source_evidence": evidence, "probes": probes})
    return {"executed": True, "version": VERSION,
            "scope": "source identifier QA: source attestation plus executable Rust behavior probes; not code-repair or real-editor acceptance",
            "tasks_total": len(entries), "tasks_passed": sum(t["passed"] for t in per_task),
            "per_task": per_task}
