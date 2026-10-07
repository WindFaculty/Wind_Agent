import { QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { makeTestQueryClient } from "../../test/render";
import { setMockScene, setupMockBackend, teardownMockBackend } from "../../test/mocks";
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

describe("film layout", () => {
  it("renders the tab nav and overview data for film-otr-001", async () => {
    renderFilm("/film/overview");

    expect((await screen.findAllByText("S1E1")).length).toBeGreaterThan(0);
    expect(screen.getByRole("combobox", { name: "Select film" })).toHaveValue("film-otr-001");

    const nav = screen.getByRole("navigation");
    expect(within(nav).getByRole("link", { name: "Overview" })).toBeInTheDocument();
    expect(within(nav).getByRole("link", { name: "Pipeline" })).toBeInTheDocument();
    expect(within(nav).getByRole("link", { name: "Storyboard" })).toBeInTheDocument();
    expect(within(nav).getByRole("link", { name: "Review" })).toBeInTheDocument();
    expect((await screen.findAllByText(/Orbital Tide — Episode 1/)).length).toBeGreaterThan(0);
  });

  it("switching tabs changes the routed content", async () => {
    const user = userEvent.setup();
    renderFilm("/film/overview");

    const nav = await screen.findByRole("navigation");
    await user.click(within(nav).getByRole("link", { name: "Story" }));

    expect(await screen.findByText("Logline")).toBeInTheDocument();
    expect(screen.getByText(/A salvage crew wakes a dormant tide gate/)).toBeInTheDocument();
  });
});

describe("pipeline", () => {
  it("renders stage cards with states, retry count and review", async () => {
    renderFilm("/film/pipeline");

    const story = await screen.findByTestId("stage-card-stage-otr-e1-story");
    expect(within(story).getByText("DONE")).toBeInTheDocument();

    const sceneSetup = screen.getByTestId("stage-card-stage-otr-e1-scene_setup");
    expect(within(sceneSetup).getByText("RUNNING")).toBeInTheDocument();
    expect(within(sceneSetup).getByText("retry ×1")).toBeInTheDocument();
    expect(within(sceneSetup).getByText("revise")).toBeInTheDocument();
    expect(within(sceneSetup).getByText("Assets")).toBeInTheDocument();

    expect(screen.getAllByText("PENDING").length).toBeGreaterThanOrEqual(8);
  });

  it("advance mutates the stage and the list refetches", async () => {
    const user = userEvent.setup();
    renderFilm("/film/pipeline");

    const sceneSetup = await screen.findByTestId("stage-card-stage-otr-e1-scene_setup");
    await user.click(within(sceneSetup).getByRole("button", { name: "Advance" }));

    await waitFor(() => {
      expect(
        within(screen.getByTestId("stage-card-stage-otr-e1-scene_setup")).getByText("REVIEW"),
      ).toBeInTheDocument();
    });
  });

  it("remove asks for confirmation before mutating", async () => {
    const user = userEvent.setup();
    renderFilm("/film/pipeline");

    const final = await screen.findByTestId("stage-card-stage-otr-e1-final");
    await user.click(within(final).getByRole("button", { name: "Remove" }));

    expect(await screen.findByRole("dialog", { name: "Remove stage" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Remove stage" }));

    await waitFor(() => {
      expect(screen.queryByTestId("stage-card-stage-otr-e1-final")).not.toBeInTheDocument();
    });
  });
});

describe("story", () => {
  it("shows beats and saves an edited synopsis", async () => {
    const user = userEvent.setup();
    renderFilm("/film/story");

    expect(await screen.findByText("Cold open — the drift")).toBeInTheDocument();
    expect(screen.getByText(/A routine ice survey turns into a countdown/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Edit" }));
    const synopsis = screen.getByLabelText("Synopsis");
    await user.clear(synopsis);
    await user.type(synopsis, "Rewritten synopsis for the test.");
    await user.click(screen.getByRole("button", { name: "Save story" }));

    expect(await screen.findByText("Rewritten synopsis for the test.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Synopsis")).not.toBeInTheDocument();
  });
});

describe("storyboard", () => {
  it("filters by scene and search, then opens the panel drawer", async () => {
    const user = userEvent.setup();
    renderFilm("/film/storyboard");

    expect(await screen.findByText("Mika alone in the cockpit")).toBeInTheDocument();
    expect(screen.getByText("Walkway in ice fog")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Filter by scene"), "scene-otr-e1-002");
    expect(screen.queryByText("Mika alone in the cockpit")).not.toBeInTheDocument();
    expect(screen.getByText("Walkway in ice fog")).toBeInTheDocument();

    await user.type(screen.getByLabelText("Search panels"), "Okafor");
    expect(screen.getByText("Okafor cuts the tether")).toBeInTheDocument();
    expect(screen.queryByText("Walkway in ice fog")).not.toBeInTheDocument();

    await user.clear(screen.getByLabelText("Search panels"));
    await user.click(screen.getByText("Walkway in ice fog"));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(screen.getByText("shot-otr-e1-004")).toBeInTheDocument();
  });
});

describe("characters", () => {
  it("filters by role and links the character asset", async () => {
    const user = userEvent.setup();
    renderFilm("/film/characters");

    expect(await screen.findByText("Mika Reyes")).toBeInTheDocument();
    expect(screen.getByText("Ensign Juno Park")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Filter by role"), "lead");
    expect(screen.queryByText("Ensign Juno Park")).not.toBeInTheDocument();
    expect(screen.getByText("Mika Reyes")).toBeInTheDocument();
    expect(screen.getByText("Elias Voss")).toBeInTheDocument();

    expect(screen.getByRole("link", { name: /asset-hero-mika/ })).toHaveAttribute(
      "href",
      "/assets/asset-hero-mika",
    );
  });
});

describe("global UX states", () => {
  it("renders EMPTY when the scenario trims lists", async () => {
    setMockScene({ mode: "empty" });
    renderFilm("/film/pipeline");

    expect(await screen.findByText("No pipeline stages")).toBeInTheDocument();
    expect(screen.getByText("No film projects")).toBeInTheDocument();
  });

  it("renders OFFLINE when the mock host is offline", async () => {
    setMockScene({ mode: "offline" });
    renderFilm("/film/overview");

    expect((await screen.findAllByText("Host offline")).length).toBeGreaterThan(0);
  });
});
