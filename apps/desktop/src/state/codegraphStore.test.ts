import { beforeEach, expect, test } from "bun:test";
import type { HostClient } from "../ipc/host";
import { createCodegraphMock } from "../ipc/mock/codegraph";
import { fileSelection, useCodegraphStore } from "./codegraphStore";

const mock = createCodegraphMock(() => {});
const store = () => useCodegraphStore.getState();

/** Answers are released by the test, in whatever order it likes. */
function heldHost() {
  const held: { method: string; release(): void }[] = [];
  const host: HostClient = {
    mode: "mock",
    call: ((method: string, params: never) =>
      new Promise((resolve, reject) => {
        const handler = (mock as unknown as Record<string, (value: never) => unknown>)[method]!;
        held.push({
          method,
          release: () => {
            try {
              resolve(handler(params));
            } catch (error) {
              reject(error);
            }
          },
        });
      })) as unknown as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  return { host, held };
}

const files = mock["codegraph/map"]({ workspace_id: "ws", include_tests: false }).files;
const first = files[0]!.path;
const second = files[1]!.path;

beforeEach(() => {
  store().open("reset");
  store().open("ws");
  store().setMode("map");
});

test("changing mode keeps the selected file", async () => {
  const { host, held } = heldHost();
  const pending = store().select(host, fileSelection(first));
  held[0]!.release();
  await pending;
  for (const mode of ["flow", "runtime", "impact", "map"] as const) {
    store().setMode(mode);
    expect(store().selection?.file).toBe(first);
  }
});

test("a late answer for an earlier selection is dropped", async () => {
  const { host, held } = heldHost();
  const old = store().select(host, fileSelection(first));
  const latest = store().select(host, fileSelection(second));
  held[1]!.release();
  await latest;
  held[0]!.release();
  await old;
  expect(store().inspect.data?.file.path).toBe(second);
  expect(store().inspect.loading).toBe(false);
});

test("an answer for the previous workspace never lands", async () => {
  const { host, held } = heldHost();
  const pending = store().loadMap(host);
  store().open("other");
  held[0]!.release();
  await pending;
  expect(store().map.data).toBeUndefined();
});

test("collapsed panels stay collapsed after reopening a workspace", () => {
  store().togglePanel("list");
  store().open("other");
  expect(store().panels).toEqual({ list: false, detail: true });
  store().togglePanel("list");
});

test("flow requests carry the chosen depth and goal and reload the same entry", async () => {
  const sent: unknown[] = [];
  const host: HostClient = {
    mode: "mock",
    call: (async (method: string, params: never) => {
      sent.push(params);
      return (mock as unknown as Record<string, (value: never) => unknown>)[method]!(params);
    }) as unknown as HostClient["call"],
    subscribe: () => () => {},
    pickFolder: async () => null,
  };
  const entry = `${first}#module_00_fn0`;
  await store().loadFlow(host, entry);
  await store().setFlowOptions(host, { depth: 40, goal: { target: second, label: "b" } });
  expect(sent.at(-1)).toMatchObject({ entry, depth: 12, goal: second });
  await store().setFlowOptions(host, { goal: null });
  expect(sent.at(-1)).not.toHaveProperty("goal");
});

test("a failed request is shown and can be retried", async () => {
  const { host, held } = heldHost();
  const failing = store().select(host, fileSelection("missing.rs"));
  held[0]!.release();
  await failing;
  expect(store().inspect.error).toContain("missing.rs");
  const retry = store().select(host, fileSelection(first));
  held[1]!.release();
  await retry;
  expect(store().inspect.error).toBeUndefined();
});
