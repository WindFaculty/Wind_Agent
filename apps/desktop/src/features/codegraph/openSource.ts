import { activeHost } from "../../state/runtime";
import { editorTabId, useEditorStore } from "../../state/editorStore";
import { useUiStore } from "../../state/uiStore";
import { openFile } from "../editor/editorActions";

/** Opens the normal editor tab and scrolls it to `line`. */
export async function openSource(workspaceId: string, path: string, line: number): Promise<void> {
  await openFile(useEditorStore, activeHost(), workspaceId, path);
  useEditorStore.getState().setActiveTab(workspaceId, editorTabId(workspaceId, path));
  useUiStore.getState().openFileTab(workspaceId, path);
  const { monaco, modelUri } = await import("../editor/monaco");
  const uri = modelUri(workspaceId, path).toString();
  // The editor pane is lazy: wait until it shows this file's model.
  for (let attempt = 0; attempt < 120; attempt += 1) {
    const editor = monaco.editor.getEditors().find((item) => item.getModel()?.uri.toString() === uri);
    if (editor) {
      editor.setPosition({ lineNumber: line, column: 1 });
      editor.revealLineInCenter(line);
      editor.focus();
      return;
    }
    await new Promise((resolve) => requestAnimationFrame(resolve));
  }
}
