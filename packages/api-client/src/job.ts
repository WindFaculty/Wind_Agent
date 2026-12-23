import { ApiError, cancelled, isApiError, unavailable } from "./errors";
import type { EventHub, Subscription } from "./events";
import type { Job, JobAccepted, Progress } from "./generated/types";

export interface WaitOptions {
  onProgress?(progress: Progress): void;
  /** Stops the waiting only; use `job.cancel` to stop the job. */
  signal?: AbortSignal;
}

/** A started job: its id, and waiting for the result the method declares. */
export interface JobHandle<Result> extends JobAccepted {
  /** Resolves with `Job.result`, throws `ApiError` when the job fails or is cancelled. */
  wait(options?: WaitOptions): Promise<Result>;
}

export function waitForJob(
  hub: EventHub,
  getJob: (jobId: string, signal: AbortSignal) => Promise<Job>,
  backoff: (attempt: number) => Promise<void>,
  jobId: string,
  options: WaitOptions = {},
): Promise<Job["result"]> {
  const { signal, onProgress } = options;
  if (signal?.aborted) return Promise.reject(cancelled());

  return new Promise((resolve, reject) => {
    const reads = new AbortController();
    let subscription: Subscription | undefined;
    let done = false;

    const finish = (settle: () => void): void => {
      if (done) return;
      done = true;
      signal?.removeEventListener("abort", onAbort);
      reads.abort();
      void subscription?.close();
      settle();
    };
    const fail = (error: unknown): void => finish(() => reject(error));
    const onAbort = (): void => fail(cancelled());

    const see = (job: Job): void => {
      if (done) return;
      if (job.progress) onProgress?.(job.progress);
      if (job.state === "succeeded") {
        finish(() => resolve(job.result));
      } else if (job.state === "failed") {
        fail(
          new ApiError(
            job.error ?? { code: "internal", message: "Tác vụ thất bại.", retryable: false },
          ),
        );
      } else if (job.state === "cancelled") {
        fail(job.error ? new ApiError(job.error) : cancelled("Tác vụ đã bị hủy."));
      }
    };

    // The job may have ended before the topic was live, so read it as well.
    const read = async (): Promise<void> => {
      for (let attempt = 0; !done; attempt += 1) {
        try {
          see(await getJob(jobId, reads.signal));
          return;
        } catch (error) {
          if (done) return;
          if (!isApiError(error) || !error.retryable) return fail(error);
          await backoff(attempt);
        }
      }
    };

    signal?.addEventListener("abort", onAbort);
    hub
      .watch([{ topic: `job:${jobId}` }], {
        // The wire carries `data` untyped; topic `job:<id>` only sends `Job`.
        event: (frame) => {
          if (frame.type === "job.updated") see(frame.data as Job);
        },
        resync: () => undefined,
        error: (_topic, error) => {
          if (!error.retryable) fail(error);
        },
        live: () => void read(),
        closed: () => fail(unavailable("Client đã đóng khi đang chờ tác vụ.")),
      })
      .then((opened) => {
        if (done) void opened.close();
        else subscription = opened;
      }, fail);
  });
}
