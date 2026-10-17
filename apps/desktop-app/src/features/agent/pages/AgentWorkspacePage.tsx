import { useEffect, useState } from "react";
import { useParams } from "react-router";
import { WorkspaceLayout } from "../../../layouts/WorkspaceLayout";
import { AsyncBoundary, EmptyState, Skeleton, Split } from "../../../shared/ui";
import type { AgentSessionDetail, SubAgentNode } from "../../../shared/types/agent";
import { useAgentMessages, useAgentSession } from "../api";
import { AgentTreePanel } from "../components/AgentTreePanel";
import { ApprovalQueue } from "../components/ApprovalQueue";
import { Composer } from "../components/Composer";
import { MessageList } from "../components/MessageList";
import { ObservabilityPanel } from "../components/ObservabilityPanel";
import { SessionHeader } from "../components/SessionHeader";
import { SessionList } from "../components/SessionList";
import { SubAgentDrawer } from "../components/SubAgentDrawer";
import { useAgentLiveStream, type AgentLiveState } from "../state";

/**
 * The inner `Split` fixes its first pane: the chat gets the stored width, so
 * dragging the divider resizes the tree beside it (persisted under
 * `agent.tree`). Leaving ~300px for the tree on first run matches section 10.
 */
function chatInitialWidth(): number {
  if (typeof window === "undefined") return 640;
  return Math.max(360, window.innerWidth - 264 - 300);
}

export function AgentWorkspacePage() {
  const params = useParams();
  const sessionId = params.sessionId;
  const sessionQuery = useAgentSession(sessionId);
  const live = useAgentLiveStream(sessionId);
  const [selectedSubagent, setSelectedSubagent] = useState<SubAgentNode | null>(null);

  useEffect(() => {
    setSelectedSubagent(null);
  }, [sessionId]);

  return (
    <WorkspaceLayout>
      <Split
        direction="horizontal"
        storageKey="agent.sessions"
        initial={260}
        min={200}
        max={440}
        className="min-h-0 flex-1"
      >
        <SessionList activeId={sessionId ?? null} />
        <Split
          direction="horizontal"
          storageKey="agent.tree"
          initial={chatInitialWidth()}
          min={360}
          max={1600}
          className="h-full min-h-0"
        >
          <div className="flex h-full min-h-0 flex-col">
            {sessionId ? (
              <AsyncBoundary
                query={sessionQuery}
                className="flex min-h-0 flex-1 flex-col"
                skeleton={
                  <div className="p-4">
                    <Skeleton variant="card" count={3} />
                  </div>
                }
                errorTitle="Session unavailable"
              >
                {(session) => (
                  <>
                    <SessionHeader session={session} />
                    <ChatPanel session={session} live={live} />
                    <Composer session={session} />
                  </>
                )}
              </AsyncBoundary>
            ) : (
              <div className="flex flex-1 items-center justify-center p-6">
                <EmptyState
                  icon="agent"
                  title="No session selected"
                  description="Pick a session on the left or start a new one."
                />
              </div>
            )}
          </div>
          <AgentTreePanel
            session={sessionQuery.data}
            selectedSubagentId={selectedSubagent?.id ?? null}
            onSelect={setSelectedSubagent}
          />
        </Split>
      </Split>

      <ApprovalQueue />
      <ObservabilityPanel sessionId={sessionId} live={live} />
      <SubAgentDrawer sessionId={sessionId} subagent={selectedSubagent} onClose={() => setSelectedSubagent(null)} />
    </WorkspaceLayout>
  );
}

function ChatPanel({ session, live }: { session: AgentSessionDetail; live: AgentLiveState }) {
  const query = useAgentMessages(session.id);
  return (
    <AsyncBoundary
      query={query}
      className="flex min-h-0 flex-1 flex-col"
      skeleton={
        <div className="p-4">
          <Skeleton count={5} />
        </div>
      }
      errorTitle="Messages unavailable"
    >
      {(page) => <MessageList sessionId={session.id} messages={page.messages} streaming={live.streaming} />}
    </AsyncBoundary>
  );
}
