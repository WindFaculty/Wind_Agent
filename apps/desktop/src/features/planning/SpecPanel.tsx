import { useEffect, useRef, useState } from "react";
import type { SpecGetResult, SpecTask, SpecTaskStatus } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { Select, type SelectOption, type SelectTone } from "../../ui/Select";
import { executePlan, openPlanningFile, updateSpecTask } from "./planningActions";

const strings = vi.planning;
const statuses = Object.keys(strings.status) as SpecTaskStatus[];
const statusTone: Record<SpecTaskStatus, SelectTone> = {
  pending: "muted",
  running: "accent",
  done: "success",
  failed: "danger",
  blocked: "warn",
};
const statusOptions: SelectOption<SpecTaskStatus>[] = statuses.map((status) => ({
  value: status,
  label: strings.status[status],
  tone: statusTone[status],
}));

export function SpecTaskRow({
  task, tasks, disabled, running, error, onRun, onStatus,
}: {
  task: SpecTask;
  tasks: readonly SpecTask[];
  disabled: boolean;
  running?: boolean;
  error?: string;
  onRun: () => void;
  onStatus: (status: SpecTaskStatus) => void;
}) {
  const dependencyNames = task.depends_on.map((id) => tasks.find((entry) => entry.id === id)?.title ?? id);
  return (
    <li className="planning-card">
      <strong>{task.title}</strong>
      <span className="muted">● {strings.status[task.status]}</span>
      {dependencyNames.length ? (
        <p className="muted">{strings.dependencies} · {dependencyNames.join(", ")}</p>
      ) : null}
      {task.blocked && task.status !== "blocked" ? <p className="muted">{strings.taskBlocked}</p> : null}
      <div className="planning-actions">
        <button type="button" className="small" aria-label={strings.executeNamedTask(task.title)}
          disabled={disabled || running || task.status === "running" || task.status === "done"} onClick={onRun}>
          {strings.executeTask}
        </button>
        <Select<SpecTaskStatus>
          size="sm"
          aria-label={strings.taskStatus(task.title)}
          value={task.status}
          disabled={disabled}
          options={statusOptions}
          onChange={onStatus}
        />
      </div>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
    </li>
  );
}

export function SpecPanel({ sessionId, workspaceId, spec, running }: {
  sessionId: string;
  workspaceId: string;
  spec: SpecGetResult;
  running: boolean;
}) {
  const [read, setRead] = useState<{ source: SpecGetResult; result: SpecGetResult }>();
  const [error, setError] = useState<string>();
  const [taskError, setTaskError] = useState<{ id: string; message: string }>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const loadVersion = useRef(0);
  const current = read?.source === spec ? read.result : spec;

  useEffect(() => {
    const version = ++loadVersion.current;
    let active = true;
    async function load() {
      try {
        const result = await activeHost().call("spec/get", {
          workspace_id: workspaceId, spec_id: spec.spec_id,
        });
        if (active && version === loadVersion.current) {
          setRead({ source: spec, result });
          setError(undefined);
        }
      } catch {
        if (active && version === loadVersion.current) setError(strings.specFailed);
      }
    }
    void load();
    return () => { active = false; };
  }, [workspaceId, spec]);

  async function change(task: SpecTask, status?: SpecTaskStatus) {
    if (pending.current || (running && status === undefined)) return;
    pending.current = true;
    setBusy(true);
    setTaskError(undefined);
    const version = loadVersion.current;
    try {
      if (status === undefined) {
        const failure = await executePlan(activeHost(), {
          session_id: sessionId,
          target: { kind: "spec", id: spec.spec_id },
          task_id: task.id,
          place: "here",
        }, workspaceId);
        if (failure) setTaskError({ id: task.id, message: failure });
      } else {
        const result = await updateSpecTask(activeHost(), {
          workspace_id: workspaceId, spec_id: spec.spec_id, task_id: task.id, status,
        });
        if ("error" in result) setTaskError({ id: task.id, message: result.error });
        else if (version === loadVersion.current) {
          ++loadVersion.current;
          setRead({ source: spec, result: { ...current, tasks: result.tasks } });
        }
      }
    } catch {
      setTaskError({ id: task.id, message: status === undefined ? strings.executeFailed : strings.taskUpdateFailed });
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  return (
    <section aria-label={strings.specTitle(current.spec_id)} className="planning-card">
      <h4>{strings.specTitle(current.spec_id)}</h4>
      <div className="planning-actions">
        {[current.requirements_path, current.design_path, current.tasks_path].map((path) => (
          <button key={path} type="button" className="small" title={path}
            aria-label={strings.openDocument(path)}
            onClick={() => void openPlanningFile(workspaceId, path).then(setError)}>
            {path.split("/").at(-1)}
          </button>
        ))}
      </div>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <ul className="planning-list">
        {current.tasks.map((task) => (
          <SpecTaskRow
            key={task.id}
            task={task}
            tasks={current.tasks}
            disabled={busy}
            running={running}
            error={taskError?.id === task.id ? taskError.message : undefined}
            onRun={() => void change(task)}
            onStatus={(status) => void change(task, status)}
          />
        ))}
      </ul>
    </section>
  );
}
