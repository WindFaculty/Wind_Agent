import { beforeEach, expect, test } from "bun:test";
import { createMockHost } from "../../ipc/mock";
import { useAssistantStore } from "../../state/assistantStore";
import { defaultWorkspaceLayout, useUiStore } from "../../state/uiStore";
import {
  base64ToUint8,
  downsampleFloat32ToPcm16,
  pcm16LeToFloat32,
  uint8ToBase64,
} from "./audioEngine";

beforeEach(() => {
  useAssistantStore.setState({
    state: "idle",
    modelId: "gemini-4-live",
    voiceName: "Fola",
    hasGeminiKey: false,
    error: null,
    captureMode: "off",
    captureTargetId: null,
    captureTargetTitle: null,
    screens: [],
    windows: [],
    loadingSources: false,
    previewUrl: null,
    previewSourceTitle: null,
    previewWidth: 0,
    previewHeight: 0,
    micEnabled: true,
    speakerEnabled: true,
    speaking: false,
    micLevel: 0,
    messages: [],
    mode: "dry_run",
    plannerState: "idle",
    plannerDetail: null,
    plannerModel: "auto",
    decisionModel: "local",
    sttModel: null,
    tasks: [],
    pendingConfirms: [],
    recording: false,
    transcribing: false,
  });
});

test("PCM16/Float32 and base64 audio utilities round-trip accurately", () => {
  const original = new Uint8Array([0, 0, 255, 127, 0, 128]);
  const b64 = uint8ToBase64(original);
  expect(base64ToUint8(b64)).toEqual(original);

  const floats = pcm16LeToFloat32(original);
  expect(floats).toHaveLength(3);
  expect(floats[0]).toBeCloseTo(0, 4);
  expect(floats[1]).toBeCloseTo(1, 3);
  expect(floats[2]).toBeCloseTo(-1, 3);

  const downsampled = downsampleFloat32ToPcm16(new Float32Array(480), 48000, 16000);
  expect(downsampled.byteLength).toBe(160 * 2);
});

test("assistantStore merges streaming transcripts, tool activity, grounding sources, and interruptions", () => {
  const store = useAssistantStore.getState();

  store.applyUpdate({
    type: "input_transcript",
    text: "Xem giúp ",
    finished: false,
  });
  store.applyUpdate({
    type: "input_transcript",
    text: "màn hình này",
    finished: true,
  });

  store.applyUpdate({
    type: "tool_activity",
    call_id: "c-1",
    name: "workspace_search",
    status: "running",
    summary: "Đang tìm InfoPane…",
  });
  store.applyUpdate({
    type: "tool_activity",
    call_id: "c-1",
    name: "workspace_search",
    status: "completed",
    summary: "Tìm thấy 3 kết quả.",
  });

  store.applyUpdate({
    type: "output_transcript",
    text: "Tôi đã thấy ",
    finished: false,
  });
  store.applyUpdate({
    type: "output_transcript",
    text: "lỗi biên dịch.",
    finished: false,
  });
  store.applyUpdate({
    type: "grounding_sources",
    sources: [{ title: "Gemini 4 Live", url: "https://ai.google.dev" }],
  });
  store.applyUpdate({ type: "interrupted" });

  const messages = useAssistantStore.getState().messages;
  expect(messages).toHaveLength(4);
  expect(messages[0]).toMatchObject({ kind: "user", text: "Xem giúp màn hình này", streaming: false });
  expect(messages[1]).toMatchObject({
    kind: "tool",
    toolCallId: "c-1",
    toolStatus: "completed",
    text: "Tìm thấy 3 kết quả.",
  });
  expect(messages[2]).toMatchObject({
    kind: "assistant",
    text: "Tôi đã thấy lỗi biên dịch.",
    streaming: false,
  });
  expect(messages[3]).toMatchObject({
    kind: "sources",
    sources: [{ title: "Gemini 4 Live", url: "https://ai.google.dev" }],
  });
});

test("assistantStore integrates with mock host for sources, capture modes, and text chat", async () => {
  const host = createMockHost();
  const unsub = host.subscribe((env) => {
    if (env.method === "assistant/update") {
      useAssistantStore.getState().applyUpdate(env.params.update);
    }
  });
  try {
    await useAssistantStore.getState().hydrate(host);
    await useAssistantStore.getState().refreshSources(host);
    expect(useAssistantStore.getState().screens.length).toBeGreaterThan(0);
    expect(useAssistantStore.getState().windows.length).toBeGreaterThan(0);

    await useAssistantStore.getState().setCapture(host, "screen", "monitor:0");
    expect(useAssistantStore.getState().captureMode).toBe("screen");

    await useAssistantStore.getState().setCapture(host, "window", "window:1001");
    expect(useAssistantStore.getState().captureMode).toBe("window");

    await useAssistantStore.getState().sendText(host, "Xin chào Gemini 4 Live");
    await new Promise((resolve) => setTimeout(resolve, 10));
    const msgs = useAssistantStore.getState().messages;
    expect(msgs.some((m) => m.kind === "user" && m.text.includes("Xin chào"))).toBe(true);
    expect(msgs.some((m) => m.kind === "assistant" && m.text.includes("Xin chào"))).toBe(true);
  } finally {
    unsub();
  }
});

test("uiStore defaults right pane to Virtual Assistant and switches to inspector on setInfoTab", () => {
  useUiStore.setState({
    ...defaultWorkspaceLayout(),
    activeWorkspaceId: "ws-1",
    layouts: {},
    hydrated: true,
  });
  expect(useUiStore.getState().infoMode).toBe("assistant");

  useUiStore.getState().setInfoTab("browser");
  expect(useUiStore.getState().infoMode).toBe("inspector");
  expect(useUiStore.getState().infoTab).toBe("browser");

  useUiStore.getState().setInfoMode("assistant");
  expect(useUiStore.getState().infoMode).toBe("assistant");
});


test("planner mode, run task and config work through the mock host", async () => {
  const host = createMockHost();
  const unsub = host.subscribe((env) => {
    if (env.method === "assistant/update") {
      useAssistantStore.getState().applyUpdate(env.params.update);
    }
  });
  try {
    await useAssistantStore.getState().hydrate(host);
    expect(useAssistantStore.getState().mode).toBe("dry_run");
    expect(useAssistantStore.getState().plannerState).toBe("idle");

    await useAssistantStore.getState().setMode(host, "background");
    expect(useAssistantStore.getState().mode).toBe("background");

    await useAssistantStore.getState().setConfig(host, {
      planner_model: "openrouter:anthropic/claude-haiku-5.5",
      decision_model: "local",
    });
    expect(useAssistantStore.getState().plannerModel).toBe(
      "openrouter:anthropic/claude-haiku-5.5",
    );

    await useAssistantStore.getState().runTask(host, "Mở Notepad");
    await new Promise((resolve) => setTimeout(resolve, 10));
    const state = useAssistantStore.getState();
    expect(state.tasks).toHaveLength(1);
    expect(state.tasks[0]).toMatchObject({ id: 1, title: "Mở Notepad", status: "active" });
    expect(state.plannerState).toBe("done");
    expect(state.messages.some((m) => m.kind === "user" && m.text === "Mở Notepad")).toBe(true);
    expect(
      state.messages.some((m) => m.kind === "assistant" && m.text.includes("Đã xử lý tác vụ")),
    ).toBe(true);
  } finally {
    unsub();
  }
});

test("assistantStore tracks confirmations, command activity, tasks and stop", async () => {
  const store = useAssistantStore.getState();
  store.applyUpdate({
    type: "planner_state",
    state: "awaiting_confirm",
    detail: "Chờ xác nhận: click 10 20",
  });
  store.applyUpdate({
    type: "confirm_request",
    confirm_id: "confirm-1",
    line: "press #3",
    reason: "Đích 'Delete' có thể không hoàn tác",
    risk: 4,
  });
  expect(useAssistantStore.getState().pendingConfirms).toHaveLength(1);
  expect(useAssistantStore.getState().pendingConfirms[0]).toMatchObject({
    confirmId: "confirm-1",
    line: "press #3",
    reason: "Đích 'Delete' có thể không hoàn tác",
  });

  const host = createMockHost();
  await useAssistantStore.getState().confirmReply(host, "confirm-1", true);
  expect(useAssistantStore.getState().pendingConfirms).toHaveLength(0);

  store.applyUpdate({
    type: "command_activity",
    call_id: "cmd-1-0",
    line: "scroll 100 100 0 360",
    status: "running",
    summary: "Đang thực thi",
  });
  store.applyUpdate({
    type: "command_activity",
    call_id: "cmd-1-0",
    line: "scroll 100 100 0 360",
    status: "completed",
    summary: "Đã cuộn",
  });
  const toolMessages = useAssistantStore
    .getState()
    .messages.filter((m) => m.kind === "tool" && m.toolCallId === "cmd-1-0");
  expect(toolMessages).toHaveLength(1);
  expect(toolMessages[0]).toMatchObject({ toolStatus: "completed", text: "Đã cuộn" });

  store.applyUpdate({
    type: "task_list",
    tasks: [{ id: 1, title: "Mở Notepad", status: "done", outcome: "Xong" }],
  });
  expect(useAssistantStore.getState().tasks[0]).toMatchObject({ status: "done" });

  store.applyUpdate({ type: "confirm_request", confirm_id: "confirm-2", line: "click 1 2", reason: "r", risk: 3 });
  store.applyUpdate({ type: "confirm_resolved", confirm_id: "confirm-2", approved: false });
  expect(useAssistantStore.getState().pendingConfirms).toHaveLength(0);

  await useAssistantStore.getState().stopTask(host);
  expect(useAssistantStore.getState().plannerState).toBe("stopped");
});
