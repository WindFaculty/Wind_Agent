/** Shared contract scenarios for `code.*`: graph queries, traces and jobs. */
import { expect } from "bun:test";

import { failure, type Scenario } from "../suite";

export const codeScenarios: Scenario[] = [
  {
    name: "code: đồ thị mã, truy vết và tác vụ phân tích kiểu",
    needs: [
      "code.graph.status",
      "code.graph.map",
      "code.graph.search",
      "code.graph.inspect",
      "code.graph.neighbors",
      "code.graph.flow",
      "code.graph.impact",
      "code.graph.refresh",
      "job.get",
      "code.trace.control",
      "code.trace.list",
      "code.trace.get",
    ],
    async run({ api, host }) {
      const workspace_id = host.workspaceId;
      let status = await api.code.graph.status({ workspace_id });
      const deadline = Date.now() + 10_000;
      while (status.state !== "ready" && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 50));
        status = await api.code.graph.status({ workspace_id });
      }
      expect(status.state).toBe("ready");
      expect(status.snapshot).toBeGreaterThan(0);
      expect(status.languages.length).toBeGreaterThan(0);
      for (const stats of status.languages) {
        expect(stats.files).toBeGreaterThanOrEqual(0);
        expect(stats.symbols).toBeGreaterThanOrEqual(0);
        expect(stats.calls).toBeGreaterThanOrEqual(0);
      }
      expect(status.edges).toBeGreaterThanOrEqual(0);
      expect(Array.isArray(status.skipped)).toBe(true);
      expect(status.skipped_total).toBeGreaterThanOrEqual(status.skipped.length);
      expect(status.semantic.length).toBeGreaterThan(0);
      expect(status.semantic_files).toBeGreaterThanOrEqual(0);
      expect(typeof status.trace_enabled).toBe("boolean");
      await failure(
        () => api.code.graph.status({ workspace_id: "ws_khong_co" }),
        "not_found",
      );

      const map = await api.code.graph.map({ workspace_id, include_tests: false });
      expect(map.snapshot).toBe(status.snapshot);
      expect(map.files.length).toBeGreaterThan(0);
      expect(map.files_total).toBeGreaterThanOrEqual(map.files.length);
      expect(Array.isArray(map.links)).toBe(true);
      expect(map.truncated).toBe(false);
      const file = map.files[0];
      if (file === undefined) throw new Error("code.graph.map không trả tệp");
      expect(file.path.length).toBeGreaterThan(0);
      expect(file.lines).toBeGreaterThan(0);
      expect(file.symbols).toBeGreaterThan(0);

      const name = file.path.slice(file.path.lastIndexOf("/") + 1).replace(/\.[^.]+$/, "");
      const search = await api.code.graph.search({ workspace_id, query: name, limit: 10 });
      expect(search.hits.length).toBeGreaterThan(0);
      expect(search.total).toBeGreaterThanOrEqual(search.hits.length);
      const hit = search.hits[0];
      if (hit === undefined) throw new Error("code.graph.search không trả hit");
      expect(hit.node.file.length).toBeGreaterThan(0);
      expect(hit.node.name.length).toBeGreaterThan(0);
      expect(hit.score).toBeGreaterThan(0);
      expect(hit.boundary.length).toBeGreaterThan(0);
      expect(hit.reason.length).toBeGreaterThan(0);
      const emptyQuery = await failure(
        () => api.code.graph.search({ workspace_id, query: "  " }),
        "invalid_params",
      );
      expect(emptyQuery.details?.field).toBe("query");
      const zeroLimit = await failure(
        () => api.code.graph.search({ workspace_id, query: name, limit: 0 }),
        "invalid_params",
      );
      expect(zeroLimit.details?.field).toBe("limit");

      const inspected = await api.code.graph.inspect({ workspace_id, target: file.path });
      expect(inspected.file.path).toBe(file.path);
      expect(inspected.symbols.length).toBeGreaterThan(0);
      expect(inspected.incoming_total).toBeGreaterThanOrEqual(inspected.incoming.length);
      expect(inspected.outgoing_total).toBeGreaterThanOrEqual(inspected.outgoing.length);
      const symbol = inspected.symbols[0];
      if (symbol === undefined) throw new Error("inspect không trả ký hiệu");
      expect(symbol.id).toContain("#");
      expect(symbol.end_line).toBeGreaterThanOrEqual(symbol.start_line);
      const one = await api.code.graph.inspect({ workspace_id, target: symbol.id });
      expect(one.symbols).toHaveLength(1);
      expect(one.symbols[0]?.id).toBe(symbol.id);
      const unknown = await failure(
        () => api.code.graph.inspect({ workspace_id, target: "khong/co.rs" }),
        "invalid_params",
      );
      expect(unknown.message).toContain("Không");

      const neighbors = await api.code.graph.neighbors({
        workspace_id,
        target: file.path,
        direction: "both",
        depth: 1,
        limit: 10,
      });
      expect(neighbors.snapshot).toBe(map.snapshot);
      expect(neighbors.total).toBeGreaterThanOrEqual(neighbors.edges.length);
      if (neighbors.next_offset !== undefined) {
        expect(neighbors.next_offset).toBeGreaterThan(0);
      }
      const badDepth = await failure(
        () =>
          api.code.graph.neighbors({
            workspace_id,
            target: file.path,
            direction: "out",
            depth: 0,
          }),
        "invalid_params",
      );
      expect(badDepth.details?.field).toBe("depth");

      const flow = await api.code.graph.flow({ workspace_id, entry: symbol.id, depth: 3, limit: 20 });
      expect(flow.entry.symbol_id).toBe(symbol.id);
      expect(flow.entry.name).toBe(symbol.name);
      expect(Array.isArray(flow.entry_params)).toBe(true);
      expect(Array.isArray(flow.steps)).toBe(true);
      expect(typeof flow.truncated).toBe("boolean");
      for (const step of flow.steps) {
        expect(step.call_file.length).toBeGreaterThan(0);
        expect(step.call_line).toBeGreaterThanOrEqual(1);
      }
      const fileFlow = await failure(
        () => api.code.graph.flow({ workspace_id, entry: file.path }),
        "invalid_params",
      );
      expect(fileFlow.details?.field).toBe("entry");

      const impact = await api.code.graph.impact({
        workspace_id,
        targets: [file.path],
        depth: 2,
        limit: 50,
      });
      expect(impact.changed.length).toBeGreaterThan(0);
      expect(impact.changed[0]?.file).toBe(file.path);
      expect(impact.total).toBeGreaterThanOrEqual(impact.items.length);
      expect(typeof impact.truncated).toBe("boolean");
      for (const item of impact.items) {
        expect(item.level === "direct" || item.level === "indirect").toBe(true);
        expect(item.path.length).toBeGreaterThan(0);
      }

      const accepted = await api.code.graph.refresh({ workspace_id });
      expect(accepted.job_id.length).toBeGreaterThan(0);
      const refreshed = await accepted.wait();
      expect(["unavailable", "idle", "running", "ready", "stale", "failed"]).toContain(
        refreshed.semantic,
      );
      await failure(
        () => api.code.graph.refresh({ workspace_id: "ws_khong_co" }),
        "not_found",
      );

      const enabled = await api.code.trace.control({ enabled: true });
      expect(enabled.enabled).toBe(true);
      const traces = await api.code.trace.list({});
      expect(Array.isArray(traces.items)).toBe(true);
      const disabled = await api.code.trace.control({ enabled: false });
      expect(disabled.enabled).toBe(false);
      await failure(() => api.code.trace.get({ trace_id: "tr_khong_co" }), "not_found");
    },
  },
];
