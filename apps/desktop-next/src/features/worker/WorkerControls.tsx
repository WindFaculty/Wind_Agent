import { Pause, Play, RotateCw, Square } from "lucide-react";
import { controls, workerState } from "@/entities/orchestration";
import { useClient, type OrchestrationWorker } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import css from "./WorkerDetail.module.css";

/** Buttons for what the host accepts in the worker's present state. */
export function WorkerControls({ worker }: { worker: OrchestrationWorker }) {
  const api = useClient().orchestration.worker;
  const { busy, problem, act } = useAction();
  const { worker_id } = worker;
  const { pause, resume, stop, rerun, abandon } = controls(worker.state);
  return (
    <>
      <div className={css.controls} aria-label={`Điều khiển ${worker.title}, ${workerState(worker)[0]}`} role="group">
        {pause && (
          <Button disabled={busy} onClick={() => void act(() => api.pause({ worker_id }))}>
            <Pause size={15} /> Tạm dừng
          </Button>
        )}
        {resume && (
          <Button disabled={busy} onClick={() => void act(() => api.resume({ worker_id }))}>
            <Play size={15} /> Chạy tiếp
          </Button>
        )}
        {stop && (
          <Button tone="danger" disabled={busy} onClick={() => void act(() => api.stop({ worker_id }))}>
            <Square size={15} /> Dừng
          </Button>
        )}
        {rerun && (
          <Button disabled={busy} onClick={() => void act(() => api[rerun]({ worker_id }))}>
            <RotateCw size={15} /> Chạy lại
          </Button>
        )}
        {abandon && (
          <Button tone="danger" disabled={busy} onClick={() => void act(() => api.abandon({ worker_id }))}>
            Bỏ lần chạy này
          </Button>
        )}
      </div>
      {problem && <p role="alert">{problem}</p>}
    </>
  );
}
