import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { renderRouter } from "../../test/render";
import { setupMockBackend, teardownMockBackend } from "../../test/mocks";
import { registerAgentTestMocks } from "./mocks/test-only";
import { AgentWorkspacePage } from "./pages/AgentWorkspacePage";

beforeEach(() => {
  setupMockBackend();
  // The agent commands are wired to the host; the canon fixtures this suite
  // asserts on are test-only and must be registered explicitly.
  registerAgentTestMocks();
});

afterEach(() => {
  teardownMockBackend();
});

/** The page reads `:sessionId` via `useParams`, so it needs a matched route. */
function renderAgent(route: string) {
  const router = createMemoryRouter(
    [
      { path: "/agent", element: <AgentWorkspacePage /> },
      { path: "/agent/:sessionId", element: <AgentWorkspacePage /> },
    ],
    { initialEntries: [route] },
  );
  return renderRouter(<RouterProvider router={router} />);
}

function setupUser() {
  return userEvent.setup();
}

describe("Agent workspace", () => {
  it("renders READY with the session list and chat content", async () => {
    renderAgent("/agent/sess-a1b2c3");

    expect(await screen.findAllByText("Film pipeline: Episode 1")).not.toHaveLength(0);
    expect(await screen.findByText(/Starting with a project scan/)).toBeInTheDocument();
    expect(screen.getByText("Router config audit")).toBeInTheDocument();
    expect(screen.getByText("Asset import batch")).toBeInTheDocument();
    expect(await screen.findByRole("tab", { name: /Todo/ })).toBeInTheDocument();
  });

  it("renders EMPTY when the scenario trims the session list", async () => {
    setupMockBackend("empty");
    renderAgent("/agent");

    expect(await screen.findByText("No sessions yet.")).toBeInTheDocument();
  });

  it("renders the OFFLINE panel when the host is unreachable", async () => {
    setupMockBackend("offline");
    renderAgent("/agent/sess-a1b2c3");

    expect((await screen.findAllByText("Host offline")).length).toBeGreaterThan(0);
  });

  it("opens the sub-agent drawer with its detail", async () => {
    const user = setupUser();
    renderAgent("/agent/sess-a1b2c3");

    const tree = await screen.findByRole("tree");
    await user.click(within(tree).getByText("Storyboard Agent"));

    const drawer = await screen.findByRole("dialog", { name: "Storyboard Agent" });
    expect(
      (await within(drawer).findAllByText("Storyboard the Episode 1 beats and mark visual continuity risks")).length,
    ).toBeGreaterThan(0);
    expect(within(drawer).getAllByText("grep_text").length).toBeGreaterThan(0);
  });

  it("sends a message and streams the assistant reply", async () => {
    const user = setupUser();
    renderAgent("/agent/sess-a1b2c3");

    const composer = await screen.findByLabelText("Message the agent");
    await user.type(composer, "Check the audio stem again");
    await user.click(screen.getByRole("button", { name: /Send/ }));

    expect(await screen.findByText("Check the audio stem again")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByText(/I re-read the render graph/)).toBeInTheDocument(), {
      timeout: 10_000,
    });
  }, 15_000);

  it("creates a session and navigates to it", async () => {
    const user = setupUser();
    renderAgent("/agent");
    await screen.findByText("Router config audit");

    await user.click(screen.getByRole("button", { name: "New" }));

    expect(await screen.findByTestId("session-metrics")).toBeInTheDocument();
    expect((await screen.findAllByText("New session")).length).toBeGreaterThan(0);
  });

  it("renders unknown telemetry as unknown, never 0", async () => {
    renderAgent("/agent/sess-d4e5f6");

    const metrics = await screen.findByTestId("session-metrics");
    expect(within(metrics).getAllByText("unknown").length).toBeGreaterThanOrEqual(4);
    expect(within(metrics).queryByText("0")).toBeNull();
  });

  it("approves a pending approval and drops it from the queue", async () => {
    const user = setupUser();
    renderAgent("/agent/sess-a1b2c3");

    expect(await screen.findByText("apr_mock_1")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Approve" }));

    await waitFor(() => expect(screen.queryByText("apr_mock_1")).toBeNull());
    expect(screen.queryByText(/1 approval pending/)).toBeNull();
  });

  it("switches the bottom panel content by tab", async () => {
    const user = setupUser();
    renderAgent("/agent/sess-a1b2c3");
    await screen.findAllByText("Film pipeline: Episode 1");

    await user.click(screen.getByRole("tab", { name: /Logs/ }));
    expect(await screen.findByText("storyboard queued for scene 14")).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /Usage/ }));
    expect(await screen.findByText("By model")).toBeInTheDocument();
  });
});
