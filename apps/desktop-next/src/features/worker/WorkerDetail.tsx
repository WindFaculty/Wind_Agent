import { MonitorPlay } from "lucide-react";
import { fileDoc, useDocs } from "@/entities/document";
import { FileList } from "@/entities/file";
import { tokensOf, useWorkerLog, workerState, type Job } from "@/entities/orchestration";
import type { OrchestrationView, OrchestrationWorker } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatCount, formatSpan, formatTime, formatUsd } from "@/shared/lib/format";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Facts } from "@/shared/ui/Facts";
import { Empty, Pane, PaneHead, PaneSection } from "@/shared/ui/Pane";
import { Meter, State } from "@/shared/ui/State";
import { Reassign } from "./Reassign";
import { WorkerControls } from "./WorkerControls";
import css from "./WorkerDetail.module.css";

function Log({ runId, workerId }: { runId: string; workerId: string }) {
  const log = useWorkerLog(runId, workerId);
  if (log.status === "loading") return <p className={css.muted}>Đang mở nhật ký.</p>;
  if (log.status === "error")
    return (
      <p role="alert">
        Không đọc được nhật ký: {log.error.message} <Button onClick={log.retry}>Thử lại</Button>
      </p>
    );
  if (log.data.entries.length === 0) return <p className={css.muted}>Chưa làm việc nào.</p>;
  return (
    <ol className={css.log}>
      {log.data.cut && <li className={css.muted}>Chỉ hiện những việc gần nhất.</li>}
      {log.data.entries.map((entry, index) => (
        <li key={index}>
          <time>{formatTime(entry.at_ms)}</time>
          {entry.text}
        </li>
      ))}
    </ol>
  );
}

function Run({ worker, attempts }: { worker: OrchestrationWorker; attempts: number }) {
  const now = useNow();
  const { started_ms: from, finished_ms: to } = worker;
  return (
    <Facts
      facts={[
        from !== undefined && ["Bắt đầu", formatTime(from)],
        to !== undefined && ["Kết thúc", formatTime(to)],
        from !== undefined && ["Thời gian chạy", formatSpan((to ?? now) - from)],
        attempts > 1 && ["Lần chạy", `Lần ${attempts}`],
        ["Đã dùng", `${formatCount(tokensOf(worker))} token, ${formatUsd(worker.cost_usd)}`],
      ]}
    />
  );
}

/** Everything about one worker, with the controls the user has over it. */
export function WorkerDetail({ job, view }: { job: Job; view: OrchestrationView }) {
  const openSession = useNavigation((navigation) => navigation.openSession);
  const go = useNavigation((navigation) => navigation.go);
  const openDoc = useDocs((docs) => docs.open);
  const { task, worker, attempts } = job;
  const { run } = view;

  if (!worker)
    return (
      <Pane side aria-label="Worker">
        <PaneHead title={task.title} />
        <Empty>Agent chính chưa giao việc này cho worker nào.</Empty>
      </Pane>
    );

  const [stateName, tone] = workerState(worker);

  return (
    <Pane side aria-label="Worker">
      <PaneHead title={worker.title}>
        <State tone={tone}>{stateName}</State>
      </PaneHead>
      <div className={css.body}>
        <PaneSection>
          <WorkerControls worker={worker} />
          <Run worker={worker} attempts={attempts} />
          <h3>Nhiệm vụ</h3>
          <p>{worker.spec}</p>
          {worker.activity !== undefined && (
            <>
              <h3>{worker.finished_ms === undefined ? "Đang làm" : "Kết thúc"}</h3>
              <p>{worker.activity}</p>
            </>
          )}
          {worker.progress !== undefined && (
            <Meter value={worker.progress} tone={tone === "need" ? "need" : "run"} label="Tiến độ worker" />
          )}
          {worker.place.type === "vm" && (
            <Button onClick={() => go("machines")}>
              <MonitorPlay /> Xem màn hình worker
            </Button>
          )}
          {worker.approval_id !== undefined && (
            <Button tone="primary" onClick={() => openSession(run.coordinator_session_id)}>
              Xem yêu cầu
            </Button>
          )}
        </PaneSection>
        <PaneSection>
          <h3>Đã làm</h3>
          <Log runId={run.run_id} workerId={worker.worker_id} />
        </PaneSection>
        <PaneSection>
          <h3>File đã tạo hoặc sửa</h3>
          {worker.files.length > 0 ? (
            <FileList
              files={worker.files}
              onOpen={(path) => {
                openDoc("left", fileDoc(run.workspace_id, path));
                go("files");
              }}
            />
          ) : (
            <p className={css.muted}>Chưa có file nào.</p>
          )}
        </PaneSection>
        <Reassign key={worker.worker_id} worker={worker} view={view} />
        <PaneSection>
          <p className={css.muted}>Worker chỉ nhận việc từ agent chính.</p>
          <Button onClick={() => openSession(run.coordinator_session_id)}>Nói với agent chính</Button>
        </PaneSection>
      </div>
    </Pane>
  );
}
