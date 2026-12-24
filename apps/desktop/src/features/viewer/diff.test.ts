import { expect, test } from "bun:test";
import { parseDiff } from "./diff";

test("lines keep the numbers of the file they come from", () => {
  const diff = ["--- a/x", "+++ b/x", "@@ -4,3 +4,3 @@ tên hàm", " giữ", "--- cũ", "+++ mới", " cuối", "@@ -20 +20,2 @@", " a", "+b", "\\ No newline at end of file", ""].join("\n");
  expect(parseDiff(diff)).toEqual([
    { kind: "gap", text: "" },
    { kind: "same", text: "giữ", line: 4 },
    { kind: "removed", text: "-- cũ", line: 5 },
    { kind: "added", text: "++ mới", line: 5 },
    { kind: "same", text: "cuối", line: 6 },
    { kind: "gap", text: "" },
    { kind: "same", text: "a", line: 20 },
    { kind: "added", text: "b", line: 21 },
  ]);
});

test("a new file starts without a gap", () => {
  expect(parseDiff("--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+một\n")).toEqual([{ kind: "added", text: "một", line: 1 }]);
});
