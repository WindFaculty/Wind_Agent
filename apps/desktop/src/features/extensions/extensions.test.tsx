import { expect, mock, test } from "bun:test";
import type { KeyboardEvent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  HookView,
  McpServerView,
  MemoryEntry,
  SkillInstallPreview,
  SkillSummary,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type Method, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { useHostStore } from "../../state/hostStore";
import { createSessionStore } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { ExternalWarningRow, HookRanRow } from "../chat/ChatPanel";
import { parseExternalWarning } from "../chat/turnFormat";
import { PermissionCard } from "../permissions/PermissionCard";
import {
  answerPermission,
  canRememberPermission,
  permissionParams,
} from "../permissions/permissionActions";
import { activateOnEnter, arrowTabIndex } from "../planning/RadioGroup";
import { SettingsView, buildGeneralSettingsUpdate } from "../settings/SettingsView";
import { StatusBarView } from "../workspace/StatusBar";
import { DEFAULT_HOST_SETTINGS } from "../../state/settingsStore";
import { HookApprovalDialog, HooksListSection } from "./HooksPanel";
import { LspInstallDialogView } from "./LspInstallDialog";
import { LspSettingsPanel } from "./LspSettingsPanel";
import { McpServerCard, McpServerForm } from "./McpPanel";
import { MemoryCard, MemoryDeleteDialog, MemoryPanel } from "./MemoryPanel";
import { ModalDialog } from "./ModalDialog";
import { SkillPreviewDialog, SkillsListSection } from "./SkillsPanel";
import { GrantWriteDialog, RevokeWriteDialog, WorkspaceWriteControls } from "./WorkspaceWritePanel";
import {
  applyProfileHookEdit,
  approveHook,
  buildProfileHookDecl,
  groupHooksByEvent,
  hookApprovalStatus,
  setHookEnabled,
} from "./hooksActions";
import { installLspServer, latestLspForWorkspace, pendingMissingLsp } from "./lspActions";
import {
  blankMcpDraft,
  buildMcpUpsertParams,
  draftFromMcpServer,
  effectiveMcpServers,
  importMcpConfig,
  mcpSummaryStatus,
  restartMcpServer,
  upsertMcpServer,
} from "./mcpActions";
import {
  deleteMemoryEntry,
  formatUndoSummary,
  listMemories,
  saveMemoryEntry,
  undoMemoryBatch,
} from "./memoryActions";
import {
  canConfirmSkillInstall,
  canSubmitSkill,
  confirmSkillInstall,
  previewSkillInstall,
  removeUserSkill,
  setSkillEnabled,
  skillsErrorMessage,
  upsertUserSkill,
} from "./skillsActions";
import { grantWorkspaceWrite, revokeWorkspaceWrite } from "./workspaceWriteActions";

function mockedHost<Result>(
  handle: (method: Method, params: MethodTypes[Method]["params"]) => Promise<Result>,
) {
  const call = mock(handle);
  return { call, host: { call: call as HostClient["call"] } };
}

test("skills two-step install calls skills/install then skills/confirm_install once and enforces full script preview", async () => {
  const fullPreview: SkillInstallPreview = {
    staging_id: "stg-1",
    name: "deploy-check",
    description: "Check deploy scripts",
    existing: true,
    files: [
      { path: "SKILL.md", size: 120, binary: false, script: false, content: "# Deploy Check" },
      { path: "scripts/run.ps1", size: 64, binary: false, script: true, content: "Write-Output 'ok'" },
    ],
  };
  const missingScriptPreview: SkillInstallPreview = {
    ...fullPreview,
    staging_id: "stg-2",
    files: [
      { path: "SKILL.md", size: 120, binary: false, script: false, content: "# Deploy Check" },
      { path: "scripts/huge.ps1", size: 512_000, binary: false, script: true },
    ],
  };

  expect(canConfirmSkillInstall(fullPreview)).toBe(true);
  expect(canConfirmSkillInstall(missingScriptPreview)).toBe(false);

  const readyMarkup = renderToStaticMarkup(
    <SkillPreviewDialog preview={fullPreview} onClose={() => {}} onConfirmed={() => {}} />,
  );
  expect(readyMarkup).toContain("<dialog");
  expect(readyMarkup).toContain("# Deploy Check");
  expect(readyMarkup).toContain("Write-Output &#x27;ok&#x27;");
  expect(readyMarkup).toContain(vi.skills.replaceExisting);
  expect(readyMarkup).not.toMatch(/data-testid="skill-confirm-install"[^>]*disabled/);

  const blockedMarkup = renderToStaticMarkup(
    <SkillPreviewDialog preview={missingScriptPreview} onClose={() => {}} onConfirmed={() => {}} />,
  );
  expect(blockedMarkup).toContain(vi.skills.missingContentNotice);
  expect(blockedMarkup).toMatch(/data-testid="skill-confirm-install"[^>]*disabled/);

  const { host, call } = mockedHost(async (method) => {
    if (method === "skills/install") return fullPreview;
    return {};
  });

  const preview = await previewSkillInstall(host, "https://example.com/skill.git");
  expect(preview.staging_id).toBe("stg-1");
  const pending = { current: false };
  const first = confirmSkillInstall(host, { staging_id: preview.staging_id, replace: true }, pending);
  expect(await confirmSkillInstall(host, { staging_id: preview.staging_id, replace: true }, pending)).toBe(false);
  expect(await first).toBe(true);
  expect(call.mock.calls).toEqual([
    ["skills/install", { source_url: "https://example.com/skill.git" }],
    ["skills/confirm_install", { staging_id: "stg-1", replace: true }],
  ]);

  const errMsg = skillsErrorMessage(
    new RpcCallError({ code: -32025, message: "skill_exists", data: { code: "skill_exists", name: "deploy-check" } }),
    "fallback",
  );
  expect(errMsg).toBe(vi.skills.skillExistsError("deploy-check"));
});

test("skills list shows three sources, shadowed label, invalid reason and profile actions", async () => {
  const skills: SkillSummary[] = [
    { name: "lint", description: "Repo lint", source: "workspace_agents", path: ".agents/skills/lint", enabled: true, shadowed: false },
    { name: "lint", description: "Claude lint", source: "workspace_claude", path: ".claude/skills/lint", enabled: false, shadowed: true },
    { name: "broken", description: "[invalid] frontmatter thiếu description", source: "profile", path: "skills/broken", enabled: false, shadowed: false },
    { name: "mine", description: "My skill", source: "profile", path: "skills/authored/mine", enabled: true, shadowed: false },
  ];
  const markup = renderToStaticMarkup(
    <SkillsListSection skills={skills} busyKey={null} onToggle={() => {}} onEdit={() => {}} onRemove={() => {}} />,
  );
  expect(markup).toContain(vi.skills.sources.workspace_agents);
  expect(markup).toContain(vi.skills.sources.workspace_claude);
  expect(markup).toContain(vi.skills.sources.profile);
  expect(markup).toContain(vi.skills.shadowedBy(vi.skills.sources.workspace_agents));
  expect(markup).toContain(vi.skills.invalidBadge);
  expect(markup).toContain("frontmatter thiếu description");
  expect(markup).toContain(`aria-label="${vi.skills.removeButtonLabel("mine")}"`);
  expect(markup).not.toContain(`aria-label="${vi.skills.removeButtonLabel("lint")}"`);

  // An authored and an installed profile skill may share the name: keys and
  // test ids must stay unique via the path.
  const duplicateMarkup = renderToStaticMarkup(
    <SkillsListSection
      skills={[
        { name: "dup", description: "Authored dup", source: "profile", path: "skills/authored/dup", enabled: true, shadowed: false },
        { name: "dup", description: "Installed dup", source: "profile", path: "skills/installed/dup", enabled: false, shadowed: true },
      ]}
      busyKey={null}
      onToggle={() => {}}
      onEdit={() => {}}
      onRemove={() => {}}
    />,
  );
  expect(duplicateMarkup).toContain('data-testid="skill-card-skills-authored-dup"');
  expect(duplicateMarkup).toContain('data-testid="skill-card-skills-installed-dup"');

  // Editing cannot prefill the body (no host field), so it requires re-entry.
  expect(canSubmitSkill(true, "")).toBe(false);
  expect(canSubmitSkill(true, "   ")).toBe(false);
  expect(canSubmitSkill(true, "# Hướng dẫn")).toBe(true);
  expect(canSubmitSkill(false, "")).toBe(true);

  const { host, call } = mockedHost(async () => ({ name: "mine", enabled: false }));
  await setSkillEnabled(host, { name: "mine", source: "profile", workspace_id: "ws-1", enabled: false });
  await upsertUserSkill(host, { name: "mine", description: "Updated", body: "# Body" });
  await removeUserSkill(host, "mine");
  expect(call.mock.calls.map(([method]) => method)).toEqual([
    "skills/set_enabled",
    "skills/upsert",
    "skills/remove",
  ]);
});

test("MCP restart shows starting then follows mcp/status ready event", async () => {
  const initial: McpServerView = {
    id: "github",
    enabled: true,
    state: "failed",
    error: "connection dropped",
    tool_count: 0,
    read_only_tools: 0,
    ask_tools: 0,
    transport: { type: "http", url: "https://api.example.com/mcp", headers: [] },
  };
  useHostStore.setState({ mcpServers: [initial], mcpStatuses: {} });

  const { host, call } = mockedHost(async () => ({ server_id: "github", state: "starting" as const }));
  const nextState = await restartMcpServer(host, "github");
  expect(call).toHaveBeenCalledWith("mcp/restart", { server_id: "github" });
  useHostStore.getState().setMcpRestarting("github", nextState);

  let merged = effectiveMcpServers(useHostStore.getState().mcpServers, useHostStore.getState().mcpStatuses);
  expect(merged[0]?.state).toBe("starting");
  let cardMarkup = renderToStaticMarkup(
    <McpServerCard
      server={merged[0]!}
      busy={false}
      onToggle={() => {}}
      onEdit={() => {}}
      onRestart={() => {}}
      onLogin={() => {}}
      onLogout={() => {}}
      onRemove={() => {}}
    />,
  );
  expect(cardMarkup).toContain(vi.mcp.states.starting);

  useHostStore.getState().applyMcpStatus({
    server_id: "github",
    state: "ready",
    protocol_version: "2025-03-26",
    tool_count: 5,
    read_only_tools: 3,
    ask_tools: 2,
  });
  merged = effectiveMcpServers(useHostStore.getState().mcpServers, useHostStore.getState().mcpStatuses);
  expect(merged[0]?.state).toBe("ready");
  cardMarkup = renderToStaticMarkup(
    <McpServerCard
      server={merged[0]!}
      busy={false}
      onToggle={() => {}}
      onEdit={() => {}}
      onRestart={() => {}}
      onLogin={() => {}}
      onLogout={() => {}}
      onRemove={() => {}}
    />,
  );
  expect(cardMarkup).toContain(vi.mcp.states.ready);
  expect(cardMarkup).toContain(vi.mcp.toolStats(5, 3, 2));
  expect(cardMarkup).toContain(vi.mcp.transport.http);
  expect(cardMarkup).toContain(vi.mcp.logout);
  expect(cardMarkup).not.toContain(vi.mcp.login);
});

test("MCP secrets are sent only in secrets field and are not rendered after save", async () => {
  const secretValue = "ghp_super_secret_token_999";
  const draft = {
    ...blankMcpDraft(),
    id: "github",
    transportType: "http" as const,
    url: "https://api.example.com/mcp",
    secretRows: [{ name: "Authorization", value: secretValue }],
  };
  const params = buildMcpUpsertParams(draft);
  expect(params.secrets).toEqual({ Authorization: secretValue });
  expect(JSON.stringify(params.server)).not.toContain(secretValue);
  expect("timeouts" in params.server).toBe(false);

  const { host, call } = mockedHost(async (method) =>
    method === "mcp/import" ? { server_ids: ["imported-1"] } : { server_id: "github" },
  );
  await upsertMcpServer(host, params);
  expect(call).toHaveBeenCalledWith("mcp/upsert", params);

  // After save, the server view from mcp/list only holds credential references, never the raw secret.
  const savedView: McpServerView = {
    id: "github",
    enabled: true,
    state: "needs_auth",
    tool_count: 0,
    read_only_tools: 0,
    ask_tools: 0,
    timeouts: { tool_ms: 5000, start_ms: 1000 },
    transport: {
      type: "http",
      url: "https://api.example.com/mcp",
      headers: [{ name: "Authorization", credential: "WindAgentV2.Dev/mcp.github.authorization" }],
    },
  };
  const editDraft = draftFromMcpServer(savedView);
  expect(editDraft.secretRows).toEqual([]);
  // Editing must carry the configured timeouts: mcp/upsert replaces wholesale.
  expect(editDraft.timeouts).toEqual({ tool_ms: 5000, start_ms: 1000 });
  expect(buildMcpUpsertParams(editDraft).server.timeouts).toEqual({ tool_ms: 5000, start_ms: 1000 });

  const formHtml = renderToStaticMarkup(
    <McpServerForm
      draft={editDraft}
      editing
      busy={false}
      onChange={() => {}}
      onSubmit={() => {}}
      onCancel={() => {}}
    />,
  );
  const cardHtml = renderToStaticMarkup(
    <McpServerCard
      server={savedView}
      busy={false}
      onToggle={() => {}}
      onEdit={() => {}}
      onRestart={() => {}}
      onLogin={() => {}}
      onLogout={() => {}}
      onRemove={() => {}}
    />,
  );
  expect(formHtml).not.toContain(secretValue);
  expect(cardHtml).not.toContain(secretValue);
  expect(formHtml).toContain("Authorization");
  expect(cardHtml).toContain(vi.mcp.login);

  const imported = await importMcpConfig(host, '{"mcpServers":{"x":{"command":"node"}}}');
  expect(imported).toEqual(["imported-1"]);
});

test("remember checkbox renders only for MCP tool asks (not external-agent spawns) and sends remember: true only with allow_once", async () => {
  // Real shapes from crates/policy/src/decision.rs: the agent loop maps the
  // decision reason to `summary` and its details to `paths`.
  const mcpAsk = {
    type: "permission_requested" as const,
    request_id: "req-mcp",
    tool_call_id: "tc-1",
    category: "external_agent" as const,
    summary:
      "Công cụ MCP này có thể thay đổi dữ liệu hoặc gọi dịch vụ ngoài nên cần bạn xác nhận.",
    paths: ["github/search"],
    approval_token: "tok-mcp",
    expires: "turn_end" as const,
  };
  const spawnAsk = {
    ...mcpAsk,
    request_id: "req-spawn",
    summary: "Lần đầu dùng agent ngoài trong phiên này.",
    paths: ["claude-code"],
  };
  const deleteAsk = {
    ...mcpAsk,
    request_id: "req-del",
    category: "delete" as const,
    summary: "Delete file",
    paths: [],
  };

  expect(canRememberPermission(mcpAsk)).toBe(true);
  expect(canRememberPermission(spawnAsk)).toBe(false);
  expect(canRememberPermission(deleteAsk)).toBe(false);

  const mcpHtml = renderToStaticMarkup(<PermissionCard request={mcpAsk} />);
  expect(mcpHtml).toContain(vi.permissions.rememberMcp);
  expect(mcpHtml).toContain('data-testid="permission-remember"');

  const spawnHtml = renderToStaticMarkup(<PermissionCard request={spawnAsk} />);
  expect(spawnHtml).not.toContain(vi.permissions.rememberMcp);
  expect(spawnHtml).not.toContain('data-testid="permission-remember"');

  const deleteHtml = renderToStaticMarkup(<PermissionCard request={deleteAsk} />);
  expect(deleteHtml).not.toContain(vi.permissions.rememberMcp);
  expect(deleteHtml).not.toContain('data-testid="permission-remember"');

  expect(permissionParams(mcpAsk, "allow_once", true)).toEqual({
    request_id: "req-mcp",
    approval_token: "tok-mcp",
    decision: "allow_once",
    remember: true,
  });
  expect(permissionParams(mcpAsk, "deny", true)).toEqual({
    request_id: "req-mcp",
    approval_token: "tok-mcp",
    decision: "deny",
  });
  expect(permissionParams(deleteAsk, "allow_once", true)).toEqual({
    request_id: "req-del",
    approval_token: "tok-mcp",
    decision: "allow_once",
  });
  expect(permissionParams(spawnAsk, "allow_once", true)).toEqual({
    request_id: "req-spawn",
    approval_token: "tok-mcp",
    decision: "allow_once",
  });

  const { host, call } = mockedHost(async () => ({}));
  await answerPermission(host, mcpAsk, "allow_once", true);
  await answerPermission(host, mcpAsk, "deny", true);
  expect(call.mock.calls).toEqual([
    ["permission/respond", { request_id: "req-mcp", approval_token: "tok-mcp", decision: "allow_once", remember: true }],
    ["permission/respond", { request_id: "req-mcp", approval_token: "tok-mcp", decision: "deny" }],
  ]);
});

test("hooks list groups by event, approval dialog renders scripts/warnings, approve sends shown hash and handles hook_changed", async () => {
  const workspaceHook: HookView = {
    hook_id: "h-ws-1",
    event: "PreToolUse",
    matcher: "Bash",
    command: "pwsh -File scripts/check.ps1 ../outside.ps1",
    source: "workspace",
    approved: false,
    approved_hash: "old-hash-111",
    hash: "current-hash-222",
    enabled: true,
    on_failure_block: true,
    scripts: [{ path: "scripts/check.ps1", content: "Write-Host 'hello'", sha256: "abc123def456" }],
    warnings: ["Đường dẫn ../outside.ps1 nằm ngoài workspace"],
  };
  const profileHook: HookView = {
    hook_id: "h-prof-1",
    event: "Stop",
    command: "echo done",
    source: "profile",
    approved: true,
    hash: "prof-hash",
    enabled: false,
    on_failure_block: false,
  };

  expect(hookApprovalStatus(workspaceHook)).toBe("changed");
  expect(hookApprovalStatus(profileHook)).toBe("profile");
  expect(groupHooksByEvent([profileHook, workspaceHook]).map((g) => g.event)).toEqual([
    "PreToolUse",
    "Stop",
  ]);

  const listMarkup = renderToStaticMarkup(
    <HooksListSection hooks={[profileHook, workspaceHook]} busyId={null} onToggle={() => {}} onReview={() => {}} />,
  );
  expect(listMarkup).toContain(vi.hooks.sources.workspace);
  expect(listMarkup).toContain(vi.hooks.sources.profile);
  expect(listMarkup).toContain(vi.hooks.approvalStates.changed);
  expect(listMarkup).toContain(vi.hooks.reviewButton);

  const dialogMarkup = renderToStaticMarkup(
    <HookApprovalDialog
      workspaceId="ws-1"
      hook={workspaceHook}
      onClose={() => {}}
      onReload={async () => [workspaceHook]}
    />,
  );
  expect(dialogMarkup).toContain("scripts/check.ps1");
  expect(dialogMarkup).toContain("Write-Host &#x27;hello&#x27;");
  expect(dialogMarkup).toContain("Đường dẫn ../outside.ps1 nằm ngoài workspace");
  expect(dialogMarkup).toContain("current-hash-222");
  expect(dialogMarkup).toContain("old-hash-111");

  const { host, call } = mockedHost(async (method) => {
    if (method === "hooks/approve") {
      throw new RpcCallError({
        code: -32026,
        message: "hook_changed",
        data: { code: "hook_changed", hook_id: "h-ws-1", current_hash: "new-hash-333" },
      });
    }
    return { hook_id: "h-ws-1", enabled: false };
  });

  const outcome = await approveHook(host, "ws-1", "h-ws-1", workspaceHook.hash);
  expect(call).toHaveBeenCalledWith("hooks/approve", {
    workspace_id: "ws-1",
    hook_id: "h-ws-1",
    approved_hash: "current-hash-222",
  });
  expect(outcome).toEqual({
    ok: false,
    kind: "hook_changed",
    currentHash: "new-hash-333",
    message: vi.hooks.hookChangedError,
  });

  const oversizedHost = mockedHost(async () => {
    throw new RpcCallError({ code: -32001, message: "invalid_params", data: { code: "invalid_params" } });
  });
  const oversized = await approveHook(oversizedHost.host, "ws-1", "h-ws-1", workspaceHook.hash);
  expect(oversized).toEqual({
    ok: false,
    kind: "invalid_params",
    message: vi.hooks.oversizedOrInvalidError,
  });

  await setHookEnabled(host, "ws-1", "h-ws-1", false);
  expect(call).toHaveBeenCalledWith("hooks/set_enabled", {
    workspace_id: "ws-1",
    hook_id: "h-ws-1",
    enabled: false,
  });

  // Profile-hook form: commandWindows/timeout_secs are kept, blanks dropped.
  expect(
    buildProfileHookDecl({
      event: "PreToolUse",
      type: "command",
      command: " pwsh -File check.ps1 ",
      matcher: " Bash ",
      commandWindows: " pwsh -File win.ps1 ",
      timeout_secs: 30,
      on_failure: "block",
    }),
  ).toEqual({
    event: "PreToolUse",
    type: "command",
    command: "pwsh -File check.ps1",
    matcher: "Bash",
    commandWindows: "pwsh -File win.ps1",
    timeout_secs: 30,
    on_failure: "block",
  });
  expect(
    buildProfileHookDecl({
      event: "Stop",
      type: "command",
      command: "echo done",
      matcher: " ",
      commandWindows: "",
      timeout_secs: 0,
    }),
  ).toEqual({ event: "Stop", type: "command", command: "echo done" });

  const existingProfile = [
    { event: "Stop", type: "command" as const, command: "echo old" },
    { event: "PreToolUse", type: "command" as const, command: "echo keep" },
  ];
  const replacement = { event: "Stop", type: "command" as const, command: "echo new" };
  expect(applyProfileHookEdit(existingProfile, 0, replacement)).toEqual([
    replacement,
    { event: "PreToolUse", type: "command" as const, command: "echo keep" },
  ]);
  expect(applyProfileHookEdit(existingProfile, null, replacement)).toEqual([
    ...existingProfile,
    replacement,
  ]);

  // HookRan in session store + compact timeline row
  const sessionStore = createSessionStore();
  sessionStore.getState().ingest("s1", 1, {
    type: "hook_ran",
    event: "PreToolUse",
    hook_id: "h-ws-1",
    tool: "run_command",
    outcome: "blocked",
    exit_code: 2,
    duration_ms: 15,
    summary: "Chặn lệnh nguy hiểm",
  });
  const hookRun = sessionStore.getState().sessions.s1?.hookRuns[0]?.update;
  expect(hookRun?.outcome).toBe("blocked");
  const rowHtml = renderToStaticMarkup(<HookRanRow hook={hookRun!} />);
  expect(rowHtml).toContain('data-testid="hook-ran-row"');
  expect(rowHtml).toContain("PreToolUse");
  expect(rowHtml).toContain(vi.chat.hookRan.outcomes.blocked);
  expect(rowHtml).toContain("Chặn lệnh nguy hiểm");
});

test("memory undo calls RPC with batch_id and MemoryCard renders source, new badge and evidence", async () => {
  const entry: MemoryEntry = {
    id: "m1",
    scope: "workspace",
    text: "Always run bun test before merge",
    evidence: "Hãy luôn chạy bun test trước khi merge",
    source: "extraction",
    is_new: true,
    created_ms: 1000,
    updated_ms: 1000,
  };
  const cardHtml = renderToStaticMarkup(
    <MemoryCard entry={entry} workspaceId="ws-1" onSaved={() => {}} onRequestDelete={() => {}} />,
  );
  expect(cardHtml).toContain(vi.memory.sources.extraction);
  expect(cardHtml).toContain(vi.memory.newBadge);
  expect(cardHtml).toContain("Hãy luôn chạy bun test trước khi merge");

  useHostStore.setState({ memoryRevision: 0, memoryBatches: {} });
  useHostStore.getState().applyMemoryUpdated(
    {
      type: "memory_updated",
      memory_id: "m1",
      scope: "workspace",
      action: "added",
      is_new: true,
      batch_id: "batch-42",
    },
    "ws-1",
  );
  expect(useHostStore.getState().memoryRevision).toBe(1);
  expect(useHostStore.getState().memoryBatches["workspace:ws-1"]?.batchId).toBe("batch-42");

  const { host, call } = mockedHost(async (method) => {
    if (method === "memory/undo") return { undone: true, conflicts: ["m2"] };
    if (method === "memory/update") return { entry };
    return {};
  });

  const undoResult = await undoMemoryBatch(host, {
    scope: "workspace",
    workspaceId: "ws-1",
    batchId: "batch-42",
  });
  expect(call).toHaveBeenCalledWith("memory/undo", {
    scope: "workspace",
    workspace_id: "ws-1",
    batch_id: "batch-42",
  });
  expect(formatUndoSummary(undoResult)).toBe(vi.memory.undoConflicts(["m2"]));

  await saveMemoryEntry(host, { scope: "user", memoryId: "m1", text: "Updated" });
  await deleteMemoryEntry(host, { scope: "workspace", workspaceId: "ws-1", memoryId: "m1" });
  expect(call.mock.calls.map(([method]) => method)).toEqual([
    "memory/undo",
    "memory/update",
    "memory/delete",
  ]);

  // Live/CRUD reloads pass mark_seen: false so badges are not consumed.
  const listHost = mockedHost(async () => ({ entries: [entry] }));
  await listMemories(listHost.host, "ws-1", false);
  await listMemories(listHost.host, "ws-1", true);
  expect(listHost.call.mock.calls).toEqual([
    ["memory/list", { workspace_id: "ws-1", mark_seen: false }],
    ["memory/list", { workspace_id: "ws-1", mark_seen: true }],
  ]);
});

test("workspace write revoke confirm calls workspace/revoke_write once and not_applicable hides actions", async () => {
  const grantedHtml = renderToStaticMarkup(
    <WorkspaceWriteControls
      workspaceId="ws-1"
      grant="granted"
      onOpenRevoke={() => {}}
      onOpenGrant={() => {}}
    />,
  );
  expect(grantedHtml).toContain(vi.workspaceWrite.states.granted);
  expect(grantedHtml).toContain(vi.workspaceWrite.revokeButton);
  expect(grantedHtml).not.toContain(vi.workspaceWrite.grantButton);

  const revokedHtml = renderToStaticMarkup(
    <WorkspaceWriteControls
      workspaceId="ws-1"
      grant="revoked"
      activeRuns={2}
      onOpenRevoke={() => {}}
      onOpenGrant={() => {}}
    />,
  );
  expect(revokedHtml).toContain(vi.workspaceWrite.states.revoked);
  expect(revokedHtml).toContain(vi.workspaceWrite.grantButton);
  expect(revokedHtml).toContain(vi.workspaceWrite.activeRunsNotice(2));

  const naHtml = renderToStaticMarkup(
    <WorkspaceWriteControls
      workspaceId="ws-1"
      grant="not_applicable"
      onOpenRevoke={() => {}}
      onOpenGrant={() => {}}
    />,
  );
  expect(naHtml).toContain(vi.workspaceWrite.states.not_applicable);
  expect(naHtml).not.toContain(vi.workspaceWrite.revokeButton);
  expect(naHtml).not.toContain(vi.workspaceWrite.grantButton);

  const dialogHtml = renderToStaticMarkup(
    <RevokeWriteDialog workspaceId="ws-1" onClose={() => {}} onRevoked={() => {}} />,
  );
  expect(dialogHtml).toContain(vi.workspaceWrite.revokeBody);
  expect(dialogHtml).toContain(vi.workspaceWrite.confirmRevoke);

  const { host, call } = mockedHost(async (method) =>
    method === "workspace/revoke_write" ? { workspace_id: "ws-1", active_runs: 1 } : {},
  );
  const pending = { current: false };
  const firstRevoke = revokeWorkspaceWrite(host, "ws-1", pending);
  expect(await revokeWorkspaceWrite(host, "ws-1", pending)).toBeUndefined();
  const revokeResult = await firstRevoke;
  expect(revokeResult).toEqual({ workspace_id: "ws-1", active_runs: 1 });
  await grantWorkspaceWrite(host, "ws-1");
  expect(call.mock.calls).toEqual([
    ["workspace/revoke_write", { workspace_id: "ws-1" }],
    ["workspace/grant_write", { workspace_id: "ws-1" }],
  ]);

  useWorkspaceStore.setState({
    workspaces: {
      "ws-1": {
        workspaceId: "ws-1",
        name: "demo",
        root: "D:\\demo",
        storageMode: "app_data",
        writeGrant: "granted",
        locked: false,
        tree: {},
        treeLoading: {},
        treeError: {},
        expanded: {},
        sessions: [],
        sessionsLoading: false,
        nextSeq: 1,
        revision: 0,
      },
    },
    recent: [],
  });
  useWorkspaceStore.getState().setWriteGrant("ws-1", "revoked");
  expect(useWorkspaceStore.getState().workspaces["ws-1"]?.writeGrant).toBe("revoked");
});

test("external-agent warning renders without the error style or [lỗi] prefix", () => {
  const parsed = parseExternalWarning("[cảnh báo] Reconnecting... 1/5");
  expect(parsed).toEqual({ body: "Reconnecting... 1/5", long: false });
  const html = renderToStaticMarkup(<ExternalWarningRow text={parsed!.body} long={parsed!.long} />);
  expect(html).toContain("external-warning");
  expect(html).toContain(vi.chat.warningPrefix);
  expect(html).toContain("Reconnecting... 1/5");
  expect(html).not.toContain("error-card");
  expect(html).not.toContain("error-text");
  expect(html).not.toContain("[lỗi]");
});

test("StatusBar renders MCP and LSP segments when active, hides when empty, and shows missing LSP install dialog", async () => {
  useHostStore.setState({
    phase: "ready",
    mode: "mock",
    mcpServers: [],
    mcpStatuses: {},
    lspStatuses: {},
    lastLspByWorkspace: {},
    lspInstalling: {},
    lspDismissed: {},
    lspPromptError: {},
  });

  const emptyHtml = renderToStaticMarkup(
    <StatusBarView
      workspaceId="ws-1"
      phase="ready"
      mode="mock"
      locked={false}
      modelLabel={vi.status.noModel}
      modelTitle={vi.status.noModel}
      usagePercent={null}
      warningCount={0}
      exceeded={false}
      compacting={false}
      mcpSummary={null}
      activeLsp={undefined}
      lspIsInstalling={false}
      pendingLsp={undefined}
      onOpenSettingsSection={() => {}}
      onDismissLsp={() => {}}
    />,
  );
  expect(emptyHtml).not.toContain('data-testid="status-mcp"');
  expect(emptyHtml).not.toContain('data-testid="status-lsp"');
  expect(emptyHtml).not.toContain('data-testid="lsp-install-dialog"');

  expect(mcpSummaryStatus([], {})).toBeNull();

  // All enabled servers stopped (startup/logout): neutral, not "ready".
  const stoppedSummary = mcpSummaryStatus(
    [
      {
        id: "idle",
        enabled: true,
        state: "stopped",
        tool_count: 0,
        read_only_tools: 0,
        ask_tools: 0,
        transport: { type: "stdio", command: "node" },
      },
    ],
    {},
  );
  expect(stoppedSummary).toEqual({ state: "stopped", label: vi.mcp.statusSummary.stopped });
  const stoppedHtml = renderToStaticMarkup(
    <StatusBarView
      workspaceId="ws-1"
      phase="ready"
      mode="mock"
      locked={false}
      modelLabel={vi.status.noModel}
      modelTitle={vi.status.noModel}
      usagePercent={null}
      warningCount={0}
      exceeded={false}
      compacting={false}
      mcpSummary={stoppedSummary}
      activeLsp={undefined}
      lspIsInstalling={false}
      pendingLsp={undefined}
      onOpenSettingsSection={() => {}}
      onDismissLsp={() => {}}
    />,
  );
  expect(stoppedHtml).toContain('data-testid="status-mcp" data-state="stopped"');
  expect(stoppedHtml).toContain(vi.mcp.statusSummary.stopped);

  useHostStore.getState().setMcpServers([
    {
      id: "github",
      enabled: true,
      state: "ready",
      tool_count: 3,
      read_only_tools: 2,
      ask_tools: 1,
      transport: { type: "http", url: "https://api.example.com" },
    },
  ]);
  useHostStore.getState().applyLspStatus({
    workspace_id: "ws-1",
    language: "typescript",
    state: "missing",
  });

  const hostState = useHostStore.getState();
  const mcpSummary = mcpSummaryStatus(hostState.mcpServers, hostState.mcpStatuses);
  const activeLsp = latestLspForWorkspace(hostState.lspStatuses, hostState.lastLspByWorkspace, "ws-1");
  const pendingLsp = pendingMissingLsp(hostState.lspStatuses, hostState.lspDismissed, "ws-1");

  const activeHtml = renderToStaticMarkup(
    <StatusBarView
      workspaceId="ws-1"
      phase="ready"
      mode="mock"
      locked={false}
      modelLabel={vi.status.noModel}
      modelTitle={vi.status.noModel}
      usagePercent={null}
      warningCount={0}
      exceeded={false}
      compacting={false}
      mcpSummary={mcpSummary}
      activeLsp={activeLsp}
      lspIsInstalling={false}
      pendingLsp={pendingLsp}
      onOpenSettingsSection={() => {}}
      onDismissLsp={() => {}}
    />,
  );
  expect(activeHtml).toContain('data-testid="status-mcp"');
  expect(activeHtml).toContain(vi.mcp.statusSummary.ready(1));
  expect(activeHtml).toContain('data-testid="status-lsp"');
  expect(activeHtml).toContain("LSP TS: thiếu server");
  expect(activeHtml).toContain('data-testid="lsp-install-dialog"');
  expect(activeHtml).toContain("typescript-language-server (5.1.3)");

  const dialogHtml = renderToStaticMarkup(
    <LspInstallDialogView language="python" installing={false} onInstall={() => {}} onClose={() => {}} />,
  );
  expect(dialogHtml).toContain("pyright (1.1.403)");
  expect(dialogHtml).toContain(vi.lsp.installButton);
  expect(dialogHtml).toContain(vi.lsp.laterButton);

  const { host, call } = mockedHost(async () => ({
    language: "typescript" as const,
    path: "lsp/typescript-language-server/5.1.3/cli.mjs",
    version: "5.1.3",
    downloaded: true,
    artifacts: [],
  }));
  await installLspServer(host, "typescript");
  expect(call).toHaveBeenCalledWith("lsp/install", { language: "typescript" });
});

test("cài đặt quyền host giữ nguyên các trường phán xét chưa sửa", () => {
  const current = { ...DEFAULT_HOST_SETTINGS, safety_judge: { load_timeout_ms: 12345, enabled: true } };
  const next = buildGeneralSettingsUpdate(current, {
    host_permission_mode: "ask", safety_judge: { block_threshold: "0.15", deadline_ms: 700, enabled: false },
  }, "");
  expect(next.host_permission_mode).toBe("ask");
  expect(next.safety_judge).toEqual({
    load_timeout_ms: 12345, enabled: false, block_threshold: "0.15", deadline_ms: 700,
  });
});

test("general settings save preserves fields owned by other panels", () => {
  const current = {
    ...DEFAULT_HOST_SETTINGS,
    default_model: { provider_id: "p1", model_id: "m1" },
    mcp_servers: [
      {
        id: "github",
        enabled: true,
        transport: { type: "http" as const, url: "https://api.example.com/mcp" },
      },
    ],
    skills: { states: [{ name: "old-skill", source: "profile" as const, enabled: false }] },
    hooks: { profile_hooks: [{ event: "Stop", type: "command" as const, command: "echo hi" }] },
    lsp: { enabled: false },
    auto_model: { deadline_ms: 1000, tiers: { light: [], standard: [], strong: [] } },
    routing: {
      breaker: { cooldown_s: 60, failures: 3, window_s: 300 },
      fallback_chain: [],
      free_first: false,
    },
  };
  // Stale draft from before those panels saved: none of their fields present.
  const draft = { max_steps: 42, command_timeout_s: 90 };
  const next = buildGeneralSettingsUpdate(current, draft, "layout-json");
  expect(next.max_steps).toBe(42);
  expect(next.command_timeout_s).toBe(90);
  expect(next.ui_layout).toBe("layout-json");
  expect(next.default_model).toEqual(current.default_model);
  expect(next.mcp_servers).toEqual(current.mcp_servers);
  expect(next.skills).toEqual(current.skills);
  expect(next.hooks).toEqual(current.hooks);
  expect(next.lsp).toEqual(current.lsp);
  expect(next.auto_model).toEqual(current.auto_model);
  expect(next.routing).toEqual(current.routing);
});

test("general settings preserve ACP fields and overlay only edited values on the latest entries", () => {
  const original = {
    id: "registry-one", source: "registry" as const, install_method: "npx" as const,
    name: "Agent", command: "pkg@1.0.0", args: [" arg with spaces "], resolved_command: "tools/npx.cmd",
    env: [{ name: "EXAMPLE_TOKEN", credential: "test-ref" }],
    declaration_pin: { hash: "old-hash", resolved_command: "tools/npx.cmd", args: [], package_version: "1.0.0" },
    future_field: { values: [1, 2] },
  };
  const removed = { name: "Removed", command: "old-tool", args: [] };
  const addedByHost = { name: "Host-added", command: "other-tool", args: [" keep "] };
  const latest = {
    ...original, command: "pkg@2.0.0", env: [{ name: "EXAMPLE_TOKEN", credential: "latest-ref" }],
    declaration_pin: { ...original.declaration_pin, hash: "new-hash", package_version: "2.0.0" },
    future_field: { values: [3] },
  };
  const current = { ...DEFAULT_HOST_SETTINGS, acp_agents: [latest, removed, addedByHost] };
  expect(buildGeneralSettingsUpdate(current, { max_steps: 42 }, "").acp_agents).toEqual(current.acp_agents);
  const next = buildGeneralSettingsUpdate(current, {
    acp_agents: {
      original: [original, removed],
      rows: [
        { original, entry: { ...original, name: " Edited " } },
        { entry: { name: " Added ", command: " new-tool ", args: [" arg ", " "] } },
      ],
    },
  }, "");
  expect(next.acp_agents).toEqual([
    { ...latest, name: "Edited" },
    addedByHost,
    { name: "Added", command: "new-tool", args: ["arg"] },
  ]);
});

test("every new control has Vietnamese aria labels and keyboard activation", () => {
  const click = mock(() => {});
  const preventDefault = mock(() => {});
  for (const key of ["Tab", " ", "Enter"]) {
    activateOnEnter({
      key,
      preventDefault,
      currentTarget: { click },
    } as unknown as KeyboardEvent<HTMLInputElement>);
  }
  expect(click).toHaveBeenCalledTimes(1);
  expect(preventDefault).toHaveBeenCalledTimes(1);

  // Arrow keys move by one (with wrap); handlers focus the newly selected tab.
  expect(arrowTabIndex("ArrowRight", 0, 6)).toBe(1);
  expect(arrowTabIndex("ArrowRight", 5, 6)).toBe(0);
  expect(arrowTabIndex("ArrowLeft", 0, 6)).toBe(5);
  expect(arrowTabIndex("ArrowLeft", 1, 2)).toBe(0);
  expect(arrowTabIndex("Tab", 0, 6)).toBeNull();
  expect(arrowTabIndex("Enter", 0, 6)).toBeNull();

  const skill: SkillSummary = {
    name: "alpha",
    description: "Alpha skill",
    source: "profile",
    path: "skills/alpha",
    enabled: true,
    shadowed: false,
  };
  const skillHtml = renderToStaticMarkup(
    <SkillsListSection skills={[skill]} busyKey={null} onToggle={() => {}} onEdit={() => {}} onRemove={() => {}} />,
  );
  expect(skillHtml).toContain(`aria-label="${vi.skills.toggleLabel("alpha", vi.skills.sources.profile)}"`);
  expect(skillHtml).toContain(`aria-label="${vi.skills.editButtonLabel("alpha")}"`);
  expect(skillHtml).toContain(`aria-label="${vi.skills.removeButtonLabel("alpha")}"`);

  const mcp: McpServerView = {
    id: "srv",
    enabled: true,
    state: "needs_auth",
    tool_count: 1,
    read_only_tools: 1,
    ask_tools: 0,
    transport: { type: "http", url: "https://example.com/mcp" },
  };
  const mcpHtml = renderToStaticMarkup(
    <McpServerCard
      server={mcp}
      busy={false}
      onToggle={() => {}}
      onEdit={() => {}}
      onRestart={() => {}}
      onLogin={() => {}}
      onLogout={() => {}}
      onRemove={() => {}}
    />,
  );
  expect(mcpHtml).toContain(`aria-label="${vi.mcp.toggleLabel("srv")}"`);
  expect(mcpHtml).toContain(`aria-label="${vi.mcp.loginLabel("srv")}"`);
  expect(mcpHtml).toContain(`aria-label="${vi.mcp.restartLabel("srv")}"`);
  expect(mcpHtml).toContain(`aria-label="${vi.mcp.editLabel("srv")}"`);
  expect(mcpHtml).toContain(`aria-label="${vi.mcp.removeLabel("srv")}"`);

  useUiStore.getState().openSettingsSection("mcp");
  expect(useUiStore.getState().settingsSection).toBe("mcp");

  const memEntry: MemoryEntry = {
    id: "m-key",
    scope: "user",
    text: "Key memory",
    source: "user",
    is_new: false,
    created_ms: 1,
    updated_ms: 1,
  };
  const memHtml = renderToStaticMarkup(
    <MemoryCard entry={memEntry} workspaceId="ws-1" onSaved={() => {}} onRequestDelete={() => {}} />,
  );
  expect(memHtml).toContain(`aria-label="${vi.memory.editButtonLabel("Key memory")}"`);
  expect(memHtml).toContain(`aria-label="${vi.memory.deleteButtonLabel("Key memory")}"`);
  const memDialogHtml = renderToStaticMarkup(
    <MemoryDeleteDialog entry={memEntry} workspaceId="ws-1" onClose={() => {}} onDeleted={() => {}} />,
  );
  expect(memDialogHtml).toContain("<dialog");
  expect(memDialogHtml).toContain("aria-labelledby=");

  const hook: HookView = {
    hook_id: "h-key",
    event: "Stop",
    command: "echo hi",
    source: "workspace",
    approved: false,
    hash: "abc",
    enabled: true,
    on_failure_block: false,
  };
  const hookHtml = renderToStaticMarkup(
    <HooksListSection hooks={[hook]} busyId={null} onToggle={() => {}} onReview={() => {}} />,
  );
  expect(hookHtml).toContain(`aria-label="${vi.hooks.toggleLabel("h-key", "Stop")}"`);
  expect(hookHtml).toContain(`aria-label="${vi.hooks.reviewButtonLabel("Stop")}"`);

  const modalHtml = renderToStaticMarkup(
    <ModalDialog title="Hộp thoại thử" onClose={() => {}}>
      <button type="button">{vi.common.close}</button>
    </ModalDialog>,
  );
  expect(modalHtml).toContain("<dialog");
  expect(modalHtml).toContain("aria-labelledby=");
  expect(modalHtml).toContain("Hộp thoại thử");

  // Settings section tabs.
  useUiStore.getState().setSettingsSection("general");
  const settingsHtml = renderToStaticMarkup(<SettingsView workspaceId="ws-1" />);
  expect(settingsHtml).toContain('role="tablist"');
  expect(settingsHtml).toContain(`aria-label="${vi.settings.sectionNavLabel}"`);
  for (const section of ["general", "skills", "mcp", "hooks", "memory", "lsp"] as const) {
    expect(settingsHtml).toContain(`data-testid="settings-section-${section}"`);
    expect(settingsHtml).toContain(vi.settings.sections[section]);
  }
  expect(settingsHtml).toContain('data-testid="settings-section-general"');
  expect(settingsHtml).toMatch(/aria-selected="true"[^>]*data-testid="settings-section-general"/);
  expect(settingsHtml).toMatch(/aria-selected="false"[^>]*data-testid="settings-section-skills"/);

  // Memory scope tabs and add form.
  const memoryPanelHtml = renderToStaticMarkup(<MemoryPanel workspaceId="ws-1" />);
  expect(memoryPanelHtml).toContain('role="tablist"');
  expect(memoryPanelHtml).toContain('data-testid="memory-scope-workspace"');
  expect(memoryPanelHtml).toContain('data-testid="memory-scope-user"');
  expect(memoryPanelHtml).toContain(vi.memory.scopes.workspace);
  expect(memoryPanelHtml).toContain(vi.memory.scopes.user);
  expect(memoryPanelHtml).toMatch(/aria-selected="true"[^>]*data-testid="memory-scope-workspace"/);
  expect(memoryPanelHtml).toMatch(/aria-selected="false"[^>]*data-testid="memory-scope-user"/);
  expect(memoryPanelHtml).toContain(`aria-label="${vi.memory.addLabel}"`);

  // MCP form controls (stdio and http), including secret-row labels.
  const stdioFormHtml = renderToStaticMarkup(
    <McpServerForm
      draft={{
        ...blankMcpDraft(),
        id: "local",
        secretRows: [{ name: "", value: "" }],
      }}
      editing={false}
      busy={false}
      onChange={() => {}}
      onSubmit={() => {}}
      onCancel={() => {}}
    />,
  );
  expect(stdioFormHtml).toContain(vi.mcp.idLabel);
  expect(stdioFormHtml).toContain(vi.mcp.transportLabel);
  expect(stdioFormHtml).toContain(vi.mcp.commandLabel);
  expect(stdioFormHtml).toContain(vi.mcp.argsLabel);
  expect(stdioFormHtml).toContain(vi.mcp.enabledLabel);
  expect(stdioFormHtml).toContain(`aria-label="${vi.mcp.secretKeyPlaceholder}"`);
  expect(stdioFormHtml).toContain(`aria-label="${vi.mcp.secretValuePlaceholder}"`);
  expect(stdioFormHtml).not.toContain(vi.mcp.urlLabel);

  const httpFormHtml = renderToStaticMarkup(
    <McpServerForm
      draft={{ ...blankMcpDraft(), id: "remote", transportType: "http", url: "https://example.com" }}
      editing={false}
      busy={false}
      onChange={() => {}}
      onSubmit={() => {}}
      onCancel={() => {}}
    />,
  );
  expect(httpFormHtml).toContain(vi.mcp.urlLabel);
  expect(httpFormHtml).not.toContain(`<span>${vi.mcp.commandLabel}</span>`);

  // Ready HTTP server card exposes logout activation.
  const readyMcpHtml = renderToStaticMarkup(
    <McpServerCard
      server={{ ...mcp, state: "ready" }}
      busy={false}
      onToggle={() => {}}
      onEdit={() => {}}
      onRestart={() => {}}
      onLogin={() => {}}
      onLogout={() => {}}
      onRemove={() => {}}
    />,
  );
  expect(readyMcpHtml).toContain(vi.mcp.logout);

  // LSP settings: install buttons and toggles.
  const lspPanelHtml = renderToStaticMarkup(<LspSettingsPanel workspaceId="ws-1" />);
  expect(lspPanelHtml).toContain(vi.lsp.enabledSetting);
  expect(lspPanelHtml).toContain(vi.lsp.diagnosticsSetting);
  expect(lspPanelHtml).toContain(vi.lsp.installButton);

  // Workspace-write dialogs.
  const grantDialogHtml = renderToStaticMarkup(
    <GrantWriteDialog workspaceId="ws-1" onClose={() => {}} onGranted={() => {}} />,
  );
  expect(grantDialogHtml).toContain('data-testid="grant-write-dialog"');
  expect(grantDialogHtml).toContain(vi.workspaceWrite.grantBody);
  expect(grantDialogHtml).toContain('data-testid="confirm-grant-write"');
  const writeControlsHtml = renderToStaticMarkup(
    <WorkspaceWriteControls
      workspaceId="ws-1"
      grant="revoked"
      onOpenRevoke={() => {}}
      onOpenGrant={() => {}}
    />,
  );
  expect(writeControlsHtml).toContain('data-testid="grant-write-button"');
  expect(writeControlsHtml).toContain(vi.workspaceWrite.grantButton);
});
