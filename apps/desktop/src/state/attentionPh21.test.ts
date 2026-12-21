import { expect, mock, test } from "bun:test";
import type { LookAroundReport } from "../generated/protocol";
import type { Method, MethodTypes } from "../ipc/client";
import type { HostClient } from "../ipc/host";
import { createAttentionStore } from "./attentionStore";

function mockedHost(
  handle: (method: Method, params: MethodTypes[Method]["params"]) => unknown,
) {
  const call = mock(async (method: Method, params: MethodTypes[Method]["params"]) =>
    handle(method, params),
  );
  const host: HostClient = {
    mode: "mock",
    call: call as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  return { call, host };
}

function report(overrides: Partial<LookAroundReport> = {}): LookAroundReport {
  return {
    id: "lar-1",
    created_ms: 1_000,
    trigger_kind: "schedule",
    status: "ok",
    summary: "1 đề xuất",
    suggestions: [{ title: "Gợi ý A", detail: "Chi tiết A" }],
    input_counts: { runs: 0, gates: 0, pr: 0, ci: 0 },
    ...overrides,
  };
}

test("attention refresh loads look around reports and filters dismissed/non-ok", async () => {
  const { host, call } = mockedHost((method) => {
    switch (method) {
      case "orch/run.list":
        return { runs: [] };
      case "approvals/list":
        return { approvals: [] };
      case "look_around/list":
        return {
          reports: [
            report({
              id: "lar-old",
              created_ms: 500,
              suggestions: [{ title: "Cũ", detail: "x" }],
            }),
            report({
              id: "lar-dismissed",
              created_ms: 900,
              dismissed_ms: 950,
              suggestions: [{ title: "Đã bỏ qua", detail: "x" }],
            }),
            report({
              id: "lar-invalid",
              created_ms: 800,
              status: "invalid_output",
              suggestions: [{ title: "Không hợp lệ", detail: "x" }],
            }),
            report({
              id: "lar-new",
              created_ms: 1_200,
              suggestions: [
                { title: "Gợi ý mới", detail: "Chi tiết mới", ref_kind: "run", ref_id: "run-1" },
              ],
            }),
          ],
        };
      default:
        return {};
    }
  });
  const store = createAttentionStore();
  await store.getState().refresh(host);
  expect(call).toHaveBeenCalledWith("look_around/list", {});
  const suggestions = store.getState().suggestions;
  expect(suggestions.map((item) => item.title)).toEqual(["Gợi ý mới", "Cũ"]);
  expect(suggestions[0]?.refKind).toBe("run");
  expect(suggestions[0]?.refId).toBe("run-1");
  expect(store.getState().reports).toHaveLength(4);
});

test("LookAroundChanged refresh and dismissSuggestion update the list", async () => {
  let reports = [report({ id: "lar-1", suggestions: [{ title: "Một", detail: "d" }] })];
  const { host } = mockedHost((method) => {
    switch (method) {
      case "orch/run.list":
        return { runs: [] };
      case "approvals/list":
        return { approvals: [] };
      case "look_around/list":
        return { reports };
      case "look_around/dismiss": {
        const target = reports[0]!;
        reports = [{ ...target, dismissed_ms: 2_000 }];
        return { report_id: target.id, dismissed_ms: 2_000 };
      }
      default:
        return {};
    }
  });
  const store = createAttentionStore();
  await store.getState().refresh(host);
  expect(store.getState().suggestions).toHaveLength(1);

  reports = [report({ id: "lar-2", created_ms: 3_000, suggestions: [{ title: "Hai", detail: "d" }] })];
  await store.getState().refreshLookAround(host);
  expect(store.getState().suggestions.map((item) => item.title)).toEqual(["Hai"]);

  await store.getState().dismissSuggestion(host, store.getState().suggestions[0]!);
  expect(store.getState().suggestions).toHaveLength(0);
  expect(store.getState().reports[0]?.dismissed_ms).toBe(2_000);
});
