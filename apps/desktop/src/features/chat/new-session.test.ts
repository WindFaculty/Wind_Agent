import { expect, test } from "bun:test";
import { newSession } from "./new-session";

test("a conversation that hands out work asks for the user's computer", () => {
  expect(newSession("w", true)).toMatchObject({ mode: "orchestrate", execution: "host" });
});

test("any other conversation runs where the settings say", () => {
  const params = newSession("w", false);
  expect(params.mode).toBe("normal");
  expect(params).not.toHaveProperty("execution");
});
