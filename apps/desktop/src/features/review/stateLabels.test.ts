import { expect, test } from "bun:test";
import type { ChangeSetFile } from "../../generated/protocol";
import { renameLabel } from "./stateLabels";

function file(path: string, oldPath?: string): ChangeSetFile {
  return {
    path,
    ...(oldPath === undefined ? {} : { old_path: oldPath }),
    status: oldPath ? "renamed" : "modified",
    hunks: [],
    review_state: "unreviewed",
    added: 0,
    removed: 0,
    binary: false,
  };
}

test("a renamed file shows the previous path next to the new one", () => {
  expect(renameLabel(file("src/new.ts", "src/old.ts"))).toBe("src/old.ts → src/new.ts");
  expect(renameLabel(file("src/new.ts"))).toBeNull();
});
