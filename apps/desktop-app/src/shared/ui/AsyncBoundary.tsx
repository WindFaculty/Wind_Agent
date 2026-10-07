import type { UseQueryResult } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { AppError, isConnectivityError, toAppError, type PagePhase } from "../types/common";
import { Badge, Button, EmptyState, ErrorPanel, Skeleton } from "./primitives";

/**
 * The ten global UX states (`wind_agent_v1.md` section 17), mapped from a
 * React Query result. Pages must not build happy paths only, so the mapping
 * lives in one shared place and every page goes through it.
 */
export function phaseFromError(error: unknown): PagePhase {
  if (!(error instanceof AppError)) {
    if (isConnectivityError(error)) return "OFFLINE";
    return "ERROR";
  }
  switch (error.code) {
    case "OFFLINE":
      return "OFFLINE";
    case "UNAVAILABLE":
      return "UNAVAILABLE";
    case "DEGRADED":
      return "DEGRADED";
    case "PERMISSION_REQUIRED":
      return "PERMISSION_REQUIRED";
    case "NOT_CONFIGURED":
      return "UNAVAILABLE";
    default:
      return "ERROR";
  }
}

interface AsyncBoundaryProps<T> {
  query: UseQueryResult<T, Error>;
  children: (data: T) => ReactNode;
  isEmpty?: (data: T) => boolean;
  empty?: ReactNode;
  /** Render a "partial data" banner above the children when true. */
  partial?: (data: T) => string | null;
  skeleton?: ReactNode;
  errorTitle?: string;
  className?: string;
}

/**
 * Renders one query through the shared state machine:
 * LOADING → ERROR/OFFLINE/... → EMPTY → READY (+ optional PARTIAL banner).
 */
export function AsyncBoundary<T>({
  query,
  children,
  isEmpty,
  empty,
  partial,
  skeleton,
  errorTitle,
  className,
}: AsyncBoundaryProps<T>) {
  if (query.isPending) {
    return <div className={className}>{skeleton ?? <Skeleton variant="card" />}</div>;
  }

  if (query.isError) {
    const appError = toAppError(query.error);
    const phase = phaseFromError(query.error);
    return (
      <div className={className}>
        <PhasePanel
          phase={phase}
          error={appError}
          title={errorTitle}
          onRetry={appError.retryable ? () => void query.refetch() : undefined}
        />
      </div>
    );
  }

  const data = query.data as T;
  if (isEmpty?.(data)) {
    return <div className={className}>{empty ?? <EmptyState title="Nothing here yet" />}</div>;
  }

  const partialReason = partial?.(data) ?? null;
  return (
    <div className={className}>
      {partialReason ? (
        <div className="mb-2.5 flex items-center gap-2 rounded-md border border-warn/40 bg-warn-soft px-3 py-1.5 text-[11.5px] text-warn">
          <span className="font-semibold uppercase tracking-wide">Partial</span>
          <span className="text-text">{partialReason}</span>
        </div>
      ) : null}
      {children(data)}
      {query.isFetching ? (
        <div className="mt-2 text-right font-mono text-[10px] text-subtle">refreshing…</div>
      ) : null}
    </div>
  );
}

interface PhasePanelProps {
  phase: PagePhase;
  error?: AppError | null;
  title?: string;
  hint?: string | null;
  onRetry?: () => void;
  action?: ReactNode;
  className?: string;
}

/** Renders any non-READY phase explicitly. Used by tests and state demos. */
export function PhasePanel({ phase, error, title, hint, onRetry, action, className }: PhasePanelProps) {
  switch (phase) {
    case "INITIAL":
    case "LOADING":
      return (
        <div className={className} aria-label="loading">
          <Skeleton variant="card" count={3} />
        </div>
      );
    case "EMPTY":
      return (
        <div className={className}>
          <EmptyState title={title ?? "Nothing here yet"} description={hint ?? undefined} action={action} />
        </div>
      );
    case "READY":
      return null;
    case "PARTIAL":
      return (
        <div className={className}>
          <ErrorPanel title="Partial data" message={error?.message ?? "Some data is missing."} hint={hint} />
        </div>
      );
    case "OFFLINE":
      return (
        <div className={className}>
          <ErrorPanel
            title="Host offline"
            message={error?.message ?? "The WindAgent host is not running."}
            hint={hint ?? "Start the host, then retry."}
            detail={error?.detail}
            onRetry={onRetry}
            action={action}
          />
        </div>
      );
    case "UNAVAILABLE":
      return (
        <div className={className}>
          <ErrorPanel
            title={title ?? "Unavailable"}
            message={error?.message ?? "This capability is not available on this machine."}
            hint={hint}
            detail={error?.detail}
            onRetry={onRetry}
            action={action}
          />
        </div>
      );
    case "DEGRADED":
      return (
        <div className={className}>
          <ErrorPanel
            title="Degraded"
            message={error?.message ?? "The runtime is running in a degraded mode."}
            hint={hint}
            detail={error?.detail}
            onRetry={onRetry}
            action={action}
          />
        </div>
      );
    case "PERMISSION_REQUIRED":
      return (
        <div className={className}>
          <ErrorPanel
            title="Permission required"
            message={error?.message ?? "An operator grant is required before this data can be read."}
            hint={hint ?? "Open the approval queue to grant access."}
            detail={error?.detail}
            action={action}
          />
        </div>
      );
    case "ERROR":
    default:
      return (
        <div className={className}>
          <ErrorPanel
            title={title ?? "Error"}
            message={error?.message ?? "The request failed."}
            hint={hint ?? error?.hint}
            detail={error?.detail}
            onRetry={onRetry}
            action={action}
          />
        </div>
      );
  }
}

export function PhaseBadge({ phase }: { phase: PagePhase }) {
  const tone =
    phase === "READY" ? "ok" : phase === "EMPTY" || phase === "INITIAL" ? "neutral" : phase === "PARTIAL" || phase === "DEGRADED" ? "warn" : "bad";
  return <Badge tone={tone}>{phase}</Badge>;
}

export function RetryButton({ onClick }: { onClick: () => void }) {
  return (
    <Button size="sm" icon="refresh" onClick={onClick}>
      Retry
    </Button>
  );
}
