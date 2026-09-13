export type TaskFn = (signal: AbortSignal) => Promise<string>;

type EntryStatus = "pending" | "running" | "done" | "failed" | "cancelled";

interface QueueEntry {
  id: string;
  fn: TaskFn;
  status: EntryStatus;
  controller?: AbortController;
}

export class TaskQueue {
  private entries: QueueEntry[] = [];
  private started = false;

  add(id: string, fn: TaskFn): void {
    if (this.started) {
      throw new Error("cannot add to a queue that already started");
    }
    this.entries.push({ id, fn, status: "pending" });
  }

  cancel(id: string): boolean {
    const entry = this.entries.find((candidate) => candidate.id === id);
    if (entry === undefined) {
      return false;
    }
    if (entry.status === "pending") {
      entry.status = "cancelled";
      return true;
    }
    if (entry.status === "running") {
      entry.status = "cancelled";
      entry.controller?.abort();
      return true;
    }
    return false;
  }

  async runAll(): Promise<Map<string, string>> {
    if (this.started) {
      throw new Error("runAll already started");
    }
    this.started = true;
    const results = new Map<string, string>();
    for (const entry of this.entries) {
      if (entry.status === "cancelled") {
        results.set(entry.id, "cancelled");
        continue;
      }
      entry.status = "running";
      entry.controller = new AbortController();
      try {
        const value = await entry.fn(entry.controller.signal);
        if (entry.status === "cancelled") {
          results.set(entry.id, "cancelled");
        } else {
          entry.status = "done";
          results.set(entry.id, value);
        }
      } catch {
        if (entry.status === "cancelled") {
          results.set(entry.id, "cancelled");
        } else {
          entry.status = "failed";
          results.set(entry.id, "failed");
        }
      }
    }
    return results;
  }
}
