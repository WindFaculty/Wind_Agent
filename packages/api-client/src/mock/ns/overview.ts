import { overviewOf } from "../overview";
import type { Handlers } from "../server";

export const overviewHandlers = {
  "overview.get": (_, { host }) => {
    host.overview.snapshotTaken();
    return { overview: overviewOf(host.store), watermark: host.bus.watermark("overview") };
  },
} satisfies Handlers;
