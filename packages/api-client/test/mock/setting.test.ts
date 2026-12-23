import { describe, expect, test } from "bun:test";

import { RpcFailure, connect } from "./harness";

describe("settings", () => {
  test("setting.get returns every section with its revision", async () => {
    const host = await connect();
    const setting = host.send("setting.get", {}).setting;
    expect(setting.revision).toBe(1);
    expect(setting.agent.permission).toBe("ask_risky");
    expect(setting.agent.max_steps).toBe(200);
    expect(setting.safety.backend).toBe("local");
    expect(setting.budget.items).toHaveLength(3);
    expect(setting.routing.fallback_chain).toEqual([
      { provider_id: "nvidia", model_id: "deepseek-v4" },
    ]);
    expect(setting.lsp.installed[0]?.language).toBe("typescript");
    expect(setting.voice).toEqual({ voice: "Kore", read_aloud: false });
    expect(setting.notification).toEqual({ needs_decision: true, failed: true, done: false });
    expect(setting.trigger).toEqual({
      enabled: false,
      webhook_bind: "127.0.0.1",
      webhook_port: 0,
      webhook_rate_limit_per_min: 60,
      default_poll_interval_secs: 60,
    });
    expect(setting.vm).toMatchObject({ processors: 2, ram_mib: 4_096, network: "default" });
    expect(setting.shared_vm).toMatchObject({ processors: 2, memory_mib: 4_096, disk_gib: 32 });
    expect(setting.orchestration.enabled).toBe(true);
    expect(setting.external_agents.items.map((entry) => entry.agent)).toEqual([
      "codex",
      "claude_code",
    ]);
    expect(setting.acp_agents.items.map((entry) => entry.name)).toEqual(["agy", "opencode"]);
  });

  test("setting.update replaces only the patched sections and bumps the revision", async () => {
    const host = await connect();
    const before = host.send("setting.get", {}).setting;
    const updated = host.send("setting.update", {
      expected_revision: before.revision,
      voice: { voice: "Aoede", read_aloud: true },
      agent: { ...before.agent, permission: "auto", max_steps: 120 },
      trigger: { ...before.trigger, enabled: true, webhook_port: 4720 },
    });
    expect(updated.revision).toBe(before.revision + 1);
    expect(updated.voice).toEqual({ voice: "Aoede", read_aloud: true });
    expect(updated.agent).toMatchObject({ permission: "auto", max_steps: 120 });
    expect(updated.trigger).toMatchObject({ enabled: true, webhook_port: 4720 });
    // Sections left out keep their value.
    expect(updated.notification).toEqual(before.notification);
    expect(updated.vm).toEqual(before.vm);
    expect(updated.routing).toEqual(before.routing);

    const reread = host.send("setting.get", {}).setting;
    expect(reread).toEqual(updated);
    expect(reread.revision).toBe(2);
  });

  test("a stale revision is refused with conflict and the current revision", async () => {
    const host = await connect();
    const before = host.send("setting.get", {}).setting;
    host.send("setting.update", { expected_revision: before.revision, voice: { voice: "Puck", read_aloud: false } });
    try {
      host.send("setting.update", {
        expected_revision: before.revision,
        voice: { voice: "Kore", read_aloud: true },
      });
      throw new Error("expected conflict");
    } catch (error) {
      expect(error).toBeInstanceOf(RpcFailure);
      expect((error as RpcFailure).data.code).toBe("conflict");
      expect((error as RpcFailure).data.details?.current_revision).toBe(2);
    }
    expect(host.send("setting.get", {}).setting.voice.voice).toBe("Puck");
  });

  test("a patch without expected_revision saves and bad values are refused", async () => {
    const host = await connect();
    const saved = host.send("setting.update", {});
    expect(saved.revision).toBe(2);
    const before = host.send("setting.get", {}).setting;
    try {
      host.send("setting.update", { voice: { voice: "  ", read_aloud: true } });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
      expect((error as RpcFailure).data.details?.field).toBe("voice.voice");
    }
    try {
      host.send("setting.update", {
        trigger: { ...before.trigger, webhook_port: 70_000 },
      });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
    expect(host.send("setting.get", {}).setting.revision).toBe(2);
  });

  test("setting.get carries a watermark and update publishes the full setting", async () => {
    const host = await connect();
    const before = host.send("setting.get", {});
    host.send("event.subscribe", { topics: [{ topic: "setting", since: before.watermark }] });
    const updated = host.send("setting.update", { voice: { voice: "Puck", read_aloud: true } });
    const event = host.events.find(
      (entry) => entry.topic === "setting" && entry.type === "setting.updated",
    );
    expect(event?.data).toEqual(updated);
    const after = host.send("setting.get", {});
    expect(after.setting).toEqual(updated);
    expect(after.watermark.seq).toBeGreaterThan(before.watermark.seq);
  });
});
