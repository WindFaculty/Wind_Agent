/**
 * The Recording tab, tested against the real `<App />` for the reason
 * `RouterPanel.test.tsx` gives: the shell owns the launch reads and the error
 * banner, so a panel-only harness starts with a null context and every
 * "the host said so" assertion would pass for the wrong reason.
 *
 * The invariants here are honesty ones, and they are the reason this tab
 * exists. The `capture.*` control path is real (`control/handler.rs:243` ->
 * `composition/integrations.rs:380`, plugin tools at `wind-capture/src/adapter.rs:23-30`),
 * but this app registers no command that reaches it, so the panel dispatches
 * nothing. These tests pin that: a capability that is unreadable is not an
 * absent one, an absent one is not an empty operation list, and a region is
 * never offered as a control the wire cannot express.
 */
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "../App";
import type { AppStatus, HostStatus, IntegrationStatus, OnboardingSnapshot } from "../bindings";

const invoke = vi.fn();

function installBridge(value: unknown) {
  Object.defineProperty(window, "__TAURI__", {
    value,
    configurable: true,
    writable: true,
  });
}

function byId(id: string): HTMLElement {
  const node = document.getElementById(id);
  if (!node) throw new Error(`#${id} is not in the document`);
  return node;
}

const HOST: HostStatus = {
  reachable: true,
  pid: 41200,
  generation: 2,
  protocol_version: 2,
  schema_version: 5,
  emergency_stopped: false,
  degraded: false,
  degraded_reason: null,
  spawned_by_app: true,
  note: "host is up",
};

const STATUS: AppStatus = {
  channel: "stable",
  badge: "ready",
  version: "0.1.0",
  build_digest: "abc123",
  pipe: "wind-stable",
  data_dir: "C:/appdata",
  workspace_root: "D:/workspace",
  budget_usd: 20,
  model: "test-model",
  recording_profile: "1080p60",
  config_revision: "rev-1",
};

const ONBOARDING: OnboardingSnapshot = {
  ready: true,
  state: "READY",
  workspace_root: "D:/workspace",
  workspace_valid: true,
  budget_usd: 20,
  model: "test-model",
  recording_profile: "1080p60",
  dependencies: { statuses: [] },
  credential: { provider: "openrouter", present: true, backend: "keyring", note: "ok" },
  host: HOST,
  note: "ready",
};

/**
 * The plugin running: the state the adapter itself hands over
 * (`IntegrationHandshake`, `wind-capture/src/adapter.rs:152-164`) projected by
 * `core/onboarding.rs:278-300`. `health: "Healthy"` is the wire spelling --
 * serde emits the variant name, which is why it is capitalised here and why
 * `as_str()`'s lowercase form would not match.
 */
const CAPTURE_READY: IntegrationStatus = {
  integration_id: "capture",
  capability: "capture",
  version: "1.0.0",
  health: "Healthy",
  supported_operations: [
    "capture.start",
    "capture.pause",
    "capture.resume",
    "capture.stop",
    "capture.status",
    "capture.marker",
  ],
  permissions: [],
  degraded_reason: null,
};

/**
 * The state this repo is actually in: `config/integrations.toml:34-39` pins no
 * sha256, so `prepare_plugin` fails closed and the capability reads UNAVAILABLE
 * with the failure as its reason (`composition/integrations.rs:255,313-326`).
 */
const CAPTURE_UNAVAILABLE: IntegrationStatus = {
  integration_id: "capture",
  capability: "capture",
  version: "unknown",
  health: "Unavailable",
  // An UNAVAILABLE capability is constructed with an empty tool list, so this
  // is the producer's own value and not a fixture invention.
  supported_operations: [],
  permissions: [],
  degraded_reason: "plugin capture has no sha256 pin or wind-capture-plugin.exe.sha256 sidecar",
};

const RESPONSES: Record<string, unknown> = {
  app_status: STATUS,
  onboarding: ONBOARDING,
  list_tasks: [],
  integration_status: { available: true, note: "", integrations: [CAPTURE_READY] },
  set_recording_profile: { recording_profile: "720p30" },
};

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => structuredClone(RESPONSES[command] ?? {}));
  installBridge({ core: { invoke } });
  window.localStorage.clear();
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function callsOf(command: string): unknown[][] {
  return invoke.mock.calls.filter((call) => call[0] === command);
}

/** Swaps only `integration_status`, leaving every other fixture alone. */
function withCaptureStatus(integrations: unknown) {
  invoke.mockImplementation(async (command: string) =>
    command === "integration_status"
      ? structuredClone(integrations)
      : structuredClone(RESPONSES[command] ?? {}),
  );
}

async function openRecordingTab() {
  const user = userEvent.setup();
  render(<App />);
  await user.click(screen.getByRole("button", { name: "Recording" }));
  await screen.findByRole("heading", { name: "Recording" });
  return user;
}

/**
 * The heading is there before the capability read lands, so anything asserted
 * from the fetched view has to wait for the loading line to clear. The error
 * test deliberately does not use this: there the read never resolves, which is
 * exactly what it asserts.
 */
async function openRecordingTabLoaded() {
  const user = await openRecordingTab();
  await waitFor(() => expect(document.getElementById("recording-loading")).toBeNull());
  return user;
}

// ---------------------------------------------------------------------------
// A. The capability the host reported
// ---------------------------------------------------------------------------

// Breaks if the panel stops reading `integration_status`, or reads a field it
// does not own: every value on this card must be the host's, verbatim.
test("it renders the capture capability and the operations the host published", async () => {
  await openRecordingTabLoaded();

  const card = byId("recording-capability");
  expect(within(card).getByText("integration id")).toBeInTheDocument();
  expect(within(card).getByText("capability")).toBeInTheDocument();
  // Two, not one: `config/integrations.toml:19,23` declares the integration id
  // and the capability as the same token, and both rows report the host's.
  expect(within(card).getAllByText("capture")).toHaveLength(2);
  expect(within(card).getByText("1.0.0")).toBeInTheDocument();
  // A healthy capability reports no reason, and an unreported value is
  // "unknown" rather than a blank or a fabricated dash.
  expect(within(card).getByText("unknown")).toBeInTheDocument();
  // The health is the badge in the card head, not a second row repeating it.
  expect(screen.getByText("Healthy")).toBeInTheDocument();
  expect(within(card).queryByText("Healthy")).toBeNull();

  const operations = byId("recording-operations");
  expect(operations.querySelectorAll("li")).toHaveLength(6);
  for (const name of CAPTURE_READY.supported_operations) {
    expect(within(operations).getByText(name)).toBeInTheDocument();
  }
});

// Breaks if the panel hard-codes the six tool names and renders them whether or
// not the host published them: the list on the capability card is the host's
// report, never the adapter's declaration.
test("it shows only the operations the host published, not the six the adapter declares", async () => {
  withCaptureStatus({ available: true, note: "", integrations: [CAPTURE_UNAVAILABLE] });
  await openRecordingTabLoaded();

  expect(document.getElementById("recording-operations")).toBeNull();
  expect(byId("recording-no-tools")).toHaveTextContent(
    CAPTURE_UNAVAILABLE.degraded_reason as string,
  );
  // The adapter's declaration is still on screen, in its own clearly-labelled
  // place, so the two lists are never confused for each other.
  expect(byId("recording-declared").querySelectorAll("li")).toHaveLength(6);
});

// Breaks if the failure loses its reason: an operator cannot act on "the plugin
// is unavailable", only on which pin is missing.
test("it shows the host's own reason for an unavailable capability", async () => {
  withCaptureStatus({ available: true, note: "", integrations: [CAPTURE_UNAVAILABLE] });
  await openRecordingTabLoaded();

  expect(screen.getByText("Unavailable")).toBeInTheDocument();
  expect(
    within(byId("recording-capability")).getByText(CAPTURE_UNAVAILABLE.degraded_reason as string),
  ).toBeInTheDocument();
});

// Breaks if an unread capability list renders as an empty one: "the host could
// not be reached" and "this host has no capture" are different facts, and only
// the first one is true here.
test("it says the capability state is unknown when the view could not be read", async () => {
  withCaptureStatus({ available: false, note: "host client is not connected", integrations: [] });
  await openRecordingTabLoaded();

  expect(byId("recording-unread")).toHaveTextContent("host client is not connected");
  expect(byId("recording-unread")).toHaveTextContent("unknown, not absent");
  // Not the empty-operation line, and not the absent-capability line.
  expect(document.getElementById("recording-no-tools")).toBeNull();
  expect(document.getElementById("recording-absent")).toBeNull();
});

// Breaks if "configured no capture capability" is rendered as if it were the
// same fact as an empty tool list: the gate routes a tool by its capability
// prefix, so an unconfigured capability can never be dispatched.
test("it says the host configured no capture capability rather than showing nothing", async () => {
  withCaptureStatus({ available: true, note: "", integrations: [] });
  await openRecordingTabLoaded();

  expect(byId("recording-absent")).toHaveTextContent('no "capture" capability');
  expect(document.getElementById("recording-capability")).toBeNull();
});

// ---------------------------------------------------------------------------
// B. Targets
// ---------------------------------------------------------------------------

// Breaks if the target list ever becomes a picker: `capture.start` carries no
// rectangle argument and `CaptureTarget` is id/kind/title only
// (`wind-capture/src/adapter.rs:54-67`, `control/recording.rs:90-94`), so a
// region control could only mean something other than what it says.
test("it offers no target control and names each kind's real gap", async () => {
  await openRecordingTab();

  const targets = byId("recording-targets");
  for (const kind of ["monitor", "window", "region"]) {
    expect(within(targets).getByText(kind)).toBeInTheDocument();
  }
  // A window needs a handle the wire cannot carry.
  expect(targets).toHaveTextContent("HWND");
  // A region is a crop in the captured item's own coordinates, and there is no
  // rectangle argument to put one in.
  expect(targets).toHaveTextContent("own coordinates");
  expect(targets).toHaveTextContent("No region control is offered");

  expect(targets.querySelector("input")).toBeNull();
  expect(targets.querySelector("select")).toBeNull();
  expect(targets.querySelector("button")).toBeNull();
});

// ---------------------------------------------------------------------------
// C. The one real control
// ---------------------------------------------------------------------------

// Breaks if the save sends a value the core will refuse, drops the argument, or
// renames the key: `AppCore::set_recording_profile` matches on the exact
// `RecordingProfileChoice::as_str` value and writes nothing on a mismatch.
test("it writes the chosen quality profile through set_recording_profile", async () => {
  const user = await openRecordingTab();

  await user.selectOptions(screen.getByLabelText("Profile"), "720p30");
  await user.click(byId("recording-profile-save"));

  await waitFor(() =>
    expect(callsOf("set_recording_profile")).toEqual([
      ["set_recording_profile", { profile: "720p30" }],
    ]),
  );
  // The host's answer, not the local draft, is what the field then shows -- and
  // the persist gets its own confirmation, because the select holds the draft
  // too and so cannot distinguish "saved" from "typed".
  await waitFor(() => expect(byId("recording-profile-saved")).toHaveTextContent("720p30"));
  expect(screen.getByLabelText("Profile")).toHaveValue("720p30");
});

// Breaks if the panel implies the saved shell profile reaches the capture
// plugin: it is a different enum (`efficient` / `balanced` / `quality`,
// `wind-capture/src/adapter.rs:60`) that nothing on this path forwards to.
test("it says the saved profile is a shell setting the capture plugin never receives", async () => {
  await openRecordingTab();

  expect(byId("recording-profile-note")).toHaveTextContent("efficient / balanced / quality");
  expect(byId("recording-profile-note")).toHaveTextContent("no command on this path forwards");
});

// ---------------------------------------------------------------------------
// D. The gap, and the error path
// ---------------------------------------------------------------------------

// Breaks if the tab grows a Start button: nothing on this shell can dispatch
// one, and a control that silently does nothing is the exact lie this panel
// exists to avoid.
test("it never dispatches a capture operation and says why", async () => {
  await openRecordingTab();

  expect(screen.queryByRole("button", { name: "Start" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Pause" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Resume" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Stop" })).not.toBeInTheDocument();
  expect(byId("recording-gap")).toHaveTextContent("integration_dispatch");
  // A status read publishes four numbers and nothing else, so the tab names
  // them rather than rendering empty audio-route and target lists.
  expect(byId("recording-gap").parentElement).toHaveTextContent(
    "no audio route, no target list and no output directory",
  );

  for (const call of invoke.mock.calls) {
    expect(String(call[0])).not.toContain("capture");
  }
});

// Breaks if a failed capability read blanks the tab or is swallowed: the shell
// banner has to carry the host's reason.
test("it shows a control-API failure in the shell banner instead of swallowing it", async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === "integration_status") throw new Error("host client is not connected");
    return structuredClone(RESPONSES[command] ?? {});
  });
  const user = userEvent.setup();
  render(<App />);

  // Let the launch chain land first: every success clears the banner, so a
  // failure raised while `list_tasks` is still in flight would be dismissed by
  // it and this test would pass for the wrong reason.
  await waitFor(() => expect(callsOf("list_tasks")).toHaveLength(1));
  await act(async () => {});

  await user.click(screen.getByRole("button", { name: "Recording" }));

  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent("recording: host client is not connected");
  // The panel is intact and still asking, rather than rendering a capability
  // it never read.
  expect(screen.getByRole("heading", { name: "Recording" })).toBeInTheDocument();
  expect(screen.getByText("Reading the capture capability…")).toBeInTheDocument();
});
