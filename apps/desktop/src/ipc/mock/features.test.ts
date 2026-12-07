import { expect, test } from "bun:test";
import {
  resolveInterruptedTurn,
  resumeSessionOnHost,
  searchSessionsOnHost,
} from "../../features/history/historyActions";
import type { HostClient } from "../host";
import { createMockHost } from "./index";
import { FIXTURE_ROOT } from "./fixtures";
import type { UpdateEnvelope } from "../client";

function waitFor(check: () => boolean, timeoutMs = 5_000): Promise<void> {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (check()) {
        clearInterval(timer);
        resolve();
      } else if (Date.now() - started > timeoutMs) {
        clearInterval(timer);
        reject(new Error("timeout"));
      }
    }, 20);
  });
}

test("ChangeSet review keeps and reverts state with per-hunk conflicts", async () => {
  const host = createMockHost();
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const workspaceUpdates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => workspaceUpdates.push(envelope));

  const unreviewed = await host.call("changeset/list", {
    workspace_id: workspace.workspace_id,
    review_state: "unreviewed",
  });
  expect(unreviewed.changesets).toHaveLength(2);
  expect(unreviewed.changesets[0]?.workspace_id).toBe(workspace.workspace_id);
  expect(unreviewed.changesets[0]?.files).toBeGreaterThan(0);

  const detail = await host.call("changeset/get", { changeset_id: "cs-demo-2" });
  expect(detail.workspace_id).toBe(workspace.workspace_id);
  expect(detail.session_id).toBe("sess-demo-1");
  expect(detail.turn_id).toBe("turn-demo-2");
  expect(detail.tool_call_id).toBeDefined();
  expect(detail.model_ref).toEqual({
    provider_id: "nvidia",
    model_id: "minimaxai/minimax-m3.1-flash",
  });
  expect(detail.files).toHaveLength(3);
  const queue = detail.files.find((file) => file.path === "src/queue.ts");
  expect(queue?.hunks).toHaveLength(2);
  expect(queue?.hunks.every((hunk) => hunk.review_state === "unreviewed")).toBe(true);

  const kept = await host.call("changeset/review", {
    changeset_id: "cs-demo-1",
    scope: "all",
    targets: [],
    action: "keep",
  });
  expect(kept.reverted).toEqual([]);
  expect(kept.changesets[0]?.review_state).toBe("kept");
  const afterKeep = await host.call("changeset/list", {
    workspace_id: workspace.workspace_id,
    review_state: "unreviewed",
  });
  expect(afterKeep.changesets.map((entry) => entry.changeset_id)).toEqual(["cs-demo-2"]);

  const conflict = await host.call("changeset/review", {
    changeset_id: "cs-demo-2",
    scope: "hunk",
    targets: ["hunk-cs-demo-2-0-0"],
    action: "revert",
  });
  expect(conflict.conflicts).toHaveLength(1);
  expect(conflict.conflicts[0]?.path).toBe("src/queue.ts");
  expect(conflict.conflicts[0]?.hunk_id).toBe("hunk-cs-demo-2-0-0");
  expect(conflict.conflicts[0]?.reason.length).toBeGreaterThan(0);
  expect(conflict.changesets[0]?.review_state).toBe("conflict");

  const reverted = await host.call("changeset/review", {
    changeset_id: "cs-demo-2",
    scope: "file",
    targets: ["docs/architecture.md"],
    action: "revert",
  });
  expect(reverted.reverted).toEqual(["docs/architecture.md"]);
  const architecture = await host.call("fs/read", {
    workspace_id: workspace.workspace_id,
    path: "docs/architecture.md",
  });
  expect(architecture.content).not.toContain("## Duyệt");
  const refreshed = await host.call("changeset/get", { changeset_id: "cs-demo-2" });
  expect(
    refreshed.files.find((file) => file.path === "docs/architecture.md")?.review_state,
  ).toBe("reverted");

  expect(
    workspaceUpdates.some(
      (update) =>
        update.method === "workspace/update" && update.params.update.type === "review_changed",
    ),
  ).toBe(true);
});

test("review diff content is readable through pre/post CAS refs", async () => {
  const host = createMockHost();
  const detail = await host.call("changeset/get", { changeset_id: "cs-demo-1" });
  const app = detail.files.find((file) => file.path === "src/app.ts");
  expect(app?.pre_content_ref).toBeDefined();
  expect(app?.post_content_ref).toBeDefined();
  if (!app?.pre_content_ref || !app.post_content_ref) throw new Error("missing refs");

  const pre = await host.call("blob/read", {
    ref: app.pre_content_ref,
    offset: 0,
    len: 512 * 1024,
  });
  const post = await host.call("blob/read", {
    ref: app.post_content_ref,
    offset: 0,
    len: 512 * 1024,
  });
  expect(post.content).toContain("export const health");
  expect(pre.content).not.toContain("export const health");
  expect(Number(post.total_len)).toBeGreaterThan(0);
});

test("session/load pages backward from the newest items with before_seq", async () => {
  const host = createMockHost();
  const newest = await host.call("session/load", {
    session_id: "sess-demo-1",
    limit: 3,
  });
  expect(newest.items.length).toBe(3);
  expect(newest.has_more_before).toBe(true);
  expect(newest.items.map((item) => Number(item.seq))).toEqual(
    newest.items.map((item) => Number(item.seq)).sort((left, right) => left - right),
  );

  const oldest = newest.items[0]?.seq;
  if (oldest === undefined) throw new Error("missing oldest item");
  const older = await host.call("session/load", {
    session_id: "sess-demo-1",
    before_seq: Number(oldest),
    limit: 3,
  });
  expect(older.items.length).toBeGreaterThan(0);
  expect(older.items.every((item) => Number(item.seq) < Number(oldest))).toBe(true);
  expect(older.items.map((item) => Number(item.seq))).toEqual(
    older.items.map((item) => Number(item.seq)).sort((left, right) => left - right),
  );
});

test("history search and last_turn_state come from session/list", async () => {
  const host = createMockHost();
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const all = await host.call("session/list", { workspace_id: workspace.workspace_id });
  const interrupted = all.sessions.find((session) => session.session_id === "sess-demo-2");
  expect(interrupted?.last_turn_state).toBe("interrupted");

  const searchCalls: unknown[] = [];
  const wrapped: HostClient = {
    ...host,
    call: (async (method: keyof typeof host.call, params: unknown) => {
      if (method === "session/list") searchCalls.push(params);
      return (host.call as (m: string, p: unknown) => Promise<unknown>)(method, params);
    }) as HostClient["call"],
  };
  const searched = await searchSessionsOnHost(wrapped, workspace.workspace_id, "kiến trúc");
  expect(searchCalls).toEqual([
    { workspace_id: workspace.workspace_id, query: "kiến trúc" },
  ]);
  expect(searched.map((session) => session.session_id)).toContain("sess-demo-3");
  expect(searched.map((session) => session.session_id)).not.toContain("sess-demo-2");

  expect(await resolveInterruptedTurn(host, "sess-demo-2")).toBe("turn-demo-3");
  const updates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => updates.push(envelope));
  await resumeSessionOnHost(host, workspace.workspace_id, "sess-demo-2", "turn-demo-3");
  await waitFor(() =>
    updates.some(
      (envelope) =>
        envelope.method === "session/update" &&
        envelope.params.session_id === "sess-demo-2" &&
        envelope.params.update.type === "turn_started",
    ),
  );
});

test("settings round-trip through the mock host and validate bounds", async () => {
  const host = createMockHost();
  const initial = await host.call("settings/get", {});
  expect(initial.settings.max_steps).toBe(200);
  expect(initial.settings.external_agents.length).toBeGreaterThan(0);

  const updated = {
    ...initial.settings,
    max_steps: 50,
    command_timeout_s: 30,
    worktree_check_command: "bun run test",
    external_agents: [{ agent: "codex", enabled: false }],
    acp_agents: [{ name: "local", command: "acp", args: ["--stdio"] }],
  };
  const saved = await host.call("settings/update", { settings: updated });
  expect(saved.settings.max_steps).toBe(50);
  const reloaded = await host.call("settings/get", {});
  expect(reloaded.settings).toEqual(updated);

  try {
    await host.call("settings/update", {
      settings: { ...updated, command_timeout_s: 5000 },
    });
    throw new Error("expected invalid settings");
  } catch (error) {
    expect((error as { data?: { code?: string } }).data?.code).toBe("invalid_params");
  }
});

test("usage summary groups by day, provider and model with call counts", async () => {
  const host = createMockHost();
  const to = Date.now();
  const from = to - 90 * 24 * 60 * 60 * 1000;
  const [days, providers, models] = await Promise.all([
    host.call("usage/summary", { from, to, group_by: "day" }),
    host.call("usage/summary", { from, to, group_by: "provider" }),
    host.call("usage/summary", { from, to, group_by: "model" }),
  ]);
  expect(days.groups.length).toBeGreaterThan(0);
  expect(days.groups[0]?.key).toMatch(/^\d{4}-\d{2}-\d{2}$/);
  expect(providers.groups.map((group) => group.key)).toContain("nvidia");
  expect(models.groups.some((group) => group.key.includes("/"))).toBe(true);
  for (const group of [...days.groups, ...providers.groups, ...models.groups]) {
    expect(Number(group.calls)).toBeGreaterThan(0);
    expect(
      Number(group.input_tokens) +
        Number(group.output_tokens) +
        Number(group.reasoning_tokens) +
        Number(group.cache_tokens),
    ).toBeGreaterThan(0);
  }
});
