import { cleanup, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setMockScene, setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { renderWithProviders } from "../../test/render";
import { registerRouterProviderTestMocks } from "./mocks/test-only";
import { HealthPage } from "./pages/HealthPage";
import { ProviderDetailPage } from "./pages/ProviderDetailPage";
import { ProvidersPage } from "./pages/ProvidersPage";
import { RequestsPage } from "./pages/RequestsPage";
import { RouterDashboardPage } from "./pages/RouterDashboardPage";
import { UsagePage } from "./pages/UsagePage";

beforeEach(() => {
  setupMockBackend();
  // Branch 06's provider commands are real now; the harness registers their
  // fixtures explicitly instead of via app/bootstrap/mocks.ts.
  registerRouterProviderTestMocks();
});

afterEach(() => {
  teardownMockBackend();
});

describe("router dashboard", () => {
  it("renders metric tiles and charts, and null metrics read unknown, never 0", async () => {
    renderWithProviders(<RouterDashboardPage />);

    expect(await screen.findByText("Requests over time")).toBeInTheDocument();
    expect(screen.getByText("Rate-limit Count")).toBeInTheDocument();
    expect(screen.getByText("Latency P95")).toBeInTheDocument();
    expect(screen.getByText("Provider traffic")).toBeInTheDocument();
    expect(screen.getByText("Model traffic")).toBeInTheDocument();

    const cacheTile = screen.getByText("Cache Tokens").closest(".relative") as HTMLElement;
    expect(cacheTile).not.toBeNull();
    expect(within(cacheTile).getByText("unknown")).toBeInTheDocument();
    expect(within(cacheTile).queryByText("0")).toBeNull();

    const throughputTile = screen.getByText("Tokens/sec").closest(".relative") as HTMLElement;
    expect(within(throughputTile).getByText("unknown")).toBeInTheDocument();
  });
});

describe("router providers", () => {
  it("lists providers and adds a new one through the modal", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <Routes>
        <Route path="/router/providers" element={<ProvidersPage />} />
      </Routes>,
      { route: "/router/providers" },
    );

    expect(await screen.findByText("OpenRouter")).toBeInTheDocument();
    expect(screen.getByText("Anthropic")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add provider" }));
    await user.type(screen.getByLabelText("Label"), "Acme Cloud");
    await user.selectOptions(screen.getByLabelText("Kind"), "custom");
    await user.type(screen.getByLabelText("Endpoint"), "https://api.acme.example/v1");
    await user.click(screen.getByRole("button", { name: "Save provider" }));

    expect(await screen.findByText("Acme Cloud")).toBeInTheDocument();
  });
});

describe("router provider detail", () => {
  it("renders models and credentials tabs; a saved secret is never rendered back", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <Routes>
        <Route path="/router/providers/:providerId" element={<ProviderDetailPage />} />
      </Routes>,
      { route: "/router/providers/openrouter" },
    );

    expect(await screen.findByText("anthropic/claude-sonnet-4.5")).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /Credentials/ }));
    expect(await screen.findByText("cred-or-main")).toBeInTheDocument();
    expect(screen.getByText("rate limited")).toBeInTheDocument();
    expect(screen.getByText("fp_9c41d2e8")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add credential" }));
    await user.type(screen.getByLabelText("Alias"), "cred-new");
    const secret = "sk-super-secret-123";
    await user.type(screen.getByLabelText("Secret"), secret);
    await user.click(screen.getByRole("button", { name: "Save credential" }));

    expect(await screen.findByText("cred-new")).toBeInTheDocument();
    expect(screen.queryByText(secret)).toBeNull();
    expect(screen.queryByDisplayValue(secret)).toBeNull();
  });

  it("shows the missing-credential state for anthropic", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <Routes>
        <Route path="/router/providers/:providerId" element={<ProviderDetailPage />} />
      </Routes>,
      { route: "/router/providers/anthropic" },
    );

    await screen.findByText("claude-sonnet-4.5");
    await user.click(screen.getByRole("tab", { name: /Credentials/ }));
    expect(await screen.findByText("No credential configured")).toBeInTheDocument();
  });
});

describe("router requests", () => {
  it("filters the trace table and shows the attempts chain in the drawer", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <Routes>
        <Route path="/router/requests" element={<RequestsPage />} />
      </Routes>,
      { route: "/router/requests" },
    );

    expect(await screen.findByText("req-0001")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Result"), "error");
    await waitFor(() => expect(screen.queryByText("req-0001")).toBeNull());
    expect(screen.getAllByText("error").length).toBeGreaterThan(0);

    await user.selectOptions(screen.getByLabelText("Result"), "");
    await user.click(await screen.findByText("req-0001"));

    expect(await screen.findByText("Attempts (3)")).toBeInTheDocument();
    expect(screen.getByText("NO_CREDENTIAL")).toBeInTheDocument();
    expect(screen.getByText("RATE_LIMITED")).toBeInTheDocument();
    expect(screen.getByText("fallback chain")).toBeInTheDocument();
    expect(screen.getByText(/POST \/v1\/chat\/completions/)).toBeInTheDocument();
  });
});

describe("router health", () => {
  it("shows the degraded provider fixture with its message", async () => {
    renderWithProviders(<HealthPage />);

    expect(await screen.findByText("anthropic")).toBeInTheDocument();
    expect(screen.getByText(/No healthy credential/)).toBeInTheDocument();
    expect(screen.getByText(/need attention/)).toBeInTheDocument();
  });

  it("renders the host-offline panel in the offline scenario", async () => {
    setMockScene({ mode: "offline" });
    renderWithProviders(<HealthPage />);
    expect(await screen.findByText("Host offline")).toBeInTheDocument();
  });

  it("renders the degraded panel in the degraded scenario", async () => {
    setMockScene({ mode: "degraded" });
    renderWithProviders(<HealthPage />);
    expect(await screen.findByText("Degraded")).toBeInTheDocument();
  });
});

describe("router usage", () => {
  it("renders totals and provider/model breakdowns", async () => {
    renderWithProviders(<UsagePage />);

    expect(await screen.findByText("Total Tokens")).toBeInTheDocument();
    expect(screen.getByText("By provider")).toBeInTheDocument();
    expect(screen.getByText("By model")).toBeInTheDocument();
    expect(await screen.findByText("anthropic/claude-sonnet-4.5")).toBeInTheDocument();
  });
});

describe("router empty scenario", () => {
  it("renders an explicit empty state on every page", async () => {
    setupMockBackend("empty");

    renderWithProviders(<RouterDashboardPage />);
    expect(await screen.findByText("No router traffic")).toBeInTheDocument();
    cleanup();

    renderWithProviders(
      <Routes>
        <Route path="/router/providers" element={<ProvidersPage />} />
      </Routes>,
      { route: "/router/providers" },
    );
    expect(await screen.findByText("No providers configured")).toBeInTheDocument();
    cleanup();

    renderWithProviders(
      <Routes>
        <Route path="/router/requests" element={<RequestsPage />} />
      </Routes>,
      { route: "/router/requests" },
    );
    expect(await screen.findByText("No requests match")).toBeInTheDocument();
    cleanup();

    renderWithProviders(<HealthPage />);
    expect(await screen.findByText("No provider health entries")).toBeInTheDocument();
  });
});
