import type { SessionRecord } from "../../state/sessionStore";
import { useSessionStore } from "../../state/sessionStore";

const MODEL = { provider_id: "demo", model_id: "demo/very-long-model-name-for-stress" };

/**
 * Dev-only fixture: 2,000 turns exercise the virtualiser (NFR-M2-007).
 * Imported dynamically behind `import.meta.env.DEV`, never in production.
 */
export function buildStressSession(sessionId: string, count: number): SessionRecord {
  const record: SessionRecord = {
    sessionId,
    loaded: true,
    loading: false,
    resyncing: false,
    nextSeq: count * 20 + 1,
    pending: {},
    turns: [],
    items: {},
    modelRef: MODEL,
    todo: [],
    compacting: null,
    permissions: {},
    changesets: [],
    browserSteps: [],
    plans: [],
    executedPlans: new Set(),
    checkpointSeq: 0,
    rewinds: [],
    hookRuns: [],
    memorySeq: 0,
    loadingPlanHistory: false,
    planHistoryError: false,
    hasMoreBefore: false,
    loadingMore: false,
  };
  const base = Date.now() - count * 1000;
  for (let index = 0; index < count; index += 1) {
    const turnId = `stress-turn-${index}`;
    const seq = index * 20;
    const userId = `${turnId}-user`;
    const assistantId = `${turnId}-assistant`;
    const toolId = `${turnId}-tool`;
    record.items[userId] = {
      itemId: userId,
      seq,
      kind: "user",
      text: "",
      complete: true,
      content: [{ type: "text", text: `Lượt thử ${index}: kiểm tra cuộn mượt với 2.000 lượt.` }],
    };
    record.items[assistantId] = {
      itemId: assistantId,
      seq: seq + 1,
      kind: "assistant",
      text: `Phản hồi ${index}. Đây là nội dung giữ chỗ để đo chiều cao động của mỗi lượt trong danh sách ảo.`,
      complete: true,
    };
    record.items[toolId] = {
      itemId: toolId,
      seq: seq + 2,
      kind: "tool",
      text: "",
      complete: true,
      tool: {
        toolCallId: `${turnId}-call`,
        tool: index % 2 === 0 ? "read_file" : "run_command",
        title: index % 2 === 0 ? "Đọc tệp src/main.ts" : "Chạy kiểm thử",
        kind: index % 2 === 0 ? "read" : "exec",
        status: "completed",
        argsPreview:
          index % 2 === 0
            ? '{"path":"src/main.ts"}'
            : '{"command":"cargo test -p gateway"}',
        outputPreview: Array.from({ length: 40 }, (_, line) => `dòng ${line}`).join("\n"),
        startedAt: base + index * 1000,
        finishedAt: base + index * 1000 + 750,
      },
    };
    record.turns.push({
      turnId,
      modelRef: MODEL,
      calls: [
        {
          callId: `${turnId}-model`,
          providerId: MODEL.provider_id,
          modelId: MODEL.model_id,
          protocol: "openai_chat",
          finished: true,
          stopReason: "end_turn",
          usage: { input_tokens: 1200, output_tokens: 240, reasoning_tokens: 0, cache_tokens: 0 },
        },
      ],
      itemIds: [userId, assistantId, toolId],
      state: "completed",
      stopReason: "end_turn",
      startedSeq: seq + 1,
      startedAt: base + index * 1000,
      finishedAt: base + index * 1000 + 900,
    });
  }
  return record;
}

export function seedStressSession(sessionId: string, count: number): void {
  useSessionStore.setState((state) => ({
    sessions: {
      ...state.sessions,
      [sessionId]: buildStressSession(sessionId, count),
    },
  }));
}
