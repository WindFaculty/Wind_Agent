import { expect, test } from "bun:test";
import { useHostStore } from "./hostStore";

test("ollama pull updates reduce into the host store", () => {
  useHostStore.setState({ nextSeq: 1, ollamaPull: undefined });
  useHostStore.getState().applyUpdate(1, {
    type: "ollama_pull",
    model: "qwen2.5-coder:7b",
    completed: 40,
    total: 100,
    status: "downloading",
  });
  expect(useHostStore.getState().ollamaPull).toEqual({
    model: "qwen2.5-coder:7b",
    completed: 40,
    total: 100,
    status: "downloading",
  });
  useHostStore.getState().applyUpdate(2, {
    type: "ollama_pull",
    model: "qwen2.5-coder:7b",
    completed: 100,
    total: 100,
    status: "success",
  });
  expect(useHostStore.getState().ollamaPull?.completed).toBe(100);
  expect(useHostStore.getState().nextSeq).toBe(3);
});

test("stale pull updates are ignored", () => {
  useHostStore.setState({ nextSeq: 5, ollamaPull: undefined });
  useHostStore.getState().applyUpdate(4, {
    type: "ollama_pull",
    model: "old",
    completed: 10,
    total: 100,
    status: "downloading",
  });
  expect(useHostStore.getState().ollamaPull).toBeUndefined();
  expect(useHostStore.getState().nextSeq).toBe(5);
});
