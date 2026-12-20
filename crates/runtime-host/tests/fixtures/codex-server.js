// Local stdio boundary for the opt-in runtime-host test. No browser or network.
import { createInterface } from "node:readline";
import { existsSync, writeFileSync, readFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

const home = process.env.CODEX_HOME;
assert.ok(home.endsWith("codex"));
assert.equal(process.env.OPENAI_API_KEY, undefined);
assert.equal(process.env.CODEX_API_KEY, undefined);
const slot = join(home, "fixture-account");
const account = () => existsSync(slot) ? readFileSync(slot, "utf8") : "";
const send = value => console.log(JSON.stringify(value));
const notify = (method, params) => send({ method, params });
const model = "fixture-gpt";
let readTool;
let replayed = false;
for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line);
  const reply = result => send({ id, result });
  switch (method) {
    case "initialize":
      assert.equal(params.capabilities.experimentalApi, true);
      reply({});
      break;
    case "initialized": break;
    case "account/read":
      reply({ account: account() ? { type: account(), email: "private-canary@example.invalid" } : null });
      break;
    case "account/login/start":
      assert.equal(params.type, "chatgpt");
      reply({ type: "chatgpt", loginId: "new", authUrl: "https://auth.openai.com/oauth/authorize?state=private-canary" });
      notify("account/login/completed", { loginId: "old", success: false });
      writeFileSync(slot, "chatgpt");
      notify("account/login/completed", { loginId: "new", success: true });
      break;
    case "account/logout":
      writeFileSync(slot, "");
      reply({});
      break;
    case "model/list":
      assert.equal(account(), "chatgpt");
      reply(params.cursor
        ? { data: [{ model, displayName: "Fixture", supportedReasoningEfforts: [{}] }], nextCursor: null }
        : { data: [{ model: "hidden", hidden: true }], nextCursor: "more" });
      break;
    case "account/rateLimits/read":
      reply({ accountId: "private-canary", rateLimits: { primary: { usedPercent: 31, windowDurationMins: 300 } } });
      break;
    case "thread/start":
      assert.equal(account(), "chatgpt");
      assert.equal(params.model, model);
      assert.equal(params.modelProvider, "openai");
      assert.equal(params.ephemeral, true);
      assert.equal(params.sandbox, "read-only");
      assert.deepEqual(params.environments, []);
      readTool = params.dynamicTools.find(t => t.description.startsWith("read_file:"))?.name;
      reply({ model, modelProvider: "openai", sandbox: { type: "readOnly" }, thread: { id: "t" } });
      break;
    case "thread/inject_items":
      replayed = params.items.some(item => item.type === "function_call_output" &&
        item.call_id === "read-request" && item.output.includes("wind-fixture-contents"));
      reply({});
      break;
    case "turn/start":
      assert.equal(params.threadId, "t");
      reply({ turn: { id: "r" } });
      if (existsSync(join(home, "quota-exhausted"))) {
        notify("turn/completed", { threadId: "t", turn: { id: "r", status: "failed",
          error: { codexErrorInfo: readFileSync(join(home, "quota-exhausted"), "utf8"), message: "private-canary" } } });
        break;
      }
      if (!replayed) {
        assert.ok(readTool);
        send({ id: 456, method: "item/tool/call", params: { threadId: "t", turnId: "r",
          callId: "read-request", tool: readTool, arguments: { path: "README.md" } } });
        break;
      }
      notify("item/agentMessage/delta", { threadId: "t", turnId: "r", delta: "codex-stdio-ok" });
      notify("thread/tokenUsage/updated", { threadId: "t", turnId: "r", tokenUsage: { total: {inputTokens: 11, outputTokens: 7} } });
      notify("turn/completed", { threadId: "t", turn: { id: "r", status: "completed" } });
      break;
    default: throw Error("Unexpected method " + method);
  }
}
