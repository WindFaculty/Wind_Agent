import { expect, mock, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  Method,
  MethodTypes,
} from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { createMockHost } from "../../ipc/mock";
import type { OrchAttentionItem, OrchDispatch } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { createAttentionStore } from "../../state/attentionStore";
import { AttentionInbox } from "./AttentionSection";
import { buildTriggerResultItems, type TriggerResultAttentionItem } from "./attentionModel";
import { TriggerResultItem } from "./TriggerResultItem";

const strings = vi.attention;
const labels = strings.triggerResult;
const noop = () => {};
const ok = async () => ({});

function attentionItem(overrides: Partial<OrchAttentionItem> = {}): OrchAttentionItem {
  return {
    id: "attn_run-1",
    kind: "trigger_result",
    run_id: "run-1",
    workspace_id: "ws-1",
    trigger_id: "gh-ci",
    trigger_name: "GitHub CI",
    trigger_kind: "github_poll",
    event_id: "check_failed:owner/repo:12345",
    event_type: "check_failed",
    repo: "owner/repo",
    check_id: "12345",
    event_title: "CI run 12345: CI",
    outcome: "succeeded",
    summary: "Đã sửa lỗi kiểm thử và kiểm tra lại thành công.",
    changeset_id: "cs-1",
    worktree_id: "wt-1",
    created_ms: 1_000,
    updated_ms: 1_000,
    ...overrides,
  };
}

const triggerResult: TriggerResultAttentionItem = {
  kind: "trigger_result",
  key: "trigger_result:attn_run-1",
  id: "attn_run-1",
  runId: "run-1",
  workspaceId: "ws-1",
  triggerId: "gh-ci",
  triggerName: "GitHub CI",
  triggerKind: "github_poll",
  eventId: "check_failed:owner/repo:12345",
  eventType: "check_failed",
  repo: "owner/repo",
  checkId: "12345",
  eventTitle: "CI run 12345: CI",
  outcome: "succeeded",
  summary: "Đã sửa lỗi kiểm thử và kiểm tra lại thành công.",
  changesetId: "cs-1",
  worktreeId: "wt-1",
  createdAt: 1_000,
  updatedAt: 1_000,
};

function mockedHost(
  handle: (method: Method, params: MethodTypes[Method]["params"]) => unknown,
) {
  const call = mock(async (method: Method, params: MethodTypes[Method]["params"]) =>
    handle(method, params),
  );
  const host: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  return { call, host };
}

async function settle() {
  await new Promise((resolve) => setTimeout(resolve, 10));
}

test("buildTriggerResultItems maps persisted items, filters dismissed and sorts newest first", () => {
  const items = buildTriggerResultItems([
    attentionItem({
      id: "attn_run-old",
      run_id: "run-old",
      created_ms: 500,
      updated_ms: 500,
      pr_number: undefined,
      check_id: "old-check",
    }),
    attentionItem({
      id: "attn_run-dismissed",
      run_id: "run-dismissed",
      created_ms: 900,
      updated_ms: 900,
      dismissed_ms: 950,
    }),
    attentionItem({
      id: "attn_run-pr",
      run_id: "run-pr",
      created_ms: 1_500,
      updated_ms: 1_600,
      event_type: "pr_opened",
      pr_number: 7,
      check_id: undefined,
      event_title: "PR #7 Feature",
    }),
  ]);
  expect(items.map((item) => item.runId)).toEqual(["run-pr", "run-old"]);
  expect(items[0]).toMatchObject({
    kind: "trigger_result",
    id: "attn_run-pr",
    workspaceId: "ws-1",
    triggerName: "GitHub CI",
    eventType: "pr_opened",
    repo: "owner/repo",
    prNumber: 7,
    eventTitle: "PR #7 Feature",
    outcome: "succeeded",
    changesetId: "cs-1",
    worktreeId: "wt-1",
  });
  expect(items[0]).not.toHaveProperty("checkId");
  expect(items[1]?.checkId).toBe("old-check");
});

test("TriggerResultItem shows trigger, event, outcome, summary, ChangeSet/worktree and actions", () => {
  const markup = renderToStaticMarkup(
    <ul>
      <TriggerResultItem
        item={{
          ...triggerResult,
          eventType: "pr_opened",
          prNumber: 7,
          checkId: undefined,
        }}
        onOpenRun={noop}
        onDismiss={noop}
      />
    </ul>,
  );
  expect(markup).toContain('data-attention-kind="trigger_result"');
  expect(markup).toContain('data-testid="attention-trigger-result-run-1"');
  expect(markup).toContain(`data-run-id="run-1"`);
  expect(markup).toContain(labels.badge);
  expect(markup).toContain(labels.outcome.succeeded);
  expect(markup).toContain(labels.trigger("GitHub CI", "gh-ci"));
  expect(markup).toContain(labels.eventType(labels.eventTypes.pr_opened));
  expect(markup).toContain(labels.repo("owner/repo"));
  expect(markup).toContain(labels.pr(7));
  expect(markup).toContain(labels.eventTitle("CI run 12345: CI"));
  expect(markup).toContain(labels.summary(triggerResult.summary));
  expect(markup).toContain(labels.changeset("cs-1"));
  expect(markup).toContain(labels.worktree("wt-1"));
  expect(markup).toContain(`aria-label="${labels.viewRunLabel("GitHub CI")}"`);
  expect(markup).toContain(`aria-label="${labels.dismissLabel("GitHub CI")}"`);
  expect(markup).toContain(labels.viewRun);
  expect(markup).toContain(labels.dismiss);

  const failed = renderToStaticMarkup(
    <ul>
      <TriggerResultItem
        item={{
          ...triggerResult,
          outcome: "failed",
          summary: "Không sửa được lỗi.",
          changesetId: undefined,
          worktreeId: undefined,
        }}
        onOpenRun={noop}
        onDismiss={noop}
      />
    </ul>,
  );
  expect(failed).toContain(labels.outcome.failed);
  expect(failed).toContain(labels.summary("Không sửa được lỗi."));
  expect(failed).toContain(labels.changeset(labels.none));
  expect(failed).toContain(labels.worktree(labels.none));
});

test("AttentionInbox renders trigger results as a new group and counts them", () => {
  const markup = renderToStaticMarkup(
    <AttentionInbox
      groups={{ gate: [], question: [], approval: [], stuck: [] }}
      decisions={[]}
      triggerResults={[triggerResult]}
      conflicts={{}}
      loaded
      failed={false}
      coordinatorEnabled
      savingToggle={false}
      onReload={noop}
      onToggleApprove={noop}
      onDismissConflict={noop}
      onResolveGate={ok}
      onReplyQuestion={ok}
      onDecideApproval={ok}
      onOpenRun={noop}
      onDismissTriggerResult={noop}
    />,
  );
  expect(markup).toContain(`data-testid="attention-trigger-results"`);
  expect(markup).toContain(strings.groups.triggerResults);
  expect(markup).toContain(strings.badge(1));
  expect(markup).toContain(`data-attention-kind="trigger_result"`);
  expect(markup).not.toContain(strings.empty);

  const withError = renderToStaticMarkup(
    <AttentionInbox
      groups={{ gate: [], question: [], approval: [], stuck: [] }}
      decisions={[]}
      triggerResults={[triggerResult]}
      triggerResultError={labels.dismissFailed}
      conflicts={{}}
      loaded
      failed={false}
      coordinatorEnabled
      savingToggle={false}
      onReload={noop}
      onToggleApprove={noop}
      onDismissConflict={noop}
      onResolveGate={ok}
      onReplyQuestion={ok}
      onDecideApproval={ok}
      onOpenRun={noop}
      onDismissTriggerResult={noop}
    />,
  );
  expect(withError).toContain(labels.dismissFailed);
  expect(withError).toContain('role="alert"');
});

test("attention store loads, dismisses and refreshes trigger results on terminal dispatch updates", async () => {
  let items: OrchAttentionItem[] = [attentionItem()];
  let listCalls = 0;
  const { host } = mockedHost((method, params) => {
    switch (method) {
      case "orch/run.list":
        return { runs: [] };
      case "approvals/list":
        return { approvals: [] };
      case "look_around/list":
        return { reports: [] };
      case "orch/attention.list":
        listCalls += 1;
        return { items: items.map((item) => ({ ...item })) };
      case "orch/attention.dismiss": {
        const item_id = (params as { item_id: string }).item_id;
        const target = items.find((item) => item.id === item_id);
        if (!target) throw new Error("missing");
        if (target.dismissed_ms === undefined) target.dismissed_ms = 2_000;
        return { item_id, dismissed_ms: target.dismissed_ms };
      }
      default:
        throw new Error(`unexpected ${method}`);
    }
  });
  const store = createAttentionStore();
  await store.getState().refresh(host);
  expect(listCalls).toBe(1);
  expect(store.getState().triggerResults.map((item) => item.runId)).toEqual(["run-1"]);
  expect(store.getState().attentionItems).toHaveLength(1);

  await store.getState().dismissTriggerResult(host, store.getState().triggerResults[0]!);
  expect(store.getState().triggerResults).toEqual([]);
  expect(store.getState().attentionItems[0]?.dismissed_ms).toBe(2_000);

  items = [
    attentionItem({
      id: "attn_run-2",
      run_id: "run-2",
      created_ms: 3_000,
      updated_ms: 3_000,
      outcome: "failed",
      summary: "Thất bại.",
    }),
  ];
  const dispatch: OrchDispatch = {
    id: "disp-1",
    run_id: "run-2",
    task_id: "task-1",
    state: "dispatched",
    worker: { agent: "internal", isolation: "worktree", state: "ready" },
    depth: 0,
    files_modified: [],
    created_ms: 1,
    updated_ms: 1,
  };
  store.getState().applyOrchUpdate(host, {
    run_id: "run-2",
    change: { type: "dispatch_upserted", dispatch },
  });
  await settle();
  expect(listCalls).toBe(1);

  store.getState().applyOrchUpdate(host, {
    run_id: "run-2",
    change: { type: "dispatch_upserted", dispatch: { ...dispatch, state: "completed" } },
  });
  await settle();
  expect(listCalls).toBe(2);
  expect(store.getState().triggerResults.map((item) => item.runId)).toEqual(["run-2"]);
});

test("mock host serves a persisted trigger result attention item and dismisses it idempotently", async () => {
  const host = createMockHost();
  const listed = await host.call("orch/attention.list", {});
  expect(listed.items).toHaveLength(1);
  const item = listed.items[0]!;
  expect(item.kind).toBe("trigger_result");
  expect(item.event_type).toBe("check_failed");
  expect(item.repo).toBe("owner/repo");
  expect(item.check_id).toBe("12345");
  expect(item.outcome).toBe("succeeded");
  expect(item.run_id).toBe("run-mock-1");
  expect(item.changeset_id).toBe("cs-demo-1");
  expect(item.worktree_id).toBe("wt-mock-2");
  expect(item.dismissed_ms).toBeUndefined();

  const dismissed = await host.call("orch/attention.dismiss", { item_id: item.id });
  expect(dismissed.item_id).toBe(item.id);
  expect(dismissed.dismissed_ms).toBeGreaterThan(0);
  const again = await host.call("orch/attention.dismiss", { item_id: item.id });
  expect(again.dismissed_ms).toBe(dismissed.dismissed_ms);
  const after = await host.call("orch/attention.list", {});
  expect(after.items[0]?.dismissed_ms).toBe(dismissed.dismissed_ms);

  await expect(
    host.call("orch/attention.dismiss", { item_id: "attn_missing" }),
  ).rejects.toMatchObject({ data: { code: "not_found" } });
});
