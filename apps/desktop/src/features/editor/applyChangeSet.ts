import type { editor } from "monaco-editor/editor";

/**
 * Applies one agent ChangeSet as exactly one undo step: stack element, edits,
 * stack element. If the model is dirty the caller keeps the user buffer and
 * offers reload/compare instead of calling this.
 */
export function applyChangeSetToModel(
  model: editor.ITextModel,
  edits: readonly editor.IIdentifiedSingleEditOperation[],
): void {
  if (edits.length === 0) return;
  model.pushStackElement();
  model.pushEditOperations([], [...edits], () => null);
  model.pushStackElement();
}
