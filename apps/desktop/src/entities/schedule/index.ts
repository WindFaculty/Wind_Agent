import { defineLive, useLive } from "@/shared/api";
import { applyScheduleEvent, latestRuns, type ScheduleBook } from "./model";

export { DAYS, describeTrigger, formatMoment, newTiming, timingOf, toInput, triggerOf, type Timing } from "./model";

const schedulesLive = defineLive<string, ScheduleBook, "run">({
  key: (workspaceId) => workspaceId,
  topic: () => "run",
  load: async (client, workspace_id) => {
    // The first watermark is the oldest, and applying an event twice changes nothing.
    const { items: schedules, watermark } = await client.schedule.list({ workspace_id, limit: 100 });
    const { items: runs } = await client.run.list({ workspace_id, limit: 100 });
    return { data: { schedules, runs: latestRuns(runs) }, watermark };
  },
  apply: applyScheduleEvent,
});

/** Schedules of a project and how their latest runs went. */
export const useSchedules = (workspaceId: string) => useLive(schedulesLive, workspaceId);
