import { expect, test } from "bun:test";
import type { Setting } from "@/shared/api";
import { newSession, openingNote } from "./new-session";

test("a conversation that hands out work asks for the user's computer", () => {
  expect(newSession("w", true)).toMatchObject({ mode: "orchestrate", execution: "host" });
});

test("any other conversation runs where the settings say", () => {
  const params = newSession("w", false);
  expect(params.mode).toBe("normal");
  expect(params).not.toHaveProperty("execution");
});

test("the wait for a virtual machine is only told when the conversation goes there", () => {
  const note = (enabled: boolean, default_execution: "host" | "vm") =>
    openingNote({ orchestration: { enabled }, agent: { default_execution } } as Setting);
  expect(note(false, "vm")).toContain("máy ảo");
  expect(note(true, "vm")).not.toContain("máy ảo");
  expect(note(false, "host")).not.toContain("máy ảo");
});
