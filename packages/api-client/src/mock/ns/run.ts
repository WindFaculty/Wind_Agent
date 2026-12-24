/**
 * Schedules, background runs, triggers, the attention inbox and insights.
 *
 * A schedule run moves queued -> running -> done (or failed at its token cap)
 * on the virtual clock, publishing `run.updated` on the `run` topic. Triggers
 * validate and store their configuration; polling never reaches the network in
 * the mock. Insights are a job whose result is the stored report.
 */
import type {
  AttentionItem,
  GithubPoll,
  InsightReport,
  ModelRef,
  Run,
  RunGetResult,
  RunEvent,
  RunIsolation,
  RunState,
  Schedule,
  ScheduleInput,
  SchedulePolicy,
  ScheduleTrigger,
  SessionMode,
  Trigger,
  TriggerInput,
  TriggerPollState,
  TriggerTemplate,
  Webhook,
} from "../../generated/types";
import type { CancelTimer } from "../clock";
import { fail, invalid } from "../fail";
import { newestFirst } from "../page";
import type { Handlers } from "../server";
import { DEFAULT_MODEL, type Store } from "../state";
import { modelExists } from "./model";
import { currentSetting } from "./setting";
import { workspaceExists } from "./workspace";

const RUN_START_MS = 50;
const RUN_DURATION_MS = 1_200;
const MOCK_RUN_TOKENS = 40;
const SUPPORTED_WEBHOOK_EVENTS: ReadonlySet<string> = new Set([
  "pull_request.opened",
  "pull_request.edited",
  "issues.opened",
  "issues.edited",
  "workflow_run.completed",
  "check_run.completed",
  "issue_comment.created",
  "pull_request_review_comment.created",
]);
const ACTIVE: ReadonlySet<RunState> = new Set([
  "queued",
  "running",
  "needs_approval",
  "interrupted",
]);

interface RunRecord {
  run: Run;
  prompt: string;
  model_ref?: ModelRef;
  mode: SessionMode;
  isolation: RunIsolation;
  delegate_agents: string[];
  mcp_servers: string[];
  timer?: CancelTimer | undefined;
}

interface TriggerRecord {
  trigger: Trigger;
  secret?: string;
}

interface RunStateStore {
  schedules: Map<string, Schedule>;
  runs: Map<string, RunRecord>;
  triggers: Map<string, TriggerRecord>;
  attentions: Map<string, AttentionItem>;
  insights: Map<string, InsightReport>;
  revision: number;
}

const stores = new WeakMap<Store, RunStateStore>();

function stateOf(store: Store): RunStateStore {
  let state = stores.get(store);
  if (!state) {
    state = {
      schedules: new Map(),
      runs: new Map(),
      triggers: new Map(),
      attentions: new Map(),
      insights: new Map(),
      revision: 0,
    };
    stores.set(store, state);
  }
  return state;
}

const publish = (store: Store, event: RunEvent): void => {
  store.bus.publish("run", event);
};

function bumpRevision(store: Store): number {
  const state = stateOf(store);
  state.revision += 1;
  return state.revision;
}

function trimRef(ref: ModelRef): ModelRef {
  return { ...ref };
}

function checkedSeconds(ms: number, field: string): void {
  if (!Number.isInteger(ms) || ms < 0 || ms % 1000 !== 0) {
    invalid(field, "Giá trị phải là bội số của 1000 mili giây.");
  }
}

function normalizeTrigger(trigger: ScheduleTrigger): ScheduleTrigger {
  if (trigger.type === "every") {
    checkedSeconds(trigger.every_ms, "trigger.every_ms");
    if (trigger.every_ms < 60_000) {
      invalid("trigger.every_ms", "Khoảng lặp phải ít nhất 60 giây.");
    }
    return { type: "every", every_ms: trigger.every_ms };
  }
  if (trigger.type === "at") {
    if (!Number.isInteger(trigger.at_ms) || trigger.at_ms < 0) {
      invalid("trigger.at_ms", "Mốc thời gian không hợp lệ.");
    }
    return { type: "at", at_ms: trigger.at_ms };
  }
  if (!trigger.expr.trim()) invalid("trigger.expr", "Biểu thức cron không được rỗng.");
  return {
    type: "cron",
    expr: trigger.expr,
    ...(trigger.timezone !== undefined && { timezone: trigger.timezone }),
  };
}

function normalizePolicy(policy: SchedulePolicy | undefined): SchedulePolicy {
  if (!policy) return {};
  const result: SchedulePolicy = {};
  if (policy.max_runs_per_day !== undefined) {
    if (!Number.isInteger(policy.max_runs_per_day) || policy.max_runs_per_day < 0) {
      invalid("policy.max_runs_per_day", "Số lần mỗi ngày không hợp lệ.");
    }
    result.max_runs_per_day = policy.max_runs_per_day;
  }
  if (policy.cooldown_ms !== undefined) {
    checkedSeconds(policy.cooldown_ms, "policy.cooldown_ms");
    result.cooldown_ms = policy.cooldown_ms;
  }
  if (policy.expires_at_ms !== undefined) {
    if (!Number.isInteger(policy.expires_at_ms) || policy.expires_at_ms < 0) {
      invalid("policy.expires_at_ms", "Thời điểm hết hạn không hợp lệ.");
    }
    result.expires_at_ms = policy.expires_at_ms;
  }
  return result;
}

function validateCeilings(input: ScheduleInput): void {
  if (input.per_run_max_turns !== undefined && input.per_run_max_turns <= 0) {
    invalid("per_run_max_turns", "Trần số lượt phải dương.");
  }
  if (input.per_run_max_tokens !== undefined && input.per_run_max_tokens <= 0) {
    invalid("per_run_max_tokens", "Trần token phải dương.");
  }
  if (input.per_run_timeout_ms !== undefined) {
    checkedSeconds(input.per_run_timeout_ms, "per_run_timeout_ms");
    if (input.per_run_timeout_ms <= 0) {
      invalid("per_run_timeout_ms", "Trần thời gian phải dương.");
    }
  }
}

function nextDue(trigger: ScheduleTrigger, now: number): number | undefined {
  if (trigger.type === "at") return trigger.at_ms;
  if (trigger.type === "every") return now + trigger.every_ms;
  return undefined;
}

function scheduleFromInput(
  input: ScheduleInput,
  existing: Schedule | undefined,
  store: Store,
  id: string,
): Schedule {
  const now = store.now();
  const trigger = normalizeTrigger(input.trigger);
  const sameTrigger =
    existing !== undefined && JSON.stringify(existing.trigger) === JSON.stringify(trigger);
  const due = sameTrigger ? existing.next_run_at_ms : nextDue(trigger, now);
  const schedule: Schedule = {
    schedule_id: id,
    name: input.name,
    enabled: input.enabled,
    paused: existing?.paused ?? false,
    trigger,
    workspace_id: input.workspace_id,
    prompt: input.prompt,
    ...(input.model_ref !== undefined && { model_ref: trimRef(input.model_ref) }),
    mode: input.mode ?? "normal",
    isolation: input.isolation ?? "worktree",
    delegate_agents: [...(input.delegate_agents ?? [])],
    mcp_servers: [...(input.mcp_servers ?? [])],
    ...(input.per_run_max_turns !== undefined && { per_run_max_turns: input.per_run_max_turns }),
    ...(input.per_run_max_tokens !== undefined && {
      per_run_max_tokens: input.per_run_max_tokens,
    }),
    ...(input.per_run_timeout_ms !== undefined && {
      per_run_timeout_ms: input.per_run_timeout_ms,
    }),
    policy: normalizePolicy(input.policy),
    session_reuse: input.session_reuse ?? "fresh",
    ...(due !== undefined && { next_run_at_ms: due }),
    ...(existing?.last_run_at_ms !== undefined && { last_run_at_ms: existing.last_run_at_ms }),
    ...(existing?.last_outcome !== undefined && { last_outcome: existing.last_outcome }),
    run_count: existing?.run_count ?? 0,
    skipped_count: existing?.skipped_count ?? 0,
    warnings: existing?.warnings ?? [],
    created_ms: existing?.created_ms ?? now,
    updated_ms: now,
    revision: bumpRevision(store),
  };
  return schedule;
}

const findSchedule = (state: RunStateStore, id: string): Schedule =>
  state.schedules.get(id) ?? fail("not_found", "Không tìm thấy lịch này.");

const findRun = (state: RunStateStore, id: string): RunRecord =>
  state.runs.get(id) ?? fail("not_found", "Không tìm thấy lần chạy này.");

function publishRun(store: Store, record: RunRecord): void {
  // The event carries a copy; later changes to the record do not rewrite it.
  publish(store, { type: "run.updated", data: { ...record.run } });
}

function publishSchedule(store: Store, schedule: Schedule): void {
  publish(store, { type: "schedule.updated", data: { ...schedule } });
}

function putSchedule(store: Store, schedule: Schedule): Schedule {
  stateOf(store).schedules.set(schedule.schedule_id, schedule);
  publishSchedule(store, schedule);
  return schedule;
}

function markScheduleOutcome(
  store: Store,
  scheduleId: string,
  outcome: RunState,
  at: number,
): void {
  const state = stateOf(store);
  const schedule = state.schedules.get(scheduleId);
  if (!schedule) return;
  putSchedule(store, {
    ...schedule,
    last_outcome: outcome,
    last_run_at_ms: at,
    updated_ms: at,
    revision: bumpRevision(store),
  });
}

function finishRun(
  store: Store,
  record: RunRecord,
  state: "done" | "failed",
  extra: { stop_reason?: string; error?: string } = {},
): void {
  if (record.run.state !== "running" && record.run.state !== "queued") return;
  record.timer?.();
  delete record.timer;
  const now = store.now();
  record.run = {
    ...record.run,
    state,
    turns_used: 1,
    tokens_used: MOCK_RUN_TOKENS,
    finished_ms: now,
    ...extra,
  };
  publishRun(store, record);
  markScheduleOutcome(store, record.run.schedule_id, state, now);
}

function startRun(store: Store, record: RunRecord): void {
  record.timer?.();
  record.timer = store.clock.schedule(RUN_START_MS, () => {
    if (record.run.state !== "queued") return;
    const now = store.now();
    const state = stateOf(store);
    const schedule = state.schedules.get(record.run.schedule_id);
    const session = store.addSession({
      workspace_id: record.run.workspace_id,
      model_ref: record.model_ref ?? schedule?.model_ref ?? DEFAULT_MODEL,
      title: schedule?.name ?? "Chạy nền",
    });
    record.run = {
      ...record.run,
      state: "running",
      started_ms: now,
      session_id: session.session.session_id,
    };
    publishRun(store, record);
    record.timer = store.clock.schedule(RUN_DURATION_MS, () => {
      const current = state.schedules.get(record.run.schedule_id);
      if (
        current?.per_run_max_tokens !== undefined &&
        current.per_run_max_tokens < MOCK_RUN_TOKENS
      ) {
        finishRun(store, record, "failed", {
          stop_reason: "token cap",
          error: "Đã chạm trần token của lần chạy.",
        });
        return;
      }
      finishRun(store, record, "done");
    });
  });
}

function createRun(store: Store, schedule: Schedule): RunRecord {
  const now = store.now();
  const record: RunRecord = {
    run: {
      run_id: store.id("run"),
      schedule_id: schedule.schedule_id,
      workspace_id: schedule.workspace_id,
      state: "queued",
      due_at_ms: now,
      catch_up: false,
      attempt: 1,
      turns_used: 0,
      tokens_used: 0,
      cost_usd: "0",
      merge_state: "none",
    },
    prompt: schedule.prompt,
    ...(schedule.model_ref !== undefined && { model_ref: trimRef(schedule.model_ref) }),
    mode: schedule.mode,
    isolation: schedule.isolation,
    delegate_agents: [...schedule.delegate_agents],
    mcp_servers: [...schedule.mcp_servers],
  };
  return record;
}

function runDetail(record: RunRecord): RunGetResult {
  return {
    run: { ...record.run },
    prompt: record.prompt,
    ...(record.model_ref !== undefined && { model_ref: trimRef(record.model_ref) }),
    mode: record.mode,
    isolation: record.isolation,
    delegate_agents: [...record.delegate_agents],
    mcp_servers: [...record.mcp_servers],
  };
}

function runConflict(record: RunRecord): never {
  fail("invalid_state", "Lần chạy không ở trạng thái làm được việc này.", {
    state: record.run.state,
  });
}

function runNow(store: Store, scheduleId: string): RunRecord {
  const state = stateOf(store);
  const schedule = findSchedule(state, scheduleId);
  for (const record of state.runs.values()) {
    if (record.run.schedule_id === scheduleId && ACTIVE.has(record.run.state)) {
      fail("invalid_state", "Lịch đang có một lần chạy chưa xong.", {
        state: record.run.state,
      });
    }
  }
  const record = createRun(store, schedule);
  state.runs.set(record.run.run_id, record);
  publishRun(store, record);
  startRun(store, record);
  return record;
}

function cancelRun(store: Store, record: RunRecord): Run {
  if (
    record.run.state !== "queued" &&
    record.run.state !== "running" &&
    record.run.state !== "needs_approval" &&
    record.run.state !== "interrupted"
  ) {
    runConflict(record);
  }
  record.timer?.();
  delete record.timer;
  record.run = {
    ...record.run,
    state: "cancelled",
    finished_ms: store.now(),
  };
  publishRun(store, record);
  return { ...record.run };
}

function retryRun(store: Store, record: RunRecord): Run {
  if (record.run.state !== "failed" && record.run.state !== "interrupted") {
    runConflict(record);
  }
  record.timer?.();
  delete record.timer;
  record.run = {
    ...record.run,
    state: "queued",
    attempt: record.run.attempt + 1,
  };
  delete record.run.started_ms;
  delete record.run.finished_ms;
  delete record.run.stop_reason;
  delete record.run.error;
  publishRun(store, record);
  startRun(store, record);
  return { ...record.run };
}

function validateLogin(login: string): boolean {
  return /^[a-z0-9](?:[a-z0-9-]{0,37}[a-z0-9])?$/.test(login);
}

function validRepoSlug(repo: string): boolean {
  const parts = repo.split("/");
  if (parts.length !== 2) return false;
  const [owner, name] = parts as [string, string];
  const valid = (part: string) =>
    part.length > 0 &&
    part.length <= 100 &&
    !part.startsWith("-") &&
    !part.startsWith(".") &&
    !part.includes("..") &&
    /^[A-Za-z0-9._-]+$/.test(part);
  return valid(owner) && valid(name);
}

function normalizeGithubPoll(poll: GithubPoll): GithubPoll {
  if (!validRepoSlug(poll.repo)) {
    invalid("github_poll.repo", "Kho phải có dạng owner/name hợp lệ.");
  }
  if (poll.events.length === 0) {
    invalid("github_poll.events", "Danh sách sự kiện không được rỗng.");
  }
  if (poll.poll_interval_ms !== undefined) {
    checkedSeconds(poll.poll_interval_ms, "github_poll.poll_interval_ms");
    if (poll.poll_interval_ms !== 0 && (poll.poll_interval_ms < 1000 || poll.poll_interval_ms > 3_600_000)) {
      invalid("github_poll.poll_interval_ms", "Chu kỳ thăm dò ngoài khoảng cho phép.");
    }
  }
  const mention = poll.mention_login?.trim().toLowerCase();
  if (mention !== undefined && !validateLogin(mention)) {
    invalid("github_poll.mention_login", "Login GitHub không hợp lệ.");
  }
  return {
    repo: poll.repo,
    events: [...poll.events],
    ...(poll.branch !== undefined && { branch: poll.branch }),
    ...(poll.poll_interval_ms !== undefined && { poll_interval_ms: poll.poll_interval_ms }),
    ...(mention !== undefined && { mention_login: mention }),
  };
}

function normalizeWebhook(webhook: Webhook): Webhook {
  for (const key of webhook.event_filter) {
    if (!SUPPORTED_WEBHOOK_EVENTS.has(key)) {
      invalid("webhook.event_filter", `Sự kiện chưa hỗ trợ: ${key}`);
    }
  }
  const mention = webhook.mention_login?.trim().toLowerCase();
  if (mention !== undefined && !validateLogin(mention)) {
    invalid("webhook.mention_login", "Login GitHub không hợp lệ.");
  }
  return {
    event_filter: [...webhook.event_filter],
    ...(mention !== undefined && { mention_login: mention }),
  };
}

function normalizeTemplate(template: TriggerTemplate): TriggerTemplate {
  const runner = template.runner.trim();
  if (!runner) invalid("template.runner", "Trình chạy không được rỗng.");
  if (runner !== "internal" && template.isolation !== "worktree") {
    invalid("template.isolation", "Trình chạy ngoài chỉ chạy trong worktree.");
  }
  if (!template.objective_template.trim() || template.objective_template.length > 1000) {
    invalid("template.objective_template", "Mục tiêu phải từ 1 đến 1000 ký tự.");
  }
  if (!template.task_title_template.trim() || template.task_title_template.length > 300) {
    invalid("template.task_title_template", "Tiêu đề phải từ 1 đến 300 ký tự.");
  }
  if (!template.task_spec_template.trim() || template.task_spec_template.length > 64 * 1024) {
    invalid("template.task_spec_template", "Mô tả việc phải từ 1 đến 64 KiB.");
  }
  if (!template.task_spec_template.includes("{untrusted_content}")) {
    invalid(
      "template.task_spec_template",
      "Mô tả việc phải chứa {untrusted_content} để bọc nội dung sự kiện.",
    );
  }
  if (!Number.isInteger(template.max_runs_per_hour) || template.max_runs_per_hour < 0 || template.max_runs_per_hour > 1000) {
    invalid("template.max_runs_per_hour", "Tối đa 1000 lần mỗi giờ.");
  }
  checkedSeconds(template.cooldown_ms, "template.cooldown_ms");
  if (template.cooldown_ms > 86_400_000) {
    invalid("template.cooldown_ms", "Thời gian chờ tối đa 86400 giây.");
  }
  return {
    objective_template: template.objective_template,
    task_title_template: template.task_title_template,
    task_spec_template: template.task_spec_template,
    runner,
    isolation: template.isolation,
    ...(template.model_ref !== undefined && { model_ref: trimRef(template.model_ref) }),
    max_runs_per_hour: template.max_runs_per_hour,
    cooldown_ms: template.cooldown_ms,
  };
}

function normalizeActors(actors: string[]): string[] {
  const normalized: string[] = [];
  for (const raw of actors) {
    const login = raw.trim().toLowerCase();
    if (!validateLogin(login)) {
      invalid("allowed_actors", `Login GitHub không hợp lệ: ${raw}`);
    }
    if (!normalized.includes(login)) normalized.push(login);
  }
  if (normalized.length === 0) {
    invalid("allowed_actors", "Cần ít nhất một login GitHub được phép.");
  }
  if (normalized.length > 100) {
    invalid("allowed_actors", "Tối đa 100 login.");
  }
  return normalized;
}

function triggerView(record: TriggerRecord): Trigger {
  return { ...record.trigger };
}

function defaultPoll(now: number): TriggerPollState {
  return {
    next_poll_at_ms: now,
    runs_created: 0,
    consecutive_failures: 0,
    auth_required: false,
  };
}

function buildTrigger(
  input: TriggerInput,
  existing: TriggerRecord | undefined,
  secret: string | undefined,
  store: Store,
  id: string,
): TriggerRecord {
  const name = input.name.trim();
  if (!name || name.length > 200) {
    invalid("name", "Tên trigger phải từ 1 đến 200 ký tự.");
  }
  const actors = normalizeActors(input.allowed_actors);
  const template = normalizeTemplate(input.template);
  let github_poll: GithubPoll | undefined;
  let webhook: Webhook | undefined;
  if (input.kind === "github_poll") {
    if (input.webhook !== undefined) {
      invalid("webhook", "Trigger github_poll không nhận cấu hình webhook.");
    }
    if (!input.github_poll) invalid("github_poll", "Trigger github_poll cần cấu hình github_poll.");
    if (secret !== undefined) {
      invalid("webhook_secret", "webhook_secret chỉ dùng cho trigger webhook.");
    }
    github_poll = normalizeGithubPoll(input.github_poll);
  } else {
    if (input.github_poll !== undefined) {
      invalid("github_poll", "Trigger webhook không nhận cấu hình github_poll.");
    }
    if (!input.webhook) invalid("webhook", "Trigger webhook cần cấu hình webhook.");
    webhook = normalizeWebhook(input.webhook);
    if (secret !== undefined) {
      if (!/^[\x20-\x7e]{16,256}$/.test(secret)) {
        invalid("webhook_secret", "Khóa webhook phải từ 16 đến 256 ký tự ASCII in được.");
      }
    } else if (!existing?.secret) {
      invalid("webhook_secret", "Trigger webhook cần webhook_secret khi tạo mới.");
    }
  }
  const now = store.now();
  const has_secret = input.kind === "webhook" && (secret !== undefined || existing?.secret !== undefined);
  const schedule_poll = github_poll?.poll_interval_ms;
  const setting = currentSetting(store);
  const interval_ms =
    schedule_poll !== undefined && schedule_poll > 0
      ? schedule_poll
      : setting.trigger.default_poll_interval_secs * 1000;
  const poll =
    input.kind === "github_poll"
      ? (existing?.trigger.poll && existing.trigger.github_poll
          ? {
              ...existing.trigger.poll,
              next_poll_at_ms: now + interval_ms,
            }
          : { ...defaultPoll(now), next_poll_at_ms: now + interval_ms })
      : undefined;
  const trigger: Trigger = {
    trigger_id: id,
    name,
    enabled: input.enabled,
    kind: input.kind,
    workspace_id: input.workspace_id,
    ...(github_poll && { github_poll }),
    ...(webhook && { webhook }),
    template,
    allowed_actors: actors,
    has_secret,
    ...(poll !== undefined && { poll }),
    created_ms: existing?.trigger.created_ms ?? now,
    updated_ms: now,
    revision: bumpRevision(store),
  };
  const keptSecret = secret !== undefined ? secret : existing?.secret;
  return {
    trigger,
    ...(keptSecret !== undefined && { secret: keptSecret }),
  };
}

function publishTrigger(store: Store, record: TriggerRecord): Trigger {
  const view = triggerView(record);
  publish(store, { type: "trigger.updated", data: view });
  return view;
}

function createInsight(store: Store): InsightReport {
  const setting = currentSetting(store);
  if (!setting.orchestration.enabled || !setting.insight.enabled) {
    fail("policy_denied", "Tính năng xem trước đang tắt.");
  }
  const now = store.now();
  const report: InsightReport = {
    insight_id: store.id("lar"),
    created_ms: now,
    trigger: "manual",
    ...(setting.insight.workspace_id !== undefined && {
      workspace_id: setting.insight.workspace_id,
    }),
    ...(setting.insight.model_ref !== undefined && {
      model_ref: trimRef(setting.insight.model_ref),
    }),
    status: "invalid_output",
    summary: "Mình đã làm xong việc bạn nhờ.",
    suggestions: [],
    input_counts: {
      runs: stateOf(store).runs.size,
      tasks: 0,
      gates: 0,
      workers: 0,
      messages: 0,
      approvals: 0,
      runs_awaiting_approval: 0,
      pull_requests: 0,
      checks: 0,
    },
  };
  stateOf(store).insights.set(report.insight_id, report);
  publish(store, { type: "insight.updated", data: report });
  return report;
}

/** On restart, unfinished runs become interrupted and their timers are dropped. */
export function interruptRuns(store: Store): void {
  const state = stores.get(store);
  if (!state) return;
  const now = store.now();
  for (const record of state.runs.values()) {
    record.timer?.();
    delete record.timer;
    if (record.run.state === "queued" || record.run.state === "running") {
      record.run = { ...record.run, state: "interrupted", finished_ms: now };
    }
  }
}

export const runHandlers = {
  "schedule.list": (params, { host }) => {
    const state = stateOf(host.store);
    const rows = [...state.schedules.values()].filter(
      (schedule) => !params.workspace_id || schedule.workspace_id === params.workspace_id,
    );
    const page = newestFirst(
      rows,
      (schedule) => [schedule.created_ms, schedule.schedule_id],
      params,
    );
    return {
      items: page.items.map((schedule) => ({ ...schedule })),
      ...(page.next_cursor !== undefined && { next_cursor: page.next_cursor }),
      watermark: host.bus.watermark("run"),
    };
  },

  "schedule.upsert": (params, { host }) => {
    const state = stateOf(host.store);
    const input = params.schedule;
    let existing: Schedule | undefined;
    if (input.schedule_id !== undefined) {
      if (params.expected_revision === undefined) {
        invalid("expected_revision", "Cần expected_revision khi sửa lịch đã có.");
      }
      existing = findSchedule(state, input.schedule_id);
      if (params.expected_revision !== existing.revision) {
        fail("conflict", "Dữ liệu đã đổi ở nơi khác. Hãy đọc lại rồi thử lại.", {
          current_revision: existing.revision,
        });
      }
    }
    validateCeilings(input);
    if (!workspaceExists(host.store, input.workspace_id)) {
      fail("not_found", "Không tìm thấy workspace.");
    }
    if (input.model_ref !== undefined && !modelExists(host.store, input.model_ref)) {
      invalid("model_ref", "Model không có trong catalog.");
    }
    const id = input.schedule_id ?? host.store.id("sched");
    return putSchedule(host.store, scheduleFromInput(input, existing, host.store, id));
  },

  "schedule.remove": ({ schedule_id }, { host }) => {
    const state = stateOf(host.store);
    findSchedule(state, schedule_id);
    for (const record of state.runs.values()) {
      if (record.run.schedule_id === schedule_id && ACTIVE.has(record.run.state)) {
        cancelRun(host.store, record);
      }
    }
    state.schedules.delete(schedule_id);
    publish(host.store, { type: "schedule.removed", data: { schedule_id } });
    return {};
  },

  "schedule.run_now": ({ schedule_id }, { host }) => {
    const record = runNow(host.store, schedule_id);
    return { ...record.run };
  },

  "schedule.pause": ({ schedule_id, paused }, { host }) => {
    const state = stateOf(host.store);
    const schedule = findSchedule(state, schedule_id);
    return putSchedule(host.store, {
      ...schedule,
      paused,
      updated_ms: host.store.now(),
      revision: bumpRevision(host.store),
    });
  },

  "schedule.background.set": ({ enabled }, { host }) => {
    const setting = currentSetting(host.store);
    setting.background = { ...setting.background, enabled };
    setting.revision += 1;
    return {};
  },

  "run.list": (params, { host }) => {
    const state = stateOf(host.store);
    const rows = [...state.runs.values()]
      .map((record) => record.run)
      .filter(
        (run) =>
          (!params.workspace_id || run.workspace_id === params.workspace_id) &&
          (!params.schedule_id || run.schedule_id === params.schedule_id) &&
          (!params.state || run.state === params.state),
      );
    const page = newestFirst(rows, (run) => [run.due_at_ms, run.run_id], params);
    return {
      items: page.items.map((run) => ({ ...run })),
      ...(page.next_cursor !== undefined && { next_cursor: page.next_cursor }),
      watermark: host.bus.watermark("run"),
    };
  },

  "run.get": ({ run_id }, { host }) => runDetail(findRun(stateOf(host.store), run_id)),

  "run.cancel": ({ run_id }, { host }) => cancelRun(host.store, findRun(stateOf(host.store), run_id)),

  "run.retry": ({ run_id }, { host }) => retryRun(host.store, findRun(stateOf(host.store), run_id)),

  "trigger.list": (params, { host }) => {
    const state = stateOf(host.store);
    const items = [...state.triggers.values()]
      .map(triggerView)
      .filter((trigger) => !params.workspace_id || trigger.workspace_id === params.workspace_id);
    return { items, watermark: host.bus.watermark("run") };
  },

  "trigger.upsert": (params, { host }) => {
    const state = stateOf(host.store);
    const input = params.trigger;
    let existing: TriggerRecord | undefined;
    if (input.trigger_id !== undefined) {
      if (params.expected_revision === undefined) {
        invalid("expected_revision", "Cần expected_revision khi sửa trigger đã có.");
      }
      existing = state.triggers.get(input.trigger_id);
      const current = existing?.trigger.revision ?? 0;
      if (params.expected_revision !== current) {
        fail("conflict", "Dữ liệu đã đổi ở nơi khác. Hãy đọc lại rồi thử lại.", {
          current_revision: current,
        });
      }
      if (!existing && !/^[a-z0-9][a-z0-9_-]{0,47}$/.test(input.trigger_id)) {
        invalid("trigger_id", "Mã trigger không hợp lệ.");
      }
    }
    if (!workspaceExists(host.store, input.workspace_id)) {
      fail("not_found", "Không tìm thấy workspace.");
    }
    if (
      input.template.runner.trim() === "internal" &&
      input.template.model_ref !== undefined &&
      !modelExists(host.store, input.template.model_ref)
    ) {
      invalid("template.model_ref", "Model không có trong catalog.");
    }
    const id = input.trigger_id ?? host.store.id("trg");
    const record = buildTrigger(input, existing, params.webhook_secret, host.store, id);
    state.triggers.set(id, record);
    return publishTrigger(host.store, record);
  },

  "trigger.remove": ({ trigger_id }, { host }) => {
    const state = stateOf(host.store);
    if (state.triggers.delete(trigger_id)) {
      publish(host.store, { type: "trigger.removed", data: { trigger_id } });
    }
    return {};
  },

  "trigger.poll": ({ trigger_id }, { host }) => {
    const state = stateOf(host.store);
    const setting = currentSetting(host.store);
    if (!setting.orchestration.enabled || !setting.trigger.enabled) {
      fail("policy_denied", "triggers đang tắt (orchestration.triggers.enabled=false)");
    }
    const record = state.triggers.get(trigger_id);
    if (!record) fail("not_found", "Không tìm thấy trigger.");
    if (!record.trigger.enabled) {
      return {
        status: "disabled",
        events: 0,
        runs_created: 0,
        error: "triggers disabled",
      } as const;
    }
    if (record.trigger.kind === "webhook") {
      return {
        status: "error",
        events: 0,
        runs_created: 0,
        error: "trigger is not github_poll",
      } as const;
    }
    const now = host.store.now();
    const current = record.trigger.poll ?? defaultPoll(now);
    record.trigger = {
      ...record.trigger,
      updated_ms: now,
      revision: bumpRevision(host.store),
      poll: {
        ...current,
        last_poll_at_ms: now,
      },
    };
    publishTrigger(host.store, record);
    return {
      status: "polled",
      events: 0,
      runs_created: 0,
    } as const;
  },

  "attention.list": (_, { host }) => {
    const state = stateOf(host.store);
    const items = [...state.attentions.values()].map((item) => ({ ...item }));
    return { items, watermark: host.bus.watermark("run") };
  },

  "attention.dismiss": ({ attention_id }, { host }) => {
    const state = stateOf(host.store);
    if (!attention_id.trim()) invalid("attention_id", "Mã mục không được rỗng.");
    const item = state.attentions.get(attention_id);
    if (!item) fail("not_found", "Không tìm thấy mục cần xử lý.");
    if (item.dismissed_ms === undefined) {
      item.dismissed_ms = host.store.now();
      item.updated_ms = item.dismissed_ms;
      publish(host.store, { type: "attention.updated", data: { ...item } });
    }
    return { ...item };
  },

  "insight.list": (params, { host }) => {
    const state = stateOf(host.store);
    const items = [...state.insights.values()]
      .filter(
        (report) => !params.workspace_id || report.workspace_id === params.workspace_id,
      )
      .sort(
        (left, right) =>
          right.created_ms - left.created_ms || (left.insight_id < right.insight_id ? 1 : -1),
      )
      .map((report) => ({ ...report }));
    return { items, watermark: host.bus.watermark("run") };
  },

  "insight.run_now": (_, { host }) => {
    const { insight, orchestration } = currentSetting(host.store);
    if (!orchestration.enabled || !insight.enabled) {
      fail("invalid_state", "Quan sát định kỳ đang tắt. Hãy bật trong Cài đặt rồi chạy lại.");
    }
    const job_id = host.jobs.start("insight.run_now", "Xem trước việc đang chờ", () => {
      const report = createInsight(host.store);
      return report as unknown as Record<string, unknown>;
    });
    return { job_id };
  },

  "insight.dismiss": ({ insight_id }, { host }) => {
    const state = stateOf(host.store);
    if (!insight_id.trim()) invalid("insight_id", "Mã báo cáo không được rỗng.");
    const report = state.insights.get(insight_id);
    if (!report) fail("not_found", "Không tìm thấy báo cáo.");
    if (report.dismissed_ms === undefined) {
      report.dismissed_ms = host.store.now();
      publish(host.store, { type: "insight.updated", data: { ...report } });
    }
    return { ...report };
  },
} satisfies Handlers;
