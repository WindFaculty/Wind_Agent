/**
 * Router: the provider grid, per-provider configuration, and the usage and
 * session read-outs.
 *
 * Every number on this page is read from a real producer, and every value that
 * has no producer is rendered as `unknown` with the reason beside it. Three
 * affordances the layout invites but this app cannot honestly offer are
 * therefore absent rather than faked:
 *
 * - **No "reveal API key".** The OS credential store is write-only by design
 *   (`CredentialStatus.note`); the app has never read a key back and cannot.
 * - **No per-provider latency until it is measured.** Latency appears after a
 *   Test Connection, and is labelled as a TCP connect, because `router_probe`
 *   times a handshake and not an API call.
 * - **No "Valid" key badge.** `credential_present` proves a key is *stored*,
 *   not that it works. The badge says "Stored".
 *
 * The whole page is one read (`router_snapshot`) plus seven narrow writes; see
 * `main.rs` for the command list.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import {
  cacheHitRatio,
  compact,
  costPerRequest,
  errorRate,
  modelPreview,
  relativeAge,
} from "../lib/format";
import { Muted } from "../components/atoms";
import { IconActivity, IconCheck, IconKey, IconRouter, IconExternal } from "../components/icons";
import type {
  RouterProbeView,
  RouterProviderView,
  RouterSnapshot,
  RouterUsageView,
} from "../bindings";

/** The editable half of a card, and what Save Changes sends. */
type Draft = {
  id: string;
  display_name: string;
  protocol: string;
  endpoint: string;
  docs_url: string;
  model: string;
  priority: number;
  timeout_s: number;
  max_retries: number;
  temperature: number;
};

/**
 * Seed a draft from a card. The card already carries the saved values or the
 * catalog defaults, so this never invents a field: a card with no endpoint
 * produces a draft with no endpoint.
 */
function draftOf(provider: RouterProviderView): Draft {
  return {
    id: provider.id,
    display_name: provider.display_name,
    protocol: provider.protocol,
    endpoint: provider.endpoint ?? "",
    docs_url: provider.docs_url ?? "",
    model: provider.model ?? "",
    priority: provider.priority,
    timeout_s: provider.timeout_s,
    max_retries: provider.max_retries,
    temperature: provider.temperature,
  };
}

/** A blank provider to edit before it exists. `add` submits it. */
function blankDraft(): Draft {
  return {
    id: "",
    display_name: "",
    protocol: "openrouter",
    endpoint: "",
    docs_url: "",
    model: "",
    priority: 1,
    timeout_s: 60,
    max_retries: 3,
    temperature: 0.7,
  };
}

export function RouterPanel() {
  const { fail, setNote } = useDesktop();
  const [snapshot, setSnapshot] = useState<RouterSnapshot | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [menu, setMenu] = useState<string | null>(null);
  const [probe, setProbe] = useState<Record<string, RouterProbeView>>({});
  const [adding, setAdding] = useState<Draft | null>(null);
  const [revealKey, setRevealKey] = useState(false);
  const [secret, setSecret] = useState("");
  const [changingKey, setChangingKey] = useState(false);
  const [advanced, setAdvanced] = useState(false);
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const next = await call("router_snapshot");
      setSnapshot(next);
      // Follow the server's selection the first time, then leave it to the user.
      setSelectedId((current) => current ?? next.selected ?? next.providers[0]?.id ?? null);
    } catch (cause) {
      fail("router snapshot", cause);
    }
  }, [fail]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const selected = useMemo(
    () => snapshot?.providers.find((entry) => entry.id === selectedId) ?? null,
    [snapshot, selectedId],
  );

  // Re-seed the form whenever the selection moves, so the fields always describe
  // the card that is highlighted rather than the one that was last saved.
  useEffect(() => {
    setDraft(selected ? draftOf(selected) : null);
    setRevealKey(false);
    setChangingKey(false);
    setSecret("");
    setAdvanced(false);
  }, [selected]);

  /** Run a write, then adopt the snapshot the command returns. */
  const commit = useCallback(
    async (label: string, work: () => Promise<RouterSnapshot>) => {
      setBusy(true);
      try {
        const next = await work();
        setSnapshot(next);
        setNote(`${label}: saved`);
        return next;
      } catch (cause) {
        fail(label, cause);
        return null;
      } finally {
        setBusy(false);
      }
    },
    [fail, setNote],
  );

  const pick = (provider: RouterProviderView) => {
    setSelectedId(provider.id);
    setMenu(null);
  };

  const onSave = () => {
    if (!draft) return;
    const provider = draft.id;
    void commit(`save ${provider}`, () =>
      call("router_save_provider", {
        settings: {
          id: draft.id,
          display_name: draft.display_name,
          protocol: draft.protocol,
          endpoint: draft.endpoint,
          docs_url: draft.docs_url,
          model: draft.model,
          priority: draft.priority,
          timeout_s: draft.timeout_s,
          max_retries: draft.max_retries,
          temperature: draft.temperature,
        },
      }),
    ).then((next) => {
      if (next) setSelectedId(provider);
    });
  };

  const onSelect = (id: string) => {
    void commit(`select ${id}`, () => call("router_select_provider", { provider: id })).then(
      (next) => {
        if (next) setSelectedId(id);
      },
    );
  };

  const onRemove = (id: string) => {
    setMenu(null);
    if (!window.confirm(`Remove provider "${id}" from the routing configuration?`)) return;
    void commit(`remove ${id}`, () => call("router_remove_provider", { provider: id })).then(
      (next) => {
        if (next) setSelectedId(next.selected ?? next.providers[0]?.id ?? null);
      },
    );
  };

  const onAdd = () => {
    if (!adding) return;
    const id = adding.id.trim();
    void commit(`add ${id}`, () =>
      call("router_save_provider", {
        settings: {
          id,
          display_name: adding.display_name.trim() || id,
          protocol: adding.protocol,
          endpoint: adding.endpoint,
          docs_url: adding.docs_url,
          model: adding.model,
          priority: adding.priority,
          timeout_s: adding.timeout_s,
          max_retries: adding.max_retries,
          temperature: adding.temperature,
        },
      }),
    ).then((next) => {
      if (next) {
        setSelectedId(id);
        setAdding(null);
      }
    });
  };

  const onProbe = (provider: RouterProviderView) => {
    setMenu(null);
    void (async () => {
      try {
        const endpoint = draft && draft.id === provider.id ? draft.endpoint : (provider.endpoint ?? "");
        const result = await call("router_probe", { endpoint });
        setProbe((current) => ({ ...current, [provider.id]: result }));
        setNote(
          result.reachable
            ? `${provider.id}: TCP connect in ${result.latency_ms}ms`
            : `${provider.id}: ${result.note}`,
        );
      } catch (cause) {
        fail("test connection", cause);
      }
    })();
  };

  const onSaveKey = (provider: RouterProviderView) => {
    void (async () => {
      try {
        await call("router_save_credential", { provider: provider.id, secret });
        setSecret("");
        setChangingKey(false);
        setRevealKey(false);
        setNote(`credential stored for ${provider.id}`);
        await refresh();
      } catch (cause) {
        fail("save credential", cause);
      }
    })();
  };

  const onDeleteKey = (provider: RouterProviderView) => {
    if (!window.confirm(`Remove the stored credential for "${provider.id}"?`)) return;
    void (async () => {
      try {
        await call("router_delete_credential", { provider: provider.id });
        setNote(`credential removed for ${provider.id}`);
        await refresh();
      } catch (cause) {
        fail("delete credential", cause);
      }
    })();
  };

  if (!snapshot) {
    return (
      <section id="tab-router" data-panel="router">
        <div className="page-head">
          <h2>Router</h2>
        </div>
        <Muted>Reading the provider catalog…</Muted>
      </section>
    );
  }

  return (
    <section id="tab-router" data-panel="router">
      <div className="page-head">
        <h2>Router</h2>
        <Muted>
          Providers, routing preferences and connection settings.{" "}
          {snapshot.providers.length} provider(s) · {snapshot.router.note}
        </Muted>
      </div>

      <MetricsBar usage={snapshot.usage} />

      <div className="router-grid">
        <div className="router-main">
          <ProviderGrid
            providers={snapshot.providers}
            selectedId={selectedId}
            probes={probe}
            expanded={expanded}
            menu={menu}
            onPick={pick}
            onToggleExpand={(id) => setExpanded((current) => (current === id ? null : id))}
            onToggleMenu={(id) => setMenu((current) => (current === id ? null : id))}
            onSelect={onSelect}
            onProbe={onProbe}
            onRemove={onRemove}
            onAdd={() => setAdding(blankDraft())}
            adding={adding}
            onAddingChange={setAdding}
            onAddSubmit={onAdd}
            onAddCancel={() => setAdding(null)}
            busy={busy}
          />

          {selected && draft ? (
            <ProviderConfig
              provider={selected}
              draft={draft}
              protocols={snapshot.protocols}
              probe={probe[selected.id]}
              advanced={advanced}
              revealKey={revealKey}
              secret={secret}
              changingKey={changingKey}
              busy={busy}
              onDraftChange={setDraft}
              onToggleAdvanced={() => setAdvanced((current) => !current)}
              onToggleReveal={() => setRevealKey((current) => !current)}
              onSecretChange={setSecret}
              onToggleChangingKey={() => setChangingKey((current) => !current)}
              onSaveKey={() => onSaveKey(selected)}
              onDeleteKey={() => onDeleteKey(selected)}
              onProbe={() => onProbe(selected)}
              onSave={onSave}
            />
          ) : null}
        </div>

        <ActiveSessions snapshot={snapshot} />
      </div>

      <p className="muted router-footnote">
        {snapshot.note} · config {snapshot.config_path}
        {snapshot.profile_path ? ` · host profile ${snapshot.profile_path}` : " · no workspace selected"}
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------

function MetricsBar({ usage }: { usage: RouterUsageView }) {
  const cacheHit = cacheHitRatio(usage);
  const cost = costPerRequest(usage);
  const errors = errorRate(usage.request_errors, usage.requests || null);
  const tiles: { label: string; value: string; sub: string; id: string }[] = [
    {
      id: "metric-total-tokens",
      label: "Total tokens",
      value: compact(usage.total_tokens),
      // `requests` is the one counter the producer cannot leave unknown: it is a
      // plain `u64`, not an `Option`. It is still only claimed when the read
      // succeeded -- `router_usage` zeroes it precisely because nothing was
      // read, and printing that 0 beside five "unknown"s would be the one lie
      // on the page.
      sub: usage.available ? `${usage.requests} request(s)` : usage.note,
    },
    {
      id: "metric-input-tokens",
      label: "Input tokens",
      value: compact(usage.input_tokens),
      sub: usage.available ? "durable aggregate" : usage.note,
    },
    {
      id: "metric-output-tokens",
      label: "Output tokens",
      value: compact(usage.output_tokens),
      sub: usage.available ? "durable aggregate" : usage.note,
    },
    {
      id: "metric-cache-hit",
      label: "Cache hit",
      value: cacheHit == null ? "unknown" : `${Math.round(cacheHit * 10) / 10}%`,
      sub: "cache_read / (input + cache_read)",
    },
    {
      id: "metric-cost",
      label: "Cost / request",
      value: cost == null ? "unknown" : `$${cost.toFixed(4)}`,
      sub: "total cost / requests",
    },
    {
      id: "metric-error-rate",
      label: "API error rate",
      value: errors == null ? "unknown" : `${Math.round(errors * 100) / 100}%`,
      sub: "resets when the host restarts",
    },
  ];

  return (
    <div className="router-metrics" id="router-metrics" data-available={String(usage.available)}>
      {tiles.map((tile) => (
        <div className="router-metric" key={tile.id} id={tile.id}>
          <IconActivity className="router-metric-icon" aria-hidden="true" />
          <span className="router-metric-label">{tile.label}</span>
          <span className="router-metric-value">{tile.value}</span>
          <span className="router-metric-sub">{tile.sub}</span>
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------------------

interface GridProps {
  providers: RouterProviderView[];
  selectedId: string | null;
  probes: Record<string, RouterProbeView>;
  expanded: string | null;
  menu: string | null;
  adding: Draft | null;
  busy: boolean;
  onPick: (provider: RouterProviderView) => void;
  onToggleExpand: (id: string) => void;
  onToggleMenu: (id: string) => void;
  onSelect: (id: string) => void;
  onProbe: (provider: RouterProviderView) => void;
  onRemove: (id: string) => void;
  onAdd: () => void;
  onAddingChange: (draft: Draft) => void;
  onAddSubmit: () => void;
  onAddCancel: () => void;
}

function ProviderGrid(props: GridProps) {
  return (
    <div className="panel router-panel" id="router-providers">
      <div className="panel-head router-panel-head">
        <IconRouter className="router-head-icon" aria-hidden="true" />
        <div>
          <h2>Provider Router</h2>
          <Muted>Manage LLM providers, routing preferences and connection settings.</Muted>
        </div>
        <button className="primary" id="router-add-provider" onClick={props.onAdd}>
          Add Provider
        </button>
      </div>

      {props.adding ? (
        <div className="router-add" id="router-add-form">
          <div className="form-group">
            <label htmlFor="add-id">Provider id</label>
            <input
              id="add-id"
              value={props.adding.id}
              placeholder="openai"
              onChange={(event) => props.onAddingChange({ ...props.adding!, id: event.target.value })}
            />
          </div>
          <div className="form-group">
            <label htmlFor="add-name">Display name</label>
            <input
              id="add-name"
              value={props.adding.display_name}
              placeholder="OpenAI"
              onChange={(event) =>
                props.onAddingChange({ ...props.adding!, display_name: event.target.value })
              }
            />
          </div>
          <div className="form-group">
            <label htmlFor="add-protocol">Protocol</label>
            <select
              id="add-protocol"
              value={props.adding.protocol}
              onChange={(event) =>
                props.onAddingChange({ ...props.adding!, protocol: event.target.value })
              }
            >
              <option value="openrouter">openrouter (OpenAI-compatible)</option>
              <option value="scripted">scripted</option>
            </select>
          </div>
          <div className="form-group">
            <label htmlFor="add-endpoint">Base URL</label>
            <input
              id="add-endpoint"
              value={props.adding.endpoint}
              placeholder="https://api.openai.com/v1"
              onChange={(event) =>
                props.onAddingChange({ ...props.adding!, endpoint: event.target.value })
              }
            />
          </div>
          <Muted>
            The host only dispatches `openrouter` and `scripted`; any other protocol is refused at
            load. A new provider carries no catalog models until the catalog declares them.
          </Muted>
          <div className="router-actions">
            <button id="router-add-cancel" className="ghost" onClick={props.onAddCancel}>
              Cancel
            </button>
            <button id="router-add-save" className="primary" disabled={props.busy} onClick={props.onAddSubmit}>
              Add provider
            </button>
          </div>
        </div>
      ) : null}

      <div className="router-cards" id="router-cards">
        {props.providers.map((provider) => {
          const result = props.probes[provider.id];
          const state = result
            ? result.reachable
              ? "Online"
              : "Unreachable"
            : provider.credential_present
              ? "Untested"
              : "No key";
          const tone = result
            ? result.reachable
              ? "ok"
              : "bad"
            : provider.credential_present
              ? "warn"
              : "";
          return (
            <div
              key={provider.id}
              className={`router-card${provider.id === props.selectedId ? " selected" : ""}`}
              data-provider={provider.id}
            >
              <button
                type="button"
                className="router-card-main"
                id={`router-card-${provider.id}`}
                aria-pressed={provider.id === props.selectedId}
                onClick={() => props.onPick(provider)}
              >
                <ProviderGlyph id={provider.id} />
                <span className="router-card-name">{provider.display_name}</span>
                <span className={`badge ${tone}`.trim()} data-status={state}>
                  {state}
                </span>
                <span className="router-card-latency mono">
                  {result?.latency_ms == null ? "—" : `${result.latency_ms}ms`}
                </span>
              </button>
              <button
                type="button"
                className="router-card-menu"
                aria-label={`Actions for ${provider.display_name}`}
                aria-expanded={props.menu === provider.id}
                onClick={() => props.onToggleMenu(provider.id)}
              >
                ⋮
              </button>
              {props.menu === provider.id ? (
                <div className="router-dropdown" role="menu">
                  <button role="menuitem" onClick={() => props.onSelect(provider.id)}>
                    Make default
                  </button>
                  <button role="menuitem" onClick={() => props.onProbe(provider)}>
                    Test connection
                  </button>
                  <button role="menuitem" className="danger" onClick={() => props.onRemove(provider.id)}>
                    Remove
                  </button>
                </div>
              ) : null}
              <div className="router-card-foot">
                <span className="router-card-models">
                  {provider.custom
                    ? "no catalog models"
                    : `${provider.models.length} models available`}
                  <br />
                  <span className="muted">
                    {modelPreview(provider.models.map((model) => model.provider_model_id))}
                  </span>
                </span>
                <button
                  type="button"
                  className="router-card-expand"
                  aria-label={`${props.expanded === provider.id ? "Collapse" : "Expand"} models for ${provider.display_name}`}
                  aria-expanded={props.expanded === provider.id}
                  onClick={() => props.onToggleExpand(provider.id)}
                >
                  {props.expanded === provider.id ? "▾" : "▸"}
                </button>
              </div>
              {props.expanded === provider.id ? (
                <ul className="router-model-list" id={`router-models-${provider.id}`}>
                  {provider.models.length === 0 ? (
                    <li className="muted">{provider.note}</li>
                  ) : (
                    provider.models.map((model) => (
                      <li key={model.model_id}>
                        <span className="mono">{model.provider_model_id}</span>
                        <span className="muted">
                          {model.context_limit == null
                            ? "context unknown"
                            : `${model.context_limit} ctx`}
                        </span>
                      </li>
                    ))
                  )}
                </ul>
              ) : null}
              <p className="muted router-card-note">{provider.note}</p>
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** Two letters, so a card is identifiable without shipping brand logos. */
function ProviderGlyph({ id }: { id: string }) {
  const initials = id.replace(/[^a-z0-9]/gi, "").slice(0, 2).toUpperCase() || "??";
  return (
    <span className="router-glyph" aria-hidden="true" data-glyph={initials}>
      {initials}
    </span>
  );
}

// ---------------------------------------------------------------------------

interface ConfigProps {
  provider: RouterProviderView;
  draft: Draft;
  protocols: string[];
  probe: RouterProbeView | undefined;
  advanced: boolean;
  revealKey: boolean;
  secret: string;
  changingKey: boolean;
  busy: boolean;
  onDraftChange: (draft: Draft) => void;
  onToggleAdvanced: () => void;
  onToggleReveal: () => void;
  onSecretChange: (value: string) => void;
  onToggleChangingKey: () => void;
  onSaveKey: () => void;
  onDeleteKey: () => void;
  onProbe: () => void;
  onSave: () => void;
}

function ProviderConfig(props: ConfigProps) {
  const { provider, draft } = props;
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) =>
    props.onDraftChange({ ...draft, [key]: value });

  // A cleared number box is not "keep the old value and save it": the box says
  // one thing and the payload would say another. Save stays off until every
  // field holds a number again.
  const [blankNumbers, setBlankNumbers] = useState(false);
  const noteBlank = useCallback((blank: boolean) => setBlankNumbers(blank), []);

  const dirty =
    provider.display_name !== draft.display_name ||
    (provider.endpoint ?? "") !== draft.endpoint ||
    (provider.model ?? "") !== draft.model ||
    (provider.docs_url ?? "") !== draft.docs_url ||
    (provider.protocol ?? "") !== draft.protocol ||
    provider.priority !== draft.priority ||
    provider.timeout_s !== draft.timeout_s ||
    provider.max_retries !== draft.max_retries ||
    provider.temperature !== draft.temperature;

  return (
    <div className="panel router-panel" id="router-config">
      <div className="panel-head router-panel-head">
        <IconKey className="router-head-icon" aria-hidden="true" />
        <div>
          <h2>Provider Configuration</h2>
          <Muted>Configure connection details, models and routing behaviour.</Muted>
        </div>
        <span className="badge info" id="router-selected-chip">
          Selected: {provider.display_name}
        </span>
        {draft.docs_url ? (
          <a
            className="button ghost"
            id="router-view-docs"
            href={draft.docs_url}
            target="_blank"
            rel="noreferrer noopener"
          >
            View Docs <IconExternal aria-hidden="true" />
          </a>
        ) : (
          <button className="ghost" id="router-view-docs" disabled title="no docs URL configured">
            View Docs
          </button>
        )}
      </div>

      <div className="router-config-body">
        <div className="router-config-side">
          <ProviderGlyph id={provider.id} />
          <div>
            <strong className="router-card-name">{provider.display_name}</strong>
            <span
              className={`badge ${provider.credential_present ? "ok" : "warn"}`.trim()}
              id="router-key-state"
            >
              {provider.credential_present ? "Key stored" : "No key"}
            </span>
          </div>
          <Muted>{provider.note}</Muted>
          <dl className="router-stats">
            <div>
              <dt>Models</dt>
              <dd>{provider.custom ? "not in catalog" : provider.models.length}</dd>
            </div>
            <div>
              <dt>Latency</dt>
              <dd id="router-stat-latency">
                {props.probe?.latency_ms == null ? "untested" : `${props.probe.latency_ms}ms TCP`}
              </dd>
            </div>
            <div>
              <dt>Protocol</dt>
              <dd>{draft.protocol}</dd>
            </div>
            <div>
              <dt>Custom</dt>
              <dd>{provider.custom ? "yes" : "no"}</dd>
            </div>
          </dl>
          {props.probe ? <Muted id="router-probe-note">{props.probe.note}</Muted> : null}
        </div>

        <div className="router-config-fields">
          <div className="form-group">
            <label htmlFor="router-api-key">API Key</label>
            <div className="router-key-row">
              {props.changingKey ? (
                <input
                  id="router-api-key"
                  type={props.revealKey ? "text" : "password"}
                  value={props.secret}
                  placeholder="paste the provider key; it is stored in the OS credential manager"
                  onChange={(event) => props.onSecretChange(event.target.value)}
                />
              ) : (
                <input
                  id="router-api-key"
                  type={props.revealKey ? "text" : "password"}
                  readOnly
                  value={provider.credential_present ? "stored in the OS credential manager" : ""}
                  placeholder="no credential stored"
                />
              )}
              <span
                className={`badge ${provider.credential_present ? "ok" : "warn"}`.trim()}
                id="router-key-badge"
              >
                {provider.credential_present ? "Stored" : "Missing"}
              </span>
              <button
                className="ghost"
                id="router-key-reveal"
                aria-pressed={props.revealKey}
                aria-label={props.revealKey ? "Hide the key field" : "Reveal the key field"}
                onClick={props.onToggleReveal}
              >
                {props.revealKey ? "Hide" : "Show"}
              </button>
              {props.changingKey ? (
                <button
                  className="ghost"
                  id="router-key-cancel"
                  onClick={props.onToggleChangingKey}
                >
                  Cancel
                </button>
              ) : (
                <button className="ghost" id="router-key-change" onClick={props.onToggleChangingKey}>
                  Change
                </button>
              )}
              {props.changingKey ? (
                <button
                  className="primary"
                  id="router-key-save"
                  disabled={props.busy || props.secret.trim() === ""}
                  onClick={props.onSaveKey}
                >
                  Store key
                </button>
              ) : provider.credential_present ? (
                <button className="ghost" id="router-key-delete" onClick={props.onDeleteKey}>
                  Remove
                </button>
              ) : null}
            </div>
            <Muted>
              Write-only by design: the app stores the key in the OS credential manager and never
              reads it back, so this field shows presence, never the value.
            </Muted>
          </div>

          <div className="form-group">
            <label htmlFor="router-base-url">Base URL</label>
            <input
              id="router-base-url"
              value={draft.endpoint}
              placeholder="https://api.openai.com/v1"
              onChange={(event) => set("endpoint", event.target.value)}
            />
            <Muted>
              The endpoint the host dispatches to. It must be on the network allowlist or the host
              denies the request.
            </Muted>
          </div>

          <div className="form-group">
            <label htmlFor="router-default-model">Default Model</label>
            <select
              id="router-default-model"
              value={draft.model}
              onChange={(event) => set("model", event.target.value)}
            >
              <option value="">(none)</option>
              {provider.models.map((model) => (
                <option key={model.model_id} value={model.provider_model_id}>
                  {model.display_name} · {model.provider_model_id}
                </option>
              ))}
              {provider.custom ? (
                <option value={draft.model}>{draft.model || "(type a model id)"}</option>
              ) : null}
            </select>
            <Muted>
              {provider.custom
                ? "The catalog declares no model for a provider added here, so the id is free text."
                : "Models come from the static catalog; a saved value outside it is still accepted and written as typed."}
            </Muted>
          </div>

          <div className="router-numbers">
            <NumberField
              key={`${draft.id}-priority`}
              id="router-priority"
              label="Routing Priority"
              value={draft.priority}
              hint="Lower number = higher priority; written as the fallback order"
              onChange={(value) => set("priority", value)}
              onBlankChange={noteBlank}
            />
            <NumberField
              key={`${draft.id}-timeout_s`}
              id="router-timeout"
              label="Timeout (s)"
              value={draft.timeout_s}
              min={1}
              hint="Per-request wall clock"
              onChange={(value) => set("timeout_s", value)}
              onBlankChange={noteBlank}
            />
            <NumberField
              key={`${draft.id}-max_retries`}
              id="router-retries"
              label="Max Retries"
              value={draft.max_retries}
              min={1}
              max={5}
              hint="1..5; the host rejects anything else"
              onChange={(value) => set("max_retries", value)}
              onBlankChange={noteBlank}
            />
            <NumberField
              key={`${draft.id}-temperature`}
              id="router-temperature"
              label="Temperature"
              value={draft.temperature}
              min={0}
              max={2}
              step={0.1}
              hint="0.0..2.0; applied per request, not stored in providers.toml"
              onChange={(value) => set("temperature", value)}
              onBlankChange={noteBlank}
            />
          </div>

          <button
            type="button"
            className="ghost router-advanced-toggle"
            id="router-advanced-toggle"
            aria-expanded={props.advanced}
            onClick={props.onToggleAdvanced}
          >
            {props.advanced ? "▾" : "▸"} Advanced Options
          </button>
          {props.advanced ? (
            <div className="router-advanced" id="router-advanced">
              <div className="form-group">
                <label htmlFor="router-display-name">Display name</label>
                <input
                  id="router-display-name"
                  value={draft.display_name}
                  onChange={(event) => set("display_name", event.target.value)}
                />
              </div>
              <div className="form-group">
                <label htmlFor="router-protocol">Protocol</label>
                <select
                  id="router-protocol"
                  value={draft.protocol}
                  onChange={(event) => set("protocol", event.target.value)}
                >
                  {props.protocols.map((protocol) => (
                    <option key={protocol} value={protocol}>
                      {protocol}
                    </option>
                  ))}
                </select>
              </div>
              <div className="form-group">
                <label htmlFor="router-docs-url">Docs URL</label>
                <input
                  id="router-docs-url"
                  value={draft.docs_url}
                  placeholder="https://platform.openai.com/docs"
                  onChange={(event) => set("docs_url", event.target.value)}
                />
              </div>
              <div className="form-group">
                <label htmlFor="router-id">Provider id</label>
                <input id="router-id" value={draft.id} readOnly />
                <Muted>The credential reference and the profile key are both `secret://{draft.id}`.</Muted>
              </div>
            </div>
          ) : null}

          <div className="router-actions">
            <button
              className="ghost"
              id="router-test-connection"
              disabled={props.busy}
              onClick={props.onProbe}
            >
              <IconActivity aria-hidden="true" /> Test Connection
            </button>
            <button
              className="primary"
              id="router-save-changes"
              disabled={props.busy || !dirty || blankNumbers}
              onClick={props.onSave}
            >
              <IconCheck aria-hidden="true" /> Save Changes
            </button>
            {blankNumbers ? (
              <Muted id="router-blank-number">Fill every number field before saving.</Muted>
            ) : !dirty ? (
              <Muted id="router-clean-hint">No unsaved changes.</Muted>
            ) : null}
          </div>
        </div>
      </div>
    </div>
  );
}

function NumberField(props: {
  id: string;
  label: string;
  value: number;
  hint: string;
  min?: number;
  max?: number;
  step?: number;
  onChange: (value: number) => void;
  onBlankChange?: (blank: boolean) => void;
}) {
  // The box holds the raw text, the draft holds the parsed number. They have to
  // be separate: a controlled input whose value is a number cannot be cleared,
  // because `Number("")` is `0` -- so writing 0 on every keystroke is what makes
  // `max_retries` land on a value the host refuses, and refusing the clear
  // outright makes "60" impossible to retype as "30".
  //
  // Raw text is written by exactly one place: this input's own onChange. There
  // is deliberately no effect syncing `props.value` back into it. Such an effect
  // looks harmless but re-fires whenever the parent re-renders with a fresh
  // draft object, and it reinstated the old value straight after a clear --
  // typing "7" into a box that had just been emptied produced "17".
  //
  // Re-seeding happens the React way instead: the caller gives each field a
  // `key` carrying the provider id, so selecting a different provider remounts
  // the inputs and `useState` seeds them from the new provider. Same effect, no
  // effect.
  const [text, setText] = useState(String(props.value));
  const blank = text.trim() === "";

  useEffect(() => {
    props.onBlankChange?.(blank);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [blank]);

  return (
    <div className="form-group">
      <label htmlFor={props.id}>{props.label}</label>
      <input
        id={props.id}
        className="narrow"
        type="number"
        value={text}
        min={props.min}
        max={props.max}
        step={props.step ?? 1}
        onChange={(event) => {
          const raw = event.target.value.trim();
          setText(raw);
          if (raw === "") return;
          const parsed = Number(raw);
          if (Number.isFinite(parsed)) props.onChange(parsed);
        }}
      />
      <Muted>{props.hint}</Muted>
    </div>
  );
}

// ---------------------------------------------------------------------------

function ActiveSessions({ snapshot }: { snapshot: RouterSnapshot }) {
  return (
    <div className="panel router-panel" id="router-sessions">
      <div className="panel-head router-panel-head">
        <IconActivity className="router-head-icon" aria-hidden="true" />
        <div>
          <h2>Active Sessions</h2>
        </div>
        <span className={`badge ${snapshot.sessions_available ? "ok" : "warn"}`.trim()} id="router-session-count">
          {snapshot.sessions_available
            ? `${snapshot.sessions.length} sessions`
            : "sessions unavailable"}
        </span>
      </div>

      {!snapshot.sessions_available ? (
        <Muted>
          The host could not be reached, so the session list is unknown rather than empty. Start
          the host and refresh.
        </Muted>
      ) : snapshot.sessions.length === 0 ? (
        <Muted>No sessions on this host.</Muted>
      ) : (
        <ul className="router-session-list">
          {snapshot.sessions.map((session) => (
            <li key={session.session_id} data-session={session.session_id}>
              <div className="router-session-top">
                <span className="router-session-id mono">{session.session_id}</span>
                <span className="router-session-age">{relativeAge(session.updated_at)}</span>
                <span className="badge" data-state={session.session_state}>
                  {session.session_state}
                </span>
              </div>
              <div className="router-session-chips">
                {/* The provider and the model are two independent nulls. Either
                    one alone reads "not reported" -- falling back to the model
                    id in the provider's slot would put a value under a tooltip
                    that says the host reported a provider. */}
                <span className="router-chip" title="provider reported by the host">
                  {session.provider_id ?? "provider not reported"}
                </span>
                <span className="router-chip mono" title="model reported by the host">
                  {session.model_id ?? "model not reported"}
                </span>
                <span className="muted">seq {session.last_sequence}</span>
              </div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
