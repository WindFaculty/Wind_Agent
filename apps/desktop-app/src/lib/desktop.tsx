/**
 * The one shared-state layer, replacing the `state` object in `ui/core.js:21-32`
 * plus the poll loop in `ui/ops.js`. No state library: this is a context
 * provider over `useState` and `useRef`, which is all the old renderer had once
 * its globals are gone.
 *
 * Two details are load-bearing and easy to lose in a rewrite:
 *
 * - The backoff only widens on **failure** (`ui/ops.js:41`), never on a quiet
 *   poll, so a long idle run keeps its 1.5s heartbeat instead of drifting to
 *   the 10s ceiling.
 * - `apply_control` and `poll_run` take the **session id**, not the domain
 *   task id. `ui/app.js:191-195` calls this out explicitly, and the two differ:
 *   `TaskView.task_id` is a protocol-v1 alias that must not be used here.
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { call, reportSuccess } from "./invoke";
import { HEALTH_EVERY, POLL_MAX, POLL_MIN, TERMINAL_STATES } from "./format";
import { forgetRun, rememberedRun } from "./restore";
import { asRunPoll } from "./wire";
import type {
  AppStatus,
  OnboardingSnapshot,
  OperationView,
  RunPoll,
  TaskSummaryView,
} from "../bindings";

/** `ui/ops.js:5` — the only place the poll interval ever grows. */
function nextPollDelay(delay: number): number {
  return Math.min(Math.round(delay * 1.5), POLL_MAX);
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export interface Desktop {
  status: AppStatus | null;
  onboarding: OnboardingSnapshot | null;
  /** Last command failure, shown once at the top rather than swallowed. */
  error: string | null;
  /** Page-level confirmation text, the role `showError` played inversely. */
  note: string | null;
  tasks: TaskSummaryView[];
  openTaskId: string | null;
  run: RunPoll | null;
  operation: OperationView | null;
  /** Restored-run notice shown on an empty Run tab (`ui/commands.js:166`). */
  runsNotice: string | null;

  setNote(value: string | null): void;
  fail(prefix: string, error: unknown): void;
  clearError(): void;

  refreshStatus(): Promise<void>;
  refreshOnboarding(): Promise<void>;
  refreshTasks(): Promise<void>;
  openRun(taskId: string): Promise<void>;
  trackOperation(operation: OperationView): void;
  setOpenTask(sessionId: string, operationId: string | null): void;
  closeRun(): void;
  setRunsNotice(value: string | null): void;
}

const DesktopContext = createContext<Desktop | null>(null);

export function DesktopProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<AppStatus | null>(null);
  const [onboarding, setOnboarding] = useState<OnboardingSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [tasks, setTasks] = useState<TaskSummaryView[]>([]);
  const [openTaskId, setOpenTaskId] = useState<string | null>(null);
  const [run, setRun] = useState<RunPoll | null>(null);
  const [operation, setOperation] = useState<OperationView | null>(null);
  const [runsNotice, setRunsNotice] = useState<string | null>(null);

  // Refs, not state: the poll loop reads these every tick and must not be
  // re-armed by its own renders.
  const operationIdRef = useRef<string | null>(null);
  const openTaskRef = useRef<string | null>(null);
  const pollDelayRef = useRef(POLL_MIN);
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const fail = useCallback((prefix: string, cause: unknown) => {
    setError(`${prefix}: ${messageOf(cause)}`);
  }, []);
  const clearError = useCallback(() => setError(null), []);

  // `call` clears the banner on every success (`ui/core.js:56-61`); this is how
  // it reaches the state that owns it. Registered on mount and released on
  // unmount so a torn-down provider cannot be called back into.
  useEffect(() => {
    reportSuccess(clearError);
    return () => reportSuccess(null);
  }, [clearError]);

  const refreshStatus = useCallback(async () => {
    try {
      setStatus(await call("app_status"));
    } catch (cause) {
      fail("app status", cause);
    }
  }, [fail]);

  const refreshOnboarding = useCallback(async () => {
    try {
      setOnboarding(await call("onboarding"));
    } catch (cause) {
      fail("onboarding", cause);
    }
  }, [fail]);

  const refreshTasks = useCallback(async () => {
    try {
      setTasks(await call("list_tasks"));
    } catch (cause) {
      fail("tasks", cause);
    }
  }, [fail]);

  /**
   * `ui/render.js:136-140`: a session that reaches a terminal state closes the
   * run and drops the remembered handle, so a later start does not resurrect a
   * finished run.
   */
  const closeRun = useCallback(() => {
    openTaskRef.current = null;
    setOpenTaskId(null);
    setRun(null);
    setRunsNotice(null);
    forgetRun();
  }, []);

  const openRun = useCallback(
    async (taskId: string) => {
      const remembered = rememberedRun();
      if (remembered && remembered.session_id !== taskId) forgetRun();
      setRunsNotice(null);
      openTaskRef.current = taskId;
      setOpenTaskId(taskId);
      try {
        setRun(asRunPoll(await call("open_run", { taskId })));
        clearError();
      } catch (cause) {
        fail("open run", cause);
      }
    },
    [clearError, fail],
  );

  const trackOperation = useCallback((value: OperationView) => {
    // `ui/render.js:115` stops polling an operation once it is terminal.
    operationIdRef.current = value.terminal ? null : value.operation_id;
    setOperation(value.terminal ? null : value);
  }, []);

  const setOpenTask = useCallback((sessionId: string, operationId: string | null) => {
    openTaskRef.current = sessionId;
    setOpenTaskId(sessionId);
    if (operationId) {
      operationIdRef.current = operationId;
    }
  }, []);

  // The poll loop. One timer drives both the operation beat and the run beat,
  // so a mission and its run stay on the same clock instead of drifting.
  //
  // `polling` is the signal this effect needs and the refs are not. The refs
  // exist so the tick body reads the *current* open run without re-arming the
  // timer on every render -- but that leaves the effect with no dependency that
  // changes when a run is opened, and every dep below is a stable `useCallback`.
  // Derived from state instead: the loop is armed exactly when something is
  // open, and torn down exactly when nothing is.
  const polling = openTaskId !== null || operation !== null;

  useEffect(() => {
    let cancelled = false;

    const tick = async () => {
      if (cancelled) return;
      pollTimerRef.current = null;
      let failed = false;

      const operationId = operationIdRef.current;
      if (operationId) {
        try {
          trackOperation(await call("poll_operation", { operationId }));
        } catch (cause) {
          fail("poll operation", cause);
          failed = true;
        }
      }

      const taskId = openTaskRef.current;
      if (taskId) {
        try {
          // Narrowed at the edge, not trusted: `turn_rows` and `agent_rows`
          // are legitimately absent for an empty task. See lib/wire.ts.
          const poll = asRunPoll(await call("poll_run", { taskId }));
          if (TERMINAL_STATES.includes(poll.task.session_state as (typeof TERMINAL_STATES)[number])) {
            closeRun();
          } else {
            setRun(poll);
          }
        } catch (cause) {
          fail("poll run", cause);
          failed = true;
        }
      }

      if (cancelled) return;
      if (!operationIdRef.current && !openTaskRef.current) return;

      pollDelayRef.current = failed ? nextPollDelay(pollDelayRef.current) : POLL_MIN;
      pollTimerRef.current = setTimeout(tick, pollDelayRef.current);
    };

    const wanted = Boolean(operationIdRef.current) || Boolean(openTaskRef.current);
    if (wanted) {
      pollDelayRef.current = POLL_MIN;
      void tick();
    }
    return () => {
      cancelled = true;
      if (pollTimerRef.current) clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    };
  }, [closeRun, fail, polling, trackOperation]);

  /**
   * The idle host beat, kept as its own effect rather than a branch of the run
   * loop.
   *
   * `ui/ops.js:49-60` made this a function of its own, and `ui/app.js:257`
   * called it at the end of `init()` -- so with nothing open, the header's host
   * state was re-read every 5s for the life of the window. Folding it into the
   * run loop's "nothing open" branch put it under the one condition where the
   * loop is not running at all, and the header froze at whatever the launch read
   * returned: a host that restarted, bumped its generation or emergency-stopped
   * was never noticed.
   *
   * `polling` is the guard rather than the two refs, for the reason given above
   * -- it changes when a run opens, which is exactly when this must stand down.
   */
  useEffect(() => {
    if (polling) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const beat = () => {
      if (cancelled) return;
      timer = setTimeout(() => {
        if (cancelled) return;
        void refreshOnboarding().finally(beat);
      }, HEALTH_EVERY);
    };
    beat();

    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [polling, refreshOnboarding]);

  /**
   * `restoreRun` from `ui/commands.js:153-179`. A remembered session that the
   * host no longer lists is forgotten and the user is told why, rather than the
   * app opening a Run tab that silently never fills.
   */
  useEffect(() => {
    const remembered = rememberedRun();
    if (!remembered) return;
    let cancelled = false;
    void (async () => {
      let known: TaskSummaryView[];
      try {
        known = await call("list_tasks");
      } catch {
        return;
      }
      if (cancelled) return;
      if (!known.some((task) => task.session_id === remembered.session_id)) {
        forgetRun();
        setRunsNotice("The run from the previous session is no longer on this host.");
        return;
      }
      await openRun(remembered.session_id);
      if (cancelled) return;
      try {
        const operationId = (await call("operation_for_task", { taskId: remembered.session_id }))
          || remembered.operation_id;
        if (operationId) {
          trackOperation(await call("poll_operation", { operationId }));
        }
      } catch (cause) {
        fail("restore operation", cause);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [fail, openRun, trackOperation]);

  const value = useMemo<Desktop>(
    () => ({
      status,
      onboarding,
      error,
      note,
      tasks,
      openTaskId,
      run,
      operation,
      runsNotice,
      setNote,
      fail,
      clearError,
      refreshStatus,
      refreshOnboarding,
      refreshTasks,
      openRun,
      trackOperation,
      setOpenTask,
      closeRun,
      setRunsNotice,
    }),
    [
      status,
      onboarding,
      error,
      note,
      tasks,
      openTaskId,
      run,
      operation,
      runsNotice,
      fail,
      clearError,
      refreshStatus,
      refreshOnboarding,
      refreshTasks,
      openRun,
      trackOperation,
      setOpenTask,
      closeRun,
    ],
  );

  return <DesktopContext.Provider value={value}>{children}</DesktopContext.Provider>;
}

export function useDesktop(): Desktop {
  const value = useContext(DesktopContext);
  if (!value) throw new Error("useDesktop must be used inside <DesktopProvider>");
  return value;
}
