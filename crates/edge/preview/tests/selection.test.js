import { describe, expect, test } from "bun:test";
import { locate, makeQuote } from "../src/selection.js";

const at = (text, part, from = 0) => {
  const start = text.indexOf(part, from);
  return [start, start + part.length];
};

describe("makeQuote", () => {
  test("collapses spacing and keeps a little of both sides", () => {
    const text = "Một  câu\n\tdài về   doanh thu quý này.";
    expect(makeQuote(text, ...at(text, "dài về   doanh"))).toEqual({
      exact: "dài về doanh",
      prefix: "Một câu ",
      suffix: " thu quý này.",
    });
    expect(makeQuote("a \n b", 1, 4)).toBeUndefined();
  });

  test("cuts long parts without splitting a surrogate pair", () => {
    const text = `${"x".repeat(10)}😀${"p".repeat(63)}${"e".repeat(1999)}😀tail`;
    const start = text.indexOf("e");
    const quote = makeQuote(text, start, text.length);
    expect(quote.exact).toBe("e".repeat(1999));
    expect(quote.prefix).toBe("p".repeat(63));
    expect(quote.suffix).toBeUndefined();
    const short = `a${"s".repeat(63)}😀`;
    expect(makeQuote(short, 0, 1).suffix).toBe("s".repeat(63));
  });
});

describe("locate", () => {
  const text = "Giá: 10 đồng.\nTổng: 10 đồng.\nHết.";
  const found = (quote, within) => {
    const span = locate(text, quote, within);
    return span && [span.start, text.slice(span.start, span.end)];
  };

  test("the surroundings tell equal passages apart", () => {
    const second = text.lastIndexOf("10 đồng");
    expect(found({ exact: "10 đồng" })).toEqual([5, "10 đồng"]);
    expect(found({ exact: "10 đồng", prefix: "Tổng: " })).toEqual([second, "10 đồng"]);
    expect(found({ exact: "10 đồng", suffix: ".\nHết" })).toEqual([second, "10 đồng"]);
    const quote = makeQuote(text, second, second + 7);
    expect(found(quote)).toEqual([second, "10 đồng"]);
  });

  test("the element named by the selector comes first", () => {
    const second = text.lastIndexOf("10 đồng");
    const within = { start: text.indexOf("Tổng"), end: text.indexOf("\nHết") };
    expect(found({ exact: "10 đồng", prefix: "Giá: " }, within)).toEqual([second, "10 đồng"]);
  });

  test("spacing does not matter, text does", () => {
    expect(found({ exact: "đồng. Tổng:" })).toEqual([8, "đồng.\nTổng:"]);
    expect(found({ exact: "20 đồng" })).toBeUndefined();
    expect(found({ exact: " " })).toBeUndefined();
  });
});
