import { defineLive, useLive, type Overview } from "@/shared/api";

const overviewLive = defineLive<null, Overview, "overview">({
  key: () => "",
  topic: () => "overview",
  load: async (client) => {
    const { overview, watermark } = await client.overview.get();
    return { data: overview, watermark };
  },
  apply: (overview, event) => (event.type === "overview.updated" ? event.data : overview),
});

/** Numbers for the status bar, sent whole by the host. */
export function useOverview(): Overview | undefined {
  const state = useLive(overviewLive, null);
  return state.status === "ready" ? state.data : undefined;
}
