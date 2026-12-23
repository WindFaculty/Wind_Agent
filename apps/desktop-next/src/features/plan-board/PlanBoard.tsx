import { Check, Laptop, MonitorPlay } from "lucide-react";
import type { ReactNode } from "react";
import { useModelName } from "@/entities/catalog";
import { placeId, placeName, useMachineList } from "@/entities/machine";
import { allJobs, planSteps, runnerName, workerState, type Job, type PlanStep } from "@/entities/orchestration";
import {
  useClient,
  type OrchestrationGate,
  type OrchestrationTaskState,
  type OrchestrationView,
  type VmStatus,
} from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { cx } from "@/shared/lib/cx";
import { formatPercent, formatSpan, formatTime } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Pane } from "@/shared/ui/Pane";
import { Meter, State, type Tone } from "@/shared/ui/State";
import css from "./PlanBoard.module.css";

const STEP_WORDS: Record<OrchestrationTaskState, string> = {
  pending: "Chưa làm",
  ready: "Sắp làm",
  running: "Đang làm",
  completed: "Xong",
  failed: "Có lỗi",
  blocked: "Bị chặn",
};

function Times({ job: { worker }, now }: { job: Job; now: number }) {
  if (worker?.started_ms === undefined) return <span className={css.muted}>Chưa bắt đầu</span>;
  const { started_ms: from, finished_ms: to } = worker;
  return (
    <span>
      <span>
        Bắt đầu <b>{formatTime(from)}</b>
      </span>
      <span className={css.muted}>
        {to === undefined ? `đã chạy ${formatSpan(now - from)}` : `kết thúc ${formatTime(to)}, ${formatSpan(to - from)}`}
      </span>
    </span>
  );
}

function JobRow({ job, now, machines, current, onSelect }: {
  job: Job;
  now: number;
  machines: VmStatus[];
  current: boolean;
  onSelect(): void;
}) {
  const nameOf = useModelName();
  const { task, worker } = job;
  const [name, tone] = workerState(worker);
  const Place = worker?.place.type === "vm" ? MonitorPlay : Laptop;
  return (
    <button type="button" className={css.job} aria-current={current || undefined} onClick={onSelect}>
      <span>
        <b>{worker?.title ?? task.title}</b>
        <span className={css.muted}>
          {worker ? `${runnerName(worker.runner)}, ${nameOf(worker.model_ref)}` : "Chưa giao cho worker nào"}
        </span>
      </span>
      <span>
        <span>{worker?.activity}</span>
        {worker && (
          <span className={css.muted}>
            <Place size={15} /> {placeName(placeId(worker.place), machines)}
          </span>
        )}
      </span>
      <Times job={job} now={now} />
      <span className={css.status}>
        <State tone={tone}>{name}</State>
        {/* No bar until the worker has a list of its own: the share is unknown, not zero. */}
        {worker?.progress !== undefined && (
          <Meter value={worker.progress} tone={tone === "need" ? "need" : "run"} label={`Tiến độ ${worker.title}`} />
        )}
      </span>
    </button>
  );
}

function stepNote({ task, waitsFor }: PlanStep): string {
  if (task.started_ms === undefined) return waitsFor.length > 0 ? `chờ bước ${waitsFor.join(", ")}` : "chưa bắt đầu";
  const share = task.progress === undefined ? [] : [formatPercent(task.progress)];
  return [...share, `bắt đầu ${formatTime(task.started_ms)}`].join(", ");
}

/** A question the plan cannot go on without. */
function Gate({ gate }: { gate: OrchestrationGate }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const answer = (resolution: string) => act(() => client.orchestration.gate.resolve({ gate_id: gate.gate_id, resolution }));
  return (
    <div className={css.gate}>
      <p>{gate.question}</p>
      {gate.options.map((option) => (
        <Button key={option} disabled={busy} onClick={() => void answer(option)}>
          {option}
        </Button>
      ))}
      {problem && <p role="alert">{problem}</p>}
    </div>
  );
}

function Counts({ jobs }: { jobs: Job[] }) {
  const counts = new Map<string, { tone: Tone; count: number }>();
  for (const { worker } of jobs) {
    const [name, tone] = workerState(worker);
    counts.set(name, { tone, count: (counts.get(name)?.count ?? 0) + 1 });
  }
  counts.delete("Xong");
  return [...counts].map(([name, { tone, count }]) => (
    <State key={name} tone={tone}>
      {count} {name.toLocaleLowerCase("vi")}
    </State>
  ));
}

export function PlanBoard({ view, selected, onSelect, picker }: {
  view: OrchestrationView;
  /** Id of the task whose worker is shown beside the board. */
  selected: string | undefined;
  onSelect(taskId: string): void;
  /** Opens another plan. */
  picker?: ReactNode;
}) {
  const now = useNow();
  const machines = useMachineList();
  const openSession = useNavigation((navigation) => navigation.openSession);
  const { run } = view;
  const steps = planSteps(view);
  const jobs = allJobs(steps);
  const asking = jobs.some((job) => job.worker?.approval_id !== undefined);
  const gates = view.gates.filter((gate) => gate.state === "pending");

  return (
    <Pane aria-label="Kế hoạch">
      <div className={css.scroll}>
        <header className={css.head}>
          <div className={css.title}>
            <h1>{run.objective}</h1>
            {run.progress !== undefined && <span>{formatPercent(run.progress)}</span>}
          </div>
          {run.progress !== undefined && <Meter value={run.progress} label="Tiến độ kế hoạch" />}
          <div className={css.lead}>
            <p>
              {run.started_ms === undefined ? (
                "Chưa bắt đầu"
              ) : (
                <>
                  Bắt đầu lúc <b>{formatTime(run.started_ms)}</b>,{" "}
                  {run.finished_ms === undefined
                    ? `đã chạy ${formatSpan(now - run.started_ms)}`
                    : `xong lúc ${formatTime(run.finished_ms)}, hết ${formatSpan(run.finished_ms - run.started_ms)}`}
                </>
              )}
            </p>
            <Counts jobs={jobs} />
            {picker}
            {asking && (
              <Button tone="primary" onClick={() => openSession(run.coordinator_session_id)}>
                Xem yêu cầu
              </Button>
            )}
          </div>
          {gates.map((gate) => (
            <Gate key={gate.gate_id} gate={gate} />
          ))}
        </header>
        <ol className={css.steps}>
          {steps.map((step, index) => (
            <li key={step.task.task_id} className={css.step}>
              <span className={cx(css.dot, css[step.task.state])} role="img" aria-label={STEP_WORDS[step.task.state]}>
                {step.task.state === "completed" && <Check size={12} strokeWidth={3} />}
              </span>
              <h2>
                Bước {index + 1}: {step.task.title} <small>{stepNote(step)}</small>
              </h2>
              <span className={css.line} />
              <div className={css.jobs}>
                {step.jobs.map((job) => (
                  <JobRow
                    key={job.task.task_id}
                    job={job}
                    now={now}
                    machines={machines}
                    current={job.task.task_id === selected}
                    onSelect={() => onSelect(job.task.task_id)}
                  />
                ))}
              </div>
            </li>
          ))}
        </ol>
      </div>
    </Pane>
  );
}
