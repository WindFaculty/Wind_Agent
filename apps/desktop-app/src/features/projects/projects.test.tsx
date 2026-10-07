import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, Outlet, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { resetUiState } from "../../shared/state/uiStore";
import { setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { renderRouter } from "../../test/render";
import { ProjectDetailPage } from "./pages/ProjectDetailPage";
import { ProjectsPage } from "./pages/ProjectsPage";

beforeEach(() => {
  setupMockBackend();
  resetUiState();
});

afterEach(() => {
  teardownMockBackend();
});

function renderProjects(route: string) {
  const router = createMemoryRouter(
    [
      {
        path: "/",
        element: <Outlet />,
        children: [
          { path: "projects", element: <ProjectsPage /> },
          { path: "projects/:outputId", element: <ProjectDetailPage /> },
        ],
      },
    ],
    { initialEntries: [route] },
  );
  return renderRouter(<RouterProvider router={router} />);
}

describe("Projects catalog", () => {
  it("renders READY with the final outputs", async () => {
    renderProjects("/projects");

    const cards = await screen.findAllByTestId("output-card");
    expect(cards).toHaveLength(5);
    expect(screen.getAllByText("Orbital Tide — Episode 1").length).toBeGreaterThan(0);
    expect(screen.getByText("Orbital Tide — Episode 2")).toBeInTheDocument();
    expect(screen.getByText("Ceres Station — Flythrough")).toBeInTheDocument();
    // The exporting output has no size yet; it renders unknown, never 0.
    expect(screen.getAllByText("unknown").length).toBeGreaterThanOrEqual(2);
  });

  it("filters the catalog by status", async () => {
    const user = userEvent.setup();
    renderProjects("/projects");
    await screen.findAllByTestId("output-card");

    await user.selectOptions(screen.getByLabelText("Filter by status"), "failed");

    await waitFor(() => expect(screen.getAllByTestId("output-card")).toHaveLength(1));
    expect(screen.getByText("Ceres Station — Flythrough")).toBeInTheDocument();
    expect(screen.queryByText("Orbital Tide — Episode 2")).toBeNull();
  });

  it("renders metadata and the honest no-render panel when videoUrl is null", async () => {
    renderProjects("/projects/out-otr-e1-v3");

    expect(await screen.findByText("No render available")).toBeInTheDocument();
    expect(screen.getByText("7m")).toBeInTheDocument();
    expect(screen.getByText("1920 × 1080")).toBeInTheDocument();
    expect(screen.getByText("24 fps")).toBeInTheDocument();
    expect(screen.getByText("MP4")).toBeInTheDocument();
    expect(screen.getByText("1.2 GB")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Back to projects/ })).toHaveAttribute("href", "/projects");
    expect(screen.getByRole("link", { name: /Orbital Tide — Episode 1/ })).toHaveAttribute(
      "href",
      "/film?film=film-otr-001",
    );
    expect(
      screen.getByText(String.raw`D:\code_ca_nhan\some-project\output\orbital-tide\episode-1\orbital_tide_e1_v3.mp4`),
    ).toBeInTheDocument();
  });

  it("issues the export mutation and shows the job toast", async () => {
    const user = userEvent.setup();
    renderProjects("/projects/out-otr-e1-v3");
    await screen.findByText("No render available");

    await user.click(screen.getByRole("button", { name: "Export" }));
    const dialog = await screen.findByRole("dialog", { name: "Export output" });
    await user.selectOptions(within(dialog).getByLabelText("Target"), "copy");
    await user.click(within(dialog).getByRole("button", { name: "Export" }));

    expect(await screen.findByText("Export job job-export-1 queued (copy)")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Export output" })).toBeNull());
  });

  it("surfaces the honest transcode refusal instead of a fake job", async () => {
    const user = userEvent.setup();
    renderProjects("/projects/out-otr-e1-v3");
    await screen.findByText("No render available");

    await user.click(screen.getByRole("button", { name: "Export" }));
    const dialog = await screen.findByRole("dialog", { name: "Export output" });
    await user.selectOptions(within(dialog).getByLabelText("Target"), "transcode");
    await user.click(within(dialog).getByRole("button", { name: "Export" }));

    expect(
      await screen.findByText(/Export failed — transcode is not wired yet/),
    ).toBeInTheDocument();
  });

  it("renders an ERROR panel for an unknown output without retry", async () => {
    renderProjects("/projects/out-does-not-exist");

    expect(await screen.findByText("Output not found")).toBeInTheDocument();
    expect(screen.getByText(/output out-does-not-exist not found/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("renders EMPTY when the scenario trims the catalog", async () => {
    setupMockBackend("empty");
    renderProjects("/projects");

    expect(await screen.findByText("No outputs yet")).toBeInTheDocument();
  });

  it("renders the OFFLINE panel when the host is unreachable", async () => {
    setupMockBackend("offline");
    renderProjects("/projects");

    expect(await screen.findByText("Host offline")).toBeInTheDocument();
  });
});
