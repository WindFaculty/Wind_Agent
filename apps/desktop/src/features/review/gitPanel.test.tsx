import { beforeEach, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  GitCommitResult,
  GitPushResult,
  GitStatusResult,
} from "../../generated/protocol";
import { useCatalogStore } from "../../state/catalogStore";
import { useGitStore } from "../../state/gitStore";
import { DEFAULT_HOST_SETTINGS, useSettingsStore } from "../../state/settingsStore";
import type { HostSettings } from "../../generated/protocol";
import { GitAiSettingsPanel } from "./GitAiSettingsPanel";
import { GitPanel, gitPanelFlags } from "./GitPanel";

function baseSettings(overrides: Partial<HostSettings> = {}): HostSettings {
  return {
    ...DEFAULT_HOST_SETTINGS,
    git_ai: {
      enabled: true,
      model_ref: { provider_id: "mock", model_id: "mock" },
      commit_message_template: "{basePrompt}",
      pull_request_template: "{basePrompt}",
    },
    orchestration: { enabled: true },
    ...overrides,
  };
}

function baseStatus(overrides: Partial<GitStatusResult> = {}): GitStatusResult {
  return {
    workspace_id: "ws1",
    is_repo: true,
    root: "D:/repo",
    branch: "main",
    detached: false,
    head_sha: "abc",
    upstream: "origin/main",
    ahead: 0,
    behind: 0,
    staged: [],
    unstaged: [],
    untracked: [],
    conflicts: [],
    ...overrides,
  };
}

function seedGit(overrides: {
  status?: GitStatusResult;
  commitResult?: GitCommitResult;
  pushResult?: GitPushResult;
  ci?: Parameters<typeof useGitStore.setState>[0] extends infer T ? T : never;
}) {
  const state = useGitStore.getState();
  void state;
  useGitStore.setState({
    status: overrides.status ? { ws1: overrides.status } : {},
    commitResult: overrides.commitResult ? { ws1: overrides.commitResult } : {},
    pushResult: overrides.pushResult ? { ws1: overrides.pushResult } : {},
    continueResult: {},
    ci: overrides.ci ? {} : {},
    ciLog: {},
    loading: {},
    busy: {},
    generating: {},
    error: {},
  });
}

beforeEach(() => {
  useSettingsStore.setState({ settings: baseSettings() });
  useCatalogStore.setState({ models: [], loading: false, loaded: true });
  seedGit({ status: baseStatus() });
});

test("git panel hides each AI and action button when its precondition is missing", () => {
  const html = renderToStaticMarkup(<GitPanel workspaceId="ws1" />);
  expect(html).toContain('data-testid="git-panel"');
  expect(html).toContain('data-testid="git-commit"');
  expect(html).toContain('data-testid="git-push"');
  expect(html).not.toContain('data-testid="git-generate-commit"');
  expect(html).not.toContain('data-testid="git-fix-commit"');
  expect(html).not.toContain('data-testid="git-resolve-conflicts"');
  expect(html).not.toContain('data-testid="git-continue"');
  expect(html).not.toContain('data-testid="git-force-push"');
  expect(html).not.toContain('data-testid="git-generate-pr"');
  expect(html).not.toContain('data-testid="git-ci-fix"');
});

test("git panel flags enable each action only when its preconditions hold", () => {
  const status = baseStatus({
    branch: "feature/widget",
    staged: [{ path: "src/widget.ts", status: "M" }],
    conflicts: [{ path: "src/conflict.ts", kind: "both_modified" }],
    operation: "merge",
  });
  const commitResult: GitCommitResult = {
    ok: false,
    message: "feat: widget",
    output: "HOOK_OUTPUT_MARKER",
    output_truncated: false,
    hook_failed: true,
    staged_files: [],
    failure_saved: true,
  };
  const pushResult: GitPushResult = {
    ok: false,
    rejected: true,
    mode: "normal",
    output: "[rejected] non-fast-forward",
    output_truncated: false,
  };
  const flags = gitPanelFlags({
    status,
    commitResult,
    pushResult,
    aiEnabled: true,
    modelAvailable: true,
    orchestrationEnabled: true,
    prBase: "main",
  });
  expect(flags.canGenerateCommit).toBe(true);
  expect(flags.canFixCommit).toBe(true);
  expect(flags.canShowResolve).toBe(true);
  expect(flags.canContinue).toBe(true);
  expect(flags.continueDisabled).toBe(true);
  expect(flags.showForceAction).toBe(true);
  expect(flags.canGeneratePr).toBe(true);
  expect(flags.canShowCiFix).toBe(true);
});

test("git panel flags hide individually when preconditions fail", () => {
  const status = baseStatus({
    branch: "main",
    staged: [],
    operation: "rebase",
    conflicts: [],
  });
  const flags = gitPanelFlags({
    status,
    aiEnabled: false,
    modelAvailable: false,
    orchestrationEnabled: false,
    prBase: "main",
  });
  expect(flags.canGenerateCommit).toBe(false);
  expect(flags.canFixCommit).toBe(false);
  expect(flags.canShowResolve).toBe(false);
  expect(flags.canContinue).toBe(true);
  expect(flags.continueDisabled).toBe(false);
  expect(flags.showForceAction).toBe(false);
  expect(flags.canGeneratePr).toBe(false);
  expect(flags.canShowCiFix).toBe(false);

  const noFailures = gitPanelFlags({
    status: baseStatus(),
    aiEnabled: true,
    modelAvailable: true,
    orchestrationEnabled: true,
    prBase: "main",
  });
  expect(noFailures.canGenerateCommit).toBe(false);
  expect(noFailures.canFixCommit).toBe(false);
  expect(noFailures.canShowResolve).toBe(false);
  expect(noFailures.canGeneratePr).toBe(false);
  expect(noFailures.showForceAction).toBe(false);
});

test("git panel hides AI buttons when no model is available even if enabled", () => {
  const flags = gitPanelFlags({
    status: baseStatus({
      branch: "feature/widget",
      staged: [{ path: "a.ts", status: "A" }],
      conflicts: [{ path: "c.ts", kind: "both_modified" }],
      operation: "merge",
      commit_failure: { message: "m", staged_files: 1, created_ms: 1 },
    }),
    aiEnabled: true,
    modelAvailable: false,
    orchestrationEnabled: true,
    prBase: "main",
  });
  expect(flags.canGenerateCommit).toBe(false);
  expect(flags.canFixCommit).toBe(false);
  expect(flags.canShowResolve).toBe(false);
  expect(flags.canGeneratePr).toBe(false);
  expect(flags.canShowCiFix).toBe(false);
});

test("git AI settings panel renders enabled toggle, model picker and template fields", () => {
  const html = renderToStaticMarkup(<GitAiSettingsPanel settings={baseSettings()} />);
  expect(html).toContain('data-testid="git-ai-settings"');
  expect(html).toContain('data-testid="git-ai-enabled"');
  expect(html).toContain('data-testid="git-ai-model"');
  expect(html).toContain('data-testid="git-ai-commit-template"');
  expect(html).toContain('data-testid="git-ai-pr-template"');
  expect(html).toContain("basePrompt");
  expect(html).toContain("stagedPatch");
});
