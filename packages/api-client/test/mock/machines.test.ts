import { describe, expect, test } from "bun:test";
import type {
  AssistantHistoryEntry,
  VmActivity,
  VmMetricSample,
  VoiceCall,
} from "../../src/generated/types";
import { connect, RpcFailure } from "./harness";

const code = (run: () => unknown) => {
  try {
    run();
  } catch (error) {
    if (error instanceof RpcFailure) return error.data.code;
    throw error;
  }
  return "no error";
};

const VM = "Máy ảo 1";

describe("machines", () => {
  test("list, create, start and stop change the machines and say so", async () => {
    const host = await connect();
    const before = host.send("vm.list", {});
    expect(before.items.map((item) => item.vm.vm_id).sort()).toEqual([VM, "Máy ảo 2"]);
    expect(before.host.cpus).toBeGreaterThan(0);
    for (const item of before.items) {
      expect(item.vm.cpus ?? 0).toBeGreaterThan(0);
      expect(item.vm.memory_mib ?? 0).toBeGreaterThan(0);
      expect(item.vm.disk_gib ?? 0).toBeGreaterThan(0);
    }
    host.send("event.subscribe", { topics: [{ topic: "vms", since: before.watermark }] });

    const params = { name: "Máy thử", vcpus: 2, memory_mib: 4096, disk_gib: 16 };
    const created = host.send("vm.create", params);
    expect(created.state).toBe("stopped");
    expect(created).toMatchObject({ cpus: 2, memory_mib: 4096, disk_gib: 16 });
    expect(code(() => host.send("vm.create", params))).toBe("already_exists");
    expect(code(() => host.send("vm.create", { ...params, name: "host" }))).toBe("invalid_params");
    expect(host.send("vm.start", { vm_id: "Máy thử" }).state).toBe("running");
    expect(code(() => host.send("vm.start", { vm_id: "Máy thử" }))).toBe("invalid_state");
    expect(host.send("vm.stop", { vm_id: "Máy thử" }).state).toBe("stopped");
    expect(host.send("vm.status", { vm_id: "Máy thử" }).vm.state).toBe("stopped");
    expect(code(() => host.send("vm.status", { vm_id: "không có" }))).toBe("not_found");
    host.advance(0);
    expect(host.events.map((event) => event.type)).toEqual(["vm.updated", "vm.updated", "vm.updated"]);
  });

  test("a session that runs in a machine appears as one", async () => {
    const host = await connect();
    const { session } = host.send("session.create", {
      workspace_id: "ws_mock",
      model_ref: { provider_id: "openrouter", model_id: "claude-sonnet" },
      execution: "vm",
    });
    const ids = host.send("vm.list", { workspace_id: "ws_mock" }).items.map((item) => item.vm.vm_id);
    expect(ids).toContain(session.session_id);
  });

  test("the computer and a machine are measured every two seconds", async () => {
    const host = await connect();
    for (const vm_id of [undefined, VM]) {
      const topic = `vm:${vm_id ?? "host"}` as const;
      const first = host.send("vm.metrics.get", vm_id ? { vm_id } : {});
      expect(first.samples.length).toBeGreaterThan(10);
      host.send("event.subscribe", { topics: [{ topic, since: first.watermark }] });
      host.events.length = 0;
      host.advance(6000);
      const samples = host.events
        .filter((event) => event.topic === topic && event.type === "vm.measured")
        .map((event) => event.data as VmMetricSample);
      expect(samples).toHaveLength(3);
      expect(samples.every((sample) => (sample.cpu_ratio ?? 2) <= 1)).toBe(true);
    }
    host.send("vm.stop", { vm_id: VM });
    host.events.length = 0;
    host.advance(6000);
    expect(host.events.filter((event) => event.topic === `vm:${VM}` && event.type === "vm.measured")).toHaveLength(0);
    expect(host.send("vm.metrics.get", { vm_id: VM }).samples).toHaveLength(0);
  });

  test("the timeline has what is needed to draw each action again, and grows", async () => {
    const host = await connect();
    const all = host.send("vm.activity.list", { vm_id: VM, limit: 200 });
    const gui = host.send("vm.activity.list", { vm_id: VM, category: "gui", limit: 200 }).items;
    const commands = host.send("vm.activity.list", { vm_id: VM, category: "command", limit: 200 }).items;
    expect(gui.length + commands.length).toBe(all.items.length);
    expect(all.items.map((item) => item.at_ms)).toEqual(all.items.map((item) => item.at_ms).sort((a, b) => b - a));
    for (const item of gui) {
      expect(item.x).toBeLessThan(item.screen_width as number);
      expect(item.y).toBeLessThan(item.screen_height as number);
      const frame = host.send("blob.read", { blob_id: item.frame as string });
      expect(frame.media_type).toBe("image/svg+xml");
      expect(frame.data.startsWith("<svg")).toBe(true);
    }
    const session = gui[0]?.session_id as string;
    const mine = host.send("vm.activity.list", { vm_id: VM, session_id: session }).items;
    expect(mine.every((item) => item.session_id === session)).toBe(true);
    const computer = host.send("vm.activity.list", { vm_id: "host" }).items;
    expect(computer.length).toBeGreaterThan(0);
    expect(computer.every((item) => item.kind === "command")).toBe(true);

    host.send("event.subscribe", { topics: [{ topic: `vm:${VM}`, since: all.watermark }] });
    host.advance(60_000);
    const added = host.events
      .filter((event) => event.type === "vm.activity_added")
      .map((event) => event.data as VmActivity);
    expect(added.length).toBe(4);
    const later = host.send("vm.activity.list", { vm_id: VM, limit: 200 }).items;
    expect(later).toHaveLength(all.items.length + added.length);
  });

  test("a running command can be read and stopped on its own", async () => {
    const host = await connect();
    const { items } = host.send("vm.exec.list", { vm_id: VM });
    const running = items.filter((exec) => exec.state === "running");
    expect(running.length).toBeGreaterThan(1);
    const target = { vm_id: VM, exec_id: running[0]?.exec_id as string };
    const tail = host.send("vm.exec.output", { ...target, max_bytes: 10 });
    expect(tail.output.truncated).toBe(true);
    expect(host.send("vm.exec.cancel", target).cancelled).toBe(true);
    expect(host.send("vm.exec.cancel", target).cancelled).toBe(false);
    const states = host.send("vm.exec.list", { vm_id: VM }).items.filter((exec) => exec.state === "running");
    expect(states).toHaveLength(running.length - 1);
    expect(code(() => host.send("vm.exec.output", { ...target, vm_id: "Máy ảo 2" }))).toBe("not_found");
  });

  test("output read while a command prints joins later events without gaps or repeats", async () => {
    const host = await connect();
    const { items } = host.send("vm.exec.list", { vm_id: VM });
    const dev = items.find((exec) => exec.command === "bun run dev" && exec.state === "running");
    const printing = items.find((exec) => exec.command === "bun test src/chat" && exec.state === "running");
    if (!dev || !printing) throw new Error("missing running sample commands");
    // Only one command keeps printing, so the topic's sequence numbers move one per chunk.
    host.send("vm.exec.cancel", { vm_id: VM, exec_id: dev.exec_id });
    const target = { vm_id: VM, exec_id: printing.exec_id };
    const initial = "Đang chạy, 9 trên 12 test đã đạt\n";
    const chunks = ["10 trên 12 test đã đạt\n", "11 trên 12 test đã đạt\n", "12 trên 12 test đã đạt\n"];

    host.advance(1_500);
    const snapshot = host.send("vm.exec.output", target);
    expect(snapshot.output.text).toBe(initial + chunks[0]);
    expect(snapshot.watermark.seq).toBeGreaterThan(0);

    host.send("event.subscribe", { topics: [{ topic: `vm:${VM}`, since: snapshot.watermark }] });
    host.advance(10_000);
    const later = host.events
      .filter((event) => event.topic === `vm:${VM}` && event.type === "exec.output_added")
      .map((event) => event.data as { exec_id: string; text: string })
      .filter((data) => data.exec_id === printing.exec_id)
      .map((data) => data.text);
    expect(later).toEqual(chunks.slice(1));
    const after = host.send("vm.exec.output", target);
    expect(snapshot.output.text + later.join("")).toBe(after.output.text);
    expect(after.output.text).toBe(initial + chunks.join(""));
    expect(after.watermark.seq).toBe(snapshot.watermark.seq + later.length);
  });
});

describe("assistant", () => {
  test("a typed message is answered after some partial text", async () => {
    const host = await connect();
    host.send("event.subscribe", { topics: [{ topic: "assistant" }] });
    const before = host.send("assistant.history.list", {}).items.length;
    host.send("assistant.text.send", { text: "Mấy giờ rồi?" });
    host.advance(60_000);
    const types = host.events.map((event) => event.type);
    expect(types.filter((type) => type === "transcript.updated").length).toBeGreaterThan(2);
    expect(types.at(-1)).toBe("turn.completed");
    const { items } = host.send("assistant.history.list", {});
    expect(items).toHaveLength(before + 2);
    expect(items[0]?.speaker).toBe("assistant");
  });

  test("capture, mode and the waiting question change the status", async () => {
    const host = await connect();
    const sources = host.send("assistant.source.list", {}).items;
    const window = sources.find((source) => source.kind === "window");
    const status = host.send("assistant.capture.set", { mode: "window", target_id: window?.target_id as string });
    expect(host.send("blob.read", { blob_id: status.capture.thumbnail as string }).data).toContain("<svg");
    expect(host.send("assistant.capture.set", { mode: "off" }).capture).toEqual({ mode: "off" });
    expect(host.send("assistant.mode.set", { mode: "guide" }).mode).toBe("guide");
    const confirm_id = host.send("assistant.status", {}).status.pending_confirm?.confirm_id as string;
    host.send("assistant.confirm", { confirm_id, approved: true });
    expect(host.send("assistant.status", {}).status.pending_confirm).toBeUndefined();
    expect(code(() => host.send("assistant.confirm", { confirm_id, approved: true }))).toBe("approval_expired");
  });
});

describe("voice", () => {
  test("one call at a time: the other waits and goes on when the first ends", async () => {
    const host = await connect();
    const session = host.newSession();
    host.send("event.subscribe", { topics: [{ topic: "voice" }] });
    const agent = host.send("voice.call.start", { target: { kind: "session", session_id: session } }).call;
    host.advance(500);
    const other = host.send("voice.call.start", { target: { kind: "assistant" } });
    expect(other.audio.url).toStartWith("ws://127.0.0.1:0/");
    let now = host.send("voice.call.get", {});
    expect(now.active?.call_id).toBe(other.call.call_id);
    expect(now.paused?.call_id).toBe(agent.call_id);
    expect(now.paused?.state).toBe("paused");
    expect(host.send("assistant.status", {}).status.state).toBe("connected");

    host.send("voice.call.stop", { call_id: other.call.call_id });
    now = host.send("voice.call.get", {});
    expect(now.active?.call_id).toBe(agent.call_id);
    expect(now.paused).toBeUndefined();
    expect(host.send("assistant.status", {}).status.state).toBe("idle");

    host.advance(60_000);
    const spoken = host
      .send("session.get", { session_id: session })
      .items.filter((item) => "spoken" in item.body && item.body.spoken);
    expect(spoken.map((item) => item.body.type)).toEqual([
      "user_message",
      "assistant_message",
      "user_message",
      "assistant_message",
    ]);
    host.send("voice.call.stop", { call_id: agent.call_id });
    host.send("voice.call.stop", { call_id: agent.call_id });
    expect(host.send("voice.call.get", {}).active).toBeUndefined();
    const last = host.events.at(-1)?.data as VoiceCall;
    expect(last.state).toBe("ended");
  });

  test("an assistant call writes what is said to its history", async () => {
    const host = await connect();
    host.send("voice.call.start", { target: { kind: "assistant" } });
    host.advance(60_000);
    const items: AssistantHistoryEntry[] = host.send("assistant.history.list", { limit: 4 }).items;
    expect(items.every((entry) => entry.spoken)).toBe(true);
  });

  test("calling the waiting one takes it up again", async () => {
    const host = await connect();
    const session = host.newSession();
    const target = { kind: "session" as const, session_id: session };
    const first = host.send("voice.call.start", { target }).call;
    host.send("voice.call.start", { target: { kind: "assistant" } });
    expect(host.send("voice.call.start", { target }).call.call_id).toBe(first.call_id);
    const now = host.send("voice.call.get", {});
    expect(now.active?.target.kind).toBe("session");
    expect(now.paused?.target.kind).toBe("assistant");
    expect(code(() => host.send("voice.call.start", { target: { kind: "session", session_id: "x" } }))).toBe("not_found");
  });

  test("a paused call keeps its line, reconnect opens a new one, and barge-in is announced", async () => {
    const host = await connect();
    const session = host.newSession();
    const target = { kind: "session" as const, session_id: session };
    host.send("event.subscribe", {
      topics: [{ topic: "voice" }, { topic: `session:${session}` }],
    });
    const first = host.send("voice.call.start", { target });
    const other = host.send("voice.call.start", { target: { kind: "assistant" } });
    expect(other.audio.url).not.toBe(first.audio.url);
    host.send("voice.call.stop", { call_id: other.call.call_id });

    // A call resumed after pausing still has its old WebSocket.
    const same = host.send("voice.call.start", { target });
    expect(same.call).toMatchObject({ call_id: first.call.call_id, state: "listening" });
    expect(same.audio.url).toBe(first.audio.url);

    const second = host.send("voice.call.start", { target: { kind: "assistant" } });
    const paused = host.send("voice.call.get", {});
    expect(paused.paused?.call_id).toBe(first.call.call_id);
    // Calling again while it waits replaces a lost WebSocket, as the doc says.
    const reconnected = host.send("voice.call.start", { target });
    expect(reconnected.call).toMatchObject({
      call_id: first.call.call_id,
      state: "listening",
    });
    expect(reconnected.audio.url).not.toBe(first.audio.url);
    expect(reconnected.audio.url).not.toBe(other.audio.url);
    expect(host.send("voice.call.get", {}).paused?.call_id).toBe(second.call.call_id);

    const states = host.events
      .filter((event) => event.topic === "voice")
      .map((event) => event.data as VoiceCall)
      .filter((call) => call.call_id === first.call.call_id)
      .map((call) => call.state);
    expect(states).toContain("paused");
    expect(states).toContain("listening");

    host.advance(60_000);
    const interrupted = host.events.filter(
      (event) => event.topic === `session:${session}` && event.type === "audio.interrupted",
    );
    expect(interrupted).toHaveLength(1);
  });
});
