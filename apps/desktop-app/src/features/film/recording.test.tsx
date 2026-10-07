import { QueryClientProvider } from "@tanstack/react-query";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { registerMockHandler } from "../../shared/ipc/mock";
import { makeTestQueryClient } from "../../test/render";
import { setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { CAPTURE_UNAVAILABLE } from "./mocks/recording";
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

describe("record take", () => {
  it("records, stops, exports and attaches the segment to the shooting stage", async () => {
    const user = userEvent.setup();
    renderFilm("/film/shooting");

    const select = await screen.findByLabelText("Take shot");
    const record = screen.getByRole("button", { name: "Record take" });
    expect(record).toBeDisabled();
    await user.selectOptions(select, "shot-otr-e1-001");
    expect(record).toBeEnabled();

    await user.click(record);
    expect(await screen.findByRole("button", { name: "Stop take" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Stop take" }));
    expect(await screen.findByText(/attached 1 artifact segment/)).toBeInTheDocument();
    expect(screen.getByText("seg-000001")).toBeInTheDocument();
    expect(screen.getByText("finalized")).toBeInTheDocument();
  });

  it("states CAPTURE UNAVAILABLE with the plugin reason and keeps the control disabled", async () => {
    registerMockHandler("integration_status", async () => CAPTURE_UNAVAILABLE);
    renderFilm("/film/shooting");

    expect(await screen.findByText("CAPTURE UNAVAILABLE")).toBeInTheDocument();
    // The reason appears in the panel and in the disabled control's tooltip.
    expect(screen.getAllByText(/wind-capture-plugin\.exe\.sha256 sidecar/).length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Record take" })).toBeDisabled();
  });

  it("surfaces a refused start instead of pretending a take was recorded", async () => {
    const user = userEvent.setup();
    registerMockHandler("recording_start", async () => {
      throw new Error("plugin refused to start");
    });
    renderFilm("/film/shooting");

    const select = await screen.findByLabelText("Take shot");
    await user.selectOptions(select, "shot-otr-e1-001");
    await user.click(screen.getByRole("button", { name: "Record take" }));

    expect(await screen.findByText(/plugin refused to start/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Record take" })).toBeInTheDocument();
  });
});
