import { describe, expect, test } from "bun:test";

import type { ExtensionEvent, McpServer, SkillInstallPreview } from "../../src/generated/types";
import { RpcFailure, connect } from "./harness";

const code = (run: () => unknown) => {
  try {
    run();
  } catch (error) {
    if (error instanceof RpcFailure) return error.data.code;
    throw error;
  }
  return "no error";
};

async function subscribed() {
  const host = await connect();
  const skills = host.send("skill.list", { workspace_id: "ws_mock" });
  const servers = host.send("mcp.list", {});
  host.send("event.subscribe", {
    topics: [{ topic: "extension", since: skills.watermark }],
  });
  const events = () =>
    host.events
      .filter((event) => event.topic === "extension")
      .map((event) => ({ type: event.type, data: event.data }) as ExtensionEvent);
  return { host, skills, servers, events };
}

describe("skills", () => {
  test("lists skills in precedence order and toggles or removes profile skills", async () => {
    const { host, events } = await subscribed();
    const items = host.send("skill.list", { workspace_id: "ws_mock" }).items;
    expect(items.map((skill) => `${skill.source}:${skill.name}`)).toEqual([
      "workspace_agents:viet-tai-lieu",
      "profile:kiem-tra-giao-dien",
      "profile:tom-tat-hop",
      "bundled:viet-tai-lieu",
    ]);
    const bundled = items.find((skill) => skill.source === "bundled");
    expect(bundled?.shadowed).toBe(true);
    expect(items.find((skill) => skill.source === "profile")?.shadowed).toBe(false);

    const toggled = host.send("skill.enabled.set", {
      name: "kiem-tra-giao-dien",
      source: "profile",
      enabled: false,
      workspace_id: "ws_mock",
    });
    expect(toggled.enabled).toBe(false);
    expect(events().at(-1)).toMatchObject({
      type: "skill.updated",
      data: { workspace_id: "ws_mock", skill: { name: "kiem-tra-giao-dien", enabled: false } },
    });
    expect(code(() => host.send("skill.enabled.set", { name: "không có", source: "profile", enabled: true }))).toBe(
      "not_found",
    );

    expect(host.send("skill.remove", { name: "kiem-tra-giao-dien" })).toEqual({});
    expect(events().at(-1)).toEqual({
      type: "skill.removed",
      data: { workspace_id: "ws_mock", name: "kiem-tra-giao-dien", source: "profile" },
    });
    expect(code(() => host.send("skill.remove", { name: "kiem-tra-giao-dien" }))).toBe("not_found");
    expect(
      host.send("skill.list", { workspace_id: "ws_mock" }).items.some(
        (skill) => skill.name === "kiem-tra-giao-dien",
      ),
    ).toBe(false);
  });

  test("install stages a preview job and confirms it once", async () => {
    const { host, events } = await subscribed();
    expect(
      code(() => host.send("skill.install.start", { source_url: "http://example.com/skill.git" })),
    ).toBe("invalid_params");
    const started = host.send("skill.install.start", {
      source_url: "https://example.com/skill.git",
    });
    expect(started.job_id).toStartWith("job_");
    host.advance(3_000);
    const job = host.send("job.get", { job_id: started.job_id });
    expect(job.state).toBe("succeeded");
    const preview = job.result as unknown as SkillInstallPreview;
    expect(preview).toMatchObject({
      name: "skill",
      existing: false,
      files: [
        { path: "SKILL.md", script: false },
        { path: "scripts/chay.py", script: true },
      ],
    });
    expect(preview.files[0]?.content).toContain("# skill");

    const installed = host.send("skill.install.confirm", {
      staging_id: preview.staging_id,
      replace: false,
    });
    expect(installed).toMatchObject({ name: "skill", source: "profile", enabled: true });
    expect(events().at(-1)).toMatchObject({
      type: "skill.updated",
      data: { workspace_id: "ws_mock", skill: { name: "skill", source: "profile" } },
    });
    expect(
      code(() =>
        host.send("skill.install.confirm", { staging_id: preview.staging_id, replace: false }),
      ),
    ).toBe("not_found");

    const second = host.send("skill.install.start", {
      source_url: "https://example.com/skill.git",
    });
    host.advance(3_000);
    const next = host.send("job.get", { job_id: second.job_id })
      .result as unknown as SkillInstallPreview;
    expect(next.existing).toBe(true);
    expect(code(() => host.send("skill.install.confirm", { staging_id: next.staging_id, replace: false }))).toBe(
      "already_exists",
    );
    expect(
      host.send("skill.install.confirm", { staging_id: next.staging_id, replace: true }),
    ).toMatchObject({ name: "skill", source: "profile" });
  });

  test("authored skills keep versions and restore checks the head", async () => {
    const { host, events } = await subscribed();
    const first = host.send("skill.upsert", {
      name: "docs",
      description: "Bản đầu",
      body: "Quy tắc cũ",
    });
    expect(first).toMatchObject({ name: "docs", note: "upsert" });
    expect(first.version).toMatch(/^[0-9a-f]{64}$/);
    const second = host.send("skill.upsert", {
      name: "docs",
      description: "Bản sau",
      body: "Quy tắc mới",
    });
    expect(second.version).not.toBe(first.version);
    const versions = host.send("skill.version.list", { name: "docs" }).items;
    expect(versions.map((entry) => entry.version)).toEqual([second.version, first.version]);
    expect(events().at(-1)).toMatchObject({
      type: "skill.updated",
      data: { skill: { name: "docs", description: "Bản sau" } },
    });

    const restored = host.send("skill.version.restore", {
      name: "docs",
      version: first.version,
      expected_version: second.version,
    });
    expect(restored.version).toBe(first.version);
    const skill = host
      .send("skill.list", { workspace_id: "ws_mock" })
      .items.find((entry) => entry.name === "docs" && entry.source === "profile");
    expect(skill?.description).toBe("Bản đầu");
    expect(
      code(() =>
        host.send("skill.version.restore", {
          name: "docs",
          version: second.version,
          expected_version: second.version,
        }),
      ),
    ).toBe("conflict");
    expect(
      code(() =>
        host.send("skill.version.restore", {
          name: "docs",
          version: "0".repeat(64),
          expected_version: first.version,
        }),
      ),
    ).toBe("not_found");

    const binding = host.send("skill.binding.set", {
      employee_id: "emp_1",
      skill: "docs",
      version: first.version,
      override_reason: "Chưa chạy eval",
    });
    expect(binding).toEqual({
      employee_id: "emp_1",
      skill: "docs",
      version: first.version,
      override_reason: "Chưa chạy eval",
    });
    expect(code(() => host.send("skill.binding.set", { employee_id: "emp_1", skill: "docs", version: first.version }))).toBe(
      "invalid_params",
    );
    expect(
      code(() =>
        host.send("skill.binding.set", {
          employee_id: "emp_1",
          skill: "docs",
          version: "0".repeat(64),
          override_reason: "x",
        }),
      ),
    ).toBe("not_found");
  });
});

describe("mcp servers", () => {
  test("upsert stores secrets as presence only and checks revisions", async () => {
    const { host, events } = await subscribed();
    const created = host.send("mcp.upsert", {
      server: {
        server_id: "git",
        enabled: true,
        transport: { type: "stdio", command: "uvx", args: ["git-mcp"], env: ["GIT_TOKEN"] },
      },
      secrets: { GIT_TOKEN: "bí-mật-không-trả-ra" },
    });
    expect(created).toMatchObject({
      server_id: "git",
      enabled: true,
      state: "ready",
      revision: 1,
      transport: { type: "stdio", env: [{ name: "GIT_TOKEN", has_value: true }] },
    });
    expect(JSON.stringify(created)).not.toContain("bí-mật-không-trả-ra");
    expect(events().at(-1)).toMatchObject({ type: "mcp.updated", data: { server_id: "git" } });

    const listed = host.send("mcp.list", {}).items;
    expect(listed).toHaveLength(4);
    expect(JSON.stringify(listed)).not.toContain("bí-mật-không-trả-ra");

    expect(
      code(() =>
        host.send("mcp.upsert", {
          server: {
            server_id: "git",
            enabled: true,
            transport: { type: "stdio", command: "uvx", args: [], env: ["GIT_TOKEN"] },
          },
          expected_revision: 99,
        }),
      ),
    ).toBe("conflict");
    const updated = host.send("mcp.upsert", {
      server: {
        server_id: "git",
        enabled: false,
        transport: { type: "stdio", command: "uvx", args: [], env: ["GIT_TOKEN"] },
      },
      expected_revision: 1,
    });
    expect(updated).toMatchObject({
      revision: 2,
      state: "disabled",
      tool_count: 0,
      transport: { type: "stdio", env: [{ name: "GIT_TOKEN", has_value: true }] },
    });
    expect(code(() => host.send("mcp.remove", { server_id: "không có" }))).toBe("not_found");
    expect(host.send("mcp.remove", { server_id: "git" })).toEqual({});
    expect(events().at(-1)).toEqual({ type: "mcp.removed", data: { server_id: "git" } });
  });

  test("login, logout and restart change the server state", async () => {
    const { host, events } = await subscribed();
    const ready = host.send("mcp.login", { server_id: "figma" });
    expect(ready).toMatchObject({
      server_id: "figma",
      state: "ready",
      tool_count: 8,
      read_only_tools: 5,
      ask_tools: 3,
      revision: 2,
    });
    expect(ready.error).toBeUndefined();
    expect(events().at(-1)).toMatchObject({ type: "mcp.updated", data: { server_id: "figma" } });
    expect(host.send("mcp.logout", { server_id: "figma" })).toMatchObject({
      state: "needs_auth",
      tool_count: 0,
      revision: 3,
    });
    expect(host.send("mcp.restart", { server_id: "postgres" })).toMatchObject({
      state: "ready",
      tool_count: 4,
      read_only_tools: 3,
      ask_tools: 1,
    });
    const postgres = host.send("mcp.list", {}).items.find((server) => server.server_id === "postgres");
    expect(postgres?.error).toBeUndefined();
  });

  test("import accepts mcpServers JSON and refuses what is not", async () => {
    const { host } = await subscribed();
    const config = JSON.stringify({
      mcpServers: {
        docs: { url: "https://mcp.docs.example/mcp", headers: { Authorization: "Bearer x" } },
        git: { command: "uvx", args: ["git-mcp"], env: { GIT_TOKEN: "abc" } },
      },
    });
    const imported = host.send("mcp.import", { config_json: config });
    expect(imported.servers).toHaveLength(2);
    const git = imported.servers.find((server) => server.server_id === "git") as McpServer;
    expect(git.transport).toEqual({
      type: "stdio",
      command: "uvx",
      args: ["git-mcp"],
      env: [{ name: "GIT_TOKEN", has_value: true }],
    });
    const docs = imported.servers.find((server) => server.server_id === "docs") as McpServer;
    expect(docs.transport).toEqual({
      type: "http",
      url: "https://mcp.docs.example/mcp",
      headers: [{ name: "Authorization", has_value: true }],
    });
    expect(JSON.stringify(imported)).not.toContain("Bearer x");
    expect(JSON.stringify(imported)).not.toContain('"abc"');
    for (const config_json of ["không phải json", "{}", '{"mcpServers":{}}']) {
      expect(code(() => host.send("mcp.import", { config_json }))).toBe("invalid_params");
    }
  });

  test("events carry the changed object and the list watermark", async () => {
    const { host, events } = await subscribed();
    const before = host.send("mcp.list", {}).watermark;
    host.send("mcp.logout", { server_id: "context7" });
    const after = host.send("mcp.list", {});
    expect(after.watermark.seq).toBeGreaterThan(before.seq);
    expect(events().at(-1)).toMatchObject({ type: "mcp.updated", data: { server_id: "context7" } });
  });
});
