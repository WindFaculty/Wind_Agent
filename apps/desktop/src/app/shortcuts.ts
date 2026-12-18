import { useUiStore } from "../state/uiStore";

export type ShellAction =
  | "toggle-side"
  | "toggle-info"
  | "show-explorer"
  | "find-file"
  | "show-sessions"
  | "show-review"
  | "focus-composer"
  | "new-session"
  | "split-right"
  | "close-tab";

export interface ShortcutEvent {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey?: boolean;
}

/** Maps a keydown event to a shell action; no DOM means unit tests can pass plain objects. */
export function shortcutAction(event: ShortcutEvent): ShellAction | null {
  if (!event.ctrlKey && !event.metaKey) return null;
  const key = event.key.toLowerCase();
  if (key === "b") {
    return event.altKey ? "toggle-info" : event.shiftKey ? null : "toggle-side";
  }
  if (event.altKey) return null;
  if (event.shiftKey) {
    if (key === "e") return "show-explorer";
    if (key === "h") return "show-sessions";
    if (key === "r") return "show-review";
    return null;
  }
  if (key === "l") return "focus-composer";
  if (key === "p") return "find-file";
  if (key === "n") return "new-session";
  if (key === "\\" || key === "|") return "split-right";
  if (key === "w") return "close-tab";
  return null;
}

/** The explorer may need to mount before its controls can receive focus. */
export function focusExplorer(target: "filter" | "workspace") {
  useUiStore.getState().showActivity("explorer");
  requestAnimationFrame(() => {
    if (target === "workspace") {
      const switcher = document.querySelector<HTMLButtonElement>(
        '.workspace-switcher [data-testid="workspace-switcher"]',
      );
      switcher?.focus();
      if (
        switcher &&
        !switcher.disabled &&
        switcher.getAttribute("aria-expanded") !== "true" &&
        navigator.userActivation.isActive
      ) {
        switcher.click();
      }
    } else {
      const filter = document.querySelector<HTMLInputElement>(".file-tree input");
      filter?.focus();
      filter?.select();
    }
  });
}
