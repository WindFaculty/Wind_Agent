/**
 * The Router tab end to end: every control is clicked and the command it is
 * supposed to issue is asserted.
 *
 * The panel is rendered inside the real `<App />` rather than against a mocked
 * context, for the reason `AgentPanel.test.tsx` gives: the shell owns the launch
 * reads and the error banner, so a panel-only harness starts with a null context
 * and every "the host said so" assertion would pass for the wrong reason.
 *
 * Two honesty invariants carry more weight than the rest of this file, because
 * they are the ones the component's own comments promise and the wire types are
 * built to enforce: a null counter is `unknown` and never `0`
 * (`RouterUsageView` in `bindings.ts:572`), and an unread session list is not an
 * empty one (`RouterSnapshot.sessions_available` at `bindings.ts:609`).
 */
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "../App";
import type {
  AppStatus,
  HostStatus,
  OnboardingSnapshot,
  RouterProbeView,
  RouterProviderView,
  RouterSessionView,
  RouterSnapshot,
  RouterUsageView,
} from "../bindings";

const invoke = vi.fn();

function installBridge(value: unknown) {
  Object.defineProperty(window, "__TAURI__", {
    value,
    configurable: true,
    writable: true,
  });
}

/**
 * Status chips, tiles, the model list and the number fields carry an id but no
 * accessible name of their own -- a `<span className="badge">` is not a control,
 * and two of them ("Remove" on the card menu and on the key row) share a name.
 * `getElementById` is the only unambiguous handle, so it goes through one helper
 * that fails loudly instead of an `as HTMLElement` cast at every call site.
 */
function byId(id: string): HTMLElement {
  const node = document.getElementById(id);
  if (!node) throw new Error(`#${id} is not in the document`);
  return node;
}

/** The card for a provider id, keyed by the `data-provider` the grid stamps. */
function cardOf(providerId: string): HTMLElement {
  const card = document.querySelector(`[data-provider="${providerId}"]`);
  if (!card) throw new Error(`no card for provider "${providerId}"`);
  return card as HTMLElement;
}

const HOST: HostStatus = {
  reachable: true,
  pid: 48921,
  generation: 3,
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
  version: "2.4.0",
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

/** A catalog provider: three models, a stored key, and a docs URL to link to. */
const OPENROUTER: RouterProviderView = {
  id: "openrouter",
  display_name: "OpenRouter",
  protocol: "openrouter",
  endpoint: "https://openrouter.ai/api/v1",
  docs_url: "https://openrouter.ai/docs",
  model: "anthropic/claude-3.5-sonnet",
  models: [
    {
      model_id: "anthropic/claude-3.5-sonnet",
      provider_model_id: "anthropic/claude-3.5-sonnet",
      display_name: "Claude 3.5 Sonnet",
      context_limit: 200000,
    },
    {
      model_id: "openai/gpt-4o",
      provider_model_id: "openai/gpt-4o",
      display_name: "GPT-4o",
      context_limit: 128000,
    },
    {
      // The catalog reports no ceiling for this one, and `context_limit` is
      // `| null` for exactly that reason (`bindings.ts:557`).
      model_id: "google/gemini-1.5-pro",
      provider_model_id: "google/gemini-1.5-pro",
      display_name: "Gemini 1.5 Pro",
      context_limit: null,
    },
  ],
  priority: 1,
  timeout_s: 60,
  max_retries: 3,
  temperature: 0.7,
  credential_present: true,
  configured: true,
  custom: false,
  note: "static catalog provider",
};

/** A provider added here: no catalog models, no key, and no docs URL to offer. */
const SCRIPTED: RouterProviderView = {
  id: "scripted",
  display_name: "Scripted stub",
  protocol: "scripted",
  endpoint: "http://127.0.0.1:9/rpc",
  docs_url: null,
  model: null,
  models: [],
  priority: 2,
  timeout_s: 30,
  max_retries: 1,
  temperature: 0,
  credential_present: false,
  configured: false,
  custom: true,
  note: "added in this app; the static catalog declares no model for it",
};

const USAGE: RouterUsageView = {
  available: true,
  requests: 40,
  total_tokens: 1234567,
  input_tokens: 900000,
  output_tokens: 334567,
  cache_read_tokens: 300000,
  cost_usd: 0.8,
  request_errors: 2,
  ttft_ms_avg: 820,
  note: "durable aggregate from the host",
};

/**
 * The honest counterpart of `USAGE`: the host was unreachable, so every counter
 * is `None`. `requests` is a plain `u64` the producer writes as `0` in that state
 * (`core/router.rs:243-256`), which is what makes the zero claim on this page
 * worth asserting against.
 */
const USAGE_UNKNOWN: RouterUsageView = {
  available: false,
  requests: 0,
  total_tokens: null,
  input_tokens: null,
  output_tokens: null,
  cache_read_tokens: null,
  cost_usd: null,
  request_errors: null,
  ttft_ms_avg: null,
  note: "start the host to read usage; it is a durable host-side aggregate",
};

/**
 * Three sessions: one running, one terminal, one the host reported nothing for.
 *
 * The first two carry a `provider_id`/`model_id` pair, which is the shape the
 * wire type documents (`bindings.ts:593-601`) but the producer does not emit yet
 * -- `router_sessions` hard-codes both to `None` today
 * (`apps/desktop-app/src/core/router.rs:534-535`). The panel has to render the
 * type, not the current producer, so both shapes are in the fixture.
 */
const SESSIONS: RouterSessionView[] = [
  {
    session_id: "sess_9d41_refactor_privacy_v2",
    session_state: "ACTIVE",
    created_at: "2026-03-01T07:00:00Z",
    updated_at: "2026-03-01T08:45:00Z",
    last_sequence: 41,
    provider_id: "openrouter",
    model_id: "anthropic/claude-3.5-sonnet",
  },
  {
    session_id: "sess_1b20_migrate_host_v1",
    session_state: "COMPLETED",
    created_at: "2026-03-01T08:00:00Z",
    updated_at: "2026-03-01T11:58:00Z",
    last_sequence: 12,
    provider_id: "openrouter",
    model_id: "openai/gpt-4o",
  },
  {
    session_id: "sess_77c3_local_probe_v4",
    session_state: "IDLE",
    created_at: "2026-02-28T22:00:00Z",
    updated_at: "2026-02-28T22:05:00Z",
    last_sequence: 3,
    provider_id: null,
    model_id: null,
  },
];

const SNAPSHOT: RouterSnapshot = {
  providers: [OPENROUTER, SCRIPTED],
  selected: "openrouter",
  usage: USAGE,
  sessions: SESSIONS,
  sessions_available: true,
  protocols: ["openrouter", "scripted"],
  config_path: "C:/appdata/providers.toml",
  profile_path: "D:/workspace/providers.toml",
  router: {
    configured: true,
    reachable: true,
    endpoint: "https://openrouter.ai/api/v1",
    pid: 48921,
    note: "router up",
  },
  note: "2 providers configured",
};

/** The same tab with the usage producer unreachable and the session list unread. */
const SNAPSHOT_BLIND: RouterSnapshot = {
  ...SNAPSHOT,
  selected: null,
  usage: USAGE_UNKNOWN,
  sessions_available: false,
  sessions: [],
};

/** What `router_probe` answers for an endpoint that connects. */
const PROBE_UP: RouterProbeView = {
  reachable: true,
  latency_ms: 42,
  note: "TCP handshake completed; the host times a connect, not an API call",
};

/** And for one that does not. `latency_ms` is `Option<u64>` and stays null. */
const PROBE_DOWN: RouterProbeView = {
  reachable: false,
  latency_ms: null,
  note: "connection refused",
};

/**
 * One fixture per command. The router writes answer with the whole snapshot, so
 * one snapshot covers `router_save_provider`, `router_remove_provider` and
 * `router_select_provider` too -- which is what `commit` adopts on every write.
 */
const RESPONSES: Record<string, unknown> = {
  app_status: STATUS,
  onboarding: ONBOARDING,
  list_tasks: [],
  grants: { available: true, note: "", tool_policy: "deny-by-default", pending: [] },
  router_snapshot: SNAPSHOT,
  router_save_provider: SNAPSHOT,
  router_remove_provider: SNAPSHOT,
  router_select_provider: SNAPSHOT,
  router_probe: PROBE_UP,
  router_save_credential: {
    provider: "openrouter",
    present: true,
    backend: "keyring",
    note: "stored",
  },
  router_delete_credential: {
    provider: "openrouter",
    present: false,
    backend: "keyring",
    note: "removed",
  },
};

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => structuredClone(RESPONSES[command] ?? {}));
  installBridge({ core: { invoke } });
  window.localStorage.clear();
});

afterEach(() => {
  // The remove paths call `window.confirm`, and a spy left armed would answer
  // the next test's dialog too.
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function callsOf(command: string): unknown[][] {
  return invoke.mock.calls.filter((call) => call[0] === command);
}

/**
 * Renders the real shell and opens the Router tab.
 *
 * `advanceTimers` is only needed by the session-age test, which pins the clock
 * so `relativeAge` cannot drift with the wall clock; every other test runs on
 * the real one.
 */
async function openRouterTab(options?: Parameters<typeof userEvent.setup>[0]) {
  const user = userEvent.setup(options);
  render(<App />);
  await user.click(screen.getByRole("button", { name: "Router" }));
  await screen.findByRole("heading", { name: "Provider Router" });
  return user;
}

/** The kebab menu on one card, opened. Its three items share no other name. */
function openCardMenu(user: ReturnType<typeof userEvent.setup>, displayName: string) {
  return user.click(screen.getByRole("button", { name: `Actions for ${displayName}` }));
}

// ---------------------------------------------------------------------------
// A. Loading and rendering
// ---------------------------------------------------------------------------

// Breaks if a tile is dropped, renamed, or collapsed into a shared "unknown".
test("it renders one metric tile per measured quantity", async () => {
  await openRouterTab();

  const bar = byId("router-metrics");
  expect(bar.children).toHaveLength(6);
  for (const label of [
    "Total tokens",
    "Input tokens",
    "Output tokens",
    "Cache hit",
    "Cost / request",
    "API error rate",
  ]) {
    expect(within(bar).getByText(label)).toBeInTheDocument();
  }
  expect(bar).toHaveAttribute("data-available", "true");
});

// Breaks if the grid starts filtering, deduplicating, or counting something other
// than the catalog slice the host sent.
test("it renders one card per provider with its real model count", async () => {
  await openRouterTab();

  const cards = byId("router-cards");
  expect(cards.querySelectorAll(".router-card")).toHaveLength(2);
  expect(within(cardOf("openrouter")).getByText("OpenRouter")).toBeInTheDocument();
  expect(within(cardOf("openrouter")).getByText("3 models available")).toBeInTheDocument();
  expect(within(cardOf("scripted")).getByText("Scripted stub")).toBeInTheDocument();
});

// Breaks if `compact` ever coerces a null counter to 0: an unreadable aggregate
// would then claim to have measured a zero.
test("it renders unknown, not a number, for every counter the host could not report", async () => {
  invoke.mockImplementation(async (command: string) =>
    command === "router_snapshot"
      ? structuredClone(SNAPSHOT_BLIND)
      : structuredClone(RESPONSES[command] ?? {}),
  );
  await openRouterTab();

  const values = Array.from(byId("router-metrics").querySelectorAll(".router-metric-value")).map(
    (node) => node.textContent,
  );
  expect(values).toEqual([
    "unknown",
    "unknown",
    "unknown",
    "unknown",
    "unknown",
    "unknown",
  ]);
  // The reason travels with the value, so a blank bar is never the answer.
  expect(byId("router-metrics")).toHaveTextContent(USAGE_UNKNOWN.note);
  expect(byId("router-metrics")).toHaveAttribute("data-available", "false");
});

// BLOCKER: no tile may claim a measurement of zero while the producer is blind.
// `RouterPanel.tsx:365` renders `` `${usage.requests} request(s)` `` verbatim,
// and the producer hard-codes `requests: 0` in the unreachable state
// (`apps/desktop-app/src/core/router.rs:246`), so the one bar that is otherwise
// entirely "unknown" still reads "0 request(s)" -- directly under the value and
// beside a note saying the aggregate could not be read. Observed: the bar's whole
// text is "Total tokensunknown0 request(s)...". The sub-line should follow
// `available` the way the other five subs already do (`RouterPanel.tsx:371,377`),
// or print the count only when the host reported one.
test("it never claims a zero for a value the host never measured", async () => {
  invoke.mockImplementation(async (command: string) =>
    command === "router_snapshot"
      ? structuredClone(SNAPSHOT_BLIND)
      : structuredClone(RESPONSES[command] ?? {}),
  );
  await openRouterTab();

  // Spelled out rather than matched with a digit regex: the tiles are rendered
  // without whitespace between them, so `/\b0\b/` silently passes here.
  expect(byId("router-metrics").textContent).not.toContain("0 request(s)");
});

// The six numbers are computed by hand from `src/lib/format.ts` and pinned as
// literals, so a change to `cacheHitRatio` / `costPerRequest` / `errorRate` --
// not just to the markup -- has to be argued for in this file.
test("it renders the reported usage, computed by hand from the fixture", async () => {
  await openRouterTab();

  const bar = byId("router-metrics");
  const value = (id: string) =>
    byId(id).querySelector(".router-metric-value")?.textContent ?? null;

  // compact(1234567) -> 1.2M ; compact(900000) -> 900K ; compact(334567) -> 335K
  expect(value("metric-total-tokens")).toBe("1.2M");
  expect(value("metric-input-tokens")).toBe("900K");
  expect(value("metric-output-tokens")).toBe("335K");
  // cacheHitRatio = 300000 / (900000 + 300000) * 100 = 25
  expect(value("metric-cache-hit")).toBe("25%");
  // costPerRequest = 0.8 / 40 = 0.02, rendered at four decimals
  expect(value("metric-cost")).toBe("$0.0200");
  // errorRate = 2 / 40 * 100 = 5
  expect(value("metric-error-rate")).toBe("5%");
  expect(bar).toHaveTextContent("40 request(s)");
});

// ---------------------------------------------------------------------------
// B. Provider selection
// ---------------------------------------------------------------------------

// Breaks if the config panel stops re-seeding on selection: the form would keep
// describing the previously highlighted card and Save Changes would write one
// provider's settings onto another.
test("it selects a card and re-seeds the form from it", async () => {
  const user = await openRouterTab();

  expect(byId("router-selected-chip")).toHaveTextContent("Selected: OpenRouter");
  expect(screen.getByLabelText("Base URL")).toHaveValue("https://openrouter.ai/api/v1");

  await user.click(screen.getByRole("button", { name: /^Scripted stub/ }));

  expect(byId("router-selected-chip")).toHaveTextContent("Selected: Scripted stub");
  expect(screen.getByLabelText("Base URL")).toHaveValue("http://127.0.0.1:9/rpc");
  expect(byId("router-card-scripted")).toHaveAttribute("aria-pressed", "true");
  expect(byId("router-card-openrouter")).toHaveAttribute("aria-pressed", "false");
  // Selecting is a local move; the server is not told until "Make default".
  expect(callsOf("router_select_provider")).toHaveLength(0);
});

// Breaks if `selected: null` leaves the panel with no form at all, which reads
// to the user as "the catalog is empty" rather than "nothing is chosen yet".
test("it auto-selects the first card when the server names no selection", async () => {
  invoke.mockImplementation(async (command: string) =>
    command === "router_snapshot"
      ? structuredClone(SNAPSHOT_BLIND)
      : structuredClone(RESPONSES[command] ?? {}),
  );
  await openRouterTab();

  expect(byId("router-selected-chip")).toHaveTextContent("Selected: OpenRouter");
  expect(byId("router-card-openrouter")).toHaveAttribute("aria-pressed", "true");
});

// ---------------------------------------------------------------------------
// C. Card expand / models
// ---------------------------------------------------------------------------

// Breaks if the model catalog stops being reachable, or if the list renders only
// a preview while the card claims to hold three models.
test("it expands a card into the full model list", async () => {
  const user = await openRouterTab();

  expect(document.getElementById("router-models-openrouter")).toBeNull();

  await user.click(screen.getByRole("button", { name: "Expand models for OpenRouter" }));

  const list = byId("router-models-openrouter");
  for (const id of [
    "anthropic/claude-3.5-sonnet",
    "openai/gpt-4o",
    "google/gemini-1.5-pro",
  ]) {
    expect(within(list).getByText(id)).toBeInTheDocument();
  }
  // An unreported context ceiling reads as unknown, not as 0 ctx.
  expect(within(list).getByText("context unknown")).toBeInTheDocument();
});

// Breaks if the toggle sticks open, which would let a second card expand beside
// it and leave the user unable to tell which one is showing the catalog.
test("it collapses the model list on a second click", async () => {
  const user = await openRouterTab();

  await user.click(screen.getByRole("button", { name: "Expand models for OpenRouter" }));
  expect(byId("router-models-openrouter")).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: "Collapse models for OpenRouter" }));
  expect(document.getElementById("router-models-openrouter")).toBeNull();
  expect(screen.getByRole("button", { name: "Expand models for OpenRouter" })).toHaveAttribute(
    "aria-expanded",
    "false",
  );
});

// Breaks if an empty catalog renders as an empty box: "the catalog declares
// nothing here" and "the catalog failed to load" are different facts.
test("it says a custom provider has no catalog models instead of showing an empty box", async () => {
  const user = await openRouterTab();

  const card = cardOf("scripted");
  expect(within(card).getByText("no catalog models")).toBeInTheDocument();
  expect(within(card).getByText("no models reported")).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: "Expand models for Scripted stub" }));

  const list = byId("router-models-scripted");
  expect(list.querySelectorAll("li")).toHaveLength(1);
  expect(list).toHaveTextContent(SCRIPTED.note);
});

// ---------------------------------------------------------------------------
// D. Card kebab menu
// ---------------------------------------------------------------------------

// Breaks if the dropdown can be pinned open, which would leave a stale command
// list attached to a card the user has since navigated away from.
test("it opens and closes the card menu", async () => {
  const user = await openRouterTab();

  const trigger = screen.getByRole("button", { name: "Actions for OpenRouter" });
  expect(trigger).toHaveAttribute("aria-expanded", "false");
  expect(screen.queryByRole("menu")).not.toBeInTheDocument();

  await openCardMenu(user, "OpenRouter");
  expect(trigger).toHaveAttribute("aria-expanded", "true");
  expect(within(screen.getByRole("menu")).getAllByRole("menuitem")).toHaveLength(3);

  await openCardMenu(user, "OpenRouter");
  expect(trigger).toHaveAttribute("aria-expanded", "false");
  expect(screen.queryByRole("menu")).not.toBeInTheDocument();
});

// Breaks if "Make default" reorders the routing table on the client: the fallback
// order is durable host state, so the panel must ask rather than assume.
test("it asks the host to make a provider the default", async () => {
  const user = await openRouterTab();

  await openCardMenu(user, "Scripted stub");
  await user.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: "Make default" }));

  await waitFor(() =>
    expect(callsOf("router_select_provider")).toEqual([
      ["router_select_provider", { provider: "scripted" }],
    ]),
  );
});

// Breaks if the probe is sent against the selected card's endpoint instead of the
// one whose menu was opened -- the two differ, and the wrong answer is a real
// request to the wrong host.
test("it probes the endpoint of the card the menu belongs to", async () => {
  const user = await openRouterTab();

  await openCardMenu(user, "Scripted stub");
  await user.click(
    within(screen.getByRole("menu")).getByRole("menuitem", { name: "Test connection" }),
  );

  await waitFor(() =>
    expect(callsOf("router_probe")).toEqual([
      ["router_probe", { endpoint: "http://127.0.0.1:9/rpc" }],
    ]),
  );
  // Latency appears only once it is measured, and it is labelled as a connect.
  expect(cardOf("scripted").querySelector(".router-card-latency")).toHaveTextContent("42ms");
  expect(within(cardOf("scripted")).getByText("Online")).toBeInTheDocument();
});

// Breaks if a failed probe leaves a stale latency or an "Untested" badge on the
// card: a card that was never reachable must not keep claiming an old connect time.
test("it renders an em dash and an Unreachable badge when the probe does not connect", async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === "router_probe") return structuredClone(PROBE_DOWN);
    return structuredClone(RESPONSES[command] ?? {});
  });
  const user = await openRouterTab();

  await openCardMenu(user, "Scripted stub");
  await user.click(
    within(screen.getByRole("menu")).getByRole("menuitem", { name: "Test connection" }),
  );

  await waitFor(() => expect(within(cardOf("scripted")).getByText("Unreachable")).toBeVisible());
  expect(cardOf("scripted").querySelector(".router-card-latency")).toHaveTextContent("—");
  // The stored key was never tested, so it must not keep the "Untested" claim.
  expect(within(cardOf("scripted")).queryByText("Untested")).not.toBeInTheDocument();
});

// Breaks if the routing configuration can be edited from a menu item without a
// confirmation, which is how a provider disappears from the fallback chain.
test("it confirms before removing a provider", async () => {
  const user = await openRouterTab();
  const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);

  await openCardMenu(user, "Scripted stub");
  await user.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: "Remove" }));

  expect(confirmSpy).toHaveBeenCalled();
  await waitFor(() =>
    expect(callsOf("router_remove_provider")).toEqual([
      ["router_remove_provider", { provider: "scripted" }],
    ]),
  );
});

// Breaks if a declined dialog still reaches the host: the user said no, and a
// provider disappearing anyway would be unrecoverable from the UI.
test("it refuses to remove a provider when the dialog is cancelled", async () => {
  const user = await openRouterTab();
  const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);

  await openCardMenu(user, "Scripted stub");
  await user.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: "Remove" }));

  expect(confirmSpy).toHaveBeenCalled();
  expect(callsOf("router_remove_provider")).toHaveLength(0);
});

// ---------------------------------------------------------------------------
// E. API key
// ---------------------------------------------------------------------------

// Breaks if the app ever reads a key back out of the OS store: the field would
// then be showing a secret the process was never meant to hold.
test("it shows a stored key as presence, never as a value", async () => {
  await openRouterTab();

  const field = screen.getByLabelText("API Key");
  expect(field).toHaveAttribute("readonly");
  expect(field).toHaveValue("stored in the OS credential manager");
  expect(byId("router-key-badge")).toHaveTextContent("Stored");
  expect(byId("router-key-state")).toHaveTextContent("Key stored");
});

// Breaks if a missing credential renders as an empty string with no marker: the
// user would have to guess whether there is a key to store or one to fetch.
test("it says a missing credential is missing", async () => {
  const user = await openRouterTab();

  await user.click(screen.getByRole("button", { name: /^Scripted stub/ }));

  const field = screen.getByLabelText("API Key");
  expect(field).toHaveValue("");
  expect(field).toHaveAttribute("placeholder", "no credential stored");
  expect(byId("router-key-badge")).toHaveTextContent("Missing");
  // Nothing is stored, so there is nothing to remove.
  expect(document.getElementById("router-key-delete")).toBeNull();
});

// Breaks if "Show" cannot reveal the field, which leaves the user with no way to
// confirm what is already typed into the change form.
test("it toggles the key field between masked and plain text", async () => {
  const user = await openRouterTab();

  expect(screen.getByLabelText("API Key")).toHaveAttribute("type", "password");

  const reveal = screen.getByRole("button", { name: "Reveal the key field" });
  expect(reveal).toHaveAttribute("aria-pressed", "false");
  await user.click(reveal);

  expect(screen.getByLabelText("API Key")).toHaveAttribute("type", "text");
  expect(screen.getByRole("button", { name: "Hide the key field" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );

  await user.click(screen.getByRole("button", { name: "Hide the key field" }));
  expect(screen.getByLabelText("API Key")).toHaveAttribute("type", "password");
});

// Breaks if the secret is dropped, trimmed into something else, or sent under the
// wrong provider: the key is write-only, so a wrong value here cannot be corrected
// by reading the field back.
test("it stores the typed secret verbatim against the selected provider", async () => {
  const user = await openRouterTab();

  await user.click(screen.getByRole("button", { name: "Change" }));
  const field = screen.getByLabelText("API Key");
  expect(field).not.toHaveAttribute("readonly");
  await user.type(field, "sk-or-v1-2f9c7b41aa");
  await user.click(screen.getByRole("button", { name: "Store key" }));

  await waitFor(() =>
    expect(callsOf("router_save_credential")).toEqual([
      ["router_save_credential", { provider: "openrouter", secret: "sk-or-v1-2f9c7b41aa" }],
    ]),
  );
});

// Breaks if Store key is reachable with a blank secret: the host would be asked to
// seal an empty credential and the badge would then claim a key that is not there.
test("it refuses to store a blank or whitespace-only key", async () => {
  const user = await openRouterTab();

  await user.click(screen.getByRole("button", { name: "Change" }));
  expect(screen.getByRole("button", { name: "Store key" })).toBeDisabled();

  await user.type(screen.getByLabelText("API Key"), "   ");
  expect(screen.getByRole("button", { name: "Store key" })).toBeDisabled();

  await user.click(screen.getByRole("button", { name: "Store key" }));
  expect(callsOf("router_save_credential")).toHaveLength(0);
});

// Breaks if abandoning a key change still writes it: the user backed out.
test("it abandons a key change without asking the host for anything", async () => {
  const user = await openRouterTab();

  await user.click(screen.getByRole("button", { name: "Change" }));
  await user.type(screen.getByLabelText("API Key"), "sk-or-v1-discarded");
  // Id-based: the add form has a "Cancel" too, and both can be open at once.
  await user.click(byId("router-key-cancel"));

  expect(screen.getByLabelText("API Key")).toHaveAttribute("readonly");
  expect(screen.queryByRole("button", { name: "Store key" })).not.toBeInTheDocument();
  expect(callsOf("router_save_credential")).toHaveLength(0);
});

// Breaks if the stored credential can be destroyed without a confirmation, or if
// a cancelled deletion reaches the OS store anyway.
test("it confirms before deleting the stored credential", async () => {
  const user = await openRouterTab();
  const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);

  // Id-based: the card menu's "Remove" item carries the same accessible name.
  await user.click(byId("router-key-delete"));

  expect(confirmSpy).toHaveBeenCalled();
  expect(callsOf("router_delete_credential")).toHaveLength(0);

  confirmSpy.mockReturnValue(true);
  await user.click(byId("router-key-delete"));

  await waitFor(() =>
    expect(callsOf("router_delete_credential")).toEqual([
      ["router_delete_credential", { provider: "openrouter" }],
    ]),
  );
});

// ---------------------------------------------------------------------------
// F. Configuration form
// ---------------------------------------------------------------------------

// Breaks if Save Changes is live on a clean form: every accidental click would
// write a provider to disk and reorder the fallback chain behind the user's back.
test("it keeps Save Changes disabled until something is edited", async () => {
  const user = await openRouterTab();

  expect(screen.getByRole("button", { name: "Save Changes" })).toBeDisabled();
  expect(byId("router-clean-hint")).toHaveTextContent("No unsaved changes.");

  await user.type(screen.getByLabelText("Base URL"), "/mirror");

  expect(screen.getByRole("button", { name: "Save Changes" })).toBeEnabled();
  expect(document.getElementById("router-clean-hint")).toBeNull();
});

// Breaks if Save Changes sends a partial payload: the omitted fields would be
// re-defaulted by the host and the edit would quietly undo itself.
test("it sends the whole provider settings object on save", async () => {
  const user = await openRouterTab();

  const url = screen.getByLabelText("Base URL");
  await user.clear(url);
  await user.type(url, "https://openrouter.ai/api/v1/mirror");
  await user.click(screen.getByRole("button", { name: "Save Changes" }));

  await waitFor(() =>
    expect(callsOf("router_save_provider")).toEqual([
      [
        "router_save_provider",
        {
          // Asserted field for field: only `endpoint` was edited, and the other
          // nine must still be the values the host already had.
          settings: {
            id: "openrouter",
            display_name: "OpenRouter",
            protocol: "openrouter",
            endpoint: "https://openrouter.ai/api/v1/mirror",
            docs_url: "https://openrouter.ai/docs",
            model: "anthropic/claude-3.5-sonnet",
            priority: 1,
            timeout_s: 60,
            max_retries: 3,
            temperature: 0.7,
          },
        },
      ],
    ]),
  );
});

// Breaks if a number field becomes free text, or if an edited priority is sent
// as a string: the host parses these as integers and refuses what it cannot read.
test("it sends a routing priority as a number", async () => {
  const user = await openRouterTab();

  for (const [label, id] of [
    ["Routing Priority", "router-priority"],
    ["Timeout (s)", "router-timeout"],
    ["Max Retries", "router-retries"],
    ["Temperature", "router-temperature"],
  ] as const) {
    const field = screen.getByLabelText(label);
    expect(field).toHaveAttribute("type", "number");
    expect(field).toHaveAttribute("id", id);
  }

  const priority = screen.getByLabelText("Routing Priority");
  await user.clear(priority);
  await user.type(priority, "7");
  await waitFor(() => expect(priority).toHaveValue(7));

  await user.click(screen.getByRole("button", { name: "Save Changes" }));

  await waitFor(() => {
    const [call] = callsOf("router_save_provider");
    expect(call?.[1]).toMatchObject({ settings: { priority: 7 } });
  });
});

// Breaks if the default model cannot be repointed from the catalog list: that
// value is what the host dispatches, so a stale one silently bills another model.
test("it sends the model picked from the catalog", async () => {
  const user = await openRouterTab();

  await user.selectOptions(screen.getByLabelText("Default Model"), "openai/gpt-4o");
  await user.click(screen.getByRole("button", { name: "Save Changes" }));

  await waitFor(() => {
    const [call] = callsOf("router_save_provider");
    expect(call?.[1]).toMatchObject({ settings: { model: "openai/gpt-4o" } });
  });
});

// A number box must never turn a clear or a letter into a `0`. `Number("")` is
// `0` and it is finite, so a bare `Number.isFinite` guard let `max_retries` fall
// from 3 to 0 -- the exact value the panel's own hint says the host refuses.
//
// The fix separates the two truths: the box holds raw text, the draft holds the
// parsed number. So clearing leaves the box empty rather than snapping back to
// 3, which is what makes "60" retypeable as "30"; and while it is empty the
// draft keeps its last number but Save Changes is OFF, so the box and the
// payload can never disagree.
test("it never turns a cleared or letter-typed number box into a zero", async () => {
  const user = await openRouterTab();

  const retries = screen.getByLabelText("Max Retries");
  expect(retries).toHaveValue(3);

  // A clear leaves the box empty -- it does not become 0, and it does not
  // silently restore 3 either.
  await user.clear(retries);
  expect(retries).toHaveValue(null);
  expect(screen.getByRole("button", { name: "Save Changes" })).toBeDisabled();
  expect(screen.getByText("Fill every number field before saving.")).toBeInTheDocument();

  // Letters sanitise to "" by the number input, so they keep it empty rather
  // than committing a 0.
  await user.type(retries, "abc");
  expect(retries).toHaveValue(null);

  // A disabled button cannot be clicked, so no config is written.
  const save = screen.getByRole("button", { name: "Save Changes" });
  await user.click(save);
  expect(callsOf("router_save_provider")).toHaveLength(0);

  // Retyping a real number restores the value and re-enables Save, which is
  // the case the old guard made impossible.
  await user.type(retries, "4");
  expect(retries).toHaveValue(4);

  const priority = screen.getByLabelText("Routing Priority");
  await user.clear(priority);
  await user.type(priority, "7");
  expect(priority).toHaveValue(7);
  expect(screen.getByRole("button", { name: "Save Changes" })).toBeEnabled();
});

// Breaks if the advanced block cannot be opened, or if it opens without the
// read-only provider id -- the credential reference and the profile key are both
// derived from that id and nothing else on the page shows it.
test("it opens and closes Advanced Options", async () => {
  const user = await openRouterTab();

  const toggle = byId("router-advanced-toggle");
  expect(toggle).toHaveAttribute("aria-expanded", "false");
  expect(document.getElementById("router-advanced")).toBeNull();

  await user.click(toggle);

  expect(byId("router-advanced-toggle")).toHaveAttribute("aria-expanded", "true");
  const advanced = byId("router-advanced");
  expect(within(advanced).getByLabelText("Display name")).toHaveValue("OpenRouter");
  expect(within(advanced).getByLabelText("Protocol")).toHaveValue("openrouter");
  expect(within(advanced).getByLabelText("Docs URL")).toHaveValue("https://openrouter.ai/docs");
  expect(within(advanced).getByLabelText("Provider id")).toHaveAttribute("readonly");

  await user.click(byId("router-advanced-toggle"));
  expect(document.getElementById("router-advanced")).toBeNull();
});

// Breaks if a display name edited three fields down never reaches the payload:
// the name is what every card, badge and menu item on the page is labelled with.
test("it saves a display name edited inside Advanced Options", async () => {
  const user = await openRouterTab();

  await user.click(byId("router-advanced-toggle"));
  const name = within(byId("router-advanced")).getByLabelText("Display name");
  await user.clear(name);
  await user.type(name, "OpenRouter EU");
  await user.click(screen.getByRole("button", { name: "Save Changes" }));

  await waitFor(() => {
    const [call] = callsOf("router_save_provider");
    expect(call?.[1]).toMatchObject({ settings: { display_name: "OpenRouter EU" } });
  });
});

// ---------------------------------------------------------------------------
// G. Test Connection
// ---------------------------------------------------------------------------

// Breaks if the button probes the stored endpoint instead of the edited one: the
// user has just pointed the provider somewhere new, and a probe of the old URL
// would report on a host that is no longer in the routing path.
test("it probes the draft endpoint, not the stored one", async () => {
  const user = await openRouterTab();

  const url = screen.getByLabelText("Base URL");
  await user.clear(url);
  await user.type(url, "https://probe.example.test/v1");
  await user.click(byId("router-test-connection"));

  await waitFor(() =>
    expect(callsOf("router_probe")).toEqual([
      ["router_probe", { endpoint: "https://probe.example.test/v1" }],
    ]),
  );
  // And the answer is attributed to the provider it was asked about.
  await waitFor(() => expect(byId("router-probe-note")).toHaveTextContent(PROBE_UP.note));
  expect(byId("router-stat-latency")).toHaveTextContent("42ms TCP");
});

// ---------------------------------------------------------------------------
// H. View Docs
// ---------------------------------------------------------------------------

// Breaks if the link loses its target or its href: `target="_blank"` is what
// keeps the provider's docs from navigating the app shell away from the tab.
test("it links View Docs at the configured docs URL in a new tab", async () => {
  await openRouterTab();

  const docs = byId("router-view-docs");
  expect(docs.tagName).toBe("A");
  expect(docs).toHaveAttribute("href", "https://openrouter.ai/docs");
  expect(docs).toHaveAttribute("target", "_blank");
});

// Breaks if View Docs stays clickable with no URL: it would navigate the shell to
// nowhere, taking the unsaved configuration with it.
test("it disables View Docs when no docs URL is configured", async () => {
  const user = await openRouterTab();

  await user.click(screen.getByRole("button", { name: /^Scripted stub/ }));

  const docs = byId("router-view-docs");
  expect(docs.tagName).toBe("BUTTON");
  expect(docs).toBeDisabled();
});

// ---------------------------------------------------------------------------
// I. Add Provider
// ---------------------------------------------------------------------------

// Breaks if Add Provider opens a form that already submits: nothing has been
// typed, so there is no provider id, endpoint or key to dispatch to.
test("it opens the add form without asking the host for anything", async () => {
  const user = await openRouterTab();

  await user.click(byId("router-add-provider"));

  const form = byId("router-add-form");
  expect(within(form).getByLabelText("Provider id")).toHaveValue("");
  expect(within(form).getByLabelText("Base URL")).toHaveValue("");
  expect(callsOf("router_save_provider")).toHaveLength(0);
});

// Breaks if a new provider is saved with a half-filled form, or with fields the
// user never touched: the host would then dispatch to an endpoint nobody chose.
test("it saves the provider that was typed into the add form", async () => {
  const user = await openRouterTab();

  await user.click(byId("router-add-provider"));
  const form = byId("router-add-form");
  await user.type(within(form).getByLabelText("Provider id"), "openai");
  await user.type(within(form).getByLabelText("Display name"), "OpenAI");
  await user.type(within(form).getByLabelText("Base URL"), "https://api.openai.com/v1");
  await user.click(byId("router-add-save"));

  await waitFor(() =>
    expect(callsOf("router_save_provider")).toEqual([
      [
        "router_save_provider",
        {
          settings: {
            id: "openai",
            display_name: "OpenAI",
            protocol: "openrouter",
            endpoint: "https://api.openai.com/v1",
            // Untouched fields keep the blank-draft defaults rather than
            // inheriting whatever the previously selected provider had.
            docs_url: "",
            model: "",
            priority: 1,
            timeout_s: 60,
            max_retries: 3,
            temperature: 0.7,
          },
        },
      ],
    ]),
  );
  // And the form closes, so a second click of Add Provider starts clean.
  await waitFor(() => expect(document.getElementById("router-add-form")).toBeNull());
});

// Breaks if cancelling the add form leaves it open over the grid, or if it saves
// on the way out.
test("it closes the add form on Cancel without saving", async () => {
  const user = await openRouterTab();

  await user.click(byId("router-add-provider"));
  await user.type(within(byId("router-add-form")).getByLabelText("Provider id"), "openai");
  await user.click(byId("router-add-cancel"));

  expect(document.getElementById("router-add-form")).toBeNull();
  expect(callsOf("router_save_provider")).toHaveLength(0);
});

// Breaks if the add form offers a third protocol: the host refuses anything but
// these two at load, so an option that cannot be dispatched is a trap.
test("it offers only the two protocols the host dispatches", async () => {
  const user = await openRouterTab();

  await user.click(byId("router-add-provider"));
  const select = byId("add-protocol") as HTMLSelectElement;

  expect(Array.from(select.options).map((option) => option.value)).toEqual([
    "openrouter",
    "scripted",
  ]);
  expect(select.value).toBe("openrouter");
});

// ---------------------------------------------------------------------------
// J. Active sessions
// ---------------------------------------------------------------------------

// Breaks if the rail counts something other than the sessions the host listed --
// for instance the model list, or the number of providers.
test("it counts the sessions the host listed", async () => {
  await openRouterTab();

  expect(byId("router-session-count")).toHaveTextContent("3 sessions");
  expect(byId("router-sessions").querySelectorAll("[data-session]")).toHaveLength(3);
});

// Breaks if an unread session list is rendered as an empty one: "the host could
// not be reached" and "this host is idle" are different facts, and the second one
// tells the user there is nothing to wait for.
test("it says the session list is unknown when the host could not be read", async () => {
  invoke.mockImplementation(async (command: string) =>
    command === "router_snapshot"
      ? structuredClone(SNAPSHOT_BLIND)
      : structuredClone(RESPONSES[command] ?? {}),
  );
  await openRouterTab();

  expect(byId("router-session-count")).toHaveTextContent("sessions unavailable");
  expect(byId("router-sessions")).toHaveTextContent(
    "the session list is unknown rather than empty",
  );
  expect(screen.queryByText("No sessions on this host.")).not.toBeInTheDocument();
});

// The clock is pinned so `relativeAge` is pinned: the ages are computed against
// `Date.now()`, and an exact count would make this file fail on another day.
test("it renders each session with its id, age, raw state and model", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.setSystemTime(new Date("2026-03-01T12:00:00Z"));
  await openRouterTab({ advanceTimers: vi.advanceTimersByTime });

  const rail = byId("router-sessions");
  const first = rail.querySelector('[data-session="sess_9d41_refactor_privacy_v2"]') as HTMLElement;
  // 08:45Z is 3h15m before 12:00Z -> 3h ; 11:58Z is 120s before -> 2m.
  expect(within(first).getByText("3h ago")).toBeInTheDocument();
  // The raw state is shown, not a colour-coded reinterpretation of it.
  expect(within(first).getByText("ACTIVE")).toBeInTheDocument();
  expect(within(first).getByText("seq 41")).toBeInTheDocument();

  const second = rail.querySelector('[data-session="sess_1b20_migrate_host_v1"]') as HTMLElement;
  expect(within(second).getByText("sess_1b20_migrate_host_v1")).toBeInTheDocument();
  expect(within(second).getByText("2m ago")).toBeInTheDocument();
  expect(within(second).getByText("COMPLETED")).toBeInTheDocument();

  const third = rail.querySelector('[data-session="sess_77c3_local_probe_v4"]') as HTMLElement;
  expect(within(third).getByText("model not reported")).toBeInTheDocument();
  // 2026-02-28T22:05Z is 13h55m before 12:00Z the next day -> 14h.
  expect(within(third).getByText("14h ago")).toBeInTheDocument();
  // `session_state` is a protocol string; the rail shows it verbatim.
  expect(within(third).getByText("IDLE")).toBeInTheDocument();
});

// The chip titled "provider reported by the host" must say the host reported
// none, and must not borrow the model chip's value to fill the gap.
// `RouterPanel.tsx:1021` reads `session.provider_id ?? orUnknown(session.model_id)
// The provider chip and the model chip are independent nulls. The defect this
// pins: the provider slot used to read `provider_id ?? orUnknown(model_id) ??
// "not reported"`, and `orUnknown` always returns a string, so the last branch
// was unreachable and a session reported with a model but no provider printed
// its model id under a provider tooltip. The producer cannot reach that state
// yet (`router_sessions` hard-codes both ids to `None`,
// `apps/desktop-app/src/core/router.rs`), so this pins the honest rendering
// rather than reporting a defect nobody can reproduce.
test("it says the provider is not reported rather than borrowing the model id", async () => {
  await openRouterTab();

  const third = document.querySelector('[data-session="sess_77c3_local_probe_v4"]') as HTMLElement;
  const chip = within(third).getByTitle("provider reported by the host");
  expect(chip).toHaveTextContent("provider not reported");
  expect(chip).not.toHaveTextContent("model not reported");
});

// ---------------------------------------------------------------------------
// K. Error path
// ---------------------------------------------------------------------------

// Breaks if an unreachable host blanks the tab: the panel has to keep saying it
// is reading, and the shell banner has to carry the failure instead of a crash.
test("it shows the failure in the shell banner instead of crashing", async () => {
  invoke.mockImplementation(async (command: string) => {
    if (command === "router_snapshot") throw new Error("host client is not connected");
    return structuredClone(RESPONSES[command] ?? {});
  });
  const user = userEvent.setup();
  render(<App />);

  // Let the launch chain (`App.tsx:86-92`) land first: every success clears the
  // banner, so a failure raised while `list_tasks` is still in flight would be
  // dismissed by it and this test would pass for the wrong reason.
  await waitFor(() => expect(callsOf("list_tasks")).toHaveLength(1));
  await act(async () => {});

  await user.click(screen.getByRole("button", { name: "Router" }));

  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent("router snapshot: host client is not connected");
  // The shell is intact and the panel is still in its loading state.
  expect(screen.getByRole("heading", { name: "Router" })).toBeInTheDocument();
  expect(screen.getByText("Reading the provider catalog…")).toBeInTheDocument();
});
