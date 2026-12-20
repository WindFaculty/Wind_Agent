import {
  AlertCircle,
  Check,
  CheckCircle2,
  Clock,
  Copy,
  Search,
  Terminal,
  XCircle,
} from "lucide-react";
import { useMemo, useState } from "react";
import type { ApiCallLogEntry } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { ProviderLogo } from "./ProviderLogo";
import { formatTokenCount, formatUsd } from "./usage";

const DEFAULT_VISIBLE_CALLS = 20;

export function formatCallTime(startedMs: number, now = Date.now()): string {
  const date = new Date(startedMs);
  const current = new Date(now);
  const sameDay =
    date.getFullYear() === current.getFullYear() &&
    date.getMonth() === current.getMonth() &&
    date.getDate() === current.getDate();
  if (sameDay) {
    return date.toLocaleTimeString("vi-VN", {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  }
  return date.toLocaleString("vi-VN", {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function formatCallDuration(durationMs: number | undefined): string | null {
  if (durationMs === undefined || !Number.isFinite(durationMs) || durationMs < 0) return null;
  if (durationMs < 1000) return vi.models.dashboard.callLog.latencyMs(Math.round(durationMs));
  return vi.models.dashboard.callLog.latencySec(
    (durationMs / 1000).toLocaleString("vi-VN", {
      minimumFractionDigits: 1,
      maximumFractionDigits: 2,
    }),
  );
}

function callTargetLabel(
  entry: ApiCallLogEntry,
  modelNames: ReadonlyMap<string, string>,
): string {
  if (entry.source === "probe") return vi.models.dashboard.callLog.probeAction;
  if (entry.source === "catalog") return vi.models.dashboard.callLog.catalogAction;
  if (entry.model_id.trim().length === 0) return vi.models.dashboard.callLog.unknownModel;
  return modelNames.get(`${entry.provider_id}::${entry.model_id}`) ?? entry.model_id;
}

export function filterApiCalls(
  calls: readonly ApiCallLogEntry[],
  query: string,
  providerNames: ReadonlyMap<string, string>,
  modelNames: ReadonlyMap<string, string>,
): ApiCallLogEntry[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return [...calls];
  return calls.filter((entry) => {
    const providerName = providerNames.get(entry.provider_id) ?? entry.provider_id;
    const target = callTargetLabel(entry, modelNames);
    const haystack = [
      entry.provider_id,
      providerName,
      entry.model_id,
      target,
      entry.protocol ?? "",
      entry.source,
      entry.error_code ?? "",
      entry.error ?? "",
      entry.call_id,
    ]
      .join(" ")
      .toLowerCase();
    return haystack.includes(needle);
  });
}

export function ProviderApiLog({
  calls,
  total,
  errorCount,
  loading,
  error,
  showProvider,
  providerNames,
  modelNames,
  onlyErrors,
  onOnlyErrorsChange,
  onSelectProvider,
}: {
  calls: readonly ApiCallLogEntry[];
  total: number;
  errorCount: number;
  loading: boolean;
  error: string | null;
  showProvider: boolean;
  providerNames: ReadonlyMap<string, string>;
  modelNames: ReadonlyMap<string, string>;
  onlyErrors: boolean;
  onOnlyErrorsChange: (onlyErrors: boolean) => void;
  onSelectProvider?: (id: string) => void;
}) {
  const [query, setQuery] = useState("");
  const [expanded, setExpanded] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const filtered = useMemo(
    () => filterApiCalls(calls, query, providerNames, modelNames),
    [calls, query, providerNames, modelNames],
  );

  const visible = expanded || query.trim().length > 0
    ? filtered
    : filtered.slice(0, DEFAULT_VISIBLE_CALLS);
  const hiddenCount = filtered.length - visible.length;

  function copyError(entry: ApiCallLogEntry) {
    const text = [entry.error_code ? `[${entry.error_code}]` : null, entry.error]
      .filter(Boolean)
      .join(" ");
    if (!text) return;
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedId(entry.call_id);
      setTimeout(() => {
        setCopiedId((current) => (current === entry.call_id ? null : current));
      }, 1800);
    });
  }

  return (
    <div className="pd-section-card pd-log-section" data-testid="provider-api-log">
      <div className="pd-log-head">
        <div className="pd-log-title-group">
          <span className="pd-quota-heading pd-log-heading">
            <Terminal size={13} aria-hidden="true" />
            <span>{vi.models.dashboard.callLog.title}</span>
          </span>
          <span className="pd-rl-tier" data-testid="api-log-total">
            {vi.models.dashboard.callLog.totalCount(total)}
          </span>
          {errorCount > 0 ? (
            <span className="pd-state-pill pd-pill-danger" data-testid="api-log-error-count">
              {vi.models.dashboard.callLog.errorCount(errorCount)}
            </span>
          ) : null}
        </div>
        <div className="segmented pd-log-filter-tabs" role="group" aria-label={vi.models.dashboard.callLog.title}>
          <button
            type="button"
            className={`ghost small${!onlyErrors ? " is-active" : ""}`}
            data-testid="api-log-filter-all"
            aria-pressed={!onlyErrors}
            onClick={() => onOnlyErrorsChange(false)}
          >
            {vi.models.dashboard.callLog.allFilter}
          </button>
          <button
            type="button"
            className={`ghost small${onlyErrors ? " is-active" : ""}`}
            data-testid="api-log-filter-errors"
            aria-pressed={onlyErrors}
            onClick={() => onOnlyErrorsChange(true)}
          >
            {vi.models.dashboard.callLog.errorsOnlyFilter}
          </button>
        </div>
      </div>

      {calls.length > 0 || query.length > 0 ? (
        <label className="pd-rl-search">
          <Search size={13} aria-hidden="true" />
          <input
            type="search"
            value={query}
            placeholder={vi.models.dashboard.callLog.searchPlaceholder}
            aria-label={vi.models.dashboard.callLog.searchPlaceholder}
            onChange={(event) => setQuery(event.target.value)}
          />
        </label>
      ) : null}

      {error ? (
        <p className="error-text pd-inline-msg" role="alert">
          {error}
        </p>
      ) : null}

      {loading && calls.length === 0 ? (
        <p className="pd-quota-empty">{vi.common.loading}</p>
      ) : visible.length === 0 ? (
        <p className="pd-quota-empty" data-testid="api-log-empty">
          {query.trim().length > 0
            ? vi.models.dashboard.callLog.noMatch
            : onlyErrors
              ? vi.models.dashboard.callLog.emptyErrors
              : vi.models.dashboard.callLog.empty}
        </p>
      ) : (
        <div className="pd-log-list" data-testid="api-log-list">
          {visible.map((entry) => {
            const target = callTargetLabel(entry, modelNames);
            const providerLabel = providerNames.get(entry.provider_id) ?? entry.provider_id;
            const durationText = formatCallDuration(
              entry.duration_ms === undefined ? undefined : Number(entry.duration_ms),
            );
            const hasTokens =
              entry.input_tokens !== undefined || entry.output_tokens !== undefined;
            const inputTokens = Number(entry.input_tokens ?? 0);
            const outputTokens = Number(entry.output_tokens ?? 0);
            const reasoningTokens = Number(entry.reasoning_tokens ?? 0);
            const cacheTokens = Number(entry.cache_tokens ?? 0);
            const costNum = entry.cost_usd === undefined ? 0 : Number(entry.cost_usd);
            const showErrorBox = !entry.ok || Boolean(entry.error);
            const errorMessage = entry.error ?? vi.models.dashboard.callLog.unknownError;
            const startedMs = Number(entry.started_ms);
            const fullStamp = new Date(startedMs).toLocaleString("vi-VN");
            const copied = copiedId === entry.call_id;

            return (
              <article
                key={entry.call_id}
                className={`pd-log-row${entry.ok ? " pd-log-ok" : " pd-log-err"}`}
                data-testid="api-log-row"
                data-status={entry.ok ? "ok" : "error"}
                data-provider-id={entry.provider_id}
              >
                <div className="pd-log-row-top">
                  <span
                    className={`pd-state-pill pd-log-status ${entry.ok ? "pd-pill-ok" : "pd-pill-danger"}`}
                  >
                    {entry.ok ? (
                      <CheckCircle2 size={11} aria-hidden="true" />
                    ) : (
                      <XCircle size={11} aria-hidden="true" />
                    )}
                    <span>
                      {entry.ok
                        ? vi.models.dashboard.callLog.statusOk
                        : vi.models.dashboard.callLog.statusError}
                    </span>
                  </span>

                  <time className="pd-log-time" title={fullStamp}>
                    <Clock size={11} aria-hidden="true" />
                    <span>{formatCallTime(startedMs)}</span>
                  </time>

                  {showProvider ? (
                    onSelectProvider ? (
                      <button
                        type="button"
                        className="pd-log-provider-btn"
                        onClick={() => onSelectProvider(entry.provider_id)}
                      >
                        <ProviderLogo id={entry.provider_id} />
                        <span>{providerLabel}</span>
                      </button>
                    ) : (
                      <span className="pd-log-provider-tag">
                        <ProviderLogo id={entry.provider_id} />
                        <span>{providerLabel}</span>
                      </span>
                    )
                  ) : null}

                  <strong className="pd-log-model" title={entry.model_id || target}>
                    {target}
                  </strong>

                  <span className="pd-log-chip">
                    {vi.models.dashboard.callLog.sources[entry.source]}
                  </span>

                  {entry.protocol ? (
                    <span className="pd-log-chip">
                      {vi.models.protocolsShort[entry.protocol]}
                    </span>
                  ) : null}
                </div>

                <div className="pd-log-meta">
                  {durationText ? <span>{durationText}</span> : null}
                  {entry.first_byte_ms !== undefined ? (
                    <span>
                      {vi.models.dashboard.callLog.firstByte(Number(entry.first_byte_ms))}
                    </span>
                  ) : null}
                  {hasTokens ? (
                    <span>
                      {vi.models.dashboard.tokenBreakdown(
                        formatTokenCount(inputTokens),
                        formatTokenCount(outputTokens),
                      )}
                    </span>
                  ) : null}
                  {reasoningTokens > 0 ? (
                    <span>{vi.models.dashboard.reasoningTokens(formatTokenCount(reasoningTokens))}</span>
                  ) : null}
                  {cacheTokens > 0 ? (
                    <span>{vi.models.dashboard.cacheTokens(formatTokenCount(cacheTokens))}</span>
                  ) : null}
                  {Number.isFinite(costNum) && costNum > 0 && entry.cost_usd !== undefined ? (
                    <span className="pd-log-cost">{formatUsd(entry.cost_usd)}</span>
                  ) : null}
                </div>

                {showErrorBox ? (
                  <div className="pd-log-error" data-testid="api-log-error" role="alert">
                    <div className="pd-log-error-head">
                      <span className="pd-log-error-label">
                        <AlertCircle size={12} aria-hidden="true" />
                        <span>{vi.models.dashboard.callLog.errorHeading}</span>
                      </span>
                      {entry.error_code ? (
                        <code className="pd-log-error-code">{entry.error_code}</code>
                      ) : null}
                      <button
                        type="button"
                        className="ghost small pd-log-copy-btn"
                        onClick={() => copyError(entry)}
                      >
                        {copied ? (
                          <Check size={11} aria-hidden="true" />
                        ) : (
                          <Copy size={11} aria-hidden="true" />
                        )}
                        <span>
                          {copied
                            ? vi.models.dashboard.callLog.copiedError
                            : vi.models.dashboard.callLog.copyError}
                        </span>
                      </button>
                    </div>
                    <p className="pd-log-error-text">{errorMessage}</p>
                  </div>
                ) : null}
              </article>
            );
          })}
        </div>
      )}

      {query.trim().length === 0 && filtered.length > DEFAULT_VISIBLE_CALLS ? (
        <button
          type="button"
          className="ghost small pd-rl-more"
          onClick={() => setExpanded((prev) => !prev)}
        >
          {expanded
            ? vi.models.dashboard.callLog.showLess
            : vi.models.dashboard.callLog.showMore(hiddenCount)}
        </button>
      ) : null}
    </div>
  );
}
