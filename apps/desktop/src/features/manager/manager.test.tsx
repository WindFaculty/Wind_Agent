import { expect, mock, test } from "bun:test";
import type { KeyboardEvent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ActivityBarView } from "../../app/ActivityBar";
import type { ApprovalEntry, HostSettings, RunState, RunSummary, Schedule, SessionItem } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type Method, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { createMockHost } from "../../ipc/mock";
import { createManagerStore } from "../../state/managerStore";
import { reviewChangeSet } from "../../state/reviewStore";
import { DEFAULT_HOST_SETTINGS, useSettingsStore } from "../../state/settingsStore";
import { focusModal, requestModalClose } from "../extensions/ModalDialog";
import { confirmCheckpointRestore } from "../planning/checkpointActions";
import { activateOnEnter } from "../planning/RadioGroup";
import { AcpChoice } from "./AcpPicker";
import { BackgroundFields, prepareBackgroundLimits, saveBackgroundSettings } from "./BackgroundSettingsPanel";
import { changeRun, changeSchedule, makeScheduleDraft, prepareSchedule, saveSchedule } from "./managerActions";
import { focusManagerRow } from "./managerQuery";
import { ApprovalRow, RemoveScheduleDialog, RunList, SummaryStrip } from "./ManagerView";
import { LeftoverWorktrees, RunActionButtons, loadRunSession, sessionSummary } from "./RunDetails";
import { ScheduleFields, ScheduleWarning } from "./ScheduleEditor";

const strings = vi.manager;
const noop = () => {};
const run: RunSummary = {
  id: "run-1", schedule_id: "schedule-1", workspace_id: "workspace-1",
  due_at_ms: 1_800_000_000_000, state: "queued", attempt: 1, catch_up: false,
  merge_state: "none", spent_usd: "0.013", tokens_used: 900, turns_used: 5,
};
const approval: ApprovalEntry = {
  run_id: run.id, schedule_id: run.schedule_id, action_key: "stored-action-key",
  category: "delete", reason: "Cần xem xét", details: "tmp/old.txt", since_at_ms: run.due_at_ms,
};
const schedule: Schedule = {
  id: run.schedule_id, workspace_id: run.workspace_id, name: "Kiểm tra tài liệu",
  prompt: "Tóm tắt tài liệu", enabled: true, paused: false,
  trigger: { type: "every", every_seconds: 60 },
};

function mockedHost(handle: (method: Method, params: MethodTypes[Method]["params"]) => unknown) {
  const call = mock(async (method: Method, params: MethodTypes[Method]["params"]) => handle(method, params));
  const host: HostClient = { mode: "mock", call: call as HostClient["call"], subscribe: () => noop, pickFolder: async () => null };
  return { call, host };
}

test("manager list renders all seven run states with accessible row names and merge conflict text", () => {
  const states = Object.keys(strings.states) as RunState[];
  const markup = renderToStaticMarkup(<RunList
    runs={states.map((state) => ({ ...run, id: state, state, merge_state: state === "done" ? "conflict" : "none" }))}
    scheduleName={() => schedule.name} workspaceName={() => "Tài liệu"} onOpen={noop} />);
  for (const state of states) {
    expect(markup).toContain(strings.openRun(schedule.name, strings.states[state], state));
    expect(markup).toContain(`>${strings.states[state]}</span>`);
  }
  expect(markup.match(/data-manager-row/g)).toHaveLength(7);
  expect(markup).toContain(strings.merge.conflict);
  expect(markup).toContain("0.013 USD");
});

test("manager summary and activity badge announce pending count and hide the badge at zero", () => {
  const activityBar = (pendingCount: number) => renderToStaticMarkup(
    <ActivityBarView activity="manager" sideVisible hasWorkspace={false} reviewCount={0} pendingCount={pendingCount} onSelect={noop} />,
  );
  expect(activityBar(2)).toContain(strings.badge(2));
  expect(activityBar(0)).not.toContain("activity-badge");
  expect(activityBar(0)).toContain(`aria-label="${strings.title}"`);
  const strip = renderToStaticMarkup(<SummaryStrip summary={{ counts_by_state: { needs_approval: 2 } }} error={false} retry={noop} />);
  expect(strip).toContain('aria-live="polite"');
  expect(strip).toContain(`<dt>${strings.states.needs_approval}</dt><dd>2</dd>`);
});

test("approval sends the stored action_key once even across repeated activation", async () => {
  let resolve!: (value: unknown) => void;
  const { host, call } = mockedHost(() => new Promise((done) => { resolve = done; }));
  const store = createManagerStore().getState();
  const first = store.decide(host, approval, "allow");
  expect(await store.decide(host, approval, "allow")).toBeUndefined();
  resolve({ run_id: run.id, state: "queued" });
  expect(await first).toEqual({ run_id: run.id, state: "queued" });
  expect(await store.decide(host, approval, "allow")).toBeUndefined();
  expect(call.mock.calls).toEqual([["approvals/decide", {
    run_id: run.id, action_key: approval.action_key, decision: "allow",
  }]]);
});

test("denial sends deny and preserves the accessible pending-action context", async () => {
  const { host, call } = mockedHost(() => ({ run_id: run.id, state: "cancelled" }));
  const result = await createManagerStore().getState().decide(host, approval, "deny");
  expect(result?.state).toBe("cancelled");
  expect(call.mock.calls).toEqual([["approvals/decide", {
    run_id: run.id, action_key: approval.action_key, decision: "deny",
  }]]);
  const markup = renderToStaticMarkup(<ApprovalRow approval={approval} title={schedule.name}
    disabled={false} onOpen={noop} onDecide={noop} />);
  for (const label of [strings.allow, strings.deny, strings.viewRun, strings.allowHint, strings.denyHint, approval.details]) {
    expect(markup).toContain(label);
  }
});

test("schedule editor rejects short intervals, invalid cron, timezone and caps before saving", async () => {
  const { host, call } = mockedHost(() => ({ schedule }));
  const draft = makeScheduleDraft(schedule);
  const result = await saveSchedule(host, { ...draft, every: "59", per_run_max_tokens: "0" }, true);
  expect(result.errors).toEqual({ every: strings.intervalMinimum, per_run_max_tokens: strings.invalidCap });
  expect(call).not.toHaveBeenCalled();
  expect(prepareSchedule({ ...draft, triggerType: "cron", cron: "* * * * * *", timezone: "+07:00" }, true).errors)
    .toEqual({ cron: strings.invalidCron, timezone: strings.invalidTimezone });
  expect(prepareSchedule({ ...draft, triggerType: "cron", cron: "62 9 * * MON" }, true).errors.cron)
    .toBe(strings.invalidCron);
  expect(prepareSchedule({ ...draft, isolation: "shared" }, false).errors.isolation).toBe(strings.sharedUnavailable);
  expect(prepareSchedule({ ...draft, triggerType: "at", at: "2026-12-12T10:30" }, true).params?.schedule.trigger)
    .toEqual({ type: "at", at_ms: Date.parse("2026-12-12T10:30") });
});

test("schedule upsert sends the editor fields, then shows only the warning returned by the host", async () => {
  const typed: Schedule = {
    id: schedule.id, workspace_id: schedule.workspace_id, name: schedule.name, prompt: schedule.prompt,
    enabled: false, paused: true, trigger: { type: "cron", expr: "0 9 * JAN MON-FRI", timezone: "Asia/Ho_Chi_Minh" },
    model_ref: { provider_id: "local", model_id: "qwen" },
    mode: "spec", isolation: "shared", delegate_agents: ["opencode"], mcp_servers: ["docs"],
    per_run_max_turns: 3, per_run_max_tokens: 10_000, per_run_timeout_secs: 240,
  };
  const saved = { ...typed, warnings: ["host-warning"] };
  const { host, call } = mockedHost(() => ({ schedule: saved }));
  const result = await saveSchedule(host, makeScheduleDraft(typed), true);
  expect(call.mock.calls).toEqual([["schedule/upsert", { schedule: typed }]]);
  expect(renderToStaticMarkup(<ScheduleWarning warnings={result.schedule?.warnings} />)).toContain(strings.secretWarning);
  expect(renderToStaticMarkup(<ScheduleWarning warnings={[]} />)).toBe("");
  const markup = renderToStaticMarkup(<ScheduleFields draft={makeScheduleDraft(typed)} setDraft={noop}
    models={[]} workspaces={[]} defaults={{ per_run_max_turns: 60 }} shared={false} warnings={saved.warnings}
    errors={{ timezone: strings.invalidTimezone }} />);
  for (const label of [strings.name, strings.workspace, strings.prompt, strings.model, strings.mode, strings.isolation,
    strings.trigger, strings.timezone, strings.cron, ...Object.values(strings.capLabels)]) {
    expect(markup).toContain(label);
  }
  expect(markup).toMatch(/aria-invalid="true"[^>]*aria-describedby=/);
  expect(markup).toMatch(/<input(?=[^>]*value="shared")(?=[^>]*disabled="")[^>]*>/);
});

test("unprobed agy is disabled with a reason and acp_not_probed maps to delegation", async () => {
  const markup = renderToStaticMarkup(<AcpChoice
    agent={{ id: "agy", name: "agy", source: "preset", command: "agy", probed: false, enabled: false }}
    selected={false} probing={false} onProbe={noop} onToggle={noop} />);
  expect(markup).toMatch(/<input type="checkbox" disabled=""/);
  expect(markup).toContain(strings.acpUnprobed);
  expect(markup).toContain(`aria-label="${strings.probeLabel("agy")}"`);
  const { host } = mockedHost(() => {
    throw new RpcCallError({ code: -32029, message: "acp_not_probed", data: { code: "acp_not_probed", agent_id: "agy" } });
  });
  const result = await saveSchedule(host, { ...makeScheduleDraft(schedule), delegate_agents: ["agy"] }, true);
  expect(result.errors).toEqual({ delegate_agents: strings.acpNotProbed("agy") });
});

test("reachable ACP probes still explain why unattended delegation is unavailable", () => {
  const markup = renderToStaticMarkup(<AcpChoice
    agent={{ id: "float", name: "Floating", source: "registry", command: "pkg@latest", probed: true, enabled: true }}
    result={{ agent_id: "float", reachable: true, capabilities: [], error: "Exact package version required" }}
    selected={false} probing={false} onProbe={noop} onToggle={noop} />);
  expect(markup).toContain("Exact package version required");
  expect(markup).toContain(strings.acpDisabled);
  expect(markup).toMatch(/<input type="checkbox" disabled=""/);
  expect(markup).not.toContain(strings.acpUnavailable);
});

test("ACP picker displays a saved pin and requires reconfirmation when its resolved path changes", () => {
  const render = (resolved_command?: string) => renderToStaticMarkup(<AcpChoice
    agent={{ id: "agent", name: "Agent", source: "user", command: "agent", resolved_command, probed: true, enabled: true }}
    pin={{ resolved_command: "old/agent.exe", args: ["acp"], hash: "fixture" }}
    selected={false} probing={false} onProbe={noop} onToggle={noop} />);
  const changed = render("new/agent.exe");
  expect(changed).toContain(strings.acpPinChanged);
  expect(changed).toContain("old/agent.exe");
  expect(changed).toContain("new/agent.exe");
  expect(changed).toMatch(/<input type="checkbox" disabled=""/);
  for (const current of ["old/agent.exe", undefined]) {
    expect(render(current)).toContain(strings.acpPinRecorded);
    expect(render(current)).not.toContain(strings.acpPinChanged);
  }
});

test("schedule conflicts and missing schedules refresh manager data before propagating the error", async () => {
  for (const [action, data] of [
    ["run", { code: "run_state_conflict", run_id: run.id, state: "queued" }],
    ["remove", { code: "not_found" }],
    ["pause", { code: "not_found" }],
  ] as const) {
    const error = new RpcCallError({ code: -32010, message: data.code, data });
    const { host } = mockedHost(() => { throw error; });
    const refresh = mock(noop);
    await expect(changeSchedule(host, { id: run.schedule_id, paused: false }, action, refresh)).rejects.toBe(error);
    expect(refresh).toHaveBeenCalledTimes(1);
  }
});

test("host cron rejection is shown on both expression and explicitly supplied timezone", async () => {
  const { host } = mockedHost(() => {
    throw new RpcCallError({ code: -32602, message: "invalid params", data: { code: "invalid_params" } });
  });
  const draft = { ...makeScheduleDraft(schedule), triggerType: "cron" as const, cron: "0 9 * * *", timezone: "Asia/Ho_Chi_Minh" };
  expect((await saveSchedule(host, draft, true)).errors).toEqual({
    cron: strings.invalidCronSchedule, timezone: strings.invalidCronSchedule,
  });
  expect((await saveSchedule(host, { ...draft, timezone: "" }, true)).errors).toEqual({ cron: strings.invalidSchedule });
});

test("run detail gates retry and cancel, reviews the exact ChangeSet, and rewinds the attempt checkpoint", async () => {
  const { host, call } = mockedHost((method) => method === "changeset/review"
    ? { changesets: [], conflicts: [], reverted: [] }
    : {});
  expect(changeRun(host, { ...run, state: "needs_approval" }, "retry")).toBeUndefined();
  await changeRun(host, { ...run, state: "failed" }, "retry");
  await changeRun(host, { ...run, state: "running" }, "cancel");
  await reviewChangeSet(host, run.workspace_id, "result-changes", "keep");
  await confirmCheckpointRestore(host, { current: false }, run.workspace_id, "session-run", "checkpoint-start", "files", ["src/main.ts"]);
  expect(call.mock.calls).toEqual([
    ["run/retry", { run_id: run.id }],
    ["run/cancel", { run_id: run.id }],
    ["changeset/review", { changeset_id: "result-changes", scope: "all", targets: [], action: "keep" }],
    ["changeset/get", { changeset_id: "result-changes" }],
    ["checkpoint/restore", { workspace_id: run.workspace_id, session_id: "session-run",
      checkpoint_id: "checkpoint-start", scope: "files", files: ["src/main.ts"] }],
  ]);
  const markup = renderToStaticMarkup(<RunActionButtons state="needs_approval" busy={false} onAction={noop} />);
  expect(markup).toContain(strings.retryHint);
  expect(markup).toContain(strings.cancelRun);
});

test("run details use the stored summary item and list only leftover worktrees", () => {
  expect(sessionSummary([
    { seq: 1, update: { type: "agent_message_chunk", item_id: "older", text: "older" } },
    { seq: 2, update: { type: "agent_message_chunk", item_id: "summary", text: "Đã sửa " } },
    { seq: 3, update: { type: "agent_message_chunk", item_id: "summary", text: "tài liệu." } },
  ], "summary")).toBe("Đã sửa tài liệu.");
  const markup = renderToStaticMarkup(<LeftoverWorktrees scheduleLabel={schedule.name} onReview={noop} worktrees={[
    { worktree_id: "left", path: "worktrees/left", base_head_sha: "a32fe", state: "leftover", created_at_ms: 0 },
    { worktree_id: "gone", path: "worktrees/gone", base_head_sha: "b76cf", state: "discarded", created_at_ms: 0 },
  ]} />);
  expect(markup).toContain("worktrees/left");
  expect(markup).toContain(strings.noLinkedRun);
  expect(markup).not.toContain("worktrees/gone");
});

test("run details page back past 500 items for skipped hooks and assemble summary chunks in order", async () => {
  const items: SessionItem[] = Array.from({ length: 502 }, (_, index) => ({
    seq: index + 1,
    update: { type: "agent_message_chunk", item_id: "other", text: "noise" },
  }));
  const skipped = { seq: 1, update: {
    type: "hook_ran", outcome: "skipped_unapproved", event: "SessionStart", hook_id: "unapproved", duration_ms: 0,
  } } as const;
  items[0] = skipped;
  items[1] = { seq: 2, update: { type: "agent_message_chunk", item_id: "summary", text: "first " } };
  items[501] = { seq: 502, update: { type: "agent_message_chunk", item_id: "summary", text: "last" } };
  const { host, call } = mockedHost((_, params) => "before_seq" in params && params.before_seq
    ? { items: items.slice(0, 2), has_more_before: false }
    : { items: items.slice(2), has_more_before: true });
  const result = await loadRunSession(host, "session-id", "summary");
  expect(result.summary).toBe("first last");
  expect(result.skippedHooks).toEqual([skipped]);
  expect(call.mock.calls).toEqual([
    ["session/load", { session_id: "session-id", limit: 500, before_seq: undefined }],
    ["session/load", { session_id: "session-id", limit: 500, before_seq: 3 }],
  ]);
});

test("run and approval notifications refresh the filtered list and ignore a slower stale response", async () => {
  const store = createManagerStore();
  let state: RunState = "queued";
  let resolveStale!: (result: unknown) => void;
  let hold = true;
  const { host, call } = mockedHost((method) => {
    if (method === "manager/summary") return { counts_by_state: { [state]: 1 } };
    if (hold) return new Promise((resolve) => { resolveStale = resolve; });
    return { runs: [{ ...run, state }] };
  });
  const old = store.getState().refreshRuns(host, { schedule_id: run.schedule_id });
  hold = false;
  state = "running";
  store.getState().handleEvent(host, { method: "runs/changed", params: { run_id: run.id, schedule_id: run.schedule_id, state } });
  resolveStale({ runs: [run] });
  await old;
  expect(store.getState().runs?.[0]?.state).toBe("running");
  state = "needs_approval";
  store.getState().handleEvent(host, { method: "approvals/changed", params: { pending_count: 1 } });
  expect(store.getState().pendingCount).toBe(1);
  await Promise.resolve();
  await Promise.resolve();
  expect(store.getState().runs?.[0]?.state).toBe("needs_approval");
  expect(store.getState().approvalsRevision).toBe(1);
  store.getState().handleEvent(host, { method: "schedules/changed", params: { schedule_id: run.schedule_id } });
  expect(store.getState().scheduleRevision).toBe(1);
  expect(call.mock.calls.filter(([method]) => method === "run/list")).toEqual(
    Array(3).fill(["run/list", { schedule_id: run.schedule_id }]),
  );
  expect(store.getState().navigate("approvals")).toBe(true);
  expect(store.getState().destination?.target).toBe("approvals");
  expect(store.getState().navigate("attention")).toBe(true);
  expect(store.getState().destination?.target).toBe("attention");
  expect(store.getState().navigate("manager")).toBe(true);
  expect(store.getState().navigate("unknown")).toBe(false);
  expect(store.getState().destination?.target).toBe("manager");
});

test("background switch is narrow and settings saves overlay caps and tray on fresh host values", async () => {
  const previous = useSettingsStore.getState();
  const current = { ...DEFAULT_HOST_SETTINGS, ui_layout: "host-layout", background: { enabled: false, max_parallel_runs: 6 } };
  const { host, call } = mockedHost((method, params) => {
    if (method === "background/set_enabled") return { enabled: false };
    if (method === "settings/get") return { settings: current };
    return params;
  });
  try {
    expect(await useSettingsStore.getState().setBackgroundEnabled(host, false)).toBe(false);
    expect(useSettingsStore.getState().settings.background?.enabled).toBe(false);
    const invalid = prepareBackgroundLimits({ max_parallel_runs: "7", per_run_max_turns: "0" });
    expect(invalid.errors).toEqual({ max_parallel_runs: strings.background.invalidParallel, per_run_max_turns: strings.invalidCap });
    const { values } = prepareBackgroundLimits({ max_parallel_runs: "4", per_run_timeout_secs: "120" });
    const expected = {
      ...current, background: { ...current.background, ...values },
      tray: { ...current.tray, autostart: true, notify_failed: false },
    };
    expect(await saveBackgroundSettings(host, values, { autostart: true, notify_failed: false })).toEqual(expected);
    expect(call.mock.calls).toEqual([["background/set_enabled", { enabled: false }],
      ["settings/get", {}], ["settings/update", { settings: expected }]]);
  } finally {
    useSettingsStore.setState(previous);
  }
});

test("queued settings updates reread host and tray fields just before applying their changes", async () => {
  const previous = useSettingsStore.getState();
  let current: HostSettings = DEFAULT_HOST_SETTINGS;
  let finishFirst!: () => void;
  let started!: () => void;
  const firstStarted = new Promise<void>((resolve) => { started = resolve; });
  const { host } = mockedHost(async (method, params) => {
    if (method === "settings/get") return { settings: current };
    if (method === "settings/update" && "settings" in params) {
      const saved = params.settings;
      current = saved;
      if (current.max_steps === 30 && !current.default_model) {
        await new Promise<void>((resolve) => { finishFirst = resolve; started(); });
        current = { ...current, background: { ...current.background, enabled: false }, lsp: { enabled: false } };
      }
      return { settings: saved };
    }
  });
  try {
    const store = useSettingsStore.getState();
    const first = store.updateFresh(host, (settings) => ({ ...settings, max_steps: 30 }));
    const second = store.save(host, (settings) => ({ ...settings, default_model: { provider_id: "test", model_id: "mock" } }));
    await firstStarted;
    finishFirst();
    await Promise.all([first, second]);
    expect(current.max_steps).toBe(30);
    expect(current.background?.enabled).toBe(false);
    expect(current.lsp?.enabled).toBe(false);
    expect(current.default_model?.model_id).toBe("mock");
  } finally {
    useSettingsStore.setState(previous);
  }
});

test("settings ignores out-of-order loads and a pre-toggle response that finishes after the write", async () => {
  const previous = useSettingsStore.getState();
  const respond: Array<(result: { settings: HostSettings }) => void> = [];
  const { host } = mockedHost((method) => {
    if (method === "background/set_enabled") return { enabled: false };
    return new Promise((resolve) => { respond.push(resolve); });
  });
  try {
    const store = useSettingsStore.getState();
    const older = store.load(host, true);
    const newer = store.load(host, true);
    const fresh = { ...DEFAULT_HOST_SETTINGS, max_steps: 32 };
    respond[1]!({ settings: fresh });
    await newer;
    respond[0]!({ settings: DEFAULT_HOST_SETTINGS });
    await older;
    expect(useSettingsStore.getState().settings).toEqual(fresh);
    const preToggle = store.load(host, true);
    await store.setBackgroundEnabled(host, false);
    respond[2]!({ settings: fresh });
    await preToggle;
    expect(useSettingsStore.getState().settings.background?.enabled).toBe(false);
  } finally {
    useSettingsStore.setState(previous);
  }
});

test("mock host supports manager defaults, ACP probing, schedule mutations and run history", async () => {
  const host = createMockHost();
  const updates = mock(noop);
  const unsubscribe = host.subscribe(updates);
  try {
    expect(await host.call("schedule/list", {})).toEqual({ schedules: [] });
    const initialApprovals = await host.call("approvals/list", {});
    expect(initialApprovals.approvals.map((entry) => entry.action_key)).toEqual(["disp-mock-2:abc123"]);
    expect(await host.call("manager/summary", {})).toEqual({ counts_by_state: {} });
    expect(await host.call("acp/registry", { force_refresh: true })).toEqual({ agents: [], stale: false });
    expect((await host.call("acp/agents/list", {})).agents.find((agent) => agent.id === "agy")?.enabled).toBe(false);
    expect((await host.call("acp/agents/probe", { agent_id: "agy" })).reachable).toBe(true);
    const { workspaces } = await host.call("workspace/list", {});
    const { schedule: saved } = await host.call("schedule/upsert", {
      schedule: { ...schedule, id: undefined, workspace_id: workspaces[0]!.workspace_id, delegate_agents: ["agy"] },
    });
    const schedule_id = saved.id!;
    expect(await host.call("schedule/pause", { schedule_id, paused: true })).toEqual({ schedule_id, paused: true });
    const { run_id } = await host.call("schedule/run_now", { schedule_id });
    await expect(host.call("schedule/run_now", { schedule_id })).rejects.toMatchObject({
      data: { code: "run_state_conflict", state: "queued" },
    });
    await expect(host.call("approvals/decide", { run_id, action_key: "unknown", decision: "allow" })).rejects.toMatchObject({
      data: { code: "run_state_conflict" },
    });
    expect((await host.call("run/list", { schedule_id, state: "queued" })).runs).toHaveLength(1);
    expect(await host.call("manager/summary", {})).toEqual({ counts_by_state: { queued: 1 } });
    expect(await host.call("run/cancel", { run_id })).toEqual({ run_id, state: "cancelled" });
    await expect(host.call("run/retry", { run_id })).rejects.toMatchObject({ data: { code: "run_state_conflict" } });
    const next = await host.call("schedule/run_now", { schedule_id });
    await host.call("schedule/remove", { schedule_id });
    expect((await host.call("run/get", { run_id: next.run_id })).run.state).toBe("cancelled");
    expect(await host.call("schedule/list", {})).toEqual({ schedules: [] });
    expect(updates).toHaveBeenCalledWith({ method: "schedules/changed", params: { schedule_id } });
    expect(updates).toHaveBeenCalledWith({ method: "runs/changed", params: { run_id, schedule_id, state: "queued" } });
    await host.call("background/set_enabled", { enabled: false });
    expect((await host.call("settings/get", {})).settings.background?.enabled).toBe(false);
  } finally {
    unsubscribe();
  }
});

test("manager controls expose Vietnamese labels and keyboard activation", () => {
  const b = strings.background;
  const markup = renderToStaticMarkup(<BackgroundFields enabled onEnabled={noop} checkedTray={{}} onTray={noop}
    caps={{}} onCaps={noop} errors={{ max_parallel_runs: b.invalidParallel }} busy={false} />);
  for (const label of [b.enabled, b.close_to_tray, b.autostart, b.notify_needs_approval, b.notify_failed, b.notify_done,
    b.max_parallel_runs, ...Object.values(strings.capLabels)]) {
    expect(markup).toContain(label);
  }
  const click = mock(noop);
  const preventDefault = mock(noop);
  activateOnEnter({ key: "Enter", preventDefault, currentTarget: { click } } as unknown as KeyboardEvent<HTMLInputElement>);
  expect(click).toHaveBeenCalledTimes(1);
  const first = { focus: mock(noop) };
  const second = { focus: mock(noop) };
  const event = { target: first, currentTarget: { querySelectorAll: () => [first, second] }, preventDefault };
  focusManagerRow({ ...event, key: "ArrowDown" } as unknown as KeyboardEvent<HTMLElement>);
  expect(second.focus).toHaveBeenCalledTimes(1);
  focusManagerRow({ ...event, target: second, key: "ArrowDown" } as unknown as KeyboardEvent<HTMLElement>);
  expect(first.focus).toHaveBeenCalledTimes(1);
  focusManagerRow({ ...event, key: "Enter" } as unknown as KeyboardEvent<HTMLElement>);
  expect(preventDefault).toHaveBeenCalledTimes(3);
  const confirmation = renderToStaticMarkup(<RemoveScheduleDialog name={schedule.name} busy={false} close={noop} confirm={noop} />);
  expect(confirmation).toMatch(/<dialog[^>]*aria-labelledby=/);
  expect(confirmation).toContain(strings.confirmRemove(schedule.name));
  expect(confirmation).toContain(vi.chat.cancel);
});

test("confirmation focuses Cancel, suppresses Escape while busy and restores the opener on Escape", () => {
  const opener = { isConnected: true, focus: mock(noop) };
  const cancel = { focus: mock(noop) };
  const dialog = {
    open: false, ownerDocument: { activeElement: opener },
    showModal: mock(() => { dialog.open = true; }),
    close: mock(() => { dialog.open = false; }),
  };
  const close = focusModal(dialog as unknown as HTMLDialogElement, cancel as unknown as HTMLElement);
  expect(dialog.open).toBe(true);
  expect(cancel.focus).toHaveBeenCalledTimes(1);
  expect(opener.focus).not.toHaveBeenCalled();
  const preventDefault = mock(noop);
  requestModalClose({ key: "Tab", preventDefault }, false, close);
  requestModalClose({ key: "Escape", preventDefault }, true, close);
  expect(dialog.open).toBe(true);
  expect(preventDefault).toHaveBeenCalledTimes(1);
  requestModalClose({ key: "Escape", preventDefault }, false, close);
  expect(dialog.open).toBe(false);
  expect(opener.focus).toHaveBeenCalledTimes(1);
});
