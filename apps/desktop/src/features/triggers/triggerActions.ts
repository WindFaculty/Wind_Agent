import type {
  AgentInfo,
  AcpAgentInfo,
  GithubPollEvent,
  HostSettings,
  ModelRef,
  OrchTrigger,
  OrchTriggerInput,
  OrchTriggerListResult,
  OrchTriggerPollResult,
  OrchTriggerRemoveResult,
  OrchTriggerState,
  OrchTriggerUpsertParams,
  OrchTriggerUpsertResult,
  OrchestrationSettings,
  TriggerId,
  TriggerKind,
  TriggerSettings,
  TriggerTemplate,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { useSettingsStore } from "../../state/settingsStore";

export const GITHUB_POLL_EVENTS: readonly GithubPollEvent[] = [
  "pr_opened",
  "check_failed",
  "mention",
];

export const WEBHOOK_EVENTS: readonly string[] = [
  "pull_request.opened",
  "pull_request.edited",
  "issues.opened",
  "issues.edited",
  "workflow_run.completed",
  "check_run.completed",
  "issue_comment.created",
  "pull_request_review_comment.created",
];

export const META_TEMPLATE_VARIABLES: readonly string[] = [
  "event_type",
  "event_id",
  "actor",
  "repo",
  "title",
  "url",
  "trigger_id",
  "trigger_name",
];

export const SPEC_TEMPLATE_VARIABLES: readonly string[] = [
  ...META_TEMPLATE_VARIABLES,
  "untrusted_content",
];

export const DEFAULT_TRIGGER_SETTINGS: Required<TriggerSettings> = {
  enabled: false,
  webhook_bind: "127.0.0.1",
  webhook_port: 0,
  webhook_rate_limit_per_min: 60,
  default_poll_interval_secs: 60,
};

export interface TriggerDraft {
  id?: TriggerId;
  name: string;
  enabled: boolean;
  kind: TriggerKind;
  workspace_id: string;
  repo: string;
  events: GithubPollEvent[];
  branch: string;
  poll_interval_secs: string;
  mention_login: string;
  event_filter: string[];
  webhook_secret: string;
  webhook_bind: string;
  webhook_port: string;
  webhook_rate_limit_per_min: string;
  allowed_actors: string;
  objective_template: string;
  task_title_template: string;
  task_spec_template: string;
  agent: string;
  isolation: "shared" | "worktree";
  model_ref?: ModelRef;
  max_runs_per_hour: string;
  cooldown_secs: string;
}

export type TriggerField =
  | "name"
  | "workspace_id"
  | "allowed_actors"
  | "repo"
  | "events"
  | "branch"
  | "poll_interval_secs"
  | "mention_login"
  | "event_filter"
  | "webhook_secret"
  | "webhook_bind"
  | "webhook_port"
  | "webhook_rate_limit_per_min"
  | "objective_template"
  | "task_title_template"
  | "task_spec_template"
  | "agent"
  | "isolation"
  | "max_runs_per_hour"
  | "cooldown_secs"
  | "form";

export type TriggerErrors = Partial<Record<TriggerField, string>>;

export interface TriggerDraftOptions {
  editing: boolean;
  hasSecret: boolean;
  externalWorkersEnabled: boolean;
}

export interface ExternalAgentChoice {
  id: string;
  label: string;
  description?: string;
}

export const FALLBACK_EXTERNAL_AGENTS: readonly ExternalAgentChoice[] = [
  { id: "codex", label: "Codex" },
  { id: "claude_code", label: "Claude Code" },
];

export function effectiveTriggerSettings(settings: HostSettings): Required<TriggerSettings> {
  const triggers = settings.orchestration?.triggers;
  return {
    enabled: triggers?.enabled ?? DEFAULT_TRIGGER_SETTINGS.enabled,
    webhook_bind: triggers?.webhook_bind ?? DEFAULT_TRIGGER_SETTINGS.webhook_bind,
    webhook_port: triggers?.webhook_port ?? DEFAULT_TRIGGER_SETTINGS.webhook_port,
    webhook_rate_limit_per_min:
      triggers?.webhook_rate_limit_per_min ?? DEFAULT_TRIGGER_SETTINGS.webhook_rate_limit_per_min,
    default_poll_interval_secs:
      triggers?.default_poll_interval_secs ?? DEFAULT_TRIGGER_SETTINGS.default_poll_interval_secs,
  };
}

export function orchestrationEnabled(settings: HostSettings): boolean {
  return settings.orchestration?.enabled === true;
}

export function externalWorkersEnabled(settings: HostSettings): boolean {
  // Backend `effective_orchestration_external_workers_enabled` defaults to true
  // when the field (or the whole orchestration block) is absent.
  return settings.orchestration?.external_workers_enabled ?? true;
}

export function blankTriggerDraft(
  workspaceId = "",
  listener: Required<TriggerSettings> = DEFAULT_TRIGGER_SETTINGS,
): TriggerDraft {
  return {
    name: "",
    enabled: true,
    kind: "github_poll",
    workspace_id: workspaceId,
    repo: "",
    events: ["pr_opened"],
    branch: "",
    poll_interval_secs: "0",
    mention_login: "",
    event_filter: [],
    webhook_secret: "",
    webhook_bind: listener.webhook_bind,
    webhook_port: String(listener.webhook_port),
    webhook_rate_limit_per_min: String(listener.webhook_rate_limit_per_min),
    allowed_actors: "",
    objective_template: "Xử lý sự kiện {event_type} của {repo}: {title}",
    task_title_template: "Trigger {trigger_name}: {title}",
    task_spec_template: "Sự kiện {event_type} từ {repo} do {actor} kích hoạt.\n\n{untrusted_content}",
    agent: "internal",
    isolation: "worktree",
    max_runs_per_hour: "10",
    cooldown_secs: "30",
  };
}

export function draftFromTrigger(
  trigger: OrchTrigger,
  listener: Required<TriggerSettings> = DEFAULT_TRIGGER_SETTINGS,
): TriggerDraft {
  const poll = trigger.github_poll;
  const webhook = trigger.webhook;
  return {
    id: trigger.id,
    name: trigger.name,
    enabled: trigger.enabled,
    kind: trigger.kind,
    workspace_id: trigger.workspace_id,
    repo: poll?.repo ?? "",
    events: poll?.events?.length ? [...poll.events] : ["pr_opened"],
    branch: poll?.branch ?? "",
    poll_interval_secs: String(poll?.poll_interval_secs ?? 0),
    mention_login: poll?.mention_login ?? webhook?.mention_login ?? "",
    event_filter: webhook?.event_filter ? [...webhook.event_filter] : [],
    webhook_secret: "",
    webhook_bind: listener.webhook_bind,
    webhook_port: String(listener.webhook_port),
    webhook_rate_limit_per_min: String(listener.webhook_rate_limit_per_min),
    allowed_actors: trigger.allowed_actors.join(", "),
    objective_template: trigger.template.objective_template,
    task_title_template: trigger.template.task_title_template,
    task_spec_template: trigger.template.task_spec_template,
    agent: trigger.template.agent ?? "internal",
    isolation: trigger.template.isolation ?? "worktree",
    ...(trigger.template.model_ref ? { model_ref: trigger.template.model_ref } : {}),
    max_runs_per_hour: String(trigger.template.max_runs_per_hour ?? 10),
    cooldown_secs: String(trigger.template.cooldown_secs ?? 30),
  };
}

export function validLogin(value: string): boolean {
  return /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$/.test(value);
}

export function validRepoSlug(value: string): boolean {
  const parts = value.split("/");
  if (parts.length !== 2) return false;
  const [owner, name] = parts;
  if (!owner || !name || owner.length > 100 || name.length > 100) return false;
  return [owner, name].every(
    (part) =>
      !part.startsWith("-") &&
      !part.startsWith(".") &&
      !part.includes("..") &&
      /^[A-Za-z0-9._-]+$/.test(part),
  );
}

export function validBranch(value: string): boolean {
  const hasForbiddenChar = Array.from(value).some((char) => {
    const code = char.charCodeAt(0);
    return code <= 0x1f || code === 0x7f || char === " ";
  });
  return (
    value.length > 0 &&
    value.length <= 255 &&
    value === value.trim() &&
    !value.startsWith("-") &&
    !value.includes("..") &&
    !hasForbiddenChar
  );
}

export function parseAllowedActors(raw: string): { actors: string[]; invalid: string[] } {
  const actors: string[] = [];
  const invalid: string[] = [];
  const seen = new Set<string>();
  for (const token of raw.split(/[\s,]+/)) {
    const login = token.trim().toLowerCase();
    if (!login) continue;
    if (!validLogin(login)) {
      invalid.push(token);
      continue;
    }
    if (!seen.has(login)) {
      seen.add(login);
      actors.push(login);
    }
  }
  return { actors, invalid };
}

export function parseUnsignedInteger(
  raw: string,
  minimum: number,
  maximum: number,
): number | null {
  if (!/^\d+$/.test(raw)) return null;
  const value = Number(raw);
  if (!Number.isSafeInteger(value) || value < minimum || value > maximum) return null;
  return value;
}

function validateTemplatePlaceholders(
  value: string,
  allowed: readonly string[],
  fieldLabel: string,
  key: "objective_template" | "task_title_template" | "task_spec_template",
  errors: TriggerErrors,
): void {
  let rest = value;
  for (;;) {
    const start = rest.indexOf("{");
    if (start < 0) return;
    const after = rest.slice(start + 1);
    const end = after.indexOf("}");
    if (end < 0) {
      errors[key] = vi.triggers.errors.templateUnclosed(fieldLabel);
      return;
    }
    const name = after.slice(0, end);
    if (!allowed.includes(name)) {
      errors[key] = vi.triggers.errors.templateUnknownVar(fieldLabel, name);
      return;
    }
    rest = after.slice(end + 1);
  }
}

export function validateTriggerDraft(
  draft: TriggerDraft,
  options: TriggerDraftOptions,
): TriggerErrors {
  const errors: TriggerErrors = {};
  const strings = vi.triggers;
  const name = draft.name.trim();
  if (name.length === 0 || Array.from(name).length > 200) errors.name = strings.errors.nameRequired;
  if (!draft.workspace_id.trim()) errors.workspace_id = strings.errors.workspaceRequired;

  const { actors, invalid } = parseAllowedActors(draft.allowed_actors);
  if (actors.length === 0) {
    errors.allowed_actors = invalid[0]
      ? strings.errors.allowedActorsInvalid(invalid[0])
      : strings.errors.allowedActorsRequired;
  } else if (invalid.length > 0) {
    errors.allowed_actors = strings.errors.allowedActorsInvalid(invalid[0]!);
  } else if (actors.length > 100) {
    errors.allowed_actors = strings.errors.allowedActorsTooMany;
  }

  if (draft.kind === "github_poll") {
    if (!validRepoSlug(draft.repo.trim())) errors.repo = strings.errors.repoInvalid;
    if (draft.events.length === 0) errors.events = strings.errors.eventsRequired;
    if (draft.branch.length > 0 && !validBranch(draft.branch)) errors.branch = strings.errors.branchInvalid;
    if (parseUnsignedInteger(draft.poll_interval_secs, 0, 3600) === null) {
      errors.poll_interval_secs = strings.errors.pollIntervalInvalid;
    }
    const mention = draft.mention_login.trim();
    if (mention.length > 0 && !validLogin(mention)) {
      errors.mention_login = strings.errors.mentionLoginInvalid;
    }
  } else {
    for (const key of draft.event_filter) {
      if (!WEBHOOK_EVENTS.includes(key)) {
        errors.event_filter = strings.errors.webhookEventUnsupported(key);
        break;
      }
    }
    const mention = draft.mention_login.trim();
    if (mention.length > 0 && !validLogin(mention)) {
      errors.mention_login = strings.errors.mentionLoginInvalid;
    }
    if (draft.webhook_bind !== "127.0.0.1" && draft.webhook_bind !== "::1") {
      errors.webhook_bind = strings.errors.webhookBindInvalid;
    }
    if (parseUnsignedInteger(draft.webhook_port, 0, 65535) === null) {
      errors.webhook_port = strings.errors.webhookPortInvalid;
    }
    if (parseUnsignedInteger(draft.webhook_rate_limit_per_min, 1, 600) === null) {
      errors.webhook_rate_limit_per_min = strings.errors.webhookRateInvalid;
    }
    const secret = draft.webhook_secret;
    if (secret.length === 0) {
      if (!options.editing || !options.hasSecret) {
        errors.webhook_secret = strings.errors.secretRequired;
      }
    } else if (!validWebhookSecret(secret)) {
      errors.webhook_secret = strings.errors.secretInvalid;
    }
  }

  const objective = draft.objective_template;
  if (objective.trim().length === 0 || Array.from(objective).length > 1000) {
    errors.objective_template = strings.errors.objectiveRequired;
  } else {
    validateTemplatePlaceholders(
      objective,
      META_TEMPLATE_VARIABLES,
      strings.form.objective,
      "objective_template",
      errors,
    );
  }
  const title = draft.task_title_template;
  if (title.trim().length === 0 || Array.from(title).length > 300) {
    errors.task_title_template = strings.errors.titleRequired;
  } else {
    validateTemplatePlaceholders(
      title,
      META_TEMPLATE_VARIABLES,
      strings.form.taskTitle,
      "task_title_template",
      errors,
    );
  }
  const spec = draft.task_spec_template;
  if (spec.trim().length === 0 || new TextEncoder().encode(spec).length > 64 * 1024) {
    errors.task_spec_template = strings.errors.specRequired;
  } else if (!spec.includes("{untrusted_content}")) {
    errors.task_spec_template = strings.errors.specUntrustedRequired;
  } else {
    validateTemplatePlaceholders(
      spec,
      SPEC_TEMPLATE_VARIABLES,
      strings.form.taskSpec,
      "task_spec_template",
      errors,
    );
  }

  const agent = draft.agent.trim();
  const validAgent =
    agent === "internal" ||
    agent === "codex" ||
    agent === "claude_code" ||
    (agent.startsWith("acp:") && agent.slice(4).trim().length > 0);
  if (!validAgent) {
    errors.agent = strings.errors.agentUnsupported;
  } else if (agent !== "internal" && !options.externalWorkersEnabled) {
    errors.agent = strings.errors.externalWorkersDisabled;
  }
  if (agent !== "internal" && draft.isolation !== "worktree") {
    errors.isolation = strings.errors.isolationWorktreeRequired;
  }
  if (parseUnsignedInteger(draft.max_runs_per_hour, 0, 1000) === null) {
    errors.max_runs_per_hour = strings.errors.maxRunsInvalid;
  }
  if (parseUnsignedInteger(draft.cooldown_secs, 0, 86_400) === null) {
    errors.cooldown_secs = strings.errors.cooldownInvalid;
  }
  return errors;
}

export function validWebhookSecret(value: string): boolean {
  if (value.length < 16 || value.length > 256) return false;
  return Array.from(value).every((char) => {
    const code = char.charCodeAt(0);
    return code >= 0x21 && code <= 0x7e;
  });
}

export function buildTriggerInput(draft: TriggerDraft): OrchTriggerInput {
  const { actors } = parseAllowedActors(draft.allowed_actors);
  const mention = draft.mention_login.trim().toLowerCase();
  const template: TriggerTemplate = {
    objective_template: draft.objective_template,
    task_title_template: draft.task_title_template,
    task_spec_template: draft.task_spec_template,
    agent: draft.agent.trim(),
    isolation: draft.isolation,
    ...(draft.model_ref ? { model_ref: draft.model_ref } : {}),
    max_runs_per_hour: Number(draft.max_runs_per_hour),
    cooldown_secs: Number(draft.cooldown_secs),
  };
  const input: OrchTriggerInput = {
    ...(draft.id ? { id: draft.id } : {}),
    name: draft.name.trim(),
    enabled: draft.enabled,
    kind: draft.kind,
    workspace_id: draft.workspace_id.trim(),
    template,
    allowed_actors: actors,
  };
  if (draft.kind === "github_poll") {
    const branch = draft.branch.trim();
    input.github_poll = {
      repo: draft.repo.trim(),
      events: [...draft.events],
      ...(branch ? { branch } : {}),
      poll_interval_secs: Number(draft.poll_interval_secs),
      ...(mention ? { mention_login: mention } : {}),
    };
  } else {
    input.webhook = {
      event_filter: [...draft.event_filter],
      ...(mention ? { mention_login: mention } : {}),
    };
  }
  return input;
}

export function buildTriggerUpsertParams(draft: TriggerDraft): OrchTriggerUpsertParams {
  const params: OrchTriggerUpsertParams = { trigger: buildTriggerInput(draft) };
  if (draft.kind === "webhook" && draft.webhook_secret.length > 0) {
    params.webhook_secret = draft.webhook_secret;
  }
  return params;
}

export function draftListenerPatch(draft: TriggerDraft): Partial<TriggerSettings> {
  return {
    webhook_bind: draft.webhook_bind,
    webhook_port: Number(draft.webhook_port),
    webhook_rate_limit_per_min: Number(draft.webhook_rate_limit_per_min),
  };
}

function orchestrationWithTriggers(
  current: HostSettings,
  triggers: TriggerSettings,
): OrchestrationSettings {
  return { ...current.orchestration, triggers };
}

export function saveTriggersEnabled(
  host: HostClient,
  enabled: boolean,
): Promise<HostSettings> {
  return useSettingsStore.getState().updateFresh(host, (current) => ({
    ...current,
    orchestration: orchestrationWithTriggers(current, {
      ...effectiveTriggerSettings(current),
      enabled,
    }),
  }));
}

export function saveTriggerListener(
  host: HostClient,
  draft: TriggerDraft,
): Promise<HostSettings> {
  return useSettingsStore.getState().updateFresh(host, (current) => ({
    ...current,
    orchestration: orchestrationWithTriggers(current, {
      ...effectiveTriggerSettings(current),
      ...draftListenerPatch(draft),
    }),
  }));
}

export function listTriggers(host: HostClient): Promise<OrchTriggerListResult> {
  return host.call("orch/trigger.list", {});
}

export function upsertTrigger(
  host: HostClient,
  params: OrchTriggerUpsertParams,
): Promise<OrchTriggerUpsertResult> {
  return host.call("orch/trigger.upsert", params);
}

export function removeTrigger(host: HostClient, triggerId: TriggerId): Promise<OrchTriggerRemoveResult> {
  return host.call("orch/trigger.remove", { trigger_id: triggerId });
}

export function pollTrigger(host: HostClient, triggerId: TriggerId): Promise<OrchTriggerPollResult> {
  return host.call("orch/trigger.poll", { trigger_id: triggerId });
}

export function triggerErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof RpcCallError) {
    const message = error.message.replace(
      /^(invalid_params|policy_denied|not_found|internal|conflict|workspace_busy):\s*/i,
      "",
    );
    if (message.trim().length > 0) return message;
  }
  return fallback;
}

export function formatPollResult(result: OrchTriggerPollResult): string {
  const status = vi.triggers.pollStatus;
  let text = "";
  if (result.status === "polled") {
    text = status.polled(result.events ?? 0, result.runs_created ?? 0);
  } else if (result.status === "not_modified") {
    text = status.not_modified;
  } else if (result.status === "disabled") {
    text = status.disabled;
  } else {
    text = result.error?.trim() || status.error;
  }
  if (result.error?.trim() && result.status !== "error") {
    text = `${text} — ${result.error.trim()}`;
  }
  return text;
}

export function triggerRunsCreated(state?: OrchTriggerState): number {
  return Number(state?.runs_created ?? 0);
}

export function formatTriggerTime(value: number | undefined): string {
  if (value === undefined) return "";
  return new Date(value).toLocaleString("vi-VN");
}

export function externalAgentChoices(
  agents: readonly AgentInfo[],
  acpAgents: readonly AcpAgentInfo[],
): ExternalAgentChoice[] {
  const choices: ExternalAgentChoice[] = [];
  const seen = new Set<string>();
  const push = (choice: ExternalAgentChoice) => {
    if (seen.has(choice.id)) return;
    seen.add(choice.id);
    choices.push(choice);
  };
  for (const agent of agents) {
    push({
      id: agent.name,
      label: agent.name === "codex" ? "Codex" : agent.name === "claude_code" ? "Claude Code" : agent.name,
      description: agent.enabled ? undefined : vi.triggers.form.agentDisabled,
    });
  }
  for (const agent of acpAgents) {
    push({
      id: `acp:${agent.id}`,
      label: `ACP: ${agent.name}`,
      description: agent.probed && agent.enabled
        ? vi.triggers.form.acpReady
        : vi.triggers.form.acpNotReady,
    });
  }
  if (choices.length === 0) {
    for (const fallback of FALLBACK_EXTERNAL_AGENTS) push(fallback);
  }
  return choices;
}

export function triggerAgentOptions(
  externalEnabled: boolean,
  choices: readonly ExternalAgentChoice[],
  currentAgent?: string,
): { value: string; label: string; description?: string }[] {
  const options: { value: string; label: string; description?: string }[] = [
    { value: "internal", label: vi.triggers.form.agentInternal },
  ];
  if (externalEnabled) {
    for (const choice of choices) {
      options.push({
        value: choice.id,
        label: choice.label,
        ...(choice.description ? { description: choice.description } : {}),
      });
    }
  }
  if (currentAgent && !options.some((option) => option.value === currentAgent)) {
    options.push({
      value: currentAgent,
      label: currentAgent,
      description: externalEnabled
        ? vi.triggers.form.agentUnlisted
        : vi.triggers.form.externalDisabled,
    });
  }
  return options;
}
