import { expect, test } from "bun:test";
import type { FsReadResult } from "../../generated/protocol";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { createEditorStore } from "../../state/editorStore";
import { openFile, reloadTab, saveTab, updateDirty, type TextModelLike } from "./editorActions";

class FakeModel implements TextModelLike {
  value: string;
  private alternative = 1;

  constructor(value: string) {
    this.value = value;
  }

  getValue(): string {
    return this.value;
  }

  getAlternativeVersionId(): number {
    return this.alternative;
  }

  setValue(value: string): void {
    this.value = value;
    this.alternative += 1;
  }

  edit(text: string): void {
    this.value += text;
    this.alternative += 1;
  }
}

test("dirty state, save and conflict flow against the mock host", async () => {
  const host = createMockHost();
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const store = createEditorStore();
  const tab = await openFile(store, host, workspace.workspace_id, "src/main.ts");
  const model = new FakeModel(tab.content);
  store.getState().setLoadedVersion(tab.id, model.getAlternativeVersionId());

  expect(updateDirty(store.getState().tabs[tab.id]!, model)).toBe(false);
  model.edit("\n// thay đổi cục bộ");
  expect(updateDirty(store.getState().tabs[tab.id]!, model)).toBe(true);
  store.getState().setDirty(tab.id, true);

  const firstVersion = store.getState().tabs[tab.id]!.version;
  await saveTab(store, host, tab.id, model);
  const saved = store.getState().tabs[tab.id]!;
  expect(saved.dirty).toBe(false);
  expect(saved.version.sha256).not.toBe(firstVersion.sha256);
  const onDisk = await host.call("fs/read", {
    workspace_id: workspace.workspace_id,
    path: "src/main.ts",
  });
  expect(onDisk.content).toBe(model.getValue());

  // Someone else changes the file after our save.
  const externalContent = `${onDisk.content}\n// thay đổi từ bên ngoài`;
  await host.call("fs/write", {
    workspace_id: workspace.workspace_id,
    path: "src/main.ts",
    content: externalContent,
    base_version: onDisk.version,
  });

  model.edit("\n// bản nháp của người dùng");
  store.getState().setDirty(tab.id, true);
  await saveTab(store, host, tab.id, model);

  const conflicted = store.getState().tabs[tab.id]!;
  expect(conflicted.conflict).not.toBeNull();
  expect(conflicted.conflict?.expected.sha256).toBe(saved.version.sha256);
  expect(conflicted.conflict?.actual.sha256).not.toBe(saved.version.sha256);

  await reloadTab(store, host, tab.id, model);
  const reloaded = store.getState().tabs[tab.id]!;
  expect(reloaded.conflict).toBeNull();
  expect(reloaded.dirty).toBe(false);
  expect(model.getValue()).toBe(externalContent);
});

test("openFile reuses an existing tab and reloadTab keeps the saved version in sync", async () => {
  const host = createMockHost();
  const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
  const store = createEditorStore();
  const tab = await openFile(store, host, workspace.workspace_id, "README.md");
  const again = await openFile(store, host, workspace.workspace_id, "README.md");
  expect(store.getState().order).toHaveLength(1);
  expect(again.id).toBe(tab.id);

  const model = new FakeModel(tab.content);
  store.getState().setLoadedVersion(tab.id, model.getAlternativeVersionId());
  const read: FsReadResult = await host.call("fs/read", {
    workspace_id: workspace.workspace_id,
    path: "README.md",
  });
  await reloadTab(store, host, tab.id, model);
  expect(store.getState().tabs[tab.id]?.version.sha256).toBe(read.version.sha256);
  expect(store.getState().tabs[tab.id]?.savedVersionId).toBe(model.getAlternativeVersionId());
});
