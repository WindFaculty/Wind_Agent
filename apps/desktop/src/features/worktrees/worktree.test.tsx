import { expect, mock, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  WorktreeCleanupApplyResult,
  WorktreeCleanupEntry,
  WorktreeCleanupPreviewResult,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type Method, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { WorktreeCleanupDialog, WorktreeCleanupResult } from "./WorktreeCleanupDialog";
import {
  applyCleanup,
  buildPreviewParams,
  defaultCleanupRules,
  formatAge,
  formatBytes,
  listWorktrees,
  parseOlderThanDays,
  previewCleanup,
  worktreeError,
} from "./worktreeActions";
import { WorktreeSection } from "./WorktreeSection";

const strings = vi.worktrees;
const noop = () => {};
const host: HostClient = {
  mode: "mock",
  call: (async () => {
    throw new Error("unused");
  }) as HostClient["call"],
  subscribe: () => () => {},
  pickFolder: async () => null,
};

function entry(overrides: Partial<WorktreeCleanupEntry>): WorktreeCleanupEntry {
  return {
    worktree_id: "wt-1",
    path: "worktrees/wt-1",
    state: "leftover",
    age_ms: 10 * 86_400_000,
    size_bytes: 2048,
    size_partial: false,
    target_skipped: false,
    exists: true,
    in_use: false,
    eligible: true,
    ...overrides,
  };
}

const preview: WorktreeCleanupPreviewResult = {
  preview_token: "tok-1",
  generated_at_ms: 1_700_000_000_000,
  rules: { older_than_days: 7, states: ["leftover", "discarded"], include_dirty: false },
  entries: [
    entry({ worktree_id: "wt-clean", size_bytes: 1024, target_skipped: true }),
    entry({
      worktree_id: "wt-dirty",
      size_bytes: 3 * 1024 * 1024,
      size_partial: true,
      eligible: true,
      keep_reason: undefined,
      git: {
        head_sha: "c3d4e5f60718293a4b5c6d7e8f90123456789012",
        dirty: true,
        changed_files: 1,
        untracked_files: 1,
        unmerged_commits: 0,
        unmerged_subjects: [],
      },
    }),
    entry({
      worktree_id: "wt-ahead",
      eligible: false,
      keep_reason: "unmerged_commits",
      git: {
        head_sha: "b2c3d4e5f60718293a4b5c6d7e8f9012345678901",
        branch: "feat/x",
        dirty: false,
        changed_files: 0,
        untracked_files: 0,
        unmerged_commits: 2,
        unmerged_subjects: ["feat: thêm API", "fix: sửa kiểm thử"],
      },
    }),
    entry({
      worktree_id: "wt-dirty-kept",
      eligible: false,
      keep_reason: "dirty",
      git: {
        head_sha: "d4e5f60718293a4b5c6d7e8f901234567890123",
        dirty: true,
        changed_files: 1,
        untracked_files: 0,
        unmerged_commits: 0,
        unmerged_subjects: [],
      },
    }),
    entry({ worktree_id: "wt-active", eligible: false, keep_reason: "in_use", in_use: true }),
  ],
  eligible_ids: ["wt-clean", "wt-dirty"],
  total_eligible_bytes: 1024 + 3 * 1024 * 1024,
};

const applied: WorktreeCleanupApplyResult = {
  applied_at_ms: 1_700_000_000_500,
  deleted: ["wt-clean", "wt-gone"],
  kept: [
    {
      worktree_id: "wt-ahead",
      reason: "unmerged_commits",
      head_sha: "b2c3d4e5f60718293a4b5c6d7e8f9012345678901",
      branch: "feat/x",
      unmerged_commits: 2,
      unmerged_subjects: ["feat: thêm API", "fix: sửa kiểm thử"],
    },
    { worktree_id: "wt-dirty-kept", reason: "dirty" },
  ],
  failed: [{ worktree_id: "wt-bad", error: "permission denied" }],
};

function mockedHost(
  handle: (method: Method, params: MethodTypes[Method]["params"]) => unknown,
) {
  const call = mock(async (method: Method, params: MethodTypes[Method]["params"]) =>
    handle(method, params),
  );
  const client: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  return { call, host: client };
}

test("cleanup rules validate days/states and build preview params", () => {
  expect(defaultCleanupRules()).toEqual({
    olderThanDays: "7",
    states: ["leftover", "discarded"],
    includeDirty: false,
  });
  expect(parseOlderThanDays("7")).toBe(7);
  expect(parseOlderThanDays("0")).toBe(0);
  expect(parseOlderThanDays("1.5")).toBeUndefined();
  expect(parseOlderThanDays("-1")).toBeUndefined();
  expect(parseOlderThanDays("abc")).toBeUndefined();
  expect(buildPreviewParams({ olderThanDays: "x", states: ["leftover"], includeDirty: false }))
    .toEqual({ error: strings.rules.invalidDays });
  expect(buildPreviewParams({ olderThanDays: "7", states: [], includeDirty: false }))
    .toEqual({ error: strings.rules.noStates });
  expect(
    buildPreviewParams({ olderThanDays: "3", states: ["leftover", "ready"], includeDirty: true }),
  ).toEqual({
    params: { older_than_days: 3, states: ["leftover", "ready"], include_dirty: true },
  });
});

test("size/age formatting and error mapping", () => {
  expect(formatBytes(512)).toBe("512 B");
  expect(formatBytes(2048)).toBe("2 KB");
  expect(formatBytes(3 * 1024 * 1024)).toContain("MB");
  expect(formatAge(30_000)).toBe(strings.ageMinutes(0));
  expect(formatAge(5 * 3_600_000)).toBe(strings.ageHours(5));
  expect(formatAge(10 * 86_400_000)).toBe(strings.ageDays(10));
  const rpc = (code: string) => new RpcCallError({ code: -32031, message: "", data: { code } as never });
  expect(worktreeError(rpc("lifecycle_conflict"))).toBe(strings.errors.lifecycle_conflict);
  expect(worktreeError(rpc("invalid_params"))).toBe(strings.errors.invalid_params);
  expect(worktreeError(rpc("not_found"))).toBe(strings.errors.not_found);
  expect(worktreeError(new Error("offline"))).toBe(strings.errors.actionFailed);
});

test("worktree RPC helpers send the expected params", async () => {
  const { host: client, call } = mockedHost((method) => {
    if (method === "worktree/list") return { worktrees: [], generated_at_ms: 1 };
    if (method === "worktree/cleanup_preview") return preview;
    return applied;
  });
  await listWorktrees(client);
  await listWorktrees(client, "ws-1");
  await previewCleanup(client, { older_than_days: 7, states: ["leftover"], include_dirty: false });
  await applyCleanup(client, "tok-1", ["wt-clean"]);
  expect(call.mock.calls).toEqual([
    ["worktree/list", {}],
    ["worktree/list", { workspace_id: "ws-1" }],
    ["worktree/cleanup_preview", { older_than_days: 7, states: ["leftover"], include_dirty: false }],
    ["worktree/cleanup_apply", { preview_token: "tok-1", worktree_ids: ["wt-clean"] }],
  ]);
});

test("WorktreeCleanupDialog lists eligible and kept worktrees with warnings", () => {
  const markup = renderToStaticMarkup(
    <WorktreeCleanupDialog preview={preview} busy={false} onConfirm={noop} onClose={noop} />,
  );
  expect(markup).toContain(strings.preview.title);
  expect(markup).toContain(strings.preview.eligible(2));
  expect(markup).toContain(strings.preview.totalSize(formatBytes(preview.total_eligible_bytes)));
  expect(markup).toContain("wt-clean");
  expect(markup).toContain(strings.targetExcluded);
  expect(markup).toContain("wt-dirty");
  expect(markup).toContain(strings.sizePartial(formatBytes(3 * 1024 * 1024)));
  // Dirty eligible worktree (include_dirty was on) is clearly flagged.
  expect(markup).toContain(strings.preview.dirtyWarning);
  // Kept worktrees explain why and include the unmerged branch details.
  expect(markup).toContain(strings.preview.kept(3));
  expect(markup).toContain("wt-ahead");
  expect(markup).toContain(strings.preview.keptReasons.unmerged_commits);
  expect(markup).toContain(strings.git.ahead(2));
  expect(markup).toContain(strings.git.branch("feat/x"));
  expect(markup).toContain("feat: thêm API");
  expect(markup).toContain(strings.preview.keptReasons.dirty);
  expect(markup).toContain(strings.preview.dirtyKeptWarning);
  expect(markup).toContain(strings.preview.keptReasons.in_use);
  expect(markup).toContain(strings.preview.confirm(2));
  expect(markup).toContain(strings.preview.cancel);
  expect(markup).toContain(strings.preview.confirmHint);
  expect(markup).toMatch(/<button[^>]*class="danger"[^>]*>Dọn 2 worktree<\/button>/);

  // No eligible worktree disables the confirm button and shows the empty hint.
  const none = renderToStaticMarkup(
    <WorktreeCleanupDialog
      preview={{ ...preview, entries: preview.entries.filter((item) => !item.eligible), eligible_ids: [], total_eligible_bytes: 0 }}
      busy={false}
      onConfirm={noop}
      onClose={noop}
    />,
  );
  expect(none).toContain(strings.preview.noneEligible);
  expect(none).toMatch(/<button[^>]*disabled=""[^>]*class="danger"|<button[^>]*class="danger"[^>]*disabled=""/);

  const busy = renderToStaticMarkup(
    <WorktreeCleanupDialog preview={preview} busy error={strings.errors.lifecycle_conflict} onConfirm={noop} onClose={noop} />,
  );
  expect(busy).toContain(strings.errors.lifecycle_conflict);
  expect(busy).toContain('role="alert"');
});

test("WorktreeCleanupResult reports deleted, kept and failed worktrees", () => {
  const markup = renderToStaticMarkup(
    <WorktreeCleanupResult result={applied} onClose={noop} />,
  );
  expect(markup).toContain(strings.result.title);
  expect(markup).toContain(strings.result.deleted(2));
  expect(markup).toContain("wt-clean");
  expect(markup).toContain("wt-gone");
  expect(markup).toContain(strings.result.kept(2));
  expect(markup).toContain(strings.preview.keptReasons.unmerged_commits);
  expect(markup).toContain(strings.git.ahead(2));
  expect(markup).toContain(strings.preview.keptReasons.dirty);
  expect(markup).toContain(strings.result.failed(1));
  expect(markup).toContain("permission denied");
  expect(markup).toContain('role="alert"');
  expect(markup).toContain(strings.result.close);
  const empty = renderToStaticMarkup(
    <WorktreeCleanupResult result={{ applied_at_ms: 1, deleted: [], kept: [], failed: [] }} onClose={noop} />,
  );
  expect(empty).toContain(strings.result.empty);
});

test("WorktreeSection renders the rules form and loading state", () => {
  const markup = renderToStaticMarkup(<WorktreeSection host={host} />);
  expect(markup).toContain(strings.title);
  expect(markup).toContain(strings.rules.title);
  expect(markup).toContain(strings.rules.olderThanDays);
  expect(markup).toContain(strings.rules.olderThanDaysHint);
  expect(markup).toContain(strings.rules.states);
  for (const state of ["leftover", "discarded", "ready"] as const) {
    expect(markup).toContain(strings.states[state]);
  }
  expect(markup).toContain(strings.rules.includeDirty);
  // Dirty opt-in defaults to off, so the warning is not shown yet.
  expect(markup).not.toContain(strings.rules.includeDirtyWarning);
  expect(markup).toContain(strings.rules.preview);
  expect(markup).toContain(strings.loading);
  expect(markup).toContain('value="7"');
  expect(markup).toContain('data-testid="worktree-section"');
});
