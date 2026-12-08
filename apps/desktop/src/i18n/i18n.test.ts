import { expect, test } from "bun:test";
import { readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { vi } from "./vi";

const SRC = resolve(import.meta.dir, "..");

function tsxFiles(directory: string): string[] {
  return (readdirSync(directory, { recursive: true }) as string[])
    .filter((name) => name.endsWith(".tsx") && !name.endsWith(".test.tsx"))
    .map((name) => join(directory, name));
}

function literalsIn(file: string): string[] {
  const text = readFileSync(file, "utf8");
  const hits: string[] = [];
  // Single-line only: avoids matching TypeScript generics/arrows across lines.
  // A text node that mixes letters with an expression (`Xin {name}`) is not
  // caught, which keeps the heuristic free of false positives.
  const pattern = />[ \t]*([A-Za-zÀ-ỹ][^<>{}\n]*?)[ \t]*</gu;
  for (const match of text.matchAll(pattern)) {
    const literal = (match[1] ?? "").trim();
    if (literal.length > 0) hits.push(literal);
  }
  return hits;
}

test("every JSX text literal comes from the Vietnamese i18n catalogue", () => {
  const violations: string[] = [];
  for (const directory of ["features", "app"]) {
    for (const file of tsxFiles(join(SRC, directory))) {
      for (const literal of literalsIn(file)) {
        violations.push(`${file.replace(SRC, "src")}: ${literal}`);
      }
    }
  }
  expect(violations).toEqual([]);
});

test("every turn stop reason maps to Vietnamese and unknown values stay raw", () => {
  expect(vi.chat.stopReasonLabel("end_turn")).toBe("Hoàn tất");
  expect(vi.chat.stopReasonLabel("cancelled")).toBe("Đã hủy");
  expect(vi.chat.stopReasonLabel("shutdown")).toBe("Ứng dụng đóng giữa lượt");
  expect(vi.chat.stopReasonLabel("interrupted")).toBe("Gián đoạn");
  expect(vi.chat.stopReasonLabel("error")).toBe("Lỗi");
  expect(vi.chat.stopReasonLabel("provider_custom")).toBe("provider_custom");
});
