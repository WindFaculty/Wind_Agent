import { Activity, RefreshCw, ShieldAlert, Unlock } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { GatewayDiagnostics } from "../../ipc/client";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";

function formatDurationMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || ms <= 0) return "0 s";
  if (ms < 1_000) return `${ms} ms`;
  const seconds = Math.ceil(ms / 1_000);
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.floor(seconds / 60);
  const rem = seconds % 60;
  return rem === 0 ? `${minutes} ph` : `${minutes} ph ${rem} s`;
}

export function GatewayDiagnosticsPanel({
  initialDiagnostics,
}: {
  initialDiagnostics?: GatewayDiagnostics | null;
}) {
  const [data, setData] = useState<GatewayDiagnostics | null>(initialDiagnostics ?? null);
  const [loading, setLoading] = useState(initialDiagnostics === undefined);
  const [error, setError] = useState<string | null>(null);
  const [clearingId, setClearingId] = useState<string | null>(null);

  const load = useCallback(async () => {
    const fetcher = activeHost().gatewayDiagnostics;
    if (!fetcher) {
      setError(vi.models.diagnostics.unavailable);
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const snapshot = await fetcher();
      setData(snapshot);
    } catch {
      setError(vi.models.diagnostics.loadFailed);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (initialDiagnostics !== undefined) return;
    void load();
  }, [initialDiagnostics, load]);

  async function clearQuarantine(providerId: string) {
    const clearer = activeHost().gatewayClearQuarantine;
    if (!clearer) return;
    setClearingId(providerId);
    setError(null);
    try {
      await clearer(providerId);
      await load();
    } catch {
      setError(vi.models.diagnostics.clearFailed);
    } finally {
      setClearingId(null);
    }
  }

  const quarantined = data?.providers.filter((provider) => provider.quarantined) ?? [];
  const degradedModels = data?.models ?? [];
  const activeRateLimits =
    data?.rate_limits.filter(
      (entry) => entry.daily_exhausted || (entry.cooldown_remaining_ms ?? 0) > 0,
    ) ?? [];
  const recentEvents = data?.recent_events ?? [];

  return (
    <section
      className="panel gateway-diagnostics-panel"
      data-testid="gateway-diagnostics-panel"
      aria-label={vi.models.diagnostics.title}
    >
      <header className="panel-header">
        <div>
          <h2>
            <Activity size={16} aria-hidden="true" /> {vi.models.diagnostics.title}
          </h2>
          <p className="muted">{vi.models.diagnostics.hint}</p>
        </div>
        <button
          type="button"
          className="ghost small"
          data-testid="gateway-diagnostics-refresh"
          disabled={loading}
          onClick={() => void load()}
        >
          <RefreshCw size={13} className={loading ? "is-spinning" : undefined} aria-hidden="true" />
          {vi.models.diagnostics.refresh}
        </button>
      </header>

      {error ? (
        <p className="error-text" role="alert" data-testid="gateway-diagnostics-error">
          {error}
        </p>
      ) : null}

      {loading && data === null ? (
        <p className="muted">{vi.models.diagnostics.loading}</p>
      ) : data !== null ? (
        <>
          <dl className="gateway-diag-counters" data-testid="gateway-diagnostics-counters">
            <div>
              <dt>{vi.models.diagnostics.uptime}</dt>
              <dd>{formatDurationMs(data.uptime_ms)}</dd>
            </div>
            <div>
              <dt>{vi.models.diagnostics.callsOk}</dt>
              <dd>{data.counters.calls_ok}</dd>
            </div>
            <div>
              <dt>{vi.models.diagnostics.callsError}</dt>
              <dd>{data.counters.calls_error}</dd>
            </div>
            <div>
              <dt>{vi.models.diagnostics.reroutes}</dt>
              <dd>{data.counters.reroutes_failover + data.counters.reroutes_budget_downgrade}</dd>
            </div>
            <div>
              <dt>{vi.models.diagnostics.breakersOpen}</dt>
              <dd>{data.counters.breaker_opens_total}</dd>
            </div>
            <div>
              <dt>{vi.models.diagnostics.quarantines}</dt>
              <dd>{quarantined.length}</dd>
            </div>
            <div>
              <dt>{vi.models.diagnostics.allBlocked}</dt>
              <dd>{data.counters.all_blocked_total}</dd>
            </div>
          </dl>

          {quarantined.length === 0 &&
          degradedModels.length === 0 &&
          activeRateLimits.length === 0 ? (
            <p className="muted" data-testid="gateway-diagnostics-healthy">
              {vi.models.diagnostics.healthyEmpty}
            </p>
          ) : null}

          {quarantined.length > 0 ? (
            <div className="gateway-diag-group" data-testid="gateway-quarantine-list">
              <h3>
                <ShieldAlert size={14} aria-hidden="true" />{" "}
                {vi.models.diagnostics.quarantinedSection}
              </h3>
              <ul>
                {quarantined.map((provider) => (
                  <li key={provider.provider_id} data-provider-id={provider.provider_id}>
                    <span>
                      <strong>{provider.provider_id}</strong>
                      {provider.error_class ? ` · ${provider.error_class}` : ""}
                      {provider.retry_after_ms !== null
                        ? ` · ${formatDurationMs(provider.retry_after_ms)}`
                        : ""}
                    </span>
                    <button
                      type="button"
                      className="ghost small"
                      data-testid={`gateway-clear-quarantine-${provider.provider_id}`}
                      disabled={clearingId === provider.provider_id}
                      onClick={() => void clearQuarantine(provider.provider_id)}
                    >
                      <Unlock size={13} aria-hidden="true" />
                      {clearingId === provider.provider_id
                        ? vi.models.diagnostics.clearing
                        : vi.models.diagnostics.clearQuarantine}
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {degradedModels.length > 0 ? (
            <div className="gateway-diag-group" data-testid="gateway-breakers-list">
              <h3>{vi.models.diagnostics.breakersSection}</h3>
              <ul>
                {degradedModels.map((model) => (
                  <li key={`${model.provider_id}/${model.model_id}`}>
                    <code>
                      {model.provider_id}/{model.model_id}
                    </code>{" "}
                    · {model.state} ({model.failures})
                    {model.retry_after_ms !== null
                      ? ` · ${formatDurationMs(model.retry_after_ms)}`
                      : ""}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {activeRateLimits.length > 0 ? (
            <div className="gateway-diag-group" data-testid="gateway-ratelimits-list">
              <h3>{vi.models.diagnostics.rateLimitsSection}</h3>
              <ul>
                {activeRateLimits.map((entry) => (
                  <li key={`${entry.provider_id}/${entry.model_id}`}>
                    <code>
                      {entry.provider_id}/{entry.model_id}
                    </code>{" "}
                    ·{" "}
                    {entry.daily_exhausted
                      ? vi.models.diagnostics.dailyExhausted
                      : formatDurationMs(entry.cooldown_remaining_ms)}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          <details className="gateway-diag-events" data-testid="gateway-events-section">
            <summary>
              {vi.models.diagnostics.eventsSection} ({recentEvents.length})
            </summary>
            {recentEvents.length === 0 ? (
              <p className="muted">{vi.models.diagnostics.noEvents}</p>
            ) : (
              <ul>
                {recentEvents.slice(-15).reverse().map((event, idx) => (
                  <li key={`${event.ts_ms}-${event.kind}-${idx}`}>
                    <code>{event.event_id ?? `gw.${event.kind}`}</code>
                    {event.provider_id ? ` · ${event.provider_id}` : ""}
                    {event.model_id ? `/${event.model_id}` : ""} — {event.detail}
                  </li>
                ))}
              </ul>
            )}
          </details>
        </>
      ) : null}
    </section>
  );
}
