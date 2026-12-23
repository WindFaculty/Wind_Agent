import { describe, expect, test } from "bun:test";

import { openChat, type ChatState } from "../../example/chat";
import { createClient } from "../../src";
import { mockTransport, MOCK_WORKSPACE_ID, type ScenarioName } from "../../src/mock";
import { until } from "../client/fake";

async function open(scenario: ScenarioName) {
  const { transport, control } = mockTransport({ scenario, speed: 50 });
  const api = createClient(transport, { reconnect: { initialMs: 2, maxMs: 4 } });
  await api.connect({ client: { name: "test", version: "1" } });
  let latest: ChatState | undefined;
  const chat = await openChat(
    api,
    MOCK_WORKSPACE_ID,
    { provider_id: "openrouter", model_id: "claude-sonnet" },
    (state) => (latest = state),
  );
  const state = (): ChatState => latest as ChatState;
  const types = () => state().view.items.map((item) => item.body.type);
  const idle = () => !state().view.session.active_turn_id;
  return { api, control, chat, state, types, idle };
}

async function finished(condition: () => boolean): Promise<void> {
  // `until` gives up after about a second; a mock turn takes a fraction of that.
  await until(condition, "turn to end");
}

describe("example chat", () => {
  test("streams an answer with its tools", async () => {
    const { api, chat, types, idle } = await open("chat");
    await chat.send("Chạy test");
    await finished(() => idle() && types().includes("assistant_message"));
    expect(types()).toContain("user_message");
    expect(types()).toContain("tool_call");
    api.close();
  });

  test("shows an approval and answers it", async () => {
    const { api, chat, state, idle } = await open("approval");
    await chat.send("Đẩy nhánh");
    await finished(() => state().approvals.length === 1);
    await chat.decide(state().approvals[0]?.approval_id ?? "", "allow");
    await finished(() => idle() && state().approvals.length === 0);
    expect(state().error).toBeUndefined();
    api.close();
  });

  test("stops a turn and shows a refused action as text", async () => {
    const { api, chat, state, idle } = await open("long_task");
    await chat.send("Làm việc dài");
    await finished(() => !idle());
    await chat.stop();
    await finished(idle);
    await chat.decide("apr_missing", "allow");
    expect(state().error).toBeString();
    api.close();
  });
});
