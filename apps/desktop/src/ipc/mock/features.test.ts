import { expect, test } from "bun:test";
import {
  findInterruptedTurn,
  resumeSessionOnHost,
} from "../../features/history/historyActions";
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

test("ChangeSet review keeps and reverts state, including one conflicting hunk", async () => {
  const host = createMockHost();
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const workspaceUpdates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => workspaceUpdates.push(envelope));

  const unreviewed = await host.call("changeset/list", {
    workspace_id: workspace.workspace_id,
    status: "unreviewed",
  });
  expect(unreviewed.changesets).toHaveLength(2);

  const detail = await host.call("changeset/get", { changeset_id: "cs-demo-2" });
  expect(detail.files).toHaveLength(3);
  const queue = detail.files.find((file) => file.path === "src/queue.ts");
  expect(queue?.hunks.length).toBe(2);

  const conflict = await host.call("changeset/review", {
    changeset_id: "cs-demo-2",
    scope: "hunk",
    targets: ["hunk-cs-demo-2-0-0"],
    action: "revert",
  });
  expect(conflict.conflicts).toHaveLength(1);
  expect(conflict.conflicts[0]?.path).toBe("src/queue.ts");

  const kept = await host.call("changeset/review", {
    changeset_id: "cs-demo-1",
    scope: "all",
    targets: [],
    action: "keep",
  });
  expect(kept.reverted).toEqual([]);
  const afterKeep = await host.call("changeset/list", {
    workspace_id: workspace.workspace_id,
    status: "unreviewed",
  });
  expect(afterKeep.changesets.map((entry) => entry.changeset_id)).toEqual(["cs-demo-2"]);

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

  expect(
    workspaceUpdates.some(
      (update) =>
        update.method === "workspace/update" && update.params.update.type === "review_changed",
    ),
  ).toBe(true);
});

test("usage summary groups by day, provider and model", async () => {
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
    expect(
      Number(group.input_tokens) +
        Number(group.output_tokens) +
        Number(group.reasoning_tokens) +
        Number(group.cache_tokens),
    ).toBeGreaterThan(0);
  }
});

test("the interrupted session is discovered and resumed by its own session id", async () => {
  const host = createMockHost();
  expect(await findInterruptedTurn(host, "sess-demo-2")).toBe("turn-demo-3");
  expect(await findInterruptedTurn(host, "sess-demo-1")).toBeNull();

  const updates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => updates.push(envelope));
  await resumeSessionOnHost(host, "ws-demo-workspace", "sess-demo-2", "turn-demo-3");
  await waitFor(() =>
    updates.some(
      (envelope) =>
        envelope.method === "session/update" &&
        envelope.params.session_id === "sess-demo-2" &&
        envelope.params.update.type === "turn_started",
    ),
  );
  const started = updates.find(
    (envelope) =>
      envelope.method === "session/update" &&
      envelope.params.session_id === "sess-demo-2" &&
      envelope.params.update.type === "turn_started",
  );
  expect(
    started?.method === "session/update" && started.params.update.type === "turn_started"
      ? started.params.update.parent_turn_id
      : null,
  ).toBe("turn-demo-3");
});
