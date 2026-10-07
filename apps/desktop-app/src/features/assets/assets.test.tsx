import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, Outlet, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { call } from "../../shared/ipc/client";
import { resetUiState } from "../../shared/state/uiStore";
import type { AssetDetail } from "../../shared/types/assets";
import { setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { renderRouter } from "../../test/render";
import { AssetsPage } from "./pages/AssetsPage";

beforeEach(() => {
  setupMockBackend();
  resetUiState();
});

afterEach(() => {
  teardownMockBackend();
});

/** The app layout provides the Toaster; tests get it from `renderRouter`. */
function renderAssets(route: string) {
  const router = createMemoryRouter(
    [
      {
        path: "/",
        element: <Outlet />,
        children: [
          { path: "assets", element: <AssetsPage /> },
          { path: "assets/:assetId", element: <AssetsPage /> },
        ],
      },
    ],
    { initialEntries: [route] },
  );
  return renderRouter(<RouterProvider router={router} />);
}

describe("Asset Library", () => {
  it("renders READY with the canon assets and honest unknown sizes", async () => {
    renderAssets("/assets");

    const cards = await screen.findAllByTestId("asset-card");
    expect(cards.length).toBeGreaterThanOrEqual(9);
    expect(screen.getByText("Mika (Hero)")).toBeInTheDocument();
    expect(screen.getByText("Obsidian Key")).toBeInTheDocument();
    expect(screen.getByText("Ceres Station — Docking Bay")).toBeInTheDocument();
    expect(screen.getByText("Shot 042 Take 3")).toBeInTheDocument();
    // The scorch material has no reported size; it must read "unknown", not 0.
    expect(screen.getAllByText("unknown").length).toBeGreaterThanOrEqual(1);
  });

  it("narrows the grid with the type filter", async () => {
    const user = userEvent.setup();
    renderAssets("/assets");
    await screen.findAllByTestId("asset-card");

    await user.selectOptions(screen.getByLabelText("Filter by type"), "audio");

    await waitFor(() => expect(screen.getAllByTestId("asset-card")).toHaveLength(2));
    expect(screen.getByText("Orbital Theme — Score Stem")).toBeInTheDocument();
    expect(screen.queryByText("Mika (Hero)")).toBeNull();
  });

  it("shows detail, version history and used-by pins in the inspector", async () => {
    renderAssets("/assets/asset-hero-mika");

    const drawer = await screen.findByRole("dialog", { name: "Asset inspector" });
    expect((await within(drawer).findAllByText("Mika (Hero)")).length).toBeGreaterThan(0);
    expect(within(drawer).getByText("asset-hero-mika")).toBeInTheDocument();

    expect(await within(drawer).findByText("Orbital Tide — Episode 1")).toBeInTheDocument();
    expect(within(drawer).getAllByText("pinned").length).toBeGreaterThanOrEqual(2);

    const table = await within(drawer).findByRole("table");
    expect(within(table).getAllByRole("row")).toHaveLength(5);
    expect(within(table).getByText("v4")).toBeInTheDocument();
  });

  it("updates the name and reflects it after refetch", async () => {
    const user = userEvent.setup();
    renderAssets("/assets/asset-hero-mika");
    await screen.findByRole("dialog", { name: "Asset inspector" });

    await user.click(await screen.findByRole("button", { name: "Edit" }));
    const nameInput = await screen.findByLabelText("Name");
    await user.clear(nameInput);
    await user.type(nameInput, "Mika Rig Redesign");
    const tagsInput = await screen.findByLabelText("Tags");
    await user.clear(tagsInput);
    await user.type(tagsInput, "hero, redesign");
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText("Asset updated")).toBeInTheDocument();
    const detail: AssetDetail = await call("assets_get", { query: { assetId: "asset-hero-mika" } });
    expect(detail.name).toBe("Mika Rig Redesign");
    expect(detail.tags).toEqual(["hero", "redesign"]);

    await user.click(screen.getByRole("button", { name: "Close" }));
    expect(await screen.findByText("Mika Rig Redesign")).toBeInTheDocument();
  });

  it("imports a file and opens the new asset", async () => {
    const user = userEvent.setup();
    renderAssets("/assets");
    await screen.findAllByTestId("asset-card");

    await user.click(screen.getByRole("button", { name: "Import" }));
    const dialog = await screen.findByRole("dialog", { name: "Import asset" });
    await user.type(
      within(dialog).getByLabelText("Source path"),
      String.raw`D:\code_ca_nhan\some-project\assets\characters\mika\mika_rig_v2.fbx`,
    );
    await user.click(within(dialog).getByRole("button", { name: "Import" }));

    const drawer = await screen.findByRole("dialog", { name: "Asset inspector" });
    expect((await within(drawer).findAllByText("mika_rig_v2")).length).toBeGreaterThan(0);
    await waitFor(() => expect(screen.getAllByTestId("asset-card")).toHaveLength(16));
  });

  it("deletes an asset after confirmation", async () => {
    const user = userEvent.setup();
    renderAssets("/assets/asset-prop-obsidian-key");

    const drawer = await screen.findByRole("dialog", { name: "Asset inspector" });
    await user.click(await within(drawer).findByRole("button", { name: "Delete asset" }));

    const confirm = await screen.findByRole("dialog", { name: "Delete asset" });
    await user.click(within(confirm).getByRole("button", { name: "Delete" }));

    expect(await screen.findByText(/deleted/)).toBeInTheDocument();
    await waitFor(() => expect(screen.getAllByTestId("asset-card")).toHaveLength(14));
    expect(screen.queryByRole("dialog", { name: "Asset inspector" })).toBeNull();
  });

  it("renders EMPTY when the scenario trims the library", async () => {
    setupMockBackend("empty");
    renderAssets("/assets");

    expect(await screen.findByText("No assets yet")).toBeInTheDocument();
  });

  it("renders the OFFLINE panel when the host is unreachable", async () => {
    setupMockBackend("offline");
    renderAssets("/assets");

    expect(await screen.findByText("Host offline")).toBeInTheDocument();
  });
});
