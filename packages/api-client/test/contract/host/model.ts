/**
 * A model server on loopback that speaks OpenAI Chat Completions with
 * streaming and reacts to the prompts of the contract suite.
 */
import { PROMPTS, WORKER_FAIL_PROMPT } from "../suite";

export const PROVIDER_ID = "mock";
export const MODEL_IDS = ["mock", "other-model"] as const;

/** Newest user prompt that makes the fake coordinator plan and start two workers. */
export const ORCH_SETUP_PROMPT = "Giao việc này cho hai worker";

interface ChatMessage {
  role: string;
  content?: string | { type: string; text?: string }[] | null;
}

interface ChatRequest {
  messages: ChatMessage[];
  tools?: unknown[];
}

interface Chunk {
  delta: Record<string, unknown>;
  finish_reason?: "stop" | "tool_calls";
}

interface Reply {
  chunks: Chunk[];
  /** Pause before the first chunk and between chunks. */
  startMs?: number;
  gapMs?: number;
}

/** Long enough for a test to cancel the compaction, short enough to wait for. */
const SUMMARY_DELAY_MS = 1500;
const SLOW_CHUNKS = 30;
const SLOW_GAP_MS = 100;

// The host asks for these headings, in this order, and checks the answer.
const SUMMARY = [
  "## Objective",
  "## Spec checklist",
  "## Decisions and constraints",
  "## Changed files",
  "## Verification ledger",
  "## Open hypotheses",
  "## Blockers",
  "## Next steps",
]
  .map((heading) => `${heading}\n- none`)
  .join("\n\n");

const textOf = ({ content }: ChatMessage): string =>
  typeof content === "string" ? content : (content ?? []).map((part) => part.text ?? "").join("");

function text(pieces: string[]): Chunk[] {
  return [
    ...pieces.map((content) => ({ delta: { content } })),
    { delta: {}, finish_reason: "stop" },
  ];
}

const toolNames = (tools: unknown[] | undefined): string[] =>
  (tools ?? []).map((entry) => {
    const tool = entry as { name?: string; function?: { name?: string } };
    return tool.function?.name ?? tool.name ?? "";
  });

function toolCall(name: string, args: unknown): Chunk[] {
  return [
    {
      delta: {
        tool_calls: [
          {
            index: 0,
            id: `call_${name}`,
            type: "function",
            function: { name, arguments: JSON.stringify(args) },
          },
        ],
      },
    },
    { delta: {}, finish_reason: "tool_calls" },
  ];
}

/** Planner and starter for the orchestration contract scenarios. */
function coordinatorSetup(messages: ChatMessage[]): Reply | undefined {
  const prompt = [ORCH_SETUP_PROMPT, WORKER_FAIL_PROMPT].find((candidate) =>
    messages.some((message) => message.role === "user" && textOf(message).includes(candidate)),
  );
  if (!prompt) return undefined;
  const single = prompt === WORKER_FAIL_PROMPT;
  const start = messages.findIndex(
    (message) => message.role === "user" && textOf(message).includes(prompt),
  );
  const after = messages.slice(start + 1);
  const asked = after.filter((message) => message.role === "assistant");
  if (asked.length === 0) {
    return {
      chunks: toolCall("orch_plan", {
        objective: single ? "Nhập dữ liệu" : "Hai worker cho màn Quản lý",
        tasks: single
          ? [{ key: "d", title: "Nhập dữ liệu", spec: "Nhập dữ liệu từ tệp nguồn." }]
          : [
              { key: "a", title: "Việc A", spec: "Làm việc A" },
              { key: "b", title: "Việc B", spec: "Làm việc B" },
            ],
      }),
      gapMs: 10,
    };
  }
  if (asked.length === 1) {
    const results = after.filter((message) => message.role === "tool").map(textOf).join("\n");
    const ids = [...results.matchAll(/"id"\s*:\s*"(task_[^"]+)"/g)].map((match) => match[1]);
    if (single) {
      const task_id = ids[0];
      if (!task_id) return { chunks: text(["Không thấy tác vụ vừa tạo."]) };
      return {
        chunks: toolCall("orch_start", {
          task_id,
          agent: "internal",
          model_ref: `${PROVIDER_ID}/${MODEL_IDS[0]}`,
          isolation: "shared",
        }),
        gapMs: 10,
      };
    }
    const tasks = ids.length >= 2 ? ids.slice(0, 2) : ids;
    if (tasks.length < 2) return { chunks: text(["Không thấy tác vụ vừa tạo."]) };
    return {
      chunks: [
        {
          delta: {
            tool_calls: tasks.slice(0, 2).map((task_id, index) => ({
              index,
              id: `call_start_${index}`,
              type: "function",
              function: {
                name: "orch_start",
                arguments: JSON.stringify({
                  task_id,
                  agent: "internal",
                  model_ref: `${PROVIDER_ID}/${MODEL_IDS[0]}`,
                  isolation: "worktree",
                }),
              },
            })),
          },
        },
        { delta: {}, finish_reason: "tool_calls" },
      ],
      gapMs: 10,
    };
  }
  return {
    chunks: text([single ? "Đã giao việc nhập dữ liệu." : "Đã giao việc cho hai worker."]),
  };
}

/** Workers keep reporting a note so they stay running and make progress. */
function workerNote(): Reply {
  return { chunks: toolCall("orch_note", { note: "Đang làm việc" }), gapMs: 120 };
}

/** A worker whose task is about the data import reports it failed. */
function workerFailedImport(messages: ChatMessage[]): Reply | undefined {
  if (!messages.some((message) => textOf(message).includes("Nhập dữ liệu từ tệp nguồn"))) {
    return undefined;
  }
  return {
    chunks: toolCall("orch_done", {
      outcome: "failed",
      summary: "Không đọc được tệp nguồn.",
      files_modified: [],
    }),
    gapMs: 10,
  };
}

export function replyTo({ messages, tools }: ChatRequest): Reply {
  // Requests without tools are the host's own: summaries, titles, memory.
  if (!tools?.length) {
    const summary = messages.some((message) => textOf(message).includes("## Next steps"));
    return summary
      ? { chunks: text([SUMMARY]), startMs: SUMMARY_DELAY_MS }
      : { chunks: text(["Xong."]) };
  }
  const names = toolNames(tools);
  if (names.includes("orch_done")) {
    return workerFailedImport(messages) ?? workerNote();
  }
  if (names.includes("orch_plan")) {
    const setup = coordinatorSetup(messages);
    if (setup) return setup;
  }
  const asked = messages.filter((message) => message.role === "user").map(textOf);
  // A turn of the fixture setup: writes README.md so that its turn checkpoints
  // hold a changed file.
  const setup = [...messages].reverse().find((message) => message.role === "user");
  if (
    setup &&
    textOf(setup).includes("CONTRACT_CHECKPOINT") &&
    !messages.slice(messages.indexOf(setup)).some((message) => message.role === "tool")
  ) {
    return {
      chunks: [
        {
          delta: {
            tool_calls: [
              {
                index: 0,
                id: "call_setup_write",
                type: "function",
                function: {
                  name: "write_file",
                  arguments: JSON.stringify({
                    path: "contract-checkpoint.txt",
                    content: "đã ghi khi checkpoint\n",
                  }),
                },
              },
            ],
          },
        },
        { delta: {}, finish_reason: "tool_calls" },
      ],
    };
  }
  if (asked.at(-1)?.includes(PROMPTS.slow)) {
    const pieces = Array.from({ length: SLOW_CHUNKS }, (_, index) => `Bước ${index + 1}. `);
    return { chunks: text(pieces), gapMs: SLOW_GAP_MS };
  }
  // The host may add messages of its own after the prompt, so look for the
  // newest message that carries one.
  const prompts = messages.filter(
    (message) =>
      message.role === "user" &&
      Object.values(PROMPTS).some((known) => textOf(message).includes(known)),
  );
  const from = prompts.at(-1);
  if (
    from &&
    textOf(from).includes(PROMPTS.approval) &&
    !messages.slice(messages.indexOf(from)).some((message) => message.role === "tool")
  ) {
    return {
      chunks: [
        {
          delta: {
            tool_calls: [
              {
                index: 0,
                id: "call_push",
                type: "function",
                function: {
                  name: "run_command",
                  arguments: JSON.stringify({ command: "git push origin HEAD" }),
                },
              },
            ],
          },
        },
        { delta: {}, finish_reason: "tool_calls" },
      ],
    };
  }
  return { chunks: text(["Mình đã ", "làm xong ", "việc bạn nhờ."]), gapMs: 20 };
}

function stream({ chunks, startMs = 0, gapMs = 0 }: Reply, model: string): Response {
  let cancelled = false;
  const encoder = new TextEncoder();
  const body = new ReadableStream<Uint8Array>({
    async start(controller) {
      const send = (data: string) => controller.enqueue(encoder.encode(`data: ${data}\n\n`));
      await Bun.sleep(startMs);
      for (const chunk of chunks) {
        if (cancelled) return;
        send(JSON.stringify({ id: "mock", model, choices: [{ index: 0, ...chunk }] }));
        await Bun.sleep(gapMs);
      }
      if (cancelled) return;
      send(
        JSON.stringify({
          id: "mock",
          model,
          choices: [],
          usage: { prompt_tokens: 30, completion_tokens: 10, total_tokens: 40 },
        }),
      );
      send("[DONE]");
      controller.close();
    },
    // The host hangs up when a turn or a job is cancelled.
    cancel() {
      cancelled = true;
    },
  });
  return new Response(body, { headers: { "content-type": "text/event-stream" } });
}

export function startModelServer() {
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const { pathname } = new URL(request.url);
      if (pathname === "/v1/models") {
        return Response.json({
          data: MODEL_IDS.map((id) => ({ id, context_length: 128_000, supports_tools: true })),
        });
      }
      if (pathname !== "/v1/chat/completions") return new Response(null, { status: 404 });
      // The wire format of the host, read as far as this server needs it.
      const body = (await request.json()) as ChatRequest & { model: string };
      return stream(replyTo(body), body.model);
    },
  });
  return {
    baseUrl: `http://127.0.0.1:${server.port}/v1`,
    stop: (): void => void server.stop(true),
  };
}
