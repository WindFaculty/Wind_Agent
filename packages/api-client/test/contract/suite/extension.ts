/**
 * Scenarios for the `extension` namespace: skills, MCP servers, hooks and
 * agents, with their events on topic `extension`.
 */
import { expect } from "bun:test";

import { isApiError, type ExtensionEvent, type Watermark } from "../../../src";
import type { Context, Scenario } from "../suite";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitFor(condition: () => boolean, label: string): Promise<void> {
  const end = Date.now() + 10_000;
  while (!condition()) {
    if (Date.now() > end) throw new Error(`Chờ quá lâu: ${label}`);
    await sleep(10);
  }
}

async function watchExtension(context: Context, since: Watermark): Promise<ExtensionEvent[]> {
  const events: ExtensionEvent[] = [];
  await context.api.event.subscribe(
    [{ topic: "extension", since }],
    (event) => events.push(event as ExtensionEvent),
    {
      onResync: async () =>
        (await context.api.skill.list({ workspace_id: context.host.workspaceId })).watermark,
    },
  );
  return events;
}

const skillsScenario: Scenario = {
  name: "tiện ích: skill sửa, phiên bản, khôi phục, tắt bật và xoá",
  needs: [
    "skill.list",
    "skill.upsert",
    "skill.enabled.set",
    "skill.version.list",
    "skill.version.restore",
    "skill.remove",
  ],
  async run(context) {
    const { api, host } = context;
    const before = await api.skill.list({ workspace_id: host.workspaceId });
    expect(Array.isArray(before.items)).toBe(true);
    const events = await watchExtension(context, before.watermark);
    const name = "contract-skill";
    const first = await api.skill.upsert({ name, description: "Bản đầu", body: "Một" });
    expect(first.name).toBe(name);
    expect(first.note).toBe("upsert");
    expect(first.version).toMatch(/^[0-9a-f]{64}$/);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "skill.updated" &&
            event.data.skill.name === name &&
            event.data.skill.description === "Bản đầu",
        ),
      "skill.updated lần đầu",
    );
    const added = events.find(
      (event) => event.type === "skill.updated" && event.data.skill.name === name,
    );
    if (added?.type !== "skill.updated") throw new Error("thiếu skill.updated");
    expect(added.data.workspace_id).toBe(host.workspaceId);
    expect(added.data.skill.source).toBe("profile");
    expect(added.data.skill.enabled).toBe(true);

    const second = await api.skill.upsert({ name, description: "Bản sau", body: "Hai" });
    expect(second.version).not.toBe(first.version);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "skill.updated" &&
            event.data.skill.name === name &&
            event.data.skill.description === "Bản sau",
        ),
      "skill.updated lần hai",
    );
    const versions = await api.skill.version.list({ name });
    expect(versions.items.map((entry) => entry.version)).toEqual([
      second.version,
      first.version,
    ]);
    expect(versions.items[0]?.note).toBe("upsert");
    expect(typeof versions.items[0]?.created_ms).toBe("number");

    const restored = await api.skill.version.restore({
      name,
      version: first.version,
      expected_version: second.version,
    });
    expect(restored.version).toBe(first.version);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "skill.updated" &&
            event.data.skill.name === name &&
            event.data.skill.description === "Bản đầu",
        ),
      "skill.updated sau khôi phục",
    );
    let stale: unknown;
    try {
      await api.skill.version.restore({
        name,
        version: second.version,
        expected_version: second.version,
      });
    } catch (error) {
      stale = error;
    }
    expect(isApiError(stale, "conflict")).toBe(true);
    let missingVersion: unknown;
    try {
      await api.skill.version.restore({
        name,
        version: "0".repeat(64),
        expected_version: first.version,
      });
    } catch (error) {
      missingVersion = error;
    }
    expect(isApiError(missingVersion, "not_found")).toBe(true);

    const disabled = await api.skill.enabled.set({
      name,
      source: "profile",
      workspace_id: host.workspaceId,
      enabled: false,
    });
    expect(disabled.enabled).toBe(false);
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "skill.updated" &&
            event.data.skill.name === name &&
            !event.data.skill.enabled,
        ),
      "skill.updated tắt skill",
    );
    const listed = await api.skill.list({ workspace_id: host.workspaceId });
    expect(listed.items.find((item) => item.name === name)?.enabled).toBe(false);

    await api.skill.remove({ name });
    await waitFor(
      () =>
        events.some(
          (event) => event.type === "skill.removed" && event.data.name === name,
        ),
      "skill.removed",
    );
    const removed = events.find(
      (event) => event.type === "skill.removed" && event.data.name === name,
    );
    if (removed?.type !== "skill.removed") throw new Error("thiếu skill.removed");
    expect(removed.data.workspace_id).toBe(host.workspaceId);
    expect(removed.data.source).toBe("profile");
    let again: unknown;
    try {
      await api.skill.remove({ name });
    } catch (error) {
      again = error;
    }
    expect(isApiError(again, "not_found")).toBe(true);
  },
};

const mcpScenario: Scenario = {
  name: "tiện ích: server MCP thêm, đổi, nhập và xoá không lộ bí mật",
  needs: ["mcp.list", "mcp.upsert", "mcp.remove", "mcp.import"],
  async run(context) {
    const { api } = context;
    const before = await api.mcp.list({});
    expect(Array.isArray(before.items)).toBe(true);
    const events = await watchExtension(context, before.watermark);
    const serverId = "contract-echo";
    const created = await api.mcp.upsert({
      server: {
        server_id: serverId,
        transport: {
          type: "stdio",
          command: "windagent-khong-co-lenh-nay",
          args: [],
          env: ["API_TOKEN"],
        },
        enabled: true,
      },
      secrets: { API_TOKEN: "bi-mat-khong-duoc-lo" },
    });
    expect(created.server_id).toBe(serverId);
    expect(created.enabled).toBe(true);
    expect(created.transport).toEqual({
      type: "stdio",
      command: "windagent-khong-co-lenh-nay",
      args: [],
      env: [{ name: "API_TOKEN", has_value: true }],
    });
    expect(JSON.stringify(created)).not.toContain("bi-mat-khong-duoc-lo");
    expect(typeof created.revision).toBe("number");
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "mcp.updated" &&
            event.data.server_id === serverId &&
            event.data.revision === created.revision,
        ),
      "mcp.updated sau khi thêm",
    );

    let stale: unknown;
    try {
      await api.mcp.upsert({
        server: {
          server_id: serverId,
          transport: { type: "stdio", command: "khac", args: [], env: [] },
          enabled: false,
        },
        expected_revision: 0,
      });
    } catch (error) {
      stale = error;
    }
    expect(isApiError(stale, "conflict")).toBe(true);
    if (!isApiError(stale, "conflict")) throw new Error("thiếu conflict");
    expect(stale.details?.current_revision).toBe(created.revision);

    const changed = await api.mcp.upsert({
      server: {
        server_id: serverId,
        transport: {
          type: "stdio",
          command: "windagent-khong-co-lenh-nay",
          args: ["--co"],
          env: ["API_TOKEN"],
        },
        enabled: false,
      },
      expected_revision: created.revision,
    });
    expect(changed.enabled).toBe(false);
    expect(changed.revision).not.toBe(created.revision);
    expect(changed.transport).toEqual({
      type: "stdio",
      command: "windagent-khong-co-lenh-nay",
      args: ["--co"],
      env: [{ name: "API_TOKEN", has_value: true }],
    });
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "mcp.updated" &&
            event.data.server_id === serverId &&
            !event.data.enabled,
        ),
      "mcp.updated tắt server",
    );
    const listed = await api.mcp.list({});
    expect(listed.items.find((item) => item.server_id === serverId)?.revision).toBe(
      changed.revision,
    );

    const imported = await api.mcp.import({
      config_json: JSON.stringify({
        mcpServers: {
          "Contract Imported": {
            command: "windagent-khong-co-lenh-nay",
            env: { TOKEN: "giu-kin-khong-lo" },
          },
        },
      }),
    });
    expect(imported.servers).toHaveLength(1);
    const importedServer = imported.servers[0];
    expect(importedServer?.server_id).toBe("contract-imported");
    expect(importedServer?.enabled).toBe(false);
    expect(importedServer?.transport).toEqual({
      type: "stdio",
      command: "windagent-khong-co-lenh-nay",
      args: [],
      env: [{ name: "TOKEN", has_value: true }],
    });
    expect(JSON.stringify(imported)).not.toContain("giu-kin-khong-lo");
    await waitFor(
      () =>
        events.some(
          (event) =>
            event.type === "mcp.updated" && event.data.server_id === "contract-imported",
        ),
      "mcp.updated sau khi nhập",
    );
    let invalid: unknown;
    try {
      await api.mcp.import({ config_json: "{}" });
    } catch (error) {
      invalid = error;
    }
    expect(isApiError(invalid, "invalid_params")).toBe(true);

    await api.mcp.remove({ server_id: serverId });
    await waitFor(
      () =>
        events.some(
          (event) => event.type === "mcp.removed" && event.data.server_id === serverId,
        ),
      "mcp.removed",
    );
    let missing: unknown;
    try {
      await api.mcp.remove({ server_id: serverId });
    } catch (error) {
      missing = error;
    }
    expect(isApiError(missing, "not_found")).toBe(true);
    const after = await api.mcp.list({});
    expect(after.items.some((item) => item.server_id === serverId)).toBe(false);
  },
};

const hooksScenario: Scenario = {
  name: "tiện ích: hook profile duyệt và tắt bật qua sự kiện",
  needs: ["hook.list", "hook.approve", "hook.enabled.set"],
  async run(context) {
    const { api, host } = context;
    const listed = await api.hook.list({ workspace_id: host.workspaceId });
    expect(Array.isArray(listed.warnings)).toBe(true);
    const hook = listed.items.find((item) => item.source === "profile");
    expect(hook).toBeDefined();
    if (!hook) throw new Error("thiếu hook profile");
    expect(hook.approved).toBe(true);
    expect(hook.enabled).toBe(true);
    const events = await watchExtension(context, listed.watermark);

    let wrong: unknown;
    try {
      await api.hook.approve({
        workspace_id: host.workspaceId,
        hook_id: hook.hook_id,
        approved_hash: "sai-hash",
      });
    } catch (error) {
      wrong = error;
    }
    expect(isApiError(wrong, "conflict")).toBe(true);

    const approved = await api.hook.approve({
      workspace_id: host.workspaceId,
      hook_id: hook.hook_id,
      approved_hash: hook.hash,
    });
    expect(approved.hook_id).toBe(hook.hook_id);
    expect(approved.approved).toBe(true);
    await waitFor(
      () =>
        events.some(
          (event) => event.type === "hook.updated" && event.data.hook.hook_id === hook.hook_id,
        ),
      "hook.updated sau duyệt",
    );

    const off = await api.hook.enabled.set({
      workspace_id: host.workspaceId,
      hook_id: hook.hook_id,
      enabled: false,
    });
    expect(off.enabled).toBe(false);
    const offEvent = await (async () => {
      await waitFor(
        () =>
          events.some(
            (event) =>
              event.type === "hook.updated" &&
              event.data.hook.hook_id === hook.hook_id &&
              !event.data.hook.enabled,
          ),
        "hook.updated tắt hook",
      );
      return events.find(
        (event) =>
          event.type === "hook.updated" &&
          event.data.hook.hook_id === hook.hook_id &&
          !event.data.hook.enabled,
      );
    })();
    if (offEvent?.type !== "hook.updated") throw new Error("thiếu hook.updated");
    expect(offEvent.data.workspace_id).toBeUndefined();

    const on = await api.hook.enabled.set({
      workspace_id: host.workspaceId,
      hook_id: hook.hook_id,
      enabled: true,
    });
    expect(on.enabled).toBe(true);
    const after = await api.hook.list({ workspace_id: host.workspaceId });
    expect(after.items.find((item) => item.hook_id === hook.hook_id)?.enabled).toBe(true);
  },
};

const agentsScenario: Scenario = {
  name: "tiện ích: danh sách agent và probe agent ngoài không có",
  needs: ["agent.list", "agent.external.list", "agent.external.probe"],
  async run(context) {
    const { api } = context;
    const agents = await api.agent.list({});
    expect(Array.isArray(agents.items)).toBe(true);
    expect(typeof agents.watermark).toBe("object");
    const external = await api.agent.external.list({});
    const opencode = external.items.find((item) => item.agent_id === "opencode");
    expect(opencode).toBeDefined();
    expect(opencode?.source).toBe("preset");
    expect(opencode?.enabled).toBe(true);
    expect(opencode?.probed).toBe(false);
    expect(typeof opencode?.command).toBe("string");
    let missing: unknown;
    try {
      await api.agent.external.probe({ agent_id: "khong-co-agent-nay" });
    } catch (error) {
      missing = error;
    }
    expect(isApiError(missing, "not_found")).toBe(true);
  },
};

const skillInstallErrorsScenario: Scenario = {
  name: "tiện ích: skill.install.start báo địa chỉ sai dạng và không tải được",
  needs: ["skill.install.start", "job.get"],
  async run(context) {
    const { api } = context;
    let bad: unknown;
    try {
      await api.skill.install.start({ source_url: "http://example.com/skill.git" });
    } catch (error) {
      bad = error;
    }
    expect(isApiError(bad, "invalid_params")).toBe(true);
    const job = await api.skill.install.start({
      source_url: "https://127.0.0.1:1/skill.git",
    });
    let failed: unknown;
    try {
      await job.wait();
    } catch (error) {
      failed = error;
    }
    expect(isApiError(failed, "download_failed")).toBe(true);
  },
};

export const extensionScenarios: Scenario[] = [
  skillsScenario,
  skillInstallErrorsScenario,
  mcpScenario,
  hooksScenario,
  agentsScenario,
];
