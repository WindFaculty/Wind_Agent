import type { Job } from "../../generated/types";
import type { CancelTimer, Clock } from "../clock";
import { MockError, apiError, fail } from "../fail";
import { newestFirst } from "../page";
import type { Handlers } from "../server";
import type { Store } from "../state";

const STEPS = 4;

/** Runs long work in a few timed steps. */
export class Jobs {
  private readonly timers = new Map<string, CancelTimer>();

  constructor(
    private readonly clock: Clock,
    private readonly store: Store,
  ) {}

  /** `finish` does the work and returns the result of the job. */
  start(method: string, title: string, finish: () => Record<string, unknown>): string {
    const job: Job = {
      job_id: this.store.id("job"),
      method,
      title,
      state: "running",
      created_ms: this.store.now(),
    };
    this.store.putJob(job);
    const step = (done: number) => {
      this.timers.set(
        job.job_id,
        this.clock.schedule(500, () => {
          if (done < STEPS) {
            job.state = "running";
            job.progress = { done, total: STEPS, label: title };
            this.store.putJob(job);
            step(done + 1);
            return;
          }
          job.progress = { done: STEPS, total: STEPS, label: title };
          try {
            job.result = finish();
          } catch (error) {
            job.error =
              error instanceof MockError
                ? error.data
                : apiError("internal", error instanceof Error ? error.message : String(error));
            this.end(job, "failed");
            return;
          }
          this.end(job, "succeeded");
        }),
      );
    };
    step(1);
    return job.job_id;
  }

  cancel(job: Job): void {
    if (job.state !== "queued" && job.state !== "running") {
      fail("job_not_cancellable", "Tác vụ đã kết thúc.", { state: job.state });
    }
    this.end(job, "cancelled");
  }

  interruptAll(): void {
    for (const jobId of Array.from(this.timers.keys())) {
      const job = this.store.jobs.get(jobId) as Job;
      job.error = apiError("internal", "Host khởi động lại khi tác vụ đang chạy.");
      this.end(job, "failed");
    }
  }

  private end(job: Job, state: "succeeded" | "failed" | "cancelled"): void {
    this.timers.get(job.job_id)?.();
    this.timers.delete(job.job_id);
    job.state = state;
    job.finished_ms = this.store.now();
    this.store.putJob(job);
  }
}

const find = (store: Store, jobId: string): Job =>
  store.jobs.get(jobId) ?? fail("not_found", "Không tìm thấy tác vụ.");

export const jobHandlers = {
  "job.get": ({ job_id }, { host }) => find(host.store, job_id),
  "job.list": (params, { host }) =>
    newestFirst(
      [...host.store.jobs.values()].filter((job) => !params.state || job.state === params.state),
      (job) => [job.created_ms, job.job_id],
      params,
    ),
  "job.cancel": ({ job_id }, { host }) => {
    host.jobs.cancel(find(host.store, job_id));
    return {};
  },
} satisfies Handlers;
