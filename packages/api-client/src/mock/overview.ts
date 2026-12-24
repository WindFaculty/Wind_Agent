import type { Overview } from "../generated/types";
import type { Clock } from "./clock";
import type { EventBus } from "./events";
import { dayStart, tokensBetween } from "./ns/usage";
import { machinesOf } from "./ns/vm";
import { providerIsHealthy, providersOf } from "./ns/model";
import type { Store } from "./state";

const INTERVAL_MS = 1000;
/** Price used to turn the counted tokens into a cost. */
const USD_PER_TOKEN = 0.000003;

/** Everything here follows from what the store holds. */
export function overviewOf(store: Store): Overview {
  const running = [...store.sessions.values()]
    .filter(({ session }) => session.active_turn_id && !session.parent_session_id)
    .map(({ session }) => session.session_id);
  const enabled = providersOf(store).filter((provider) => provider.enabled);
  const today = dayStart(store.now());
  const tokensToday = tokensBetween(store.usageCalls, today, today + 86_400_000);
  return {
    running_sessions: running,
    pending_approvals: [...store.approvals.values()].filter((entry) => entry.state === "pending")
      .length,
    unread_notifications: store.unreadCount(),
    orchestrations: [...store.plans.values()]
      .filter(({ run }) => run.state !== "completed")
      .map(({ run, tasks }) => {
        const workers = tasks.flatMap((task) => task.workers);
        const count = (...states: string[]) =>
          workers.filter((worker) => states.includes(worker.state)).length;
        return {
          orchestration_run_id: run.run_id,
          session_id: run.coordinator_session_id,
          workspace_id: run.workspace_id,
          title: run.objective,
          ...(run.progress !== undefined && { progress: run.progress }),
          workers_running: count("starting", "running"),
          workers_waiting: count("waiting_user"),
          workers_queued: count("queued"),
        };
      }),
    machines: [
      {
        name: "Máy của bạn",
        cpu_ratio: Math.min(1, 0.07 + 0.18 * running.length),
        memory_used_mib: 9_200 + 600 * running.length,
        memory_total_mib: 32_768,
      },
      ...[...machinesOf(store).machines.values()]
        .filter((machine) => machine.running)
        .map((machine) => {
          const status = machinesOf(store).status(machine);
          return {
            vm_id: machine.vmId,
            name: machine.title,
            cpu_ratio: (status.cpu_percent_x100 ?? 0) / 10_000,
            memory_used_mib: Math.floor((status.ram_bytes ?? 0) / (1024 * 1024)),
            memory_total_mib: machine.memoryMib,
          };
        }),
    ],
    providers_enabled: enabled.length,
    providers_healthy: enabled.filter(providerIsHealthy).length,
    tokens_today: tokensToday,
    cost_today_usd: (tokensToday * USD_PER_TOKEN).toFixed(2),
  };
}

/** Publishes the whole overview after changes, at most once per interval. */
export class OverviewFeed {
  private scheduled = false;
  private last = -Infinity;
  private sent: string | undefined;

  constructor(
    private readonly clock: Clock,
    private readonly bus: EventBus,
    private readonly store: Store,
  ) {}

  touch(): void {
    if (this.scheduled) return;
    this.scheduled = true;
    const wait = Math.max(0, this.last + INTERVAL_MS - this.clock.now());
    this.clock.schedule(wait, () => {
      this.scheduled = false;
      const data = overviewOf(this.store);
      const text = JSON.stringify(data);
      if (text === this.sent) return;
      this.sent = text;
      this.last = this.clock.now();
      this.bus.publish("overview", { type: "overview.updated", data });
    });
  }

  /** A snapshot may be ahead of the last event, so the next change is sent whatever it is. */
  snapshotTaken(): void {
    this.sent = undefined;
  }
}
