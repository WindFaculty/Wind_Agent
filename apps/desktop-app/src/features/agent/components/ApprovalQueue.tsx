import { useQueryClient } from "@tanstack/react-query";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { Badge, Button, Icon } from "../../../shared/ui";
import type { PendingGrant } from "../../../bindings";

/**
 * The approval queue the control plane could list but never resolve.
 *
 * `available: false` means the queue could not be read, which is not the same as
 * an empty queue — a turn blocked on approval would then look like it was
 * waiting on nothing. So an unreadable queue is reported, and only a read queue
 * with no rows renders nothing at all.
 */
export function ApprovalQueue() {
  const query = useDesktopQuery("grants", undefined, { refetchIntervalMs: 2000 });
  const decide = useDesktopCommand("decide_grant");
  const client = useQueryClient();

  if (query.isPending) return null;
  if (query.isError) {
    return <QueueShell tone="bad" note={`approval queue unavailable: ${query.error.message}`} />;
  }
  const view = query.data;
  if (!view.available) return <QueueShell tone="warn" note={view.note} />;
  if (view.pending.length === 0) return null;

  const submit = (grant: PendingGrant, approved: boolean) =>
    decide.mutate(
      { query: { approvalId: grant.approval_id, approved, reason: approved ? "approved in app" : "denied in app" } },
      { onSettled: () => void client.invalidateQueries({ queryKey: ["grants"] }) },
    );

  return (
    <div className="border-t border-line bg-surface-1 px-3 py-2">
      <div className="flex items-center gap-1.5">
        <Icon name="shield" size={13} className="shrink-0 text-warn" />
        <span className="text-[12px] font-semibold text-heading">
          {view.pending.length} approval{view.pending.length === 1 ? "" : "s"} pending
        </span>
        <span className="min-w-0 flex-1 truncate font-mono text-[10px] text-subtle">{view.tool_policy}</span>
      </div>
      <ul className="mt-1.5 flex flex-col gap-1">
        {view.pending.map((grant) => (
          <li key={grant.approval_id} className="flex items-center gap-2 rounded-md border border-warn/40 bg-warn-soft px-2.5 py-1.5">
            <Badge tone="warn">{grant.state}</Badge>
            <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted">{grant.approval_id}</span>
            <Button size="sm" variant="ghost" disabled={decide.isPending} onClick={() => submit(grant, false)}>
              Deny
            </Button>
            <Button size="sm" disabled={decide.isPending} onClick={() => submit(grant, true)}>
              Approve
            </Button>
          </li>
        ))}
      </ul>
      {decide.isError ? (
        // A decision the host refused (already decided, expired, wrong owner) is
        // reported rather than swallowed: the row stays, and the reason is shown.
        <p className="mt-1.5 text-[11px] text-bad">{decide.error.message}</p>
      ) : null}
    </div>
  );
}

function QueueShell({ tone, note }: { tone: "warn" | "bad"; note: string }) {
  return (
    <div className="border-t border-line bg-surface-1 px-3 py-2">
      <div className="flex items-center gap-1.5">
        <Icon name="alert" size={13} className={tone === "bad" ? "shrink-0 text-bad" : "shrink-0 text-warn"} />
        <span className="text-[11.5px] text-muted">{note}</span>
      </div>
    </div>
  );
}