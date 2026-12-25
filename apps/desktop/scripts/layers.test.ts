import { expect, test } from "bun:test";
import { violations } from "./layers";

const check = (path: string, specifier: string) => violations([{ path, text: `import { x } from "${specifier}";` }]);

test("a layer may use the layers below it through their index", () => {
  expect(check("features/chat/Chat.tsx", "@/entities/session")).toEqual([]);
  expect(check("features/chat/Chat.tsx", "@/shared/ui/Button")).toEqual([]);
  expect(check("features/chat/Chat.tsx", "./entries")).toEqual([]);
  expect(check("app/shell/Shell.tsx", "@/pages/agent")).toEqual([]);
});

test("a layer never calls upwards", () => {
  expect(check("entities/session/model.ts", "@/features/chat")).toHaveLength(1);
  expect(check("shared/ui/Button.tsx", "../../entities/session")).toHaveLength(1);
});

test("a slice never calls a slice of its own layer", () => {
  expect(check("features/chat/Chat.tsx", "@/features/viewer")).toHaveLength(1);
  expect(check("features/chat/Chat.tsx", "../viewer")).toHaveLength(1);
});

test("the inside of another slice is private", () => {
  expect(check("features/chat/Chat.tsx", "@/entities/session/model")).toHaveLength(1);
  expect(check("app/shell/Shell.tsx", "@/pages/agent/AgentPage")).toHaveLength(1);
});

test("only shared/api reaches the client package", () => {
  expect(check("features/chat/Chat.tsx", "@windagent/api-client")).toHaveLength(1);
  expect(check("shared/api/live.ts", "@windagent/api-client")).toEqual([]);
});

test("dynamic and type imports are checked too", () => {
  const text = 'import type { A } from "@/app/App";\nconst b = await import("@/pages/agent");';
  expect(violations([{ path: "shared/lib/a.ts", text }])).toHaveLength(2);
});
