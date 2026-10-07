import { cleanup, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { emitMockEvent, registerMockHandler } from "../../shared/ipc/mock";
import { setMockScene, setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { renderWithProviders } from "../../test/render";
import { decisionFixtures, registerDecisionTestMocks } from "./mocks/test-only";
import { BenchmarksPage } from "./pages/BenchmarksPage";
import { DecisionLayout } from "./pages/DecisionLayout";
import { DecisionLogsPage } from "./pages/DecisionLogsPage";
import { DecisionOverviewPage } from "./pages/DecisionOverviewPage";
import { DecisionsPage } from "./pages/DecisionsPage";
import { PerformancePage } from "./pages/PerformancePage";
import { RuntimePage } from "./pages/RuntimePage";

beforeEach(() => {
  setupMockBackend();
  // The decision handlers are test-only now (the commands are real in the
  // app), so the feature suite registers them explicitly; the call is
  // idempotent with the harness registration.
  registerDecisionTestMocks();
});

afterEach(() => {
  teardownMockBackend();
});

describe("decision layout", () => {
  it("renders the model header (name, quantization, status, runtime)", async () => {
    renderWithProviders(
      <Routes>
        <Route path="/local-decision" element={<DecisionLayout />}>
          <Route path="overview" element={<div>overview body</div>} />
        </Route>
      </Routes>,
      { route: "/local-decision/overview" },
    );

    expect(await screen.findByText("Deem-9B-v1")).toBeInTheDocument();
    expect(screen.getByText("Q4_K_M")).toBeInTheDocument();
    expect(screen.getByText("ready")).toBeInTheDocument();
    expect(screen.getByText("llama.cpp (candidate)")).toBeInTheDocument();
    expect(screen.getByText("overview body")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Benchmarks" })).toBeInTheDocument();
  });
});

describe("decision overview", () => {
  it("renders metric cards, the decisions chart and the recent preview when configured", async () => {
    renderWithProviders(<DecisionOverviewPage />);

    expect(await screen.findByText("Requests")).toBeInTheDocument();
    expect(await screen.findByText("Decision latency")).toBeInTheDocument();
    expect(screen.getByText("Success rate")).toBeInTheDocument();
    expect(screen.getByText("Fallback rate")).toBeInTheDocument();
    expect(await screen.findByText("Decisions over time")).toBeInTheDocument();
    expect(screen.getByText("Recent decisions")).toBeInTheDocument();
  });

  it("renders the explicit not-configured panel when status says so", async () => {
    registerMockHandler("decision_status_get", async () => ({
      ...decisionFixtures.status,
      configured: false,
      modelName: null,
      quantization: null,
      runtime: null,
      state: "not_configured",
      contextWindow: null,
      vramMb: null,
      runtimeAvailable: false,
      reason: "no runtime has been selected",
    }));

    renderWithProviders(<DecisionOverviewPage />);

    expect(await screen.findByText("Local model not configured")).toBeInTheDocument();
    expect(screen.getByText("No runtime has been selected.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Runtime tab/ })).toBeInTheDocument();
  });

  it("renders unknown, never 0, when metric telemetry is missing", async () => {
    registerMockHandler("decision_metrics_get", async () => ({
      requests: null,
      decisionLatencyP50Ms: null,
      decisionLatencyP95Ms: null,
      decodeTps: null,
      prefillTps: null,
      contextUsedPct: null,
      vramUsedMb: null,
      successRate: null,
      fallbackRate: null,
    }));

    renderWithProviders(<PerformancePage />);

    const tile = (await screen.findByText("Latency P50")).closest(".relative") as HTMLElement;
    expect(tile).not.toBeNull();
    expect(within(tile).getByText("unknown")).toBeInTheDocument();
    expect(within(tile).queryByText("0")).toBeNull();
  });
});

describe("decision records", () => {
  it("filters by kind, toggles fallback-only and opens the trace drawer", async () => {
    const user = userEvent.setup();
    renderWithProviders(<DecisionsPage />);

    expect((await screen.findAllByText(/inspect the current scene/)).length).toBeGreaterThan(0);

    await user.selectOptions(screen.getByLabelText("Kind"), "classification");
    await waitFor(() => expect(screen.queryByText(/inspect the current scene/)).toBeNull());
    expect((await screen.findAllByText(/render shot 042 take 3 with the glass HUD/)).length).toBeGreaterThan(0);

    await user.selectOptions(screen.getByLabelText("Kind"), "");
    await waitFor(() => expect(screen.getAllByText(/inspect the current scene/).length).toBeGreaterThan(0));

    const previews = await screen.findAllByText(/inspect the current scene/);
    await user.click(previews[0] as HTMLElement);

    const dialog = await screen.findByRole("dialog", { name: /Decision dec-0001/ });
    expect(within(dialog).getByText(/storyboard\/ep1\.md/)).toBeInTheDocument();
    expect(within(dialog).getByText("Fallback reason")).toBeInTheDocument();
    expect(within(dialog).getByText("24 ms")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Decision dec-0001/ })).toBeNull());
  });

  it("filters to fallback records only", async () => {
    const user = userEvent.setup();
    renderWithProviders(<DecisionsPage />);

    expect((await screen.findAllByText(/inspect the current scene/)).length).toBeGreaterThan(0);
    await user.click(screen.getByRole("switch", { name: "Fallback only" }));

    await waitFor(() => expect(screen.queryByText(/inspect the current scene/)).toBeNull());
    expect((await screen.findAllByText(/hull panel texture/)).length).toBeGreaterThan(0);
    expect(screen.getAllByText("fallback").length).toBeGreaterThan(0);
  });
});

describe("decision logs", () => {
  it("appends synthetic log lines from decision.* events", async () => {
    renderWithProviders(<DecisionLogsPage />);
    expect((await screen.findAllByText(/runtime initialized/)).length).toBeGreaterThan(0);

    emitMockEvent("decision.result", {
      record: {
        id: "dec-live-test",
        at: Date.now(),
        kind: "tool_selection",
        input: "{}",
        output: "{}",
        confidence: 0.9,
        latencyMs: 41,
        fallback: false,
        fallbackReason: null,
        result: "accepted",
      },
    });

    expect(
      await screen.findByText(/decision accepted: tool_selection \(dec-live-test\) in 41 ms/),
    ).toBeInTheDocument();
  });

  it("filters by level", async () => {
    const user = userEvent.setup();
    renderWithProviders(<DecisionLogsPage />);
    expect((await screen.findAllByText(/runtime initialized/)).length).toBeGreaterThan(0);

    await user.selectOptions(screen.getByLabelText("Level"), "error");
    expect((await screen.findAllByText(/tool_selection rejected: output failed schema validation/)).length).toBeGreaterThan(0);
    expect(screen.queryByText(/runtime initialized/)).toBeNull();
  });
});

describe("decision runtime", () => {
  it("unloads and loads the model through the modals", async () => {
    const user = userEvent.setup();
    renderWithProviders(<RuntimePage />);

    expect(await screen.findByText("ready")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Unload model" }));
    const unloadDialog = await screen.findByRole("dialog", { name: "Unload model" });
    await user.click(within(unloadDialog).getByRole("button", { name: "Confirm unload" }));
    expect(await screen.findByText("unloaded")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Load model" }));
    const loadDialog = await screen.findByRole("dialog", { name: "Load model" });
    await user.click(within(loadDialog).getByRole("button", { name: "Start load" }));

    expect(await screen.findByText("loading", {}, { timeout: 3000 })).toBeInTheDocument();
    expect(await screen.findByText("ready", {}, { timeout: 5000 })).toBeInTheDocument();
    expect(screen.getByText(/Runtime not locked/)).toBeInTheDocument();
  });
});

describe("decision benchmarks", () => {
  it("renders the comparison charts and the read-only table", async () => {
    renderWithProviders(<BenchmarksPage />);

    expect(await screen.findByText("Decode throughput (tok/s)")).toBeInTheDocument();
    expect(screen.getByText("Decision latency P50 (ms)")).toBeInTheDocument();
    expect(screen.getAllByText("llama.cpp").length).toBeGreaterThan(0);
    expect(screen.getByText("custom Rust/CUDA prototype")).toBeInTheDocument();
    expect(screen.getByText("Deem-9B-v1 (Q5_K_M)")).toBeInTheDocument();
  });
});

describe("decision performance", () => {
  it("renders tiles, resource gauges and derived trends", async () => {
    renderWithProviders(<PerformancePage />);

    expect(await screen.findByText("Latency P50")).toBeInTheDocument();
    expect(screen.getByText("Latency P95")).toBeInTheDocument();
    expect(screen.getByText("Context usage")).toBeInTheDocument();
    expect(screen.getByText("VRAM usage")).toBeInTheDocument();
    expect(await screen.findByText("Decision latency over time")).toBeInTheDocument();
    expect(screen.getByText("Fallback rate trend")).toBeInTheDocument();
  });
});

describe("decision scenarios", () => {
  it("renders explicit empty states in the empty scenario", async () => {
    setupMockBackend("empty");

    renderWithProviders(<DecisionsPage />);
    expect(await screen.findByText("No decisions match")).toBeInTheDocument();
    cleanup();

    renderWithProviders(<DecisionLogsPage />);
    expect(await screen.findByText("No log entries")).toBeInTheDocument();
    cleanup();

    renderWithProviders(<BenchmarksPage />);
    expect(await screen.findByText("No benchmark runs")).toBeInTheDocument();
  });

  it("renders the host-offline panel in the offline scenario", async () => {
    setMockScene({ mode: "offline" });

    renderWithProviders(<DecisionsPage />);
    expect(await screen.findByText("Host offline")).toBeInTheDocument();
    cleanup();

    renderWithProviders(<DecisionLogsPage />);
    expect(await screen.findByText("Host offline")).toBeInTheDocument();
  });
});
