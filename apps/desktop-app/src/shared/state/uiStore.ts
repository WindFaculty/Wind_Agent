/**
 * Global UI state — three values and a toast queue. Not a store for server
 * data: that belongs to React Query, and persistent state belongs to the
 * backend (`wind_agent_v1.md` section 4).
 */
import { useSyncExternalStore } from "react";
import type { ToneName } from "../types/common";
import type { ToastItem } from "../ui/primitives";

export type ThemeName = "dark" | "light";

interface UiState {
  theme: ThemeName;
  sidebarCollapsed: boolean;
  toasts: ToastItem[];
}

const THEME_KEY = "windagent.theme.v1";
const SIDEBAR_KEY = "windagent.sidebar.v1";

function initialTheme(): ThemeName {
  try {
    const stored = globalThis.localStorage?.getItem(THEME_KEY);
    if (stored === "light" || stored === "dark") return stored;
  } catch {
    // default
  }
  return "dark";
}

function initialState(): UiState {
  let collapsed = false;
  try {
    collapsed = globalThis.localStorage?.getItem(SIDEBAR_KEY) === "collapsed";
  } catch {
    // default
  }
  return { theme: initialTheme(), sidebarCollapsed: collapsed, toasts: [] };
}

let state = initialState();
const listeners = new Set<() => void>();

function emit(): void {
  for (const listener of listeners) listener();
}

function setState(patch: Partial<UiState>): void {
  state = { ...state, ...patch };
  emit();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useUiState(): UiState {
  return useSyncExternalStore(subscribe, () => state, () => state);
}

export function applyTheme(theme: ThemeName): void {
  const root = document.documentElement;
  root.classList.toggle("dark", theme === "dark");
  root.classList.toggle("light", theme === "light");
  try {
    globalThis.localStorage?.setItem(THEME_KEY, theme);
  } catch {
    // best effort
  }
}

export function setTheme(theme: ThemeName): void {
  applyTheme(theme);
  setState({ theme });
}

export function toggleTheme(): void {
  setTheme(state.theme === "dark" ? "light" : "dark");
}

export function setSidebarCollapsed(collapsed: boolean): void {
  try {
    globalThis.localStorage?.setItem(SIDEBAR_KEY, collapsed ? "collapsed" : "expanded");
  } catch {
    // best effort
  }
  setState({ sidebarCollapsed: collapsed });
}

export function toggleSidebar(): void {
  setSidebarCollapsed(!state.sidebarCollapsed);
}

let toastSeq = 0;

export function pushToast(message: string, tone: ToneName = "neutral"): void {
  const id = `toast-${++toastSeq}`;
  setState({ toasts: [...state.toasts, { id, tone, message }] });
  setTimeout(() => dismissToast(id), 6000);
}

export function dismissToast(id: string): void {
  setState({ toasts: state.toasts.filter((toast) => toast.id !== id) });
}

/** Only for tests. */
export function resetUiState(): void {
  state = { theme: "dark", sidebarCollapsed: false, toasts: [] };
  emit();
}
