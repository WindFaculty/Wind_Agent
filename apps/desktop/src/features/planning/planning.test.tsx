import { expect, mock, test } from "bun:test";
import type { KeyboardEvent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { InfoPane } from "../../app/InfoPane";
import type {
  CheckpointSummary, PlanExecutePlace, RewindScope, SessionUpdate, SpecTask,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type Method, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { createSessionStore, type PlanProposal } from "../../state/sessionStore";
import { CheckpointEntry, RestoreDialog, RestoreFileChoices } from "./CheckpointPanel";
import { ModeControls, composerMode, modeChangeError } from "./ModeSwitcher";
import { pendingPlanCount, ProposedPlans } from "./PlanPanel";
import { activateOnEnter, RadioGroup } from "./RadioGroup";
import { SpecPanel, SpecTaskRow } from "./SpecPanel";
import { confirmCheckpointRestore } from "./checkpointActions";
import { executePlan, planningError, updateSpecTask } from "./planningActions";

const model = { provider_id: "test", model_id: "test-model" };
const plan = (id: string): PlanProposal => ({
  type: "plan_proposed", plan_id: id, path: `.windagent/plans/${id}.md`,
  title: `Kế hoạch ${id}`, text: `**Nội dung ${id}**`,
});
const checkpoint: CheckpointSummary = {
  checkpoint_id: "cp1", session_id: "s1", turn_id: "t1", kind: "turn_end",
  created_ms: 1000, files_changed: 2, ignored_skipped: 1,
};
const task: SpecTask = {
  id: "task-2", title: "Kiểm tra", status: "pending", blocked: true, depends_on: ["task-1"],
};
const spec = {
  spec_id: "spec-1",
  requirements_path: ".windagent/specs/spec-1/requirements.md",
  design_path: ".windagent/specs/spec-1/design.md",
  tasks_path: ".windagent/specs/spec-1/tasks.md",
  tasks: [task],
};

function mockedHost<Result>(handle: (method: Method, params: MethodTypes[Method]["params"]) => Promise<Result>) {
  const call = mock(handle);
  return { call, host: { call: call as HostClient["call"] } };
}

test("mode selector follows ModeChanged and disables all choices during a turn", () => {
  const instance = createSessionStore();
  const actions = instance.getState();
  const render = () => renderToStaticMarkup(
    <ModeControls session={instance.getState().sessions.s1} sending={false} onChange={() => {}} />,
  );
  actions.markLoaded("s1");
  expect(render()).toMatch(/<input(?=[^>]*value="normal")(?=[^>]*checked)/);
  actions.ingest("s1", 1, { type: "mode_changed", mode: "spec", previous_mode: "normal", source: "user" });
  expect(render()).toMatch(/<input(?=[^>]*value="spec")(?=[^>]*checked)/);
  actions.ingest("s1", 2, { type: "turn_started", turn_id: "t1", model_ref: model });
  expect(render()).toMatch(/<fieldset[^>]* disabled/);
  actions.ingest("s1", 3, { type: "turn_completed", turn_id: "t1", state: "completed", stop_reason: "end_turn" });
  expect(render()).not.toMatch(/<fieldset[^>]* disabled/);
});

test("orchestrate mode appears in the picker only when orchestration is enabled", () => {
  const instance = createSessionStore();
  instance.getState().markLoaded("s1");
  const render = (orchestrationEnabled: boolean) => renderToStaticMarkup(
    <ModeControls session={instance.getState().sessions.s1} sending={false}
      orchestrationEnabled={orchestrationEnabled} onChange={() => {}} />,
  );
  const disabled = render(false);
  expect(disabled.match(/type="radio"/g)).toHaveLength(4);
  expect(disabled).not.toContain(vi.planning.modeNames.orchestrate);
  const enabled = render(true);
  expect(enabled.match(/type="radio"/g)).toHaveLength(5);
  expect(enabled).toContain(vi.planning.modeNames.orchestrate);
  expect(enabled).toContain('value="orchestrate"');
  const invalid = new RpcCallError({ code: -32000, message: "", data: { code: "invalid_params" } as never });
  expect(modeChangeError("orchestrate", invalid)).toBe(vi.planning.orchestrateHostOnly);
  expect(modeChangeError("plan", invalid)).toBe(vi.planning.modeFailed);
});

test("plan execution resets only the origin with place=here and a ModeChanged event", async () => {
  for (const place of ["here", "new_session"] satisfies PlanExecutePlace[]) {
    const store = createSessionStore();
    const actions = store.getState();
    actions.markLoaded("s1");
    actions.ingest("s1", 1, { type: "mode_changed", mode: "plan", previous_mode: "normal", source: "user" });
    actions.ingest("s1", 2, plan("p1"));
    const { host, call } = mockedHost(async () => {
      const target = place === "here" ? "s1" : "s2";
      actions.ingest("s1", 3, { type: "plan_executed", plan_id: "p1", place, target_session_id: target });
      if (place === "here") {
        actions.ingest("s1", 4, { type: "mode_changed", mode: "normal", previous_mode: "plan", source: "execute" });
      }
      return { turn_id: "t1", session_id: target, mode: "normal" as const };
    });
    const params = { session_id: "s1", target: { kind: "plan" as const, id: "p1" }, place };
    expect(await executePlan(host, params, "w1")).toBeUndefined();
    expect(call).toHaveBeenCalledWith("plan/execute", params);
    const origin = store.getState().sessions.s1;
    expect(composerMode(origin)).toBe(place === "here" ? "normal" : "plan");
    expect(pendingPlanCount(origin)).toBe(0);
  }
});

test("plan history above the chat page marks the latest proposal and disables superseded plans", async () => {
  const store = createSessionStore();
  const loading = store.getState().loadHistory("s1", async (before) => before === undefined ? {
    items: [{ seq: 5, update: plan("new") }], has_more_before: true,
  } : {
    items: [
      { seq: 1, update: { type: "mode_changed", mode: "plan", previous_mode: "normal", source: "user" } },
      { seq: 2, update: plan("old") },
    ],
    has_more_before: false,
  }, true);
  await loading;
  const session = store.getState().sessions.s1!;
  expect(composerMode(session)).toBe("plan");
  expect(session.oldestSeq).toBe(5);
  expect(pendingPlanCount(session)).toBe(1);
  const markup = renderToStaticMarkup(<ProposedPlans
    plans={session.plans.map(({ proposal }) => proposal)} executed={session.executedPlans}
    disabled={false} onExecute={() => {}} onOpen={() => {}} />);
  expect(markup).toContain(`<strong>Nội dung new</strong>`);
  expect(markup).toContain(vi.planning.latest);
  expect(markup).toContain(vi.planning.superseded);
  expect(markup.indexOf("Kế hoạch new")).toBeLessThan(markup.indexOf("Kế hoạch old"));
  expect(markup.match(/<button[^>]* disabled/g)).toHaveLength(2);
  const whileRunning = renderToStaticMarkup(<ProposedPlans
    plans={[plan("new")]} executed={new Set()} disabled={false} running
    onExecute={() => {}} onOpen={() => {}} />);
  expect(whileRunning).toContain(` disabled="">${vi.planning.executeHere}</button>`);
  expect(whileRunning).not.toContain(` disabled="">${vi.planning.executeNew}</button>`);
});

test("spec run and status update show dependency_unmet ids at the task row", async () => {
  const { call, host } = mockedHost(async () => {
    throw new RpcCallError({ code: -32023, message: "dependency_unmet",
      data: { code: "dependency_unmet", task_ids: ["task-1", "task-3"] } });
  });
  const runError = await executePlan(host, {
    session_id: "s1", place: "here", target: { kind: "spec", id: spec.spec_id }, task_id: task.id,
  }, "w1");
  const updated = await updateSpecTask(host, { workspace_id: "w1", spec_id: spec.spec_id, task_id: task.id, status: "done" });
  const expected = vi.planning.dependencyUnmet(["task-1", "task-3"]);
  expect(runError).toBe(expected);
  expect(updated).toEqual({ error: expected });
  expect(call.mock.calls.map(([method]) => method)).toEqual(["plan/execute", "spec/update_task"]);
  expect(renderToStaticMarkup(<SpecTaskRow task={task} tasks={[task]} disabled={false} error={runError}
    onRun={() => {}} onStatus={() => {}} />)).toContain(`role="alert">${runError}`);
});

test("plan_not_executable reasons and workspace_busy have Vietnamese messages", () => {
  for (const reason of ["not_found", "already_executed", "superseded"] as const) {
    expect(planningError(new RpcCallError({
      code: -32024, message: "", data: { code: "plan_not_executable", reason },
    }), "")).toBe(vi.planning.notExecutable[reason]);
  }
  expect(planningError(new RpcCallError({
    code: -32000, message: "", data: { code: "workspace_busy", turn_id: "t1" },
  }), "")).toBe(vi.planning.workspaceBusy);
});

test("SpecUpdated, CheckpointCreated and Rewound invalidate their panels and preserve turn history", () => {
  const store = createSessionStore();
  const { ingest } = store.getState();
  const events: SessionUpdate[] = [
    { type: "turn_started", turn_id: "t1", model_ref: model },
    { type: "turn_completed", turn_id: "t1", state: "completed", stop_reason: "end_turn" },
    { type: "spec_updated", ...spec },
    { type: "checkpoint_created", checkpoint_id: "cp1", turn_id: "t1", kind: "turn_end", files_changed: 2 },
    { type: "rewound", checkpoint_id: "cp1", scope: "both", rescue_checkpoint_id: "rescue1", cutoff_seq: 1 },
    { type: "spec_updated", ...spec, tasks: [{ ...task, status: "done" }] },
  ];
  for (const [index, update] of events.entries()) ingest("s1", index + 1, update);
  const session = store.getState().sessions.s1;
  expect(session?.checkpointSeq).toBe(5);
  expect(session?.spec?.update.tasks[0]?.status).toBe("done");
  expect(session?.rewinds[0]?.update.rescue_checkpoint_id).toBe("rescue1");
  expect(session?.turns.map((turn) => turn.turnId)).toEqual(["t1"]);
});

test("checkpoint confirmation calls restore once per submit for each scope", async () => {
  for (const scope of ["files", "conversation", "both"] satisfies RewindScope[]) {
    const { host, call } = mockedHost(async () => ({ rescue_checkpoint_id: "rescue1" }));
    const pending = { current: false };
    const render = renderToStaticMarkup(<RestoreDialog workspaceId="w1" sessionId="s1"
      checkpoint={checkpoint} running={false} revision={0} close={() => {}} onRestored={() => {}} />);
    expect(render).toContain(vi.checkpoints.rescueWarning);
    expect(render).toContain('type="submit"');
    expect(call).not.toHaveBeenCalled();
    const submit = () => confirmCheckpointRestore(host, pending, "w1", "s1", "cp1", scope, ["test.txt"]);
    const first = submit();
    expect(await submit()).toBeUndefined();
    expect(await first).toEqual({ rescue_checkpoint_id: "rescue1" });
    expect(call).toHaveBeenCalledTimes(1);
    expect(call).toHaveBeenCalledWith("checkpoint/restore", {
      workspace_id: "w1", session_id: "s1", checkpoint_id: "cp1", scope,
      ...(scope === "files" ? { files: ["test.txt"] } : {}),
    });
  }
});

test("planning and checkpoint controls use labeled native keyboard controls", () => {
  const pane = renderToStaticMarkup(<InfoPane workspaceId="w1" modeOverride="inspector" />);
  expect(pane).toMatch(/<button[^>]*type="button"[^>]*role="tab"[^>]*aria-label="Checkpoint"/);
  const radios = renderToStaticMarkup(<RadioGroup label={vi.planning.modeLabel} options={vi.planning.modes}
    value="plan" onChange={() => {}} />);
  expect(radios.match(/type="radio"/g)).toHaveLength(4);
  expect(radios).toContain(vi.planning.modeLabel);
  expect(radios).not.toContain(vi.planning.modeNames.orchestrate);
  expect(vi.planning.modeNames.orchestrate).toBe("Điều phối");
  const proposed = renderToStaticMarkup(<ProposedPlans plans={[plan("p1")]} executed={new Set()} disabled={false}
    onExecute={() => {}} onOpen={() => {}} />);
  for (const label of [vi.planning.openEditor, vi.planning.executeHere, vi.planning.executeNew]) {
    expect(proposed).toContain(`>${label}</button>`);
  }
  const specPanel = renderToStaticMarkup(<SpecPanel sessionId="s1" workspaceId="w1" spec={spec} running={false} />);
  for (const path of [spec.requirements_path, spec.design_path, spec.tasks_path]) {
    expect(specPanel).toContain(`aria-label="${vi.planning.openDocument(path)}"`);
  }
  expect(specPanel).toContain(`aria-label="${vi.planning.executeNamedTask(task.title)}"`);
  expect(specPanel).toContain(`role="combobox"`);
  expect(specPanel).toContain(`aria-label="${vi.planning.taskStatus(task.title)}"`);
  const entry = renderToStaticMarkup(<CheckpointEntry checkpoint={checkpoint} workspaceId="w1" revision={0}
    turnTitle="Lượt thử" running={false} onRestore={() => {}} />);
  for (const label of [vi.checkpoints.diffLabel("cp1"), vi.checkpoints.restoreLabel("cp1")]) {
    expect(entry).toContain(`aria-label="${label}"`);
  }
  const dialog = renderToStaticMarkup(<RestoreDialog workspaceId="w1" sessionId="s1" checkpoint={checkpoint}
    running={false} revision={0} close={() => {}} onRestored={() => {}} />);
  expect(dialog).toContain("<dialog");
  expect(dialog).toContain(vi.checkpoints.scopeLabel);
  expect(dialog.match(/type="radio"/g)).toHaveLength(3);
  expect(dialog).toContain(`>${vi.checkpoints.cancel}</button>`);
  expect(dialog).toContain(`>${vi.checkpoints.confirm}</button>`);
  const files = renderToStaticMarkup(<RestoreFileChoices files={[{ path: "test.txt", status: "deleted", added: 0, removed: 1 }]}
    excluded={new Set()} onToggle={() => {}} />);
  expect(files).toContain(`type="checkbox" aria-label="${vi.checkpoints.chooseFile("test.txt")}"`);
  const click = mock(() => {});
  const preventDefault = mock(() => {});
  for (const key of ["Tab", " ", "ArrowDown", "Enter"]) {
    activateOnEnter({ key, preventDefault, currentTarget: { click } } as unknown as KeyboardEvent<HTMLInputElement>);
  }
  expect(click).toHaveBeenCalledTimes(1);
  expect(preventDefault).toHaveBeenCalledTimes(1);
});
