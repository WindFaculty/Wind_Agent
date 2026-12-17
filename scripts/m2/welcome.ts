/** Run from the repository root with bun scripts/m2/welcome.ts. No inference. */
import { strict as assert } from "node:assert";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launch, repoRoot, stopViteServer, type DesktopSession } from "../m1/cdp";
import { createSession, openRecentWorkspace, seedWorkspaces } from "../m1/support";

const root = mkdtempSync(join(tmpdir(), "windagent-welcome-"));
const profileRoot = join(root, "profile");
const project = join(root, "WindAgent");
const output = join(repoRoot, ".tools", "welcome");
mkdirSync(output, { recursive: true });
for (const dir of [".github", "apps", "crates", "docs", "scripts", "tests", "tools"]) {
  mkdirSync(join(project, dir), { recursive: true });
}
for (const file of [".gitignore", "AGENTS.md", "Cargo.toml", "LICENSE", "README.md", "package.json", "run.ps1", "rust-toolchain.toml"]) {
  writeFileSync(join(project, file), "WindAgent\n");
}
seedWorkspaces(profileRoot, [{ root: project }]);

let app: DesktopSession | undefined;
try {
  app = await launch({ mode: "dev", profileRoot });
  const { cdp } = app;
  async function resize(width: number, height: number, deviceScaleFactor = 1) {
    await cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor, mobile: false });
    await cdp.waitForExpression(`innerWidth === ${width} && innerHeight === ${height}`);
    await Bun.sleep(250);
  }
  async function capture(name: string) {
    await cdp.screenshot(join(output, name + ".png"));
    const overflow = await cdp.evaluate<string[]>(`[...document.querySelectorAll(
      ".shell-header, .shell-main, .welcome-scroll, .welcome-actions, .tree-filter, .info-tabs, .info-content, .status-bar"
    )].filter(el => el.scrollWidth > el.clientWidth + 1 ||
      (el.matches(".welcome-scroll, .info-content") && el.scrollHeight > el.clientHeight + 1)
    ).map(el => el.className)`);
    assert.deepEqual(overflow, [], name + " overflow: " + overflow.join(", "));
    console.log("PASS", name);
  }
  await cdp.waitForSelector('[data-testid="recent-open"]', 60_000);
  await resize(1440, 900);
  await capture("start");
  await openRecentWorkspace(app);
  await cdp.waitForSelector('[data-path="README.md"]');
  await cdp.waitForSelector('[data-testid="info-empty"]');
  await cdp.waitForExpression('document.documentElement.dataset.theme === "dark"');
  for (const [width, height] of [[1440, 900], [1792, 980], [1150, 850], [920, 680], [640, 520]]) {
    await resize(width, height);
    await capture("workspace-" + width);
    if (width === 1792) {
      await resize(width, height, 1.5);
      await capture("windagent-150pct");
    }
  }
  const toggleInfo = ".panel-toggles button:last-child";
  await cdp.waitForSelectorGone(".info-pane");
  await cdp.click(toggleInfo);
  await cdp.waitForSelector(".info-pane");
  await cdp.waitForSelectorGone(".side-view");
  await capture("info-compact");
  await cdp.key("p", { code: "KeyP", modifiers: 2 });
  await cdp.waitForExpression('document.activeElement.matches(".tree-filter input")');
  await resize(1440, 900);
  await cdp.waitForSelector(".info-pane");
  await cdp.click(".panel-toggles button:first-child");
  await cdp.waitForSelectorGone(".side-view");
  await cdp.click(".panel-toggles button:first-child");
  await cdp.waitForSelector(".side-view");
  const panelWidth = 'document.querySelector(".side-view").clientWidth';
  const before = await cdp.evaluate<number>(panelWidth);
  await cdp.evaluate('document.querySelector(".resize-handle").focus()');
  await cdp.key("ArrowRight", { code: "ArrowRight", windowsVirtualKeyCode: 39 });
  await cdp.waitForExpression(panelWidth + " > " + before);
  console.log("PASS toggled and resized explorer");
  await cdp.click('[data-testid="welcome-history"]');
  await cdp.waitForSelector(".sessions-view");
  await cdp.click('[data-testid="welcome-files"]');
  await cdp.waitForExpression('document.activeElement.matches(".tree-filter input")');
  await cdp.fill(".tree-filter input", "README");
  await cdp.waitForExpression('document.querySelectorAll(".tree-row").length === 1');
  await cdp.key("Enter", { code: "Enter", windowsVirtualKeyCode: 13 });
  await cdp.waitForSelector(".monaco-editor", 30_000);
  await cdp.click('[data-testid="centre-tab-close"]');
  await cdp.waitForSelector(".centre-empty");
  await cdp.fill(".tree-filter input", "");
  console.log("PASS history, filter, open file and close editor");
  await cdp.click(".shell-header > button:has(.lucide-settings)");
  await cdp.waitForSelector("select:has(option[value=light])");
  await cdp.select("select:has(option[value=light])", "light");
  await cdp.waitForExpression('document.documentElement.dataset.theme === "light"');
  await cdp.click('[data-testid="centre-tab-close"]');
  await cdp.waitForSelector(".centre-empty");
  await capture("light");
  await cdp.click(".shell-header > button:has(.lucide-bell)");
  await cdp.waitForSelector(".manager-view");
  await cdp.waitForExpression('document.activeElement.matches(".manager-view h3")');
  await cdp.click('[data-testid="activity-explorer"]');
  await cdp.waitForSelector(".file-tree");
  console.log("PASS approvals inbox, back to explorer");
  await cdp.click('[data-testid="new-session-info"]');
  await cdp.waitForSelector(".composer textarea");
  await cdp.waitForSelectorGone(".info-empty");
  await cdp.click('[data-testid="centre-tab-close"]');
  await cdp.waitForSelector('[data-testid="recent-session"]');
  await createSession(app);
  await cdp.waitForSelector(".composer textarea");
  console.log("PASS created sessions from info and welcome panels");
  await cdp.click('[data-testid="split-right"]');
  await cdp.waitForExpression('document.querySelectorAll(".centre-group").length === 2');
  await cdp.click('[data-testid="new-session-tab"]');
  await cdp.waitForExpression('document.querySelectorAll(".composer textarea").length === 2');
  console.log("PASS new tab in split view");
  await cdp.click('.centre-group:first-child [data-testid="close-group"]');
  await cdp.waitForSelector(".centre-group:only-child .centre-tab:nth-child(2)");
  await cdp.click('[data-testid="split-right"]');
  await cdp.click('.centre-group:last-child [data-testid="close-group"]');
  await cdp.waitForSelector(".centre-group:only-child .centre-tab:nth-child(2)");
  console.log("PASS close occupied left and empty right panes, keep both sessions");
  console.log("Screenshots", output);
} catch (error) {
  await app?.cdp.screenshot(join(output, "failure.png")).catch(() => {});
  throw error;
} finally {
  await app?.close();
  await stopViteServer();
}
