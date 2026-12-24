/**
 * Scenarios for `schedule.*`, `run.*`, `trigger.*`, `attention.*`,
 * `insight.*` and topic `run`: revision-guarded schedules, a background run
 * that finishes, cancels and fails at its token cap, write-only trigger
 * secrets, poll states, the empty attention inbox and the insight job.
 */
import { expect } from "bun:test";

import type {
  Client,
  InsightReport,
  ModelRef,
  RunEvent,
  RunGetResult,
  RunState,
  Setting,
} from "../../../src";
import { PROMPTS, failure, watch, type Scenario } from "../suite";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function runIn(
  api: Client,
  runId: string,
  wanted: readonly RunState[],
): Promise<RunGetResult> {
  const end = Date.now() + 20_000;
  for (;;) {
    const result = await api.run.get({ run_id: runId });
    if (wanted.includes(result.run.state)) return result;
    if (Date.now() > end) {
      throw new Error(`Chờ quá lâu: lần chạy ${runId} đang ở ${result.run.state}`);
    }
    await sleep(20);
  }
}

function scheduleInput(workspaceId: string, modelRef: ModelRef | undefined) {
  return {
    name: "Quét thư mục",
    enabled: true,
    trigger: { type: "every" as const, every_ms: 86_400_000 },
    workspace_id: workspaceId,
    prompt: PROMPTS.chat,
    ...(modelRef !== undefined && { model_ref: modelRef }),
    mode: "normal" as const,
    isolation: "shared" as const,
    delegate_agents: [],
    mcp_servers: [],
    policy: { max_runs_per_day: 5, cooldown_ms: 1_000 },
    session_reuse: "fresh" as const,
  };
}

const triggerTemplate = (modelRef: ModelRef | undefined) => ({
  objective_template: "Xử lý {event_type} ở {repo}",
  task_title_template: "Trigger {event_id}",
  task_spec_template: "Làm việc:\n{untrusted_content}",
  runner: "internal",
  isolation: "worktree" as const,
  ...(modelRef !== undefined && { model_ref: modelRef }),
  max_runs_per_hour: 5,
  cooldown_ms: 0,
});

const schedulesScenario: Scenario = {
  name: "lịch và việc nền: sửa theo revision, chạy, hủy, chạy lại và sự kiện",
  needs: [
    "schedule.list",
    "schedule.upsert",
    "schedule.pause",
    "schedule.remove",
    "schedule.run_now",
    "schedule.background.set",
    "run.list",
    "run.get",
    "run.cancel",
    "run.retry",
  ],
  host: "run",
  async run(context) {
    const { api, host } = context;
    await api.schedule.background.set({ enabled: true });
    const empty = await api.schedule.list({ workspace_id: host.workspaceId });
    expect(empty.items).toEqual([]);
    const feed = await watch<RunEvent>(api, "run", empty.watermark, async () => {
      return (await api.schedule.list({})).watermark;
    });
    const scheduleEvents = (id: string) =>
      feed.events.flatMap((event) =>
        event.type === "schedule.updated" && event.data.schedule_id === id
          ? [event.data]
          : [],
      );

    // Create: defaults for omitted fields, millisecond trigger round-trip.
    const created = await api.schedule.upsert({
      schedule: scheduleInput(host.workspaceId, host.modelRef),
    });
    const scheduleId = created.schedule_id;
    expect(created.trigger).toEqual({ type: "every", every_ms: 86_400_000 });
    expect(created.paused).toBe(false);
    expect(created.mode).toBe("normal");
    expect(created.isolation).toBe("shared");
    expect(created.session_reuse).toBe("fresh");
    expect(created.policy).toEqual({ max_runs_per_day: 5, cooldown_ms: 1_000 });
    expect(typeof created.revision).toBe("number");
    await feed.wait(
      (event) =>
        event.type === "schedule.updated" &&
        event.data.schedule_id === scheduleId &&
        event.data.revision === created.revision,
      "schedule.updated khi tạo",
    );

    // Edits need the current revision; stale or missing ones are refused.
    const edit = { ...scheduleInput(host.workspaceId, host.modelRef), schedule_id: scheduleId };
    await failure(() => api.schedule.upsert({ schedule: edit }), "invalid_params");
    const stale = await failure(
      () => api.schedule.upsert({ schedule: edit, expected_revision: created.revision + 1 }),
      "conflict",
    );
    expect(stale.details?.current_revision).toBe(created.revision);
    const renamed = await api.schedule.upsert({
      schedule: { ...edit, name: "Quét lại" },
      expected_revision: created.revision,
    });
    expect(renamed.revision).not.toBe(created.revision);
    expect(renamed.name).toBe("Quét lại");
    await feed.wait(
      (event) =>
        event.type === "schedule.updated" &&
        event.data.schedule_id === scheduleId &&
        event.data.revision === renamed.revision,
      "schedule.updated khi sửa",
    );

    // Pause and resume emit the paused flag; editing keeps it.
    const paused = await api.schedule.pause({ schedule_id: scheduleId, paused: true });
    expect(paused.paused).toBe(true);
    expect(paused.revision).not.toBe(renamed.revision);
    await feed.wait(
      (event) =>
        event.type === "schedule.updated" &&
        event.data.schedule_id === scheduleId &&
        event.data.paused === true &&
        event.data.revision === paused.revision,
      "schedule.updated khi tạm dừng",
    );
    const kept = await api.schedule.upsert({
      schedule: { ...edit, name: "Vẫn tạm dừng" },
      expected_revision: paused.revision,
    });
    expect(kept.paused).toBe(true);
    const resumed = await api.schedule.pause({ schedule_id: scheduleId, paused: false });
    expect(resumed.paused).toBe(false);
    await feed.wait(
      (event) =>
        event.type === "schedule.updated" &&
        event.data.schedule_id === scheduleId &&
        event.data.paused === false &&
        event.data.revision === resumed.revision,
      "schedule.updated khi chạy tiếp",
    );
    expect(scheduleEvents(scheduleId).length).toBeGreaterThanOrEqual(5);

    // A normal run goes queued -> running -> done and shows in run.get/list.
    const started = await api.schedule.run_now({ schedule_id: scheduleId });
    const doneId = started.run_id;
    expect(started.schedule_id).toBe(scheduleId);
    await feed.wait(
      (event) => event.type === "run.updated" && event.data.run_id === doneId,
      "run.updated khi bắt đầu",
    );
    const done = await runIn(api, doneId, ["done"]);
    expect(done.run.schedule_id).toBe(scheduleId);
    expect(done.run.workspace_id).toBe(host.workspaceId);
    expect(done.prompt).toBe(PROMPTS.chat);
    expect(done.mode).toBe("normal");
    expect(done.isolation).toBe("shared");
    expect(done.delegate_agents).toEqual([]);
    expect(done.mcp_servers).toEqual([]);
    await feed.wait(
      (event) =>
        event.type === "run.updated" && event.data.run_id === doneId && event.data.state === "done",
      "run.updated khi xong",
    );

    // The run moved the schedule; the revision of that event is good for an edit.
    const ran = () =>
      scheduleEvents(scheduleId)
        .filter((schedule) => schedule.last_outcome === "done")
        .at(-1);
    await feed.wait(
      (event) =>
        event.type === "schedule.updated" &&
        event.data.schedule_id === scheduleId &&
        event.data.last_outcome === "done",
      "schedule.updated khi việc xong",
    );
    const afterRun = await api.schedule.upsert({
      schedule: { ...edit, name: "Sửa sau khi chạy" },
      expected_revision: ran()?.revision ?? 0,
    });
    expect(afterRun.name).toBe("Sửa sau khi chạy");
    await failure(() => api.run.cancel({ run_id: doneId }), "invalid_state");

    // A slow run stays running long enough to cancel.
    const slowSchedule = await api.schedule.upsert({
      schedule: {
        ...scheduleInput(host.workspaceId, host.modelRef),
        name: "Việc chậm",
        prompt: PROMPTS.slow,
        isolation: "shared",
      },
    });
    const slowStarted = await api.schedule.run_now({ schedule_id: slowSchedule.schedule_id });
    const slowId = slowStarted.run_id;
    await runIn(api, slowId, ["running"]);
    const cancelled = await api.run.cancel({ run_id: slowId });
    expect(cancelled.state).toBe("cancelled");
    expect(cancelled.finished_ms).toBeNumber();
    const slowFinal = await runIn(api, slowId, ["cancelled"]);
    expect(slowFinal.run.finished_ms).toBeNumber();
    await feed.wait(
      (event) =>
        event.type === "run.updated" &&
        event.data.run_id === slowId &&
        event.data.state === "cancelled",
      "run.updated khi hủy",
    );

    // Token cap fails the run; retry raises the attempt and fails again.
    const cappedSchedule = await api.schedule.upsert({
      schedule: {
        ...scheduleInput(host.workspaceId, host.modelRef),
        name: "Chạm trần",
        isolation: "shared",
        per_run_max_tokens: 1,
      },
    });
    const cappedStarted = await api.schedule.run_now({
      schedule_id: cappedSchedule.schedule_id,
    });
    const failId = cappedStarted.run_id;
    const failed = await runIn(api, failId, ["failed"]);
    expect(failed.run.attempt).toBe(1);
    expect(failed.run.stop_reason).toBeDefined();
    const retried = await api.run.retry({ run_id: failId });
    expect(retried.attempt).toBe(2);
    const failedAgain = await runIn(api, failId, ["failed"]);
    expect(failedAgain.run.attempt).toBe(2);
    await feed.wait(
      (event) =>
        event.type === "run.updated" &&
        event.data.run_id === failId &&
        event.data.attempt === 2 &&
        event.data.state === "failed",
      "run.updated sau khi chạy lại",
    );

    // Filters and keyset pagination.
    const bySchedule = await api.run.list({ schedule_id: scheduleId });
    expect(bySchedule.items.map((run) => run.run_id)).toContain(doneId);
    expect(bySchedule.items.map((run) => run.run_id)).not.toContain(failId);
    const byState = await api.run.list({ workspace_id: host.workspaceId, state: "failed" });
    expect(byState.items.map((run) => run.run_id)).toContain(failId);
    expect(byState.items.every((run) => run.state === "failed")).toBe(true);
    const firstPage = await api.run.list({ workspace_id: host.workspaceId, limit: 2 });
    expect(firstPage.items.length).toBe(2);
    expect(firstPage.next_cursor).toBeString();
    const secondPage = await api.run.list({
      workspace_id: host.workspaceId,
      limit: 2,
      cursor: firstPage.next_cursor as string,
    });
    expect(secondPage.items.length).toBe(1);
    expect(secondPage.next_cursor).toBeUndefined();
    const seen = new Set([...firstPage.items, ...secondPage.items].map((run) => run.run_id));
    expect(seen.size).toBe(3);
    expect([...seen].sort()).toEqual([doneId, slowId, failId].sort());
    await failure(() => api.run.list({ cursor: "khong-hop-le" }), "invalid_params");

    // Removing a schedule emits once and cancels its active run; unknown ids fail.
    await api.schedule.remove({ schedule_id: cappedSchedule.schedule_id });
    await feed.wait(
      (event) =>
        event.type === "schedule.removed" &&
        event.data.schedule_id === cappedSchedule.schedule_id,
      "schedule.removed",
    );
    const remaining = await api.schedule.list({ workspace_id: host.workspaceId });
    expect(remaining.items.map((schedule) => schedule.schedule_id)).not.toContain(
      cappedSchedule.schedule_id,
    );
    await failure(
      () => api.schedule.pause({ schedule_id: cappedSchedule.schedule_id, paused: true }),
      "not_found",
    );
    await failure(
      () => api.schedule.remove({ schedule_id: "sched_khong_co" }),
      "not_found",
    );
  },
};

const triggersScenario: Scenario = {
  name: "trigger, hộp chờ và insight: khóa bí mật, revision, job và bỏ qua",
  needs: [
    "setting.get",
    "setting.update",
    "schedule.list",
    "trigger.list",
    "trigger.upsert",
    "trigger.remove",
    "trigger.poll",
    "attention.list",
    "attention.dismiss",
    "insight.list",
    "insight.run_now",
    "insight.dismiss",
    "job.get",
  ],
  host: "run",
  async run(context) {
    const { api, host } = context;
    const start = await api.setting.get({});
    await api.setting.update({
      expected_revision: start.setting.revision,
      insight: { ...start.setting.insight, enabled: false },
    });
    await failure(() => api.insight.run_now({}), "invalid_state");
    const before = await api.setting.get({});
    const enabled: Setting = await api.setting.update({
      expected_revision: before.setting.revision,
      trigger: { ...before.setting.trigger, enabled: true },
      insight: {
        ...before.setting.insight,
        enabled: true,
        model_ref: host.modelRef,
        workspace_id: host.workspaceId,
      },
    });
    expect(enabled.trigger.enabled).toBe(true);
    expect(enabled.insight.enabled).toBe(true);

    const first = await api.schedule.list({});
    const feed = await watch<RunEvent>(api, "run", first.watermark, async () => {
      return (await api.schedule.list({})).watermark;
    });

    // Create a webhook trigger: the secret is stored, never returned.
    const secret = "hop-dong-thu-0123456789";
    const webhookInput = {
      name: "Webhook thử",
      enabled: true,
      kind: "webhook" as const,
      workspace_id: host.workspaceId,
      webhook: { event_filter: ["pull_request.opened"], mention_login: "alice" },
      template: triggerTemplate(host.modelRef),
      allowed_actors: ["Alice"],
    };
    const webhook = await api.trigger.upsert({
      trigger: webhookInput,
      webhook_secret: secret,
    });
    const webhookId = webhook.trigger_id;
    expect(webhook.kind).toBe("webhook");
    expect(webhook.has_secret).toBe(true);
    expect(webhook.allowed_actors).toEqual(["alice"]);
    expect(webhook.poll).toBeUndefined();
    expect(webhook.template.runner).toBe("internal");
    expect(webhook.template.isolation).toBe("worktree");
    expect(webhook.template.cooldown_ms).toBe(0);
    expect(webhook.template.max_runs_per_hour).toBe(5);
    expect(JSON.stringify(webhook)).not.toContain(secret);
    await feed.wait(
      (event) =>
        event.type === "trigger.updated" &&
        event.data.trigger_id === webhookId &&
        event.data.revision === webhook.revision,
      "trigger.updated khi tạo",
    );
    const webhookPoll = await api.trigger.poll({ trigger_id: webhookId });
    expect(webhookPoll.status).toBe("error");

    // Editing a trigger needs the current revision; a missing secret keeps it.
    const edit = {
      ...webhookInput,
      trigger_id: webhookId,
      name: "Webhook tắt",
      enabled: false,
      webhook: { event_filter: [] },
    };
    await failure(() => api.trigger.upsert({ trigger: edit }), "invalid_params");
    const stale = await failure(
      () => api.trigger.upsert({ trigger: edit, expected_revision: webhook.revision + 1 }),
      "conflict",
    );
    expect(stale.details?.current_revision).toBe(webhook.revision);
    const disabledWebhook = await api.trigger.upsert({
      trigger: edit,
      expected_revision: webhook.revision,
    });
    expect(disabledWebhook.enabled).toBe(false);
    expect(disabledWebhook.has_secret).toBe(true);
    expect(disabledWebhook.revision).not.toBe(webhook.revision);
    expect(JSON.stringify(disabledWebhook)).not.toContain(secret);
    await feed.wait(
      (event) =>
        event.type === "trigger.updated" &&
        event.data.trigger_id === webhookId &&
        event.data.revision === disabledWebhook.revision,
      "trigger.updated khi sửa",
    );

    // A disabled github_poll trigger reports its poll state and disabled polls.
    const pollTrigger = await api.trigger.upsert({
      trigger: {
        name: "Theo dõi PR",
        enabled: false,
        kind: "github_poll",
        workspace_id: host.workspaceId,
        github_poll: {
          repo: "owner/repo",
          events: ["pr_opened", "check_failed"],
          branch: "main",
          poll_interval_ms: 120_000,
          mention_login: "alice",
        },
        template: triggerTemplate(host.modelRef),
        allowed_actors: ["bob"],
      },
    });
    const pollId = pollTrigger.trigger_id;
    expect(pollTrigger.kind).toBe("github_poll");
    expect(pollTrigger.github_poll?.poll_interval_ms).toBe(120_000);
    expect(pollTrigger.github_poll?.events).toEqual(["pr_opened", "check_failed"]);
    expect(pollTrigger.has_secret).toBe(false);
    expect(pollTrigger.poll?.runs_created).toBe(0);
    expect(pollTrigger.poll?.consecutive_failures).toBe(0);
    await feed.wait(
      (event) =>
        event.type === "trigger.updated" && event.data.trigger_id === pollId,
      "trigger.updated cho github_poll",
    );
    const disabledPoll = await api.trigger.poll({ trigger_id: pollId });
    expect(disabledPoll.status).toBe("disabled");
    expect(disabledPoll.events).toBe(0);
    expect(disabledPoll.runs_created).toBe(0);
    await failure(() => api.trigger.poll({ trigger_id: "trg_khong_co" }), "not_found");

    const listed = await api.trigger.list({ workspace_id: host.workspaceId });
    expect(listed.items.map((trigger) => trigger.trigger_id).sort()).toEqual(
      [webhookId, pollId].sort(),
    );
    expect(JSON.stringify(listed)).not.toContain(secret);
    expect((await api.trigger.list({ workspace_id: "ws_khac" })).items).toEqual([]);

    await api.trigger.remove({ trigger_id: pollId });
    await feed.wait(
      (event) => event.type === "trigger.removed" && event.data.trigger_id === pollId,
      "trigger.removed",
    );
    await api.trigger.remove({ trigger_id: pollId });
    await failure(() => api.trigger.poll({ trigger_id: pollId }), "not_found");
    await api.trigger.remove({ trigger_id: webhookId });
    await feed.wait(
      (event) => event.type === "trigger.removed" && event.data.trigger_id === webhookId,
      "trigger.removed webhook",
    );

    // The attention inbox is empty; unknown and empty ids fail.
    const attention = await api.attention.list({});
    expect(attention.items).toEqual([]);
    expect(typeof attention.watermark).toBe("object");
    await failure(
      () => api.attention.dismiss({ attention_id: "attn_khong_co" }),
      "not_found",
    );
    await failure(() => api.attention.dismiss({ attention_id: "" }), "invalid_params");

    // Insight runs as a job; the report is listed, evented and dismissed.
    const job = await api.insight.run_now({});
    expect(job.job_id.length).toBeGreaterThan(0);
    const report: InsightReport = await job.wait();
    expect(report.insight_id.length).toBeGreaterThan(0);
    expect(report.trigger).toBe("manual");
    expect(report.status).toBe("invalid_output");
    expect(report.workspace_id).toBe(host.workspaceId);
    expect(report.model_ref).toEqual(host.modelRef);
    expect(Object.values(report.input_counts).every((count) => typeof count === "number")).toBe(
      true,
    );
    await feed.wait(
      (event) =>
        event.type === "insight.updated" &&
        event.data.insight_id === report.insight_id &&
        event.data.dismissed_ms === undefined,
      "insight.updated khi lưu",
    );
    const insights = await api.insight.list({ workspace_id: host.workspaceId });
    expect(insights.items.map((item) => item.insight_id)).toContain(report.insight_id);
    expect((await api.insight.list({ workspace_id: "ws_khac" })).items).toEqual([]);
    const dismissed = await api.insight.dismiss({ insight_id: report.insight_id });
    expect(dismissed.dismissed_ms).toBeNumber();
    await feed.wait(
      (event) =>
        event.type === "insight.updated" &&
        event.data.insight_id === report.insight_id &&
        event.data.dismissed_ms === dismissed.dismissed_ms,
      "insight.updated khi bỏ qua",
    );
    const again = await api.insight.dismiss({ insight_id: report.insight_id });
    expect(again.dismissed_ms).toBe(dismissed.dismissed_ms);
    const after = await api.insight.list({ workspace_id: host.workspaceId });
    expect(
      after.items.find((item) => item.insight_id === report.insight_id)?.dismissed_ms,
    ).toBe(dismissed.dismissed_ms);
    await failure(
      () => api.insight.dismiss({ insight_id: "lar_khong_co" }),
      "not_found",
    );
    await failure(() => api.insight.dismiss({ insight_id: "" }), "invalid_params");
  },
};

export const runScenarios: Scenario[] = [schedulesScenario, triggersScenario];
