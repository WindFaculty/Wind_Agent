export interface CallOptions {
  signal?: AbortSignal;
  /** Overrides the time limit of the method. */
  timeoutMs?: number;
}
