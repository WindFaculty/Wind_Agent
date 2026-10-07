import { afterEach, describe, expect, it } from "vitest";
import {
  applyTheme,
  dismissToast,
  pushToast,
  resetUiState,
  setSidebarCollapsed,
  setTheme,
  toggleSidebar,
  useUiState,
} from "./uiStore";
import { renderHook, act } from "@testing-library/react";

afterEach(() => {
  resetUiState();
  localStorage.clear();
  document.documentElement.classList.remove("light");
  document.documentElement.classList.add("dark");
});

describe("uiStore", () => {
  it("applies and persists the theme", () => {
    setTheme("light");
    expect(document.documentElement.classList.contains("light")).toBe(true);
    expect(document.documentElement.classList.contains("dark")).toBe(false);
    expect(localStorage.getItem("windagent.theme.v1")).toBe("light");

    applyTheme("dark");
    expect(document.documentElement.classList.contains("dark")).toBe(true);
  });

  it("persists sidebar collapse and toggles it", () => {
    setSidebarCollapsed(true);
    expect(localStorage.getItem("windagent.sidebar.v1")).toBe("collapsed");
    toggleSidebar();
    expect(localStorage.getItem("windagent.sidebar.v1")).toBe("expanded");
  });

  it("pushes and dismisses toasts", () => {
    const { result } = renderHook(() => useUiState());
    act(() => pushToast("saved", "ok"));
    expect(result.current.toasts).toHaveLength(1);
    const id = result.current.toasts[0]?.id ?? "";
    act(() => dismissToast(id));
    expect(result.current.toasts).toHaveLength(0);
  });
});
