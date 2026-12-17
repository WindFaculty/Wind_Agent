import { expect, test } from "bun:test";
import { shortcutAction, type ShortcutEvent } from "./shortcuts";

function key(keyName: string, modifiers: Partial<ShortcutEvent> = {}): ShortcutEvent {
  return {
    key: keyName,
    ctrlKey: true,
    altKey: false,
    shiftKey: false,
    ...modifiers,
  };
}

test("shell shortcut map covers the M2 keys", () => {
  expect(shortcutAction(key("b"))).toBe("toggle-side");
  expect(shortcutAction(key("b", { altKey: true }))).toBe("toggle-info");
  expect(shortcutAction(key("e", { shiftKey: true }))).toBe("show-explorer");
  expect(shortcutAction(key("h", { shiftKey: true }))).toBe("show-sessions");
  expect(shortcutAction(key("r", { shiftKey: true }))).toBe("show-review");
  expect(shortcutAction(key("l"))).toBe("focus-composer");
  expect(shortcutAction(key("p"))).toBe("find-file");
  expect(shortcutAction(key("p", { shiftKey: true }))).toBeNull();
  expect(shortcutAction(key("n"))).toBe("new-session");
  expect(shortcutAction(key("\\"))).toBe("split-right");
  expect(shortcutAction(key("w"))).toBe("close-tab");
});

test("unrelated combinations stay unhandled", () => {
  expect(shortcutAction(key("b", { ctrlKey: false }))).toBeNull();
  expect(shortcutAction(key("x"))).toBeNull();
  expect(shortcutAction(key("e"))).toBeNull();
  expect(shortcutAction(key("b", { shiftKey: true }))).toBeNull();
  expect(shortcutAction(key("n", { altKey: true }))).toBeNull();
  expect(shortcutAction(key("n", { metaKey: true, ctrlKey: false }))).toBe("new-session");
});
