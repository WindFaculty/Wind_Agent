/**
 * A model server on loopback that speaks OpenAI Chat Completions with
 * streaming and reacts to the prompts of the contract suite.
 */
import { PROMPTS } from "../suite";

export const PROVIDER_ID = "mock";
export const MODEL_IDS = ["mock", "other-model"] as const;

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

export function replyTo({ messages, tools }: ChatRequest): Reply {
  // Requests without tools are the host's own: summaries, titles, memory.
  if (!tools?.length) {
    const summary = messages.some((message) => textOf(message).includes("## Next steps"));
    return summary
      ? { chunks: text([SUMMARY]), startMs: SUMMARY_DELAY_MS }
      : { chunks: text(["Xong."]) };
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
