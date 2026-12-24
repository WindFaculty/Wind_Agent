import { expect, test } from "bun:test";
import { parseCsv } from "./csv";
import { locate, makeQuote } from "./quote";

test("CSV: quotes, line breaks inside a cell, other separators", () => {
  expect(parseCsv('a,b\r\n"x, ""y""","1\n2"\n\n')).toEqual([["a", "b"], ['x, "y"', "1\n2"]]);
  expect(parseCsv("a;b;c\n1,5;2;3")).toEqual([["a", "b", "c"], ["1,5", "2", "3"]]);
});

test("a quote is found again after text was added above it", () => {
  const text = "Một câu. Lặp lại ở đây. Câu khác. Lặp lại ở đây. Hết.";
  const start = text.lastIndexOf("Lặp");
  const quote = makeQuote(text, start, start + "Lặp lại ở đây".length)!;
  const longer = `Đoạn mới.\n\n${text}`;
  expect(locate(longer, quote)!.start).toBe(longer.lastIndexOf("Lặp"));
  expect(locate(longer.replaceAll(" ", "\n"), quote)).toBeDefined();
  expect(locate("Không có gì", quote)).toBeUndefined();
});

test("a selection of blanks is no quote", () => {
  expect(makeQuote("a   b", 1, 4)).toBeUndefined();
});
