import { describe, expect, test } from "bun:test";

import type { InsightReport, Run, Schedule } from "../../src/generated/types";
import { MOCK_WORKSPACE_ID } from "../../src/mock";
import { RpcFailure, connect } from "./harness";

const MODEL = { provider_id: "openrouter", model_id: "claude-sonnet" };

function scheduleInput(name: string, extra: Partial<Record<string, unknown>> = {}) {
  return {
    name,
    enabled: true,
    trigger: { type: "every" as const, every_ms: 86_400_000 },
    workspace_id: MOCK_WORKSPACE_ID,
    prompt: "Làm việc nền",
    model_ref: MODEL,
    mode: "normal" as const,
    isolation: "shared" as const,
    delegate_agents: [],
    mcp_servers: [],
    session_reuse: "fresh" as const,
    ...extra,
  };
}

function template() {
  return {
    objective_template: "Xử lý {event_type}",
    task_title_template: "Trigger {event_id}",
    task_spec_template: "Làm việc:\n{untrusted_content}",
    runner: "internal",
    isolation: "worktree" as const,
    model_ref: MODEL,
    max_runs_per_hour: 5,
    cooldown_ms: 0,
  };
}

describe("schedules, runs, triggers and insights", () => {
  test("a schedule run moves queued -> running -> done on the virtual clock", async () => {
    const host = await connect();
    const before = host.send("schedule.list", {});
    host.send("event.subscribe", { topics: [{ topic: "run", since: before.watermark }] });
    const created = host.send("schedule.upsert", { schedule: scheduleInput("Quét") });
    const started = host.send("schedule.run_now", { schedule_id: created.schedule_id });
    expect(started.state).toBe("queued");
    host.advance(50);
    expect(host.send("run.get", { run_id: started.run_id }).run).toMatchObject({
      state: "running",
      schedule_id: created.schedule_id,
    });
    host.advance(1200);
    const finished = host.send("run.get", { run_id: started.run_id });
    expect(finished.run).toMatchObject({
      state: "done",
      turns_used: 1,
      tokens_used: 40,
      merge_state: "none",
    });
    expect(finished.run.session_id).toBeString();
    expect(finished.prompt).toBe("Làm việc nền");
    const states = host.events
      .filter((event) => event.type === "run.updated")
      .map((event) => (event.data as Run).state);
    expect(states).toEqual(["queued", "running", "done"]);
    const listed = host.send("run.list", { schedule_id: created.schedule_id });
    expect(listed.items.map((run) => run.run_id)).toEqual([started.run_id]);
    // A finished run cannot be cancelled or retried.
    for (const method of ["run.cancel", "run.retry"] as const) {
      try {
        host.send(method, { run_id: started.run_id });
        throw new Error(`expected invalid_state from ${method}`);
      } catch (error) {
        expect(error).toBeInstanceOf(RpcFailure);
        expect((error as RpcFailure).data.code).toBe("invalid_state");
      }
    }
  });

  test("cancel stops the timer, removal cancels active runs and caps fail retries", async () => {
    const host = await connect();
    const since = host.send("schedule.list", {}).watermark;
    host.send("event.subscribe", { topics: [{ topic: "run", since }] });
    const slow = host.send("schedule.upsert", { schedule: scheduleInput("Chậm") });
    const started = host.send("schedule.run_now", { schedule_id: slow.schedule_id });
    host.advance(50);
    const cancelled = host.send("run.cancel", { run_id: started.run_id });
    expect(cancelled.state).toBe("cancelled");
    host.advance(5000);
    expect(host.send("run.get", { run_id: started.run_id }).run.state).toBe("cancelled");
    try {
      host.send("run.retry", { run_id: started.run_id });
      throw new Error("expected invalid_state");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_state");
    }
    // A second run while the first is active conflicts.
    const active = host.send("schedule.run_now", { schedule_id: slow.schedule_id });
    host.advance(50);
    try {
      host.send("schedule.run_now", { schedule_id: slow.schedule_id });
      throw new Error("expected invalid_state");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_state");
    }
    host.send("schedule.remove", { schedule_id: slow.schedule_id });
    expect(host.send("run.get", { run_id: active.run_id }).run.state).toBe("cancelled");
    expect(host.events.some((event) => event.type === "schedule.removed")).toBe(true);

    const capped = host.send("schedule.upsert", {
      schedule: scheduleInput("Trần", { per_run_max_tokens: 1 }),
    });
    const failing = host.send("schedule.run_now", { schedule_id: capped.schedule_id });
    host.advance(1250);
    const failed = host.send("run.get", { run_id: failing.run_id }).run;
    expect(failed.state).toBe("failed");
    expect(failed.stop_reason).toBeDefined();
    const retried = host.send("run.retry", { run_id: failing.run_id });
    expect(retried.attempt).toBe(2);
    host.advance(1250);
    expect(host.send("run.get", { run_id: failing.run_id }).run).toMatchObject({
      state: "failed",
      attempt: 2,
    });
  });

  test("schedule edits check revision, keep pause and paginate", async () => {
    const host = await connect();
    const first = host.send("schedule.upsert", { schedule: scheduleInput("Một") });
    const second = host.send("schedule.upsert", { schedule: scheduleInput("Hai") });
    expect(second.revision).not.toBe(first.revision);
    host.advance(10);
    const edit = { ...scheduleInput("Một sửa"), schedule_id: first.schedule_id };
    try {
      host.send("schedule.upsert", { schedule: edit });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
      expect((error as RpcFailure).data.details?.field).toBe("expected_revision");
    }
    const paused = host.send("schedule.pause", {
      schedule_id: first.schedule_id,
      paused: true,
    });
    expect(paused.paused).toBe(true);
    const kept = host.send("schedule.upsert", {
      schedule: { ...edit, name: "Một sửa hai" },
      expected_revision: paused.revision,
    });
    expect(kept.paused).toBe(true);
    // Omitted policy clears bounds.
    expect(kept.policy).toEqual({});
    try {
      host.send("schedule.upsert", {
        schedule: edit,
        expected_revision: first.revision,
      });
      throw new Error("expected conflict");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("conflict");
      expect((error as RpcFailure).data.details?.current_revision).toBe(kept.revision);
    }
    const page = host.send("schedule.list", { limit: 1 });
    expect(page.items).toHaveLength(1);
    expect(page.next_cursor).toBeString();
    const rest = host.send("schedule.list", { limit: 1, cursor: page.next_cursor as string });
    expect(rest.items).toHaveLength(1);
    expect(rest.next_cursor).toBeUndefined();
    expect(
      [...page.items, ...rest.items].map((schedule: Schedule) => schedule.schedule_id).sort(),
    ).toEqual([first.schedule_id, second.schedule_id].sort());
  });

  test("triggers validate, hide the secret and poll disabled or globally off", async () => {
    const host = await connect();
    const before = host.send("setting.get", {}).setting;
    const webhook = host.send("trigger.upsert", {
      trigger: {
        name: "Webhook",
        enabled: true,
        kind: "webhook",
        workspace_id: MOCK_WORKSPACE_ID,
        webhook: { event_filter: [] },
        template: template(),
        allowed_actors: ["Alice"],
      },
      webhook_secret: "hop-dong-thu-0123456789",
    });
    expect(webhook.has_secret).toBe(true);
    expect(webhook.allowed_actors).toEqual(["alice"]);
    expect(JSON.stringify(webhook)).not.toContain("hop-dong-thu-0123456789");
    // Triggers are off by default: poll is refused before looking at the trigger.
    try {
      host.send("trigger.poll", { trigger_id: webhook.trigger_id });
      throw new Error("expected policy_denied");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("policy_denied");
    }
    host.send("setting.update", {
      expected_revision: before.revision,
      trigger: { ...before.trigger, enabled: true },
    });
    expect(host.send("trigger.poll", { trigger_id: webhook.trigger_id }).status).toBe("error");
    const github = host.send("trigger.upsert", {
      trigger: {
        name: "Poll",
        enabled: false,
        kind: "github_poll",
        workspace_id: MOCK_WORKSPACE_ID,
        github_poll: {
          repo: "owner/repo",
          events: ["pr_opened"],
          poll_interval_ms: 120_000,
        },
        template: template(),
        allowed_actors: ["bob"],
      },
    });
    expect(github.github_poll?.poll_interval_ms).toBe(120_000);
    expect(github.poll).toMatchObject({ runs_created: 0, consecutive_failures: 0 });
    expect(host.send("trigger.poll", { trigger_id: github.trigger_id }).status).toBe("disabled");
    const listed = host.send("trigger.list", {});
    expect(listed.items).toHaveLength(2);
    const edited = host.send("trigger.upsert", {
      trigger: {
        name: "Webhook tắt",
        enabled: false,
        kind: "webhook",
        trigger_id: webhook.trigger_id,
        workspace_id: MOCK_WORKSPACE_ID,
        webhook: { event_filter: [] },
        template: template(),
        allowed_actors: ["alice"],
      },
      expected_revision: webhook.revision,
    });
    expect(edited.has_secret).toBe(true);
    expect(edited.revision).not.toBe(webhook.revision);
    host.send("trigger.remove", { trigger_id: webhook.trigger_id });
    host.send("trigger.remove", { trigger_id: webhook.trigger_id });
    try {
      host.send("trigger.poll", { trigger_id: webhook.trigger_id });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
  });

  test("insight is a job, dismiss is idempotent and the inbox starts empty", async () => {
    const host = await connect();
    const since = host.send("schedule.list", {}).watermark;
    host.send("event.subscribe", { topics: [{ topic: "run", since }] });
    expect(host.send("attention.list", {}).items).toEqual([]);
    const setting = host.send("setting.get", {}).setting;
    host.send("setting.update", {
      expected_revision: setting.revision,
      insight: {
        ...setting.insight,
        model_ref: MODEL,
        workspace_id: MOCK_WORKSPACE_ID,
      },
    });
    const accepted = host.send("insight.run_now", {});
    const queued = host.send("job.get", { job_id: accepted.job_id });
    expect(queued.state).toBe("running");
    host.advance(2500);
    const job = host.send("job.get", { job_id: accepted.job_id });
    expect(job.state).toBe("succeeded");
    const report = job.result as unknown as InsightReport;
    expect(report).toMatchObject({
      trigger: "manual",
      status: "invalid_output",
      workspace_id: MOCK_WORKSPACE_ID,
      model_ref: MODEL,
    });
    const updated = host.events
      .filter((event) => event.type === "insight.updated")
      .map((event) => event.data as InsightReport);
    expect(updated.some((entry) => entry.insight_id === report.insight_id)).toBe(true);
    const dismissed = host.send("insight.dismiss", { insight_id: report.insight_id });
    expect(dismissed.dismissed_ms).toBeNumber();
    const again = host.send("insight.dismiss", { insight_id: report.insight_id });
    expect(again.dismissed_ms).toBe(dismissed.dismissed_ms);
    expect(host.send("insight.list", { workspace_id: MOCK_WORKSPACE_ID }).items).toHaveLength(1);
    try {
      host.send("attention.dismiss", { attention_id: "attn_khong_co" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
    try {
      host.send("attention.dismiss", { attention_id: "" });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
  });
});
