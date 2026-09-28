/**
 * Views shared by more than one panel. Each one replaces the matching
 * `innerHTML` assignment in `ui/render.js` and `ui/panels.js`; the markup and
 * the wording are kept, the string building is not.
 */
import { Badge, JsonBlock, KeyValue, Muted, Subhead } from "./atoms";
import { dependencySummary, listText, orUnknown } from "../lib/format";
import type {
  DeliverableView as Deliverable,
  DependencyReport,
  DelegationView as Delegation,
  GrantsView,
  IntegrationsView,
  PendingGrant,
  ToolHistoryView as ToolHistory,
  ToolUsageView as ToolUsage,
  VerificationView,
} from "../bindings";

/** `ui/render.js:75-84`. */
function Verification({ value }: { value: VerificationView | null }) {
  if (!value) return null;
  return (
    <div className={`verification ${value.passed ? "passed" : "failed"}`}>
      <strong>verification: {value.state}</strong>
      <span className="muted">
        {" "}
        ({value.passed_checks}/{value.required_checks} required checks passed
        {value.failed_checks ? `, ${value.failed_checks} failed` : ""})
      </span>
      {value.detail ? <Muted>{value.detail}</Muted> : null}
    </div>
  );
}

/** `ui/render.js:87-98`. Diff text goes in a `pre` as a text node, never markup. */
function Patch({ deliverable }: { deliverable: Deliverable }) {
  const files = deliverable.patch.files;
  if (files.length === 0) return null;
  return (
    <>
      <h3>Patch{deliverable.patch.truncated ? " (truncated)" : ""}</h3>
      {files.map((file) => (
        <details className="patch" key={file.path}>
          <summary>
            {file.change} · {file.path}
          </summary>
          <pre>{file.diff || "(no diff)"}</pre>
        </details>
      ))}
    </>
  );
}

/** `ui/render.js:100-112` and `ui/render.js:127-128`. */
export function DeliverableView({ value }: { value: Deliverable | null }) {
  if (!value) return null;
  return (
    <>
      <p>
        <Badge state={value.state} /> <span className="muted">{value.note || ""}</span>
      </p>
      {value.failure ? <Muted>failure: {value.failure}</Muted> : null}
      <Verification value={value.verification} />
      <Patch deliverable={value} />
    </>
  );
}

/** `ui/render.js:53-73`. */
export function DependencyTable({ report }: { report: DependencyReport }) {
  return (
    <table id="deps-table">
      <thead>
        <tr>
          <th>Tool</th>
          <th>Status</th>
          <th>Path</th>
          <th>Version</th>
        </tr>
      </thead>
      <tbody>
        {report.statuses.map((dependency) => (
          <tr key={dependency.id}>
            <td>{dependency.name}</td>
            <td className={dependency.detected ? undefined : "muted"}>
              {dependency.detected ? "detected" : "missing"}
            </td>
            <td className="mono">{dependency.path || ""}</td>
            <td className="mono">{dependency.version || ""}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** `ui/panels.js:5-15`. `available: false` is a distinct state, not zero. */
export function ToolUsagePanel({ value }: { value: ToolUsage }) {
  return (
    <div className="panel">
      <Subhead>Tool usage</Subhead>
      {value.available && !value.unknown ? (
        <>
          <KeyValue label="completed" value={value.completed} />
          <KeyValue label="failed" value={value.failed} />
          {value.note ? <Muted>{value.note}</Muted> : null}
        </>
      ) : (
        <Muted>{value.note || "tool usage is not exposed by the control API"}</Muted>
      )}
    </div>
  );
}

/** `ui/panels.js:17-47`. */
export function ToolHistoryPanel({ value }: { value: ToolHistory }) {
  if (!value.available) {
    return (
      <div className="panel">
        <Subhead>Tool history</Subhead>
        <Muted>{value.note || "tool history is not exposed by the control API"}</Muted>
      </div>
    );
  }
  return (
    <div className="panel">
      <Subhead>Tool history</Subhead>
      <KeyValue label="total calls" value={value.total_calls} />
      <KeyValue label="mutations" value={value.mutations} />
      <KeyValue label="blocked mutations" value={value.blocked_mutations} />
      <KeyValue label="duplicate calls" value={value.duplicate_calls} />
      <KeyValue label="verification runs" value={value.verification_runs} />
      {value.note ? <Muted>{value.note}</Muted> : null}
      {value.detailed ? (
        <ul className="events">
          {value.calls.length === 0 ? (
            <li className="muted">No individual tool receipts</li>
          ) : (
            value.calls.map((call, index) => (
              <li key={`${call.operation_id ?? call.tool}-${index}`}>
                {[call.tool, call.status, call.operation_id, call.receipt]
                  .filter(Boolean)
                  .join(" · ")}
              </li>
            ))
          )}
        </ul>
      ) : null}
    </div>
  );
}

/** `ui/panels.js:49-91`. */
export function DelegationPanel({ value }: { value: Delegation }) {
  if (!value.available) {
    return <Muted>{value.note || "worker delegation is not exposed by the control API"}</Muted>;
  }
  const empty =
    value.task_tree.length === 0
    && value.reservations.length === 0
    && value.wait_reasons.length === 0
    && !value.note;
  return (
    <>
      {value.task_tree.length > 0 ? (
        <>
          <Subhead>Task tree</Subhead>
          <ul className="events">
            {value.task_tree.map((task) => (
              <li key={task.task_id}>
                {"  ".repeat(task.depth || 0)}
                {task.state} · {task.task_id}
                {task.optional ? " · optional" : ""}
              </li>
            ))}
          </ul>
        </>
      ) : null}
      {value.reservations.length > 0 ? (
        <>
          <Subhead>Budget reservations</Subhead>
          {value.reservations.map((reservation) => (
            <KeyValue
              key={`${reservation.parent_id}->${reservation.child_id}`}
              label={`${reservation.parent_id} -> ${reservation.child_id}`}
              value={reservation.reserved_units == null ? "unknown" : `${reservation.reserved_units} unit(s)`}
            />
          ))}
        </>
      ) : null}
      {value.wait_reasons.length > 0 ? (
        <>
          <Subhead>Wait reasons</Subhead>
          {value.wait_reasons.map((wait) => (
            <KeyValue key={wait.task_id} label={wait.task_id} value={wait.reason} />
          ))}
        </>
      ) : null}
      {value.note ? <Muted>{value.note}</Muted> : null}
      {empty ? <Muted>No delegated tasks for this run</Muted> : null}
    </>
  );
}

/**
 * `ui/panels.js:93-125`.
 *
 * `PendingGrant` has exactly three fields. The old renderer probed a list of
 * aliases because it read untyped JSON; with `PendingGrant` the alias table is
 * gone, and the raw dump is reserved for a shape the type system says cannot
 * arrive. That inversion is the point of the port: the fallback is now
 * unreachable in the typed path, so it can only fire on genuinely foreign data.
 */
const APPROVAL_HINT =
  "Decide from the CLI: wind approve <approval_id>. The control API has no approve or deny method, so this app cannot decide an approval.";

function isPendingGrant(value: unknown): value is PendingGrant {
  return typeof value === "object" && value !== null && "state" in value;
}

export function GrantItem({ item }: { item: PendingGrant }) {
  return <KeyValue label={item.approval_id} value={`${item.operation_id} · ${item.state}`} />;
}

/**
 * What the Tasks tab shows when the queue could not be read.
 *
 * `available: false` is not "no approvals are waiting" -- it is "this app does
 * not know". `ui/commands.js:73-79` hid the whole approvals panel in that state
 * and printed this line in its place, because a panel headed "Waiting for
 * approval" with an empty count reads as an empty queue, and that is the lie
 * `GrantsView.available` exists to prevent.
 */
export function GrantsUnavailable({ view }: { view: GrantsView }) {
  return <Muted id="grants-notice">{`${view.note ? `${view.note} ` : ""}${APPROVAL_HINT}`}</Muted>;
}

export function GrantList({ view }: { view: GrantsView }) {
  if (!view.available) {
    return <GrantsUnavailable view={view} />;
  }
  return (
    <>
      {view.pending.length === 0 ? <Muted>No approval is waiting on this host</Muted> : null}
      {view.pending.map((item) =>
        isPendingGrant(item) ? (
          <GrantItem key={item.approval_id} item={item} />
        ) : (
          <JsonBlock key={JSON.stringify(item)} value={item} fallback="unrecognized grant shape" />
        ),
      )}
      <Muted>{APPROVAL_HINT}</Muted>
    </>
  );
}

/** `ui/panels.js:129-169`. */
export function IntegrationsPanel({ view }: { view: IntegrationsView }) {
  if (!view.available) {
    return <Muted>{view.note || "integration status was not reported by the host"}</Muted>;
  }
  const allHealthy = view.integrations.every((item) => item.health === "Healthy");
  return (
    <>
      <span className={`badge ${allHealthy ? "ok" : "warn"}`}>
        {allHealthy ? "Healthy" : "Degraded"} · {view.integrations.length}
      </span>
      {view.integrations.map((item) => (
        <div className="panel" key={item.integration_id}>
          <div className="panel-head">
            <strong>{item.integration_id}</strong>
            <span className="badge">{item.health}</span>
          </div>
          <KeyValue label="capability" value={item.capability} />
          <KeyValue label="version" value={item.version} />
          <KeyValue label="operations" value={listText(item.supported_operations)} />
          <KeyValue label="permissions" value={listText(item.permissions)} />
          {item.degraded_reason ? <Muted>degraded: {item.degraded_reason}</Muted> : null}
        </div>
      ))}
      {view.note ? <Muted>{view.note}</Muted> : null}
      {view.integrations.length === 0 ? <Muted>The host reported an empty integration list</Muted> : null}
    </>
  );
}

/** `ui/render.js:43-51` re-exported so Setup and Diagnostics share one wording. */
export { dependencySummary, orUnknown };
