import { QueryClientProvider } from "@tanstack/react-query";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { makeTestQueryClient } from "../../test/render";
import { setMockScene, setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { setFilmShootingAvailable, setMockEditToolStatus } from "./mocks/production";
import { filmRoutes } from "./routes";

function renderFilm(route: string) {
  const router = createMemoryRouter(filmRoutes, { initialEntries: [route] });
  render(
    <QueryClientProvider client={makeTestQueryClient()}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return router;
}

beforeEach(() => {
  setupMockBackend();
});

afterEach(() => {
  teardownMockBackend();
});

describe("scenes", () => {
  it("renders scene cards and filters by status, search and drawer", async () => {
    const user = userEvent.setup();
    renderFilm("/film/scenes");

    expect(await screen.findByText("Cockpit wake")).toBeInTheDocument();
    expect(screen.getByText("Hull walkway")).toBeInTheDocument();
    expect(screen.getByText("Tide gate chamber")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Filter by status"), "done");
    expect(screen.queryByText("Hull walkway")).not.toBeInTheDocument();
    expect(screen.getByText("Cockpit wake")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Filter by status"), "all");
    await user.type(screen.getByLabelText("Search scenes"), "tide");
    expect(await screen.findByText("Tide gate chamber")).toBeInTheDocument();
    expect(screen.queryByText("Cockpit wake")).not.toBeInTheDocument();

    await user.click(screen.getByText("Tide gate chamber"));
    const drawer = await screen.findByRole("dialog");
    expect(within(drawer).getByText("CONTINUOUS")).toBeInTheDocument();
    expect(within(drawer).getByText("asset-prop-obsidian-key")).toBeInTheDocument();
  });
});

describe("shots", () => {
  it("renders the table, filters by scene and shows camera spec in the drawer", async () => {
    const user = userEvent.setup();
    renderFilm("/film/shots");

    expect(await screen.findByText("Mika alone in the cockpit")).toBeInTheDocument();
    expect(screen.getByText("Okafor cuts the tether")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Filter by scene"), "scene-otr-e1-002");
    expect(await screen.findByText("Walkway in ice fog")).toBeInTheDocument();
    expect(screen.queryByText("Mika alone in the cockpit")).not.toBeInTheDocument();

    await user.click(screen.getByText("Walkway in ice fog"));
    const drawer = await screen.findByRole("dialog");
    expect(within(drawer).getByText("18 mm")).toBeInTheDocument();
    expect(within(drawer).getByText("crane")).toBeInTheDocument();
    expect(within(drawer).getByText("4096×2160")).toBeInTheDocument();
    expect(within(drawer).getByText("No render available")).toBeInTheDocument();
  });
});

describe("shooting", () => {
  it("states UNREAL UNAVAILABLE and keeps render actions disabled", async () => {
    renderFilm("/film/shooting");

    expect(await screen.findByText("UNREAL UNAVAILABLE")).toBeInTheDocument();
    expect(screen.getAllByText("Film workflow can continue until Shooting.").length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Render all" })).toBeDisabled();
    // The real capture control is present but disabled until a shot is chosen.
    expect(screen.getByRole("button", { name: "Record take" })).toBeDisabled();
    expect(await screen.findByText("screen capture through the capture plugin")).toBeInTheDocument();

    const queuedRow = screen.getByText("Walkway in ice fog").closest("tr");
    expect(queuedRow).not.toBeNull();
    expect(within(queuedRow as HTMLElement).getByRole("button", { name: "Render" })).toBeDisabled();

    expect(screen.getByText("62%")).toBeInTheDocument();
    expect(screen.getByText("character solver dropped Mika's rig")).toBeInTheDocument();
  });

  it("enables the render action when the engine is available and records the take", async () => {
    const user = userEvent.setup();
    setFilmShootingAvailable(true);
    renderFilm("/film/shooting");

    expect(await screen.findByText("available")).toBeInTheDocument();
    expect(screen.queryByText("UNREAL UNAVAILABLE")).not.toBeInTheDocument();

    const queuedRow = screen.getByText("Walkway in ice fog").closest("tr");
    expect(queuedRow).not.toBeNull();
    const renderButton = within(queuedRow as HTMLElement).getByRole("button", { name: "Render" });
    expect(renderButton).toBeEnabled();

    await user.click(renderButton);

    expect(
      await screen.findByText("rendered 48 frames through Movie Render Queue"),
    ).toBeInTheDocument();
  });
});

describe("edit", () => {
  it("enables submit and renders the fixture cut when the tool is available", async () => {
    renderFilm("/film/edit");

    expect(await screen.findByRole("button", { name: "Send to DaVinci" })).toBeEnabled();
    expect(screen.queryByText("DAVINCI UNAVAILABLE")).not.toBeInTheDocument();
    expect(screen.getByText(/scripting lane is preferred/)).toBeInTheDocument();
    expect(screen.getByText("5 tracks · 12 clips")).toBeInTheDocument();
    expect(screen.getByText("Shot 001")).toBeInTheDocument();
    expect(screen.getByText("Shot 008")).toBeInTheDocument();
    expect(screen.getByText("Cross dissolve")).toBeInTheDocument();
    expect(screen.getByText(/No edit job submitted/)).toBeInTheDocument();
  });

  it("states DAVINCI UNAVAILABLE and disables submit when no lane exists", async () => {
    setMockEditToolStatus("film-otr-001", "unavailable");
    renderFilm("/film/edit");

    expect(await screen.findByText("DAVINCI UNAVAILABLE")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send to DaVinci" })).toBeDisabled();
    const panel = screen.getByRole("alert");
    expect(within(panel).getByText(/No DaVinci Resolve edit lane/)).toBeInTheDocument();
    expect(screen.getByText("No timeline")).toBeInTheDocument();
  });

  it("shows the output location after a completed submission", async () => {
    const user = userEvent.setup();
    renderFilm("/film/edit");

    await user.click(await screen.findByRole("button", { name: "Send to DaVinci" }));

    expect(await screen.findByText("renders/otr-e1/cut-v1.edl")).toBeInTheDocument();
    expect(screen.getByText("done · 100%")).toBeInTheDocument();
  });
});

describe("review", () => {
  it("renders the status, reviewers and filters items by state", async () => {
    const user = userEvent.setup();
    renderFilm("/film/review");

    expect(await screen.findByText("in_review")).toBeInTheDocument();
    expect(screen.getByText("Mara Chen")).toBeInTheDocument();
    expect(screen.getByText("Shot 007 rig recoil")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Filter by state"), "changes_requested");
    expect(screen.getByText("Scene setup: airlock hatch continuity")).toBeInTheDocument();
    expect(screen.queryByText("Final mix loudness")).not.toBeInTheDocument();
    expect(screen.queryByText("Shot 007 rig recoil")).not.toBeInTheDocument();
  });
});

describe("film assets", () => {
  it("lists asset artifacts with usage and links canon asset ids", async () => {
    renderFilm("/film/assets");

    expect(await screen.findByText("Mika Reyes — hero character v3")).toBeInTheDocument();
    expect(screen.getByText("Canopy HUD glass — material v2")).toBeInTheDocument();

    expect(screen.getByRole("link", { name: "asset-hero-mika" })).toHaveAttribute(
      "href",
      "/assets/asset-hero-mika",
    );

    const mikaRow = screen.getByText("Mika Reyes — hero character v3").closest("tr");
    expect(mikaRow).not.toBeNull();
    expect(within(mikaRow as HTMLElement).getByText("scene-otr-e1-001")).toBeInTheDocument();

    expect(screen.queryByText("Shot 001 — take 3 (EXR sequence)")).not.toBeInTheDocument();
  });
});

describe("global UX states", () => {
  it("renders EMPTY when the scenario trims lists", async () => {
    setMockScene({ mode: "empty" });
    renderFilm("/film/scenes");

    expect(await screen.findByText("No scenes")).toBeInTheDocument();
  });

  it("renders OFFLINE when the mock host is offline", async () => {
    setMockScene({ mode: "offline" });
    renderFilm("/film/scenes");

    expect((await screen.findAllByText("Host offline")).length).toBeGreaterThan(0);
  });
});
