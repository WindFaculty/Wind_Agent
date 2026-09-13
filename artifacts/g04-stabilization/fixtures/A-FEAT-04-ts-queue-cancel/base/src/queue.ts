export type TaskFn = (signal: AbortSignal) => Promise<string>;

export class TaskQueue {
  private entries: Array<{ id: string; fn: TaskFn }> = [];
  private started = false;

  add(id: string, fn: TaskFn): void {
    if (this.started) {
      throw new Error("cannot add to a queue that already started");
    }
    this.entries.push({ id, fn });
  }

  cancel(_id: string): boolean {
    throw new Error("cancel is not implemented");
  }

  async runAll(): Promise<Map<string, string>> {
    if (this.started) {
      throw new Error("runAll already started");
    }
    this.started = true;
    const results = new Map<string, string>();
    for (const entry of this.entries) {
      results.set(entry.id, await entry.fn(new AbortController().signal));
    }
    return results;
  }
}
