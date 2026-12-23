import { createClient, devTransport, isApiError, type Client, type Item } from "../src";
import { mockTransport, MOCK_WORKSPACE_ID, type ScenarioName } from "../src/mock";
import { openChat, type Chat, type ChatState } from "./chat";

const $ = <T extends HTMLElement>(id: string): T => {
  const element = document.getElementById(id);
  if (!element) throw new Error(`Thiếu #${id}`);
  // Each id is used with the element type that `index.html` gives it.
  return element as T;
};

const devUrl = new URLSearchParams(location.search).get("dev");
$("mock-fields").hidden = devUrl !== null;
$("dev-fields").hidden = devUrl === null;

let api: Client | undefined;
let chat: Chat | undefined;

function node(tag: string, text: string, className = ""): HTMLElement {
  const element = document.createElement(tag);
  element.textContent = text;
  element.className = className;
  return element;
}

/** One line per item; a real interface would render each type in its own way. */
function line({ body }: Item): HTMLElement {
  switch (body.type) {
    case "user_message": {
      const text = body.content.map((block) => (block.type === "text" ? block.text : "[tệp]"));
      return node("p", `Bạn: ${text.join(" ")}`, "user");
    }
    case "assistant_message":
      return node("p", body.text);
    case "reasoning":
      return node("p", body.text, "quiet");
    case "tool_call":
      return node("p", `⚙ ${body.title} — ${body.status}`, "quiet");
    default:
      return node("p", `[${body.type}]`, "quiet");
  }
}

function render({ view, approvals, error }: ChatState): void {
  $("items").replaceChildren(...view.items.map(line));
  $("approvals").replaceChildren(
    ...approvals.map((approval) => {
      const box = node("div", approval.summary, "approval");
      for (const [label, decision] of [["Cho phép", "allow"], ["Từ chối", "deny"]] as const) {
        const button = node("button", label);
        button.onclick = () => void chat?.decide(approval.approval_id, decision);
        box.append(button);
      }
      return box;
    }),
  );
  const running = view.session.active_turn_id !== undefined;
  $<HTMLButtonElement>("stop").disabled = !running;
  $("send").textContent = running ? "Chỉ đường" : "Gửi";
  $("error").textContent = error ?? "";
}

async function connect(): Promise<void> {
  api?.close();
  chat = undefined;
  $("error").textContent = "";
  const value = (id: string) => $<HTMLInputElement>(id).value.trim();
  try {
    const transport = devUrl
      ? devTransport({ url: devUrl, token: value("token") })
      : mockTransport({ scenario: $<HTMLSelectElement>("scenario").value as ScenarioName }).transport;
    api = createClient(transport);
    api.onStatus((status) => ($("status").textContent = status));
    await api.connect({ client: { name: "example", version: "1" } });
    chat = await openChat(
      api,
      devUrl ? value("workspace") : MOCK_WORKSPACE_ID,
      devUrl
        ? { provider_id: value("provider"), model_id: value("model") }
        : { provider_id: "openrouter", model_id: "claude-sonnet" },
      render,
    );
  } catch (error) {
    $("error").textContent =
      isApiError(error) || error instanceof Error ? error.message : String(error);
  }
}

$("connect").onclick = () => void connect();
$("scenario").onchange = () => void connect();
$("stop").onclick = () => void chat?.stop();
$<HTMLFormElement>("composer").onsubmit = (event) => {
  event.preventDefault();
  const input = $<HTMLInputElement>("text");
  if (!chat || !input.value.trim()) return;
  void chat.send(input.value.trim());
  input.value = "";
};
if (devUrl === null) void connect();
