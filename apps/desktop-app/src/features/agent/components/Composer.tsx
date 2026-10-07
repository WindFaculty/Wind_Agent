import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import type { AgentSessionDetail } from "../../../shared/types/agent";
import { Button, TextArea } from "../../../shared/ui";
import { invalidateAgent, useCancelAgentTurn, useSendAgentMessage, SESSION_QUERY_COMMANDS } from "../api";

export function Composer({ session }: { session: AgentSessionDetail }) {
  const [text, setText] = useState("");
  const send = useSendAgentMessage();
  const cancel = useCancelAgentTurn();
  const client = useQueryClient();
  const running = session.runtimeState === "RUNNING";
  const canSend = text.trim().length > 0 && !send.isPending;

  const submit = () => {
    const value = text.trim();
    if (!value) return;
    send.mutate(
      { query: { sessionId: session.id, text: value } },
      {
        onSuccess: () => {
          setText("");
          invalidateAgent(client, SESSION_QUERY_COMMANDS);
        },
      },
    );
  };

  return (
    <div className="flex shrink-0 flex-col gap-1.5 border-t border-line bg-surface-1 px-3 py-2.5">
      <div className="flex items-end gap-2">
        <TextArea
          aria-label="Message the agent"
          placeholder="Message the agent…"
          rows={2}
          value={text}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
              event.preventDefault();
              if (canSend) submit();
            }
          }}
          className="min-h-0 resize-none"
        />
        {running ? (
          <Button
            variant="danger"
            icon="stop"
            loading={cancel.isPending}
            onClick={() =>
              cancel.mutate(
                { query: { sessionId: session.id } },
                { onSuccess: () => invalidateAgent(client, ["agent_session_get", "agent_sessions_list"]) },
              )
            }
          >
            Cancel
          </Button>
        ) : null}
        <Button variant="primary" icon="arrow-up" disabled={!canSend} loading={send.isPending} onClick={submit}>
          Send
        </Button>
      </div>
      <div className="text-[10.5px] text-subtle">
        Ctrl+Enter to send. Todos are agent-authored — ask in chat to change them.
      </div>
    </div>
  );
}
