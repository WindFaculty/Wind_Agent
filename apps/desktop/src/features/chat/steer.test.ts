import { expect, test } from "bun:test";
import { composerSubmitAction } from "./Composer";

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

test("composer chọn gửi prompt khi rảnh và gửi chỉ dẫn khi lượt đang chạy", () => {
  expect(composerSubmitAction(false, true, false)).toBe("prompt");
  expect(composerSubmitAction(true, true, false)).toBe("steer");
  expect(composerSubmitAction(true, false, false)).toBe("none");
  expect(composerSubmitAction(false, true, true)).toBe("none");
  expect(composerSubmitAction(true, true, true)).toBe("none");
});

test("steerSession gửi chỉ dẫn cho lượt đang chạy và trả false khi lượt đã kết thúc", async () => {
  (globalThis as unknown as { __WINDAGENT_MOCK__: boolean }).__WINDAGENT_MOCK__ = true;
  const runtime = await import("../../state/runtime");
  const { useSessionStore } = await import("../../state/sessionStore");
  const { FIXTURE_ROOT } = await import("../../ipc/mock/fixtures");
  await runtime.startRuntime();
  const host = runtime.activeHost();

  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const session = await host.call("session/new", {
    workspace_id: workspace.workspace_id,
    model_ref: { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" },
  });
  const steer = [{ type: "text" as const, text: "chỉ dẫn giữa lượt" }];
  expect(await runtime.steerSession(session.session_id, steer)).toBe(false);

  const prompt = await host.call("session/prompt", {
    session_id: session.session_id,
    client_request_id: crypto.randomUUID(),
    content: [{ type: "text", text: "npm install left-pad" }],
  });
  await waitFor(
    () =>
      useSessionStore.getState().sessions[session.session_id]?.currentTurnId === prompt.turn_id,
  );

  expect(await runtime.steerSession(session.session_id, steer)).toBe(true);
  await waitFor(() =>
    Object.values(useSessionStore.getState().sessions[session.session_id]?.items ?? {}).some(
      (item) =>
        item.content?.some(
          (block) => block.type === "text" && block.text === "chỉ dẫn giữa lượt",
        ),
    ),
  );

  await host.call("session/cancel", {
    session_id: session.session_id,
    turn_id: prompt.turn_id,
  });
  await waitFor(
    () =>
      useSessionStore.getState().sessions[session.session_id]?.currentTurnId === undefined,
  );
  expect(await runtime.steerSession(session.session_id, steer)).toBe(false);
});
