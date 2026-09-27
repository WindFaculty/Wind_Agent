import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, expect, test, vi } from "vitest";
import { App } from "./App";

const invoke = vi.fn();

/**
 * The bridge is declared `readonly` on `Window` because the runtime installs it
 * once. Tests still have to install it, so they go through `defineProperty`
 * rather than casting the global away.
 */
function installBridge(value: unknown) {
  Object.defineProperty(window, "__TAURI__", {
    value,
    configurable: true,
    writable: true,
  });
}

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue({
    channel: "stable",
    badge: "ready",
    version: "0.1.0",
    build_digest: "abc123",
    pipe: "wind-stable",
    data_dir: "C:/appdata",
    workspace_root: "D:/workspace",
    budget_usd: 5,
    model: "test-model",
    recording_profile: "off",
    config_revision: "rev-1",
  });
  installBridge({ core: { invoke } });
});

test("renders every tab from ui/index.html:29-33", () => {
  render(<App />);
  for (const label of ["Setup", "Mission", "Tasks", "Run", "Settings"]) {
    expect(screen.getByRole("button", { name: label })).toBeInTheDocument();
  }
});

test("clicking a tab switches the panel", async () => {
  const user = userEvent.setup();
  render(<App />);

  expect(screen.getByRole("heading", { name: "Setup" })).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: "Settings" }));
  expect(screen.getByRole("heading", { name: "Settings" })).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: "Setup" })).not.toBeInTheDocument();
});

test("shows the version from the app_status command", async () => {
  render(<App />);
  expect(await screen.findByText(/0\.1\.0/)).toBeInTheDocument();
  expect(invoke).toHaveBeenCalledWith("app_status", undefined);
});

test("a failed command surfaces its message instead of blanking the app", async () => {
  invoke.mockRejectedValue("host client is not connected");
  render(<App />);
  expect(await screen.findByText(/host client is not connected/)).toBeInTheDocument();
});
