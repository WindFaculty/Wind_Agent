import { afterAll, describe, expect, test } from "bun:test";

import { PROMPTS } from "../suite";
import { startModelServer } from "./model";

const server = startModelServer();
afterAll(() => server.stop());

const user = (content: string) => ({ role: "user", content });
const tools = [{ type: "function" }];

async function chat(messages: object[], extra: object = { tools }, signal?: AbortSignal) {
  return fetch(`${server.baseUrl}/chat/completions`, {
    method: "POST",
    body: JSON.stringify({ model: "mock", messages, ...extra }),
    ...(signal && { signal }),
  });
}

async function answer(messages: object[], extra?: object) {
  const body = await (await chat(messages, extra)).text();
  const lines = body.split("\n\n").filter(Boolean);
  expect(lines.at(-1)).toBe("data: [DONE]");
  const choices = lines
    .slice(0, -1)
    .flatMap((line) => (JSON.parse(line.slice(6)) as { choices: Choice[] }).choices);
  return {
    pieces: choices.flatMap((choice) => choice.delta.content ?? []),
    calls: choices.flatMap((choice) => choice.delta.tool_calls ?? []),
    finish: choices.at(-1)?.finish_reason,
  };
}

interface Choice {
  delta: { content?: string; tool_calls?: { function: { name: string; arguments: string } }[] };
  finish_reason?: string;
}

describe("fake model server", () => {
  test("answers a chat prompt in several pieces", async () => {
    const { pieces, finish } = await answer([user(PROMPTS.chat)]);
    expect(pieces.length).toBeGreaterThan(1);
    expect(finish).toBe("stop");
  });

  test("asks to push once, then ends after the tool result", async () => {
    const first = await answer([user(PROMPTS.approval), user("ghi chú của host")]);
    expect(first.finish).toBe("tool_calls");
    expect(first.calls[0]?.function).toMatchObject({ name: "run_command" });
    const second = await answer([user(PROMPTS.approval), { role: "tool", content: "bị từ chối" }]);
    expect(second.finish).toBe("stop");
    expect(second.calls).toHaveLength(0);
  });

  test("answers a steered slow turn at once", async () => {
    const { pieces } = await answer([user(PROMPTS.slow), user("Thêm test nữa")]);
    expect(pieces).toHaveLength(3);
  });

  test("streams slowly until the client hangs up", async () => {
    const abort = new AbortController();
    const reader = (await chat([user(PROMPTS.slow)], { tools }, abort.signal)).body?.getReader();
    expect((await reader?.read())?.done).toBe(false);
    abort.abort();
    await expect(reader?.read()).rejects.toThrow();
  });

  test("answers a summary request with every heading the host checks", async () => {
    const { pieces } = await answer([user("## Next steps")], {});
    expect(pieces.join("")).toContain("## Objective");
    expect(pieces.join("")).toContain("## Verification ledger");
  }, 10_000);
});
