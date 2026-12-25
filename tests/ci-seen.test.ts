import { expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { externalDeps, findSeen, watchedPaths } from "../scripts/ci-seen";

test("only a green commit with the same watched files counts as checked", () => {
  const cwd = mkdtempSync(join(tmpdir(), "ci-seen-"));
  const git = (...args: string[]) => {
    const result = Bun.spawnSync(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", ...args], { cwd });
    if (result.exitCode !== 0) throw new Error(result.stderr.toString());
    return result.stdout.toString().trim();
  };
  const commit = (file: string, text: string) => {
    writeFileSync(join(cwd, file), text);
    git("add", ".");
    git("commit", "-q", "-m", text);
    return { head_sha: git("rev-parse", "HEAD"), html_url: text };
  };
  try {
    git("init", "-q");
    const older = commit("code.rs", "one");
    const green = commit("code.rs", "two");
    const paths = [":(glob)*.rs"];
    const gone = { head_sha: "1".repeat(40), html_url: "gone" };
    expect(findSeen([older, green], paths, cwd)).toEqual(green);
    commit("notes.md", "docs only");
    expect(findSeen([gone, older, green], paths, cwd)).toEqual(green);
    commit("code.rs", "three");
    expect(findSeen([gone, older, green], paths, cwd)).toBeUndefined();
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test("the watched paths come from the workflow", async () => {
  const paths = await watchedPaths();
  expect(paths).toContain(":(glob)crates/**");
  expect(paths).toContain(":(glob).github/workflows/rust-ci.yml");
});

test("only libraries from outside the workspace change the library hash", () => {
  const outside = (version: string) => `[[package]]\nname = "serde"\nversion = "${version}"\nsource = "registry"\n`;
  const inside = '[[package]]\nname = "windagent-new"\nversion = "0.1.0"\n';
  expect(externalDeps(inside + outside("1.0.0"))).toBe(externalDeps(outside("1.0.0")));
  expect(externalDeps(outside("1.0.1"))).not.toBe(externalDeps(outside("1.0.0")));
});
