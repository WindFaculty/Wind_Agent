import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { call } from "../../shared/ipc/client";
import { resetUiState } from "../../shared/state/uiStore";
import { renderWithProviders } from "../../test/render";
import { setupMockBackend, teardownMockBackend } from "../../test/mocks";
import type { SettingsCatalog } from "../../shared/types/settings";
import { registerSettingsTestMocks } from "./mocks/test-only";
import { SettingsLayout } from "./pages/SettingsLayout";
import { SettingsSectionPage } from "./pages/SettingsSectionPage";

function renderSection(sectionId: string) {
  return renderWithProviders(
    <Routes>
      <Route path="/settings/:section" element={<SettingsSectionPage />} />
    </Routes>,
    { route: `/settings/${sectionId}` },
  );
}

async function storedValue(key: string): Promise<unknown> {
  const catalog: SettingsCatalog = await call("settings_catalog_get", undefined);
  return catalog.sections.flatMap((section) => section.settings).find((setting) => setting.key === key)?.value;
}

beforeEach(() => {
  setupMockBackend();
  // Settings is a real backend branch: app/bootstrap/mocks.ts no longer
  // registers its handlers, so tests register the realistic fixtures here.
  registerSettingsTestMocks();
  resetUiState();
});

afterEach(() => {
  teardownMockBackend();
});

describe("SettingsLayout", () => {
  it("renders the eleven sections grouped in the rail", () => {
    renderWithProviders(
      <Routes>
        <Route path="/settings" element={<SettingsLayout />}>
          <Route index element={<div>section body</div>} />
        </Route>
      </Routes>,
      { route: "/settings" },
    );

    expect(screen.getAllByRole("link")).toHaveLength(11);
    expect(screen.getAllByText("Application")).toHaveLength(1);
    expect(screen.getAllByText("Runtime")).toHaveLength(2);
    expect(screen.getAllByText("System")).toHaveLength(1);
    expect(screen.getByRole("link", { name: /General/ })).toHaveAttribute("href", "/settings/general");
    expect(screen.getByRole("link", { name: /About/ })).toHaveAttribute("href", "/settings/about");
  });
});

describe("SettingsSectionPage", () => {
  it("renders the general projection with its real metadata and reason", async () => {
    renderSection("general");

    expect(await screen.findByText("Language")).toBeInTheDocument();
    expect(screen.getByText(/scope: app · source: runtime-state · owner: desktop shell/)).toBeInTheDocument();
    expect(screen.getByText("not consumed")).toBeInTheDocument();
    expect(screen.getByText(/no i18n layer/)).toBeInTheDocument();
    // `runtime-state` values are read-only: no control is offered.
    expect(screen.queryByRole("combobox")).toBeNull();
  });

  it("writes a changed value through settings_value_set and reflects it", async () => {
    const user = userEvent.setup();
    renderSection("recording");

    const select = await screen.findByLabelText("Recording profile");
    await user.selectOptions(select, "720p30");

    await waitFor(() => expect((screen.getByLabelText("Recording profile") as HTMLSelectElement).value).toBe("720p30"));
    await waitFor(async () => expect(await storedValue("recording.profile")).toBe("720p30"));
  });

  it("resets a section to defaults after confirmation", async () => {
    const user = userEvent.setup();
    renderSection("recording");

    const select = await screen.findByLabelText("Recording profile");
    await user.selectOptions(select, "720p30");
    await waitFor(() => expect((screen.getByLabelText("Recording profile") as HTMLSelectElement).value).toBe("720p30"));

    await user.click(screen.getByRole("button", { name: "Reset section" }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Reset" }));

    await waitFor(() => expect((screen.getByLabelText("Recording profile") as HTMLSelectElement).value).toBe("1080p60"));
    await waitFor(async () => expect(await storedValue("recording.profile")).toBe("1080p60"));
  });

  it("shows measured disk usage and storage roots", async () => {
    renderSection("storage");

    expect(await screen.findByText("75% used")).toBeInTheDocument();
    const table = screen.getByRole("table");
    expect(within(table).getByText("Runtime data (host)")).toBeInTheDocument();
    expect(within(table).getByText(String.raw`D:\code_ca_nhan\some-project\.wind`)).toBeInTheDocument();
    // Roots the backend could not measure render "unknown", never 0.
    expect(within(table).getAllByText("unknown").length).toBeGreaterThanOrEqual(2);
  });

  it("renders about versions with nulls for what this process cannot know", async () => {
    renderSection("about");

    // Wait for the About card itself (the catalog also lists these rows).
    expect(await screen.findAllByText("not installed")).toHaveLength(3);
    expect(screen.getByText("unknown")).toBeInTheDocument();
    expect(screen.getAllByText("test-build-digest").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Build digest").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("0.1.0").length).toBeGreaterThanOrEqual(1);
    // No product website exists; no link is invented.
    expect(screen.queryByRole("link")).toBeNull();
  });

  it("flags settings the runtime does not consume", async () => {
    renderSection("runtime");

    expect(await screen.findByText("Budget ceiling")).toBeInTheDocument();
    expect(screen.getByText("not consumed")).toBeInTheDocument();
    expect(screen.getByText(/no runtime path enforces a USD ceiling/)).toBeInTheDocument();
  });

  it("wires appearance switches to global UI state", async () => {
    const user = userEvent.setup();
    renderSection("appearance");

    const themeSwitch = await screen.findByRole("switch", { name: "Dark theme" });
    expect(themeSwitch).toHaveAttribute("aria-checked", "true");
    await user.click(themeSwitch);
    expect(themeSwitch).toHaveAttribute("aria-checked", "false");
    expect(document.documentElement.classList.contains("light")).toBe(true);

    const sidebarSwitch = screen.getByRole("switch", { name: "Collapse sidebar" });
    await user.click(sidebarSwitch);
    expect(sidebarSwitch).toHaveAttribute("aria-checked", "true");
  });

  it("renders an empty state for an unknown section param", async () => {
    renderSection("nonsense");

    expect(await screen.findByText("Unknown settings section")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Back to Settings" })).toHaveAttribute("href", "/settings/general");
  });

  it("renders the empty catalog state", async () => {
    setupMockBackend("empty");
    renderSection("general");

    expect(await screen.findByText("Settings catalog is empty")).toBeInTheDocument();
  });

  it("renders the offline panel when the host is unreachable", async () => {
    setupMockBackend("offline");
    renderSection("general");

    expect(await screen.findByText("Host offline")).toBeInTheDocument();
  });
});
