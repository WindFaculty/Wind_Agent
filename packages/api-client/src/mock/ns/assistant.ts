/** The desktop assistant of the mock host: typed messages get a fixed reply. */
import type {
  AssistantHistoryEntry,
  AssistantSource,
  AssistantSpeaker,
  AssistantStatus,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import { newestFirst } from "../page";
import type { Handlers, MockHost } from "../server";
import type { Store } from "../state";
import { svgBytes } from "./vm";

const WORD_MS = 150;

const SOURCES: AssistantSource[] = [
  { target_id: "screen:1", kind: "screen", title: "Màn hình chính", width: 2560, height: 1440, is_primary: true },
  { target_id: "window:excel", kind: "window", title: "Bảng tính doanh thu.xlsx - Excel", width: 1600, height: 900, is_primary: false },
  { target_id: "window:browser", kind: "window", title: "WindAgent - Trình duyệt", width: 1280, height: 720, is_primary: false },
];

export class Assistant {
  readonly history: AssistantHistoryEntry[] = [];
  readonly status: AssistantStatus = {
    state: "idle",
    mode: "background",
    capture: { mode: "off" },
    model_id: "gemini-4-live",
    voice_name: "Fola",
    planner_model: "gemini-4-hydrogen",
    decision_model: "tev1:4b",
    has_gemini_key: true,
    planner_state: "idle",
    tasks: [],
  };

  constructor(private readonly store: Store) {}

  publishStatus(host: MockHost): AssistantStatus {
    host.bus.publish("assistant", { type: "status.changed", data: this.status });
    return this.status;
  }

  setConnected(host: MockHost, connected: boolean): void {
    const state = connected ? "connected" : "idle";
    if (this.status.state === state) return;
    this.status.state = state;
    this.publishStatus(host);
  }

  say(host: MockHost, speaker: AssistantSpeaker, text: string, spoken: boolean): void {
    const entry = {
      entry_id: this.history.length + 1,
      at_ms: this.store.now(),
      speaker,
      text,
      spoken,
    };
    this.history.push(entry);
    host.bus.publish("assistant", { type: "history.added", data: entry });
  }

  /** The reply grows word by word before it enters the history. */
  reply(host: MockHost, text: string): void {
    const words = text.split(" ");
    const step = (count: number) => {
      host.clock.schedule(WORD_MS, () => {
        const finished = count === words.length;
        host.bus.publish("assistant", {
          type: "transcript.updated",
          data: { speaker: "assistant", text: words.slice(0, count).join(" "), finished },
        });
        if (!finished) return step(count + 1);
        this.say(host, "assistant", text, false);
        host.bus.publish("assistant", { type: "turn.completed", data: {} });
      });
    };
    step(1);
  }
}

const assistants = new WeakMap<Store, Assistant>();

export function assistantOf(store: Store): Assistant {
  let assistant = assistants.get(store);
  if (!assistant) assistants.set(store, (assistant = new Assistant(store)));
  return assistant;
}

/** An earlier exchange, and one question still waiting for an answer. */
export function seedAssistant(store: Store): void {
  const { history, status } = assistantOf(store);
  const at = store.now() - 120_000;
  history.push(
    { entry_id: 1, at_ms: at, speaker: "user", text: "Xem giúp mình tổng doanh thu quý này.", spoken: true },
    { entry_id: 2, at_ms: at + 4000, speaker: "assistant", text: "Ô F18 đang cộng thiếu hai dòng. Mình sửa công thức nhé?", spoken: true },
  );
  status.planner_state = "awaiting_confirm";
  status.planner_detail = "Đang chờ bạn đồng ý trước khi sửa tệp.";
  status.tasks = [{ task_id: 1, title: "Sửa công thức ô F18 trong Excel", status: "active" }];
  status.pending_confirm = {
    confirm_id: "cfm_1",
    command: "set_value F18 =SUM(F2:F17)",
    reason: "Lệnh này sửa dữ liệu trong bảng tính đang mở.",
    risk: 2,
  };
}

export const assistantHandlers = {
  "assistant.status": (_, { host }) => ({
    status: assistantOf(host.store).status,
    watermark: host.bus.watermark("assistant"),
  }),
  "assistant.history.list": (params, { host }) => ({
    ...newestFirst(
      assistantOf(host.store).history,
      (entry) => [entry.at_ms, String(entry.entry_id).padStart(9, "0")],
      params,
    ),
    watermark: host.bus.watermark("assistant"),
  }),
  "assistant.text.send": ({ text }, { host }) => {
    if (!text.trim()) invalid("text", "Tin nhắn trống.");
    const assistant = assistantOf(host.store);
    assistant.say(host, "user", text, false);
    assistant.reply(host, "Mình đã nhận. Đây là câu trả lời mẫu của bản giả lập.");
    return {};
  },
  "assistant.source.list": () => ({ items: SOURCES }),
  "assistant.capture.set": ({ mode, target_id }, { host }) => {
    const assistant = assistantOf(host.store);
    if (mode === "off") {
      assistant.status.capture = { mode };
    } else {
      const source = SOURCES.find(
        (entry) => entry.kind === mode && (target_id ? entry.target_id === target_id : true),
      );
      if (!source) fail("not_found", "Không tìm thấy màn hình hoặc cửa sổ này.");
      assistant.status.capture = {
        mode,
        target_id: source.target_id,
        target_title: source.title,
        thumbnail: host.store.putBlob(svgBytes(source.title, 320, 180), false, "image/svg+xml"),
      };
    }
    return assistant.publishStatus(host);
  },
  "assistant.mode.set": ({ mode }, { host }) => {
    const assistant = assistantOf(host.store);
    assistant.status.mode = mode;
    return assistant.publishStatus(host);
  },
  "assistant.confirm": ({ confirm_id, approved }, { host }) => {
    const assistant = assistantOf(host.store);
    if (assistant.status.pending_confirm?.confirm_id !== confirm_id) {
      fail("approval_expired", "Yêu cầu này không còn chờ.");
    }
    delete assistant.status.pending_confirm;
    delete assistant.status.planner_detail;
    assistant.status.planner_state = approved ? "done" : "stopped";
    assistant.status.tasks = assistant.status.tasks.map((task) => ({
      ...task,
      status: approved ? "done" : "stopped",
    }));
    host.bus.publish("assistant", { type: "confirm.resolved", data: { confirm_id, approved } });
    assistant.publishStatus(host);
    assistant.say(host, "assistant", approved ? "Đã sửa công thức ô F18." : "Mình giữ nguyên bảng tính.", false);
    return {};
  },
} satisfies Handlers;
