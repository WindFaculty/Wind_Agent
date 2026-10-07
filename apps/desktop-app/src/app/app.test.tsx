import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter } from "react-router";
import { appRoutes } from "./router";
import { renderRouter } from "../test/render";
import { setupMockBackend, teardownMockBackend } from "../test/mocks";

/**
 * Foundation acceptance: every route renders its page, navigation works from
 * the sidebar, and the shell controls (theme, sidebar, transport mode, mock
 * scenario) are wired. `wind_agent_v1.md` section 22.
 */
function mount(route: string) {
  const router = createMemoryRouter(appRoutes, { initialEntries: [route] });
  return renderRouter(router);
}

beforeEach(() => {
  setupMockBackend();
});

afterAll(() => {
  teardownMockBackend();
});

describe("navigation", () => {
  const cases: [string, string][] = [
    ["/overview", "Recent session"],
    ["/agent", "Film pipeline: Episode 1"],
    ["/assets", "Mika (Hero)"],
    ["/film/overview", "Orbital Tide — Episode 1"],
    ["/projects", "Orbital Tide — Episode 1"],
    ["/router/dashboard", "Requests"],
    ["/local-decision/overview", "Deem-9B-v1"],
    ["/settings/general", "General"],
  ];

  it.each(cases)("renders %s", async (route, marker) => {
    mount(route);
    await waitFor(() => expect(screen.getAllByText(marker, { exact: false }).length).toBeGreaterThan(0), {
      timeout: 5000,
    });
    expect(screen.queryByText("Route not found")).toBeNull();
  });

  it("redirects / to /overview and shows the shell", async () => {
    mount("/");
    await waitFor(() => expect(screen.getAllByText(/Recent session/i).length).toBeGreaterThan(0));
  });

  it("renders the not-found page for an unknown route", () => {
    mount("/nope/nothing");
    expect(screen.getByText("Route not found")).toBeInTheDocument();
  });

  it("navigates from the sidebar", async () => {
    mount("/overview");
    const user = userEvent.setup();
    const assetsLink = await screen.findByRole("link", { name: "Assets" });
    await user.click(assetsLink);
    await waitFor(() => expect(screen.getAllByText("Mika (Hero)", { exact: false }).length).toBeGreaterThan(0));
  });

  it("keeps the sidebar links stable (nav contract)", () => {
    mount("/overview");
    for (const label of ["Overview", "Agent", "Assets", "Film Studio", "Projects", "Router", "Local Decision", "Settings"]) {
      expect(screen.getAllByRole("link", { name: label }).length).toBeGreaterThan(0);
    }
  });
});

describe("shell", () => {
  it("toggles dark and light themes", async () => {
    mount("/overview");
    const user = userEvent.setup();
    const toggle = screen.getByRole("button", { name: /toggle theme/i });
    await user.click(toggle);
    expect(document.documentElement.classList.contains("light")).toBe(true);
    await user.click(toggle);
    expect(document.documentElement.classList.contains("dark")).toBe(true);
  });

  it("collapses and expands the sidebar", async () => {
    mount("/overview");
    const user = userEvent.setup();
    const collapse = screen.getByRole("button", { name: /collapse sidebar/i });
    await user.click(collapse);
    expect(screen.getByRole("button", { name: /expand sidebar/i })).toBeInTheDocument();
    expect(screen.getByTestId("sidebar").className).toContain("w-14");
  });

  it("switches the mock scenario and surfaces the offline state", async () => {
    mount("/overview");
    // Wait for the first successful status read so the scenario flip races
    // nothing (the initial fetch must settle before invalidate-on-scene-change).
    await waitFor(() => expect(screen.getByText(/host online/i)).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    const scene = screen.getByLabelText(/mock scenario/i);
    await user.selectOptions(scene, "offline");
    await waitFor(
      () => expect(screen.getAllByText(/host offline/i).length).toBeGreaterThan(0),
      { timeout: 8000 },
    );
  }, 15_000);

  it("exposes the transport mode switch only in mock mode", () => {
    mount("/overview");
    expect(screen.getByRole("button", { name: /use real/i })).toBeInTheDocument();
  });
});
