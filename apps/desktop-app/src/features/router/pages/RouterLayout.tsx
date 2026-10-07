import { Outlet } from "react-router";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { AsyncBoundary, Badge, TabNav } from "../../../shared/ui";
import { healthTone } from "../format";

const TABS = [
  { to: "/router/dashboard", label: "Dashboard" },
  { to: "/router/providers", label: "Providers" },
  { to: "/router/requests", label: "Requests" },
  { to: "/router/usage", label: "Usage" },
  { to: "/router/health", label: "Health" },
];

/** Router section shell: status chip, sub-navigation and the scroll body. */
export function RouterLayout() {
  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex items-center gap-3 px-6 pt-4">
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-[19px] font-bold tracking-tight text-heading">Router</h1>
          <p className="mt-0.5 text-xs text-muted">Provider traffic, request traces, usage and health.</p>
        </div>
        <RouterStatusBadge />
      </header>
      <TabNav items={TABS} className="mt-3 px-6" />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex max-w-[1500px] flex-col gap-5 px-6 py-5">
          <Outlet />
        </div>
      </div>
    </div>
  );
}

function RouterStatusBadge() {
  const query = useDesktopQuery("router_health_get", undefined, { refetchIntervalMs: 30_000 });
  return (
    <AsyncBoundary
      query={query}
      className="max-w-[240px]"
      skeleton={<span className="text-[11px] text-subtle">checking status…</span>}
      errorTitle="Router status"
    >
      {(health) => (
        <Badge tone={healthTone(health.status)} dot>
          {health.status}
        </Badge>
      )}
    </AsyncBoundary>
  );
}
