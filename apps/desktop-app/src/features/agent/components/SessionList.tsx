import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router";
import { compact } from "../../../lib/format";
import { cx } from "../../../shared/lib/cx";
import { AsyncBoundary, Badge, Button, EmptyState, Icon, ReadingValue, Skeleton, StatusDot } from "../../../shared/ui";
import type { AgentSessionSummary } from "../../../shared/types/agent";
import { invalidateAgent, useAgentSessions, useCreateAgentSession } from "../api";
import { relativeAgeMs, runtimeTone, tokenReading } from "../format";

export function SessionList({ activeId }: { activeId: string | null }) {
  const query = useAgentSessions();
  const create = useCreateAgentSession();
  const client = useQueryClient();
  const navigate = useNavigate();

  const newSession = () => {
    create.mutate(
      { query: { title: "New session" } },
      {
        onSuccess: (session) => {
          invalidateAgent(client, ["agent_sessions_list"]);
          navigate(`/agent/${session.id}`);
        },
      },
    );
  };

  return (
    <div className="flex h-full min-h-0 flex-col bg-surface-1">
      <div className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-2">
        <Icon name="agent" size={13} className="text-muted" />
        <span className="min-w-0 flex-1 text-[12px] font-semibold text-heading">Sessions</span>
        <span className="font-mono text-[10px] text-subtle">{query.data?.length ?? "—"}</span>
        <Button size="sm" icon="plus" loading={create.isPending} onClick={newSession}>
          New
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        <AsyncBoundary
          query={query}
          isEmpty={(sessions) => sessions.length === 0}
          empty={
            <EmptyState
              icon="agent"
              title="No sessions yet."
              description="Start a session to run the main agent."
              action={
                <Button size="sm" icon="plus" loading={create.isPending} onClick={newSession}>
                  New session
                </Button>
              }
            />
          }
          skeleton={<Skeleton count={6} />}
          errorTitle="Sessions unavailable"
        >
          {(sessions) => (
            <div className="flex flex-col gap-1">
              {[...sessions]
                .sort((a, b) => b.updatedAt - a.updatedAt)
                .map((session) => (
                  <SessionRow
                    key={session.id}
                    session={session}
                    active={session.id === activeId}
                    onSelect={() => navigate(`/agent/${session.id}`)}
                  />
                ))}
            </div>
          )}
        </AsyncBoundary>
      </div>
    </div>
  );
}

function SessionRow({ session, active, onSelect }: { session: AgentSessionSummary; active: boolean; onSelect: () => void }) {
  const tone = runtimeTone(session.runtimeState);
  return (
    <button
      type="button"
      onClick={onSelect}
      aria-current={active ? "true" : undefined}
      className={cx(
        "flex w-full flex-col gap-1 rounded-md border px-2.5 py-2 text-left transition-colors",
        active ? "border-accent/50 bg-accent-soft" : "border-transparent hover:bg-surface-2",
      )}
    >
      <span className="flex items-center gap-1.5">
        <StatusDot tone={tone} pulse={session.runtimeState === "RUNNING"} />
        <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-heading">{session.title}</span>
        <Badge tone={tone}>{session.runtimeState}</Badge>
      </span>
      <span className="flex items-center gap-2 text-[10.5px] text-muted">
        <span className="min-w-0 flex-1 truncate font-mono">{session.model ?? "model unknown"}</span>
        <span className="shrink-0">{relativeAgeMs(session.updatedAt)}</span>
      </span>
      <span className="flex items-center gap-2 text-[10.5px] text-subtle">
        <span className="shrink-0">{session.turnCount} turn{session.turnCount === 1 ? "" : "s"}</span>
        <span className="min-w-0 flex-1 truncate">
          <ReadingValue
            value={tokenReading(session.tokens.total, "no usage recorded for this session")}
            render={(value) => `${compact(value)} tokens`}
          />
        </span>
      </span>
    </button>
  );
}
