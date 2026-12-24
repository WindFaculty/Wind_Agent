import { expect, test } from "bun:test";
import { parseInline, parseMarkdown } from "./parse";

test("inline marks nest and keep the text around them", () => {
  expect(parseInline("a **b `c`** d")).toEqual([
    { type: "text", text: "a " },
    { type: "strong", children: [{ type: "text", text: "b " }, { type: "code", text: "c" }] },
    { type: "text", text: " d" },
  ]);
});

test("only web links become links", () => {
  expect(parseInline("[x](https://a.vn)")[0]?.type).toBe("link");
  expect(parseInline("[x](javascript:alert(1))").every((part) => part.type === "text")).toBe(true);
});

test("HTML stays text", () => {
  expect(parseMarkdown("<img src=x onerror=alert(1)>")).toEqual([
    { type: "paragraph", children: [{ type: "text", text: "<img src=x onerror=alert(1)>" }] },
  ]);
});

test("blocks are told apart without blank lines", () => {
  const kinds = parseMarkdown("# T\nđoạn\n- a\n- b\n3. c\n> q\n| x | y |\n|---|---|\n| 1 | 2 |").map((b) => b.type);
  expect(kinds).toEqual(["heading", "paragraph", "list", "list", "quote", "table"]);
});

test("a code block still being written shows what has arrived", () => {
  expect(parseMarkdown("```ts\nconst a = 1;")).toEqual([{ type: "code", language: "ts", text: "const a = 1;" }]);
});

test("a numbered list keeps its first number", () => {
  expect(parseMarkdown("3. ba\n4. bốn")[0]).toMatchObject({ type: "list", ordered: true, start: 3 });
});
