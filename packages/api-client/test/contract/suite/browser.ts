/** Shared contract scenarios for `browser.*`. */
import { expect } from "bun:test";

import { failure, type Scenario } from "../suite";

export const browserScenarios: Scenario[] = [
  {
    name: "browser: trạng thái Edge và lỗi khi điều khiển phiên lạ",
    needs: [
      "browser.status",
      "browser.profile.open",
      "browser.takeover",
      "browser.resume",
      "browser.stop",
    ],
    async run({ api }) {
      const status = await api.browser.status({});
      expect(typeof status.installed).toBe("boolean");
      if (status.installed) {
        expect(typeof status.edge_path).toBe("string");
        expect((status.edge_path ?? "").length).toBeGreaterThan(0);
      } else {
        expect(status.edge_path ?? null).toBeNull();
      }
      expect(typeof status.profile_exists).toBe("boolean");
      expect(typeof status.running).toBe("boolean");
      expect(Array.isArray(status.runs)).toBe(true);
      expect(status.watermark.epoch.length).toBeGreaterThan(0);
      expect(status.watermark.seq).toBeGreaterThanOrEqual(0);
      for (const run of status.runs) {
        expect(run.browser_run_id.length).toBeGreaterThan(0);
        expect(run.session_id.length).toBeGreaterThan(0);
        expect(["running", "waiting_owner", "paused", "closed"]).toContain(run.state);
      }
      const calls = [
        () => api.browser.takeover({ browser_run_id: "run_khong_co" }),
        () => api.browser.resume({ browser_run_id: "run_khong_co" }),
        () => api.browser.stop({ browser_run_id: "run_khong_co" }),
      ];
      for (const call of calls) {
        const error = await failure(call, "not_found");
        expect(error.message).toContain("Không");
      }
    },
  },
];
