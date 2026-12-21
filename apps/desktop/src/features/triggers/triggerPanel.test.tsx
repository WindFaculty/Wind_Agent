import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  HostSettings,
  OrchTrigger,
  OrchTriggerState,
  TriggerTemplate,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { createMockHost } from "../../ipc/mock";
import { useSettingsStore } from "../../state/settingsStore";
import { useUiStore } from "../../state/uiStore";
import { SettingsView } from "../settings/SettingsView";
import {
  RemoveTriggerDialog,
  TriggerCard,
  TriggerForm,
  TriggerGlobalControls,
  TriggerPanel,
} from "./TriggerPanel";
import {
  DEFAULT_TRIGGER_SETTINGS,
  blankTriggerDraft,
  buildTriggerUpsertParams,
  draftFromTrigger,
  effectiveTriggerSettings,
  externalAgentChoices,
  formatPollResult,
  parseAllowedActors,
  pollTrigger,
  removeTrigger,
  saveTriggerListener,
  saveTriggersEnabled,
  triggerAgentOptions,
  triggerErrorMessage,
  triggerRunsCreated,
  upsertTrigger,
  validateTriggerDraft,
  type TriggerDraft,
} from "./triggerActions";

const readyTemplate: TriggerTemplate = {
  objective_template: "Xử lý {event_type} của {repo}: {title}",
  task_title_template: "Trigger {trigger_name}: {title}",
  task_spec_template: "Sự kiện {event_type}:\n{untrusted_content}",
  agent: "internal",
  isolation: "worktree",
  max_runs_per_hour: 10,
  cooldown_secs: 30,
};

function validGithubDraft(): TriggerDraft {
  return {
    ...blankTriggerDraft("ws-demo"),
    name: "GitHub CI",
    repo: "owner/repo",
    events: ["check_failed", "pr_opened"],
    allowed_actors: "Alice, bob",
  };
}

function validWebhookDraft(): TriggerDraft {
  return {
    ...blankTriggerDraft("ws-demo"),
    name: "Webhook PR",
    kind: "webhook",
    event_filter: ["pull_request.opened"],
    mention_login: "alice",
    allowed_actors: "alice",
    webhook_secret: "0123456789abcdef",
    webhook_bind: "127.0.0.1",
    webhook_port: "8787",
    webhook_rate_limit_per_min: "30",
  };
}

const githubTrigger: OrchTrigger = {
  id: "gh-ci",
  name: "GitHub CI",
  enabled: true,
  kind: "github_poll",
  workspace_id: "ws-demo",
  github_poll: {
    repo: "owner/repo",
    events: ["check_failed", "pr_opened"],
    branch: "main",
    poll_interval_secs: 60,
    mention_login: "alice",
  },
  template: readyTemplate,
  allowed_actors: ["alice", "bob"],
  has_secret: false,
  created_ms: 100,
  updated_ms: 200,
};

const webhookTrigger: OrchTrigger = {
  id: "wh-pr",
  name: "Webhook PR",
  enabled: false,
  kind: "webhook",
  workspace_id: "ws-demo",
  webhook: { event_filter: [] },
  template: readyTemplate,
  allowed_actors: ["alice"],
  has_secret: true,
  created_ms: 100,
  updated_ms: 200,
};

test("trigger validation accepts valid github_poll and normalizes input", () => {
  const draft = validGithubDraft();
  const errors = validateTriggerDraft(draft, {
    editing: false,
    hasSecret: false,
    externalWorkersEnabled: false,
  });
  expect(errors).toEqual({});
  const params = buildTriggerUpsertParams(draft);
  expect(params).not.toHaveProperty("webhook_secret");
  expect(params.trigger).toMatchObject({
    name: "GitHub CI",
    enabled: true,
    kind: "github_poll",
    workspace_id: "ws-demo",
    allowed_actors: ["alice", "bob"],
    github_poll: {
      repo: "owner/repo",
      events: ["check_failed", "pr_opened"],
      poll_interval_secs: 0,
    },
  });
  expect(params.trigger.template.task_spec_template).toContain("{untrusted_content}");
  expect(parseAllowedActors("Alice, ALICE\nbob")).toEqual({
    actors: ["alice", "bob"],
    invalid: [],
  });
});

test("trigger validation enforces required fields, templates and github_poll rules", () => {
  const draft: TriggerDraft = {
    ...validGithubDraft(),
    name: " ",
    workspace_id: "",
    repo: "-bad/repo",
    events: [],
    branch: "bad branch",
    poll_interval_secs: "3601",
    mention_login: "bad login",
    allowed_actors: "",
    objective_template: "Xử lý {unknown_var}",
    task_title_template: "Tiêu đề {event_id",
    task_spec_template: "Không có biến bọc",
    max_runs_per_hour: "1001",
    cooldown_secs: "86401",
  };
  const errors = validateTriggerDraft(draft, {
    editing: false,
    hasSecret: false,
    externalWorkersEnabled: false,
  });
  expect(errors.name).toBe(vi.triggers.errors.nameRequired);
  expect(errors.workspace_id).toBe(vi.triggers.errors.workspaceRequired);
  expect(errors.repo).toBe(vi.triggers.errors.repoInvalid);
  expect(errors.events).toBe(vi.triggers.errors.eventsRequired);
  expect(errors.branch).toBe(vi.triggers.errors.branchInvalid);
  expect(errors.poll_interval_secs).toBe(vi.triggers.errors.pollIntervalInvalid);
  expect(errors.mention_login).toBe(vi.triggers.errors.mentionLoginInvalid);
  expect(errors.allowed_actors).toBe(vi.triggers.errors.allowedActorsRequired);
  expect(errors.objective_template).toContain("{unknown_var}");
  expect(errors.task_title_template).toContain("không đóng");
  expect(errors.task_spec_template).toBe(vi.triggers.errors.specUntrustedRequired);
  expect(errors.max_runs_per_hour).toBe(vi.triggers.errors.maxRunsInvalid);
  expect(errors.cooldown_secs).toBe(vi.triggers.errors.cooldownInvalid);

  const actors = validateTriggerDraft(
    { ...validGithubDraft(), allowed_actors: "alice, bad_login" },
    { editing: false, hasSecret: false, externalWorkersEnabled: false },
  );
  expect(actors.allowed_actors).toBe(vi.triggers.errors.allowedActorsInvalid("bad_login"));
});

test("webhook validation enforces secret write-only, allowlist, event_filter and loopback listener", () => {
  const draft = validWebhookDraft();
  expect(
    validateTriggerDraft(draft, {
      editing: false,
      hasSecret: false,
      externalWorkersEnabled: false,
    }),
  ).toEqual({});
  const params = buildTriggerUpsertParams(draft);
  expect(params.webhook_secret).toBe("0123456789abcdef");
  expect(params.trigger.webhook).toEqual({
    event_filter: ["pull_request.opened"],
    mention_login: "alice",
  });
  expect(params.trigger).not.toHaveProperty("github_poll");

  const invalid: TriggerDraft = {
    ...validWebhookDraft(),
    allowed_actors: "",
    event_filter: ["issues.opened"],
    mention_login: "bad login",
    webhook_bind: "0.0.0.0",
    webhook_port: "70000",
    webhook_rate_limit_per_min: "0",
    webhook_secret: "short",
  };
  const errors = validateTriggerDraft(invalid, {
    editing: false,
    hasSecret: false,
    externalWorkersEnabled: false,
  });  expect(errors.allowed_actors).toBe(vi.triggers.errors.allowedActorsRequired);
  expect(errors.event_filter).toContain("issues.opened");
  expect(errors.mention_login).toBe(vi.triggers.errors.mentionLoginInvalid);
  expect(errors.webhook_bind).toBe(vi.triggers.errors.webhookBindInvalid);
  expect(errors.webhook_port).toBe(vi.triggers.errors.webhookPortInvalid);
  expect(errors.webhook_rate_limit_per_min).toBe(vi.triggers.errors.webhookRateInvalid);
  expect(errors.webhook_secret).toBe(vi.triggers.errors.secretInvalid);
  expect(
    validateTriggerDraft(
      { ...validWebhookDraft(), webhook_secret: "0123456789abcde " },
      { editing: false, hasSecret: false, externalWorkersEnabled: false },
    ).webhook_secret,
  ).toBe(vi.triggers.errors.secretInvalid);

  // Editing a saved webhook may leave the secret field untouched.
  const editDraft: TriggerDraft = {
    ...validWebhookDraft(),
    webhook_secret: "",
  };
  expect(
    validateTriggerDraft(editDraft, {
      editing: true,
      hasSecret: true,
      externalWorkersEnabled: false,
    }),
  ).toEqual({});
  const editParams = buildTriggerUpsertParams(editDraft);
  expect(editParams).not.toHaveProperty("webhook_secret");
  expect(
    validateTriggerDraft(editDraft, {
      editing: true,
      hasSecret: false,
      externalWorkersEnabled: false,
    }).webhook_secret,
  ).toBe(vi.triggers.errors.secretRequired);
});

test("agent selection permits external workers only when enabled and forces worktree", () => {
  const externalDraft: TriggerDraft = {
    ...validGithubDraft(),
    agent: "codex",
    isolation: "shared",
  };
  expect(
    validateTriggerDraft(externalDraft, {
      editing: false,
      hasSecret: false,
      externalWorkersEnabled: false,
    }).agent,
  ).toBe(vi.triggers.errors.externalWorkersDisabled);
  const enabledErrors = validateTriggerDraft(externalDraft, {
    editing: false,
    hasSecret: false,
    externalWorkersEnabled: true,
  });
  expect(enabledErrors.agent).toBeUndefined();
  expect(enabledErrors.isolation).toBe(vi.triggers.errors.isolationWorktreeRequired);

  const choices = externalAgentChoices([], []);
  expect(choices.map((choice) => choice.id)).toEqual(["codex", "claude_code"]);
  expect(
    triggerAgentOptions(false, choices).map((option) => option.value),
  ).toEqual(["internal"]);
  expect(
    triggerAgentOptions(true, choices).map((option) => option.value),
  ).toEqual(["internal", "codex", "claude_code"]);
  const acpChoices = externalAgentChoices(
    [],
    [{
      id: "opencode",
      name: "OpenCode",
      command: "opencode",
      enabled: true,
      probed: true,
      source: "user",
    }],
  );
  expect(
    triggerAgentOptions(true, acpChoices, "acp:opencode").map((option) => option.value),
  ).toContain("acp:opencode");
});

test("draft mapping preserves trigger fields and never echoes the saved secret", () => {
  const listener = {
    ...DEFAULT_TRIGGER_SETTINGS,
    webhook_bind: "::1",
    webhook_port: 9090,
    webhook_rate_limit_per_min: 45,
  };
  const draft = draftFromTrigger(
    {
      ...webhookTrigger,
      template: {
        ...readyTemplate,
        model_ref: { provider_id: "openrouter", model_id: "free" },
      },
    },
    listener,
  );
  expect(draft.id).toBe("wh-pr");
  expect(draft.kind).toBe("webhook");
  expect(draft.webhook_secret).toBe("");
  expect(draft.webhook_bind).toBe("::1");
  expect(draft.webhook_port).toBe("9090");
  expect(draft.webhook_rate_limit_per_min).toBe("45");
  expect(draft.model_ref).toEqual({ provider_id: "openrouter", model_id: "free" });
  expect(buildTriggerUpsertParams(draft).trigger.template.model_ref).toEqual({
    provider_id: "openrouter",
    model_id: "free",
  });

  const pollDraft = draftFromTrigger(githubTrigger);
  expect(pollDraft.repo).toBe("owner/repo");
  expect(pollDraft.events).toEqual(["check_failed", "pr_opened"]);
  expect(pollDraft.poll_interval_secs).toBe("60");
  expect(pollDraft.mention_login).toBe("alice");
  expect(pollDraft.allowed_actors).toBe("alice, bob");
});

test("trigger cards show kind, source, poll state, auth/backoff errors and runs created", () => {
  const state: OrchTriggerState = {
    trigger_id: "gh-ci",
    last_poll_at_ms: 1_700_000_000_000,
    next_poll_at_ms: 1_700_000_060_000,
    backoff_until_ms: 1_700_000_120_000,
    consecutive_failures: 3,
    last_error: "rate limit GitHub",
    auth_required: true,
    runs_created: 7,
  };
  const html = renderToStaticMarkup(
    <ul>
      <TriggerCard
        trigger={githubTrigger}
        state={state}
        busy={false}
        polling={false}
        onEdit={() => {}}
        onPoll={() => {}}
        onRemove={() => {}}
      />
    </ul>,
  );
  expect(html).toContain(`data-testid="trigger-card-gh-ci"`);
  expect(html).toContain(vi.triggers.kinds.github_poll);
  expect(html).toContain(vi.triggers.repoLine("owner/repo"));
  expect(html).toContain(vi.triggers.githubEvents.check_failed);
  expect(html).toContain(vi.triggers.githubEvents.pr_opened);
  expect(html).toContain(vi.triggers.authRequired);
  expect(html).toContain(vi.triggers.failures(3));
  expect(html).toContain("rate limit GitHub");
  expect(html).toContain(vi.triggers.runsCreated(7));
  expect(html).toContain(`data-testid="trigger-runs-gh-ci"`);
  expect(html).toContain(vi.triggers.pollNow);
  expect(html).toContain(vi.triggers.edit);
  expect(html).toContain(vi.triggers.remove);

  const webhookHtml = renderToStaticMarkup(
    <ul>
      <TriggerCard
        trigger={webhookTrigger}
        state={{ trigger_id: "wh-pr", runs_created: 0 }}
        busy={false}
        polling
        onEdit={() => {}}
        onPoll={() => {}}
        onRemove={() => {}}
      />
    </ul>,
  );
  expect(webhookHtml).toContain(vi.triggers.kinds.webhook);
  expect(webhookHtml).toContain(vi.triggers.webhookAllEvents);
  expect(webhookHtml).toContain(vi.triggers.secretStored);
  expect(webhookHtml).toContain(`data-testid="trigger-secret-wh-pr"`);
  expect(webhookHtml).toContain(vi.triggers.disabledChip);
  expect(webhookHtml).toContain(vi.triggers.polling);
  expect(webhookHtml).toContain(vi.triggers.neverPolled);
  expect(webhookHtml).toContain(vi.triggers.runsCreated(0));
});

test("trigger global controls warn that orchestration.enabled must also be on", () => {
  const offHtml = renderToStaticMarkup(
    <TriggerGlobalControls
      enabled={false}
      orchestrationOn={false}
      saving={false}
      onToggle={() => {}}
    />,
  );
  expect(offHtml).toContain(vi.triggers.enabledLabel);
  expect(offHtml).toContain(vi.triggers.orchestrationRequirement);
  expect(offHtml).toContain(vi.triggers.orchestrationWarning);
  expect(offHtml).toContain(`data-testid="trigger-orchestration-warning"`);
  expect(offHtml).not.toContain('checked=""');

  const onHtml = renderToStaticMarkup(
    <TriggerGlobalControls
      enabled
      orchestrationOn
      saving={false}
      onToggle={() => {}}
    />,
  );
  expect(onHtml).toContain(vi.triggers.orchestrationOn);
  expect(onHtml).toContain(vi.triggers.orchestrationRequirement);
  expect(onHtml).not.toContain(`data-testid="trigger-orchestration-warning"`);
  expect(onHtml).toContain('checked=""');
});

test("trigger form renders github_poll and webhook fields including write-only secret state", () => {
  const githubHtml = renderToStaticMarkup(
    <TriggerForm
      draft={validGithubDraft()}
      editing={false}
      hasSecret={false}
      errors={{}}
      busy={false}
      workspaces={[{ workspace_id: "ws-demo", name: "Demo" }]}
      agentChoices={[]}
      externalWorkersEnabled={false}
      onChange={() => {}}
      onSubmit={() => {}}
      onCancel={() => {}}
    />,
  );
  expect(githubHtml).toContain(vi.triggers.formCreateTitle);
  expect(githubHtml).toContain(vi.triggers.form.repo);
  expect(githubHtml).toContain(`data-testid="trigger-event-pr_opened"`);
  expect(githubHtml).toContain(`data-testid="trigger-event-check_failed"`);
  expect(githubHtml).toContain(`data-testid="trigger-event-mention"`);
  expect(githubHtml).toContain(vi.triggers.form.pollInterval);
  expect(githubHtml).toContain(vi.triggers.form.allowedActors);
  expect(githubHtml).toContain(vi.triggers.form.taskSpec);
  expect(githubHtml).toContain(vi.triggers.form.externalDisabled);
  expect(githubHtml).not.toContain("webhook_secret");

  const webhookHtml = renderToStaticMarkup(
    <TriggerForm
      draft={{ ...validWebhookDraft(), webhook_secret: "" }}
      editing
      hasSecret
      errors={{}}
      busy={false}
      workspaces={[{ workspace_id: "ws-demo", name: "Demo" }]}
      agentChoices={[
        { id: "codex", label: "Codex" },
        { id: "acp:opencode", label: "ACP: OpenCode" },
      ]}
      externalWorkersEnabled
      onChange={() => {}}
      onSubmit={() => {}}
      onCancel={() => {}}
    />,
  );
  expect(webhookHtml).toContain(vi.triggers.formEditTitle("Webhook PR"));
  expect(webhookHtml).toContain(vi.triggers.form.webhookBind);
  expect(webhookHtml).toContain(vi.triggers.form.webhookPort);
  expect(webhookHtml).toContain(vi.triggers.form.secret);
  expect(webhookHtml).toContain('type="password"');
  expect(webhookHtml).toContain(vi.triggers.form.secretKeepPlaceholder);
  expect(webhookHtml).toContain(`data-testid="trigger-secret-saved"`);
  expect(webhookHtml).toContain(`data-testid="trigger-webhook-event-pull_request.opened"`);
  expect(webhookHtml).toContain(vi.triggers.form.agentExternalHint);
  expect(webhookHtml).not.toContain(vi.triggers.form.externalDisabled);
  expect(webhookHtml).not.toContain("0123456789abcdef");

  const errorHtml = renderToStaticMarkup(
    <TriggerForm
      draft={{ ...validWebhookDraft(), task_spec_template: "thiếu biến" }}
      editing={false}
      hasSecret={false}
      errors={{
        task_spec_template: vi.triggers.errors.specUntrustedRequired,
        form: "Lỗi lưu",
      }}
      busy={false}
      workspaces={[]}
      agentChoices={[]}
      externalWorkersEnabled={false}
      onChange={() => {}}
      onSubmit={() => {}}
      onCancel={() => {}}
    />,
  );
  expect(errorHtml).toContain(vi.triggers.errors.specUntrustedRequired);
  expect(errorHtml).toContain("Lỗi lưu");
  expect(errorHtml).toContain(`role="alert"`);
});

test("remove dialog and settings tab render the trigger UI location", () => {
  const dialogHtml = renderToStaticMarkup(
    <RemoveTriggerDialog
      name="GitHub CI"
      busy={false}
      onCancel={() => {}}
      onConfirm={() => {}}
    />,
  );
  expect(dialogHtml).toContain(vi.triggers.removeTitle);
  expect(dialogHtml).toContain(`data-testid="trigger-remove-dialog"`);
  expect(dialogHtml).toContain("GitHub CI");
  expect(dialogHtml).toContain(vi.triggers.confirmRemove);
  expect(dialogHtml).toContain(vi.triggers.cancel);

  useUiStore.getState().setSettingsSection("general");
  const settingsHtml = renderToStaticMarkup(<SettingsView workspaceId="ws-demo" />);
  expect(settingsHtml).toContain(`data-testid="settings-section-triggers"`);
  expect(settingsHtml).toContain(vi.settings.sections.triggers);
});

test("trigger panel renders global switch and loading state in Settings", () => {
  const host = createMockHost();
  const html = renderToStaticMarkup(<TriggerPanel host={host} workspaceId="ws-demo" />);
  expect(html).toContain(`data-testid="trigger-panel"`);
  expect(html).toContain(vi.triggers.enabledLabel);
  expect(html).toContain(vi.triggers.orchestrationWarning);
  expect(html).toContain(vi.triggers.addButton);
  expect(html).toContain(vi.triggers.listenerSummary("127.0.0.1", 0));
});

test("mock host trigger validation, write-only secret and runs_created state", async () => {
  const host = createMockHost();
  const template = readyTemplate;
  const created = await upsertTrigger(host, {
    trigger: {
      id: "wh-mock",
      name: "Webhook mock",
      kind: "webhook",
      workspace_id: "ws-mock",
      webhook: {},
      template,
      allowed_actors: ["Alice"],
    },
    webhook_secret: "0123456789abcdef",
  });
  expect(created.trigger.allowed_actors).toEqual(["alice"]);
  expect(created.trigger.has_secret).toBe(true);
  expect(JSON.stringify(created)).not.toContain("0123456789abcdef");

  const listed = await host.call("orch/trigger.list", {});
  expect(listed.states[0]?.runs_created).toBe(0);
  expect(listed.triggers[0]?.has_secret).toBe(true);
  expect(listed.triggers.map((item) => item.id)).toEqual(["wh-mock"]);

  // Same-id update without a new secret keeps has_secret.
  const updated = await upsertTrigger(host, {
    trigger: {
      id: "wh-mock",
      name: "Webhook mock 2",
      kind: "webhook",
      workspace_id: "ws-mock",
      webhook: { event_filter: ["pull_request.opened"] },
      template,
      allowed_actors: ["alice"],
    },
  });
  expect(updated.trigger.name).toBe("Webhook mock 2");
  expect(updated.trigger.has_secret).toBe(true);

  const polled = await pollTrigger(host, "wh-mock");
  expect(polled.status).toBe("not_modified");
  expect(formatPollResult(polled)).toBe(vi.triggers.pollStatus.not_modified);
  expect(formatPollResult({
    status: "polled",
    events: 2,
    runs_created: 1,
  })).toContain("1 Run mới");
  expect(triggerRunsCreated(listed.states[0])).toBe(0);

  await expect(
    upsertTrigger(host, {
      trigger: {
        id: "bad-template",
        name: "Bad template",
        kind: "github_poll",
        workspace_id: "ws-mock",
        github_poll: { repo: "owner/repo", events: ["pr_opened"] },
        template: { ...template, task_spec_template: "thiếu biến" },
        allowed_actors: ["alice"],
      },
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
  await expect(
    upsertTrigger(host, {
      trigger: {
        id: "bad-actors",
        name: "Bad actors",
        kind: "github_poll",
        workspace_id: "ws-mock",
        github_poll: { repo: "owner/repo", events: ["pr_opened"] },
        template,
        allowed_actors: [],
      },
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
  await expect(
    upsertTrigger(host, {
      trigger: {
        id: "wh-no-secret",
        name: "No secret",
        kind: "webhook",
        workspace_id: "ws-mock",
        webhook: {},
        template,
        allowed_actors: ["alice"],
      },
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
  await expect(
    upsertTrigger(host, {
      trigger: {
        id: "bad-secret",
        name: "Bad secret",
        kind: "webhook",
        workspace_id: "ws-mock",
        webhook: {},
        template,
        allowed_actors: ["alice"],
      },
      webhook_secret: "too-short",
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });

  const removed = await removeTrigger(host, "wh-mock");
  expect(removed.removed).toBe(true);
  const empty = await host.call("orch/trigger.list", {});
  expect(empty.triggers).toEqual([]);
  expect(empty.states).toEqual([]);
});

test("mock host policy rejects external trigger agents when external workers are disabled", async () => {
  const host = createMockHost();
  const externalTemplate: TriggerTemplate = { ...readyTemplate, agent: "codex" };
  // mock defaults external_workers_enabled to true
  const created = await upsertTrigger(host, {
    trigger: {
      id: "gh-codex",
      name: "GitHub Codex",
      kind: "github_poll",
      workspace_id: "ws-mock",
      github_poll: { repo: "owner/repo", events: ["pr_opened"] },
      template: externalTemplate,
      allowed_actors: ["alice"],
    },
  });
  expect(created.trigger.template.agent).toBe("codex");

  const settings = (await host.call("settings/get", {})).settings;
  await host.call("settings/update", {
    settings: {
      ...settings,
      orchestration: {
        ...settings.orchestration,
        external_workers_enabled: false,
      },
    },
  });
  await expect(
    upsertTrigger(host, {
      trigger: {
        id: "gh-codex-2",
        name: "GitHub Codex 2",
        kind: "github_poll",
        workspace_id: "ws-mock",
        github_poll: { repo: "owner/repo", events: ["pr_opened"] },
        template: externalTemplate,
        allowed_actors: ["alice"],
      },
    }),
  ).rejects.toMatchObject({ data: { code: "policy_denied" } });
  await expect(
    upsertTrigger(host, {
      trigger: {
        id: "gh-codex-3",
        name: "GitHub Codex shared",
        kind: "github_poll",
        workspace_id: "ws-mock",
        github_poll: { repo: "owner/repo", events: ["pr_opened"] },
        template: { ...externalTemplate, isolation: "shared" },
        allowed_actors: ["alice"],
      },
    }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
});

test("settings updates preserve orchestration fields and trigger settings", async () => {
  const host = createMockHost();
  const initial = (await host.call("settings/get", {})).settings as HostSettings;
  const saved = await saveTriggersEnabled(host, true);
  expect(saved.orchestration?.triggers?.enabled).toBe(true);
  expect(saved.orchestration?.enabled).toBe(initial.orchestration?.enabled);
  expect(saved.orchestration?.coordinator_can_approve).toBe(
    initial.orchestration?.coordinator_can_approve,
  );
  expect(effectiveTriggerSettings(saved)).toMatchObject({
    enabled: true,
    webhook_bind: "127.0.0.1",
    webhook_port: 0,
    webhook_rate_limit_per_min: 60,
    default_poll_interval_secs: 60,
  });

  const draft: TriggerDraft = {
    ...validWebhookDraft(),
    webhook_bind: "::1",
    webhook_port: "8787",
    webhook_rate_limit_per_min: "30",
  };
  const updated = await saveTriggerListener(host, draft);
  expect(updated.orchestration?.triggers).toMatchObject({
    enabled: true,
    webhook_bind: "::1",
    webhook_port: 8787,
    webhook_rate_limit_per_min: 30,
    default_poll_interval_secs: 60,
  });
  expect(updated.orchestration?.enabled).toBe(initial.orchestration?.enabled);
  expect(updated.orchestration?.coordinator_can_approve).toBe(
    initial.orchestration?.coordinator_can_approve,
  );
  expect(useSettingsStore.getState().settings.orchestration?.triggers?.webhook_port).toBe(8787);

  const badBind = {
    ...updated,
    orchestration: {
      ...updated.orchestration,
      triggers: { ...effectiveTriggerSettings(updated), webhook_bind: "0.0.0.0" },
    },
  };
  await expect(
    host.call("settings/update", { settings: badBind }),
  ).rejects.toMatchObject({ data: { code: "invalid_params" } });
});

test("trigger error helper strips RPC prefixes and falls back", async () => {
  expect(triggerErrorMessage(new Error("boom"), "Lỗi")).toBe("Lỗi");
  const host = createMockHost();
  try {
    await upsertTrigger(host, {
      trigger: {
        id: "wh-error",
        name: "Webhook lỗi",
        kind: "webhook",
        workspace_id: "ws-mock",
        webhook: {},
        template: readyTemplate,
        allowed_actors: ["alice"],
      },
    });
    throw new Error("expected failure");
  } catch (error) {
    expect(triggerErrorMessage(error, "Lỗi")).toContain("webhook_secret");
  }
});
