import { expect, test } from "bun:test";
import type { SessionUpdate } from "../../generated/protocol";
import { RpcCallError } from "../../ipc/client";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { createSessionStore } from "../../state/sessionStore";
import {
  answerPermission,
  browserAskDetails,
  permissionParams,
  permissionErrorKind,
} from "./permissionActions";

function browserRequest(
  category: "browser_submit" | "browser_credential" | "browser_download",
  paths: string[],
  summary = "",
) {
  return {
    type: "permission_requested" as const,
    request_id: `req-${category}`,
    tool_call_id: "tool-1",
    category,
    summary,
    paths,
    approval_token: "token",
    expires: "turn_end" as const,
  };
}

function waitFor(check: () => boolean, timeoutMs = 8_000): Promise<void> {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (check()) {
        clearInterval(timer);
        resolve();
      } else if (Date.now() - started > timeoutMs) {
        clearInterval(timer);
        reject(new Error("timeout"));
      }
    }, 20);
  });
}

const MODEL = { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" };

async function permissionTurn(host: ReturnType<typeof createMockHost>, prompt: string) {
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const session = await host.call("session/new", {
    workspace_id: workspace.workspace_id,
    model_ref: MODEL,
  });
  const updates: { sessionId: string; update: SessionUpdate }[] = [];
  host.subscribe((envelope) => {
    if (envelope.method === "session/update") {
      updates.push({
        sessionId: envelope.params.session_id,
        update: envelope.params.update,
      });
    }
  });
  const promptResult = await host.call("session/prompt", {
    session_id: session.session_id,
    client_request_id: crypto.randomUUID(),
    content: [{ type: "text", text: prompt }],
  });
  return { workspace, session, updates, turnId: promptResult.turn_id };
}

test("permission token is forwarded unchanged and the host resolves the card", async () => {
  const host = createMockHost();
  const { updates } = await permissionTurn(host, "npm install left-pad");
  await waitFor(() =>
    updates.some((entry) => entry.update.type === "permission_requested"),
  );
  const requested = updates.find((entry) => entry.update.type === "permission_requested");
  if (!requested || requested.update.type !== "permission_requested") {
    throw new Error("missing permission");
  }
  const request = requested.update;
  expect(request.category).toBe("install_or_download");
  expect(request.command).toBe("npm install left-pad");

  // Nothing answers the request until the user clicks.
  await new Promise((resolve) => setTimeout(resolve, 250));
  expect(updates.some((entry) => entry.update.type === "permission_resolved")).toBe(false);

  const params = permissionParams(request, "allow_once");
  expect(params.approval_token).toBe(request.approval_token);
  expect(params.request_id).toBe(request.request_id);

  await answerPermission(host, request, "allow_once");
  await waitFor(() =>
    updates.some((entry) => {
      const update = entry.update;
      return update.type === "permission_resolved" && update.request_id === request.request_id;
    }),
  );
  await waitFor(() => updates.some((entry) => entry.update.type === "turn_completed"));
});

test("a wrong approval token is rejected with approval_invalid", async () => {
  const host = createMockHost();
  const { updates } = await permissionTurn(host, "npm install left-pad");
  await waitFor(() =>
    updates.some((entry) => entry.update.type === "permission_requested"),
  );
  try {
    await host.call("permission/respond", {
      request_id: "perm-wrong",
      approval_token: "wrong",
      decision: "allow_once",
    });
    throw new Error("expected failure");
  } catch (error) {
    expect(error).toBeInstanceOf(RpcCallError);
    expect(permissionErrorKind(error)).toBe("invalid");
  }
});

test("cancelling the turn resolves the card as cancel and expires the token", async () => {
  const host = createMockHost();
  const { session, updates, turnId } = await permissionTurn(host, "npm install left-pad");
  await waitFor(() =>
    updates.some((entry) => entry.update.type === "permission_requested"),
  );
  const requested = updates.find((entry) => entry.update.type === "permission_requested");
  if (!requested || requested.update.type !== "permission_requested") {
    throw new Error("missing permission");
  }

  await host.call("session/cancel", {
    session_id: session.session_id,
    turn_id: turnId,
  });
  await waitFor(() =>
    updates.some(
      (entry) =>
        entry.update.type === "permission_resolved" && entry.update.by === "cancel",
    ),
  );

  try {
    await answerPermission(host, requested.update, "deny");
    throw new Error("expected failure");
  } catch (error) {
    expect(permissionErrorKind(error)).toBe("expired");
  }
});

test("the session store drops pending permissions on resolution and turn end", () => {
  const store = createSessionStore();
  const request = (requestId: string): SessionUpdate => ({
    type: "permission_requested",
    request_id: requestId,
    tool_call_id: "tool-1",
    category: "delete",
    summary: "Xóa tệp",
    paths: ["src/main.ts"],
    approval_token: `token-${requestId}`,
    expires: "turn_end",
  });

  store.getState().ingest("s1", 1, {
    type: "turn_started",
    turn_id: "t1",
    model_ref: MODEL,
  });
  store.getState().ingest("s1", 2, request("r1"));
  expect(Object.keys(store.getState().sessions.s1?.permissions ?? {})).toEqual(["r1"]);
  store.getState().ingest("s1", 3, {
    type: "permission_resolved",
    request_id: "r1",
    decision: "deny",
    by: "user",
  });
  expect(store.getState().sessions.s1?.permissions).toEqual({});

  store.getState().ingest("s1", 4, request("r2"));
  store.getState().ingest("s1", 5, {
    type: "turn_completed",
    turn_id: "t1",
    state: "cancelled",
    stop_reason: "cancelled",
  });
  expect(store.getState().sessions.s1?.permissions).toEqual({});
});

test("browser submit asks show the page origin, element and a plain reason", () => {
  const details = browserAskDetails(
    browserRequest("browser_submit", [
      "https://accounts.example.com/login",
      "form đăng nhập",
    ]),
  );
  expect(details?.categoryLabel).toBe("Gửi biểu mẫu / mua / đăng");
  expect(details?.reason).toBe(
    "Gửi biểu mẫu, mua hàng hoặc đăng nội dung cần bạn xác nhận.",
  );
  expect(details?.origin).toBe("https://accounts.example.com");
  expect(details?.action).toBe("form đăng nhập");
  expect(details?.extraPaths).toEqual([]);
});

test("browser credential asks keep the provided summary and default the action", () => {
  const details = browserAskDetails(
    browserRequest("browser_credential", ["https://mail.example.com"], "Nhập OTP để đăng nhập"),
  );
  expect(details?.categoryLabel).toBe("Nhập mật khẩu hoặc OTP");
  expect(details?.reason).toBe("Nhập OTP để đăng nhập");
  expect(details?.origin).toBe("https://mail.example.com");
  expect(details?.action).toBe("Nhập mật khẩu hoặc OTP");
});

test("browser download asks show the file name with the URL origin", () => {
  const details = browserAskDetails(
    browserRequest("browser_download", ["https://files.example.com/dl", "setup.exe", "extra"]),
  );
  expect(details?.categoryLabel).toBe("Tải tệp từ trình duyệt");
  expect(details?.origin).toBe("https://files.example.com");
  expect(details?.action).toBe("setup.exe");
  expect(details?.extraPaths).toEqual(["extra"]);
});

test("non-browser asks are not decorated with browser details", () => {
  expect(
    browserAskDetails({
      type: "permission_requested",
      request_id: "req-1",
      tool_call_id: "tool-1",
      category: "delete",
      summary: "Xóa tệp",
      paths: ["a.ts"],
      approval_token: "token",
      expires: "turn_end",
    }),
  ).toBeNull();
});
