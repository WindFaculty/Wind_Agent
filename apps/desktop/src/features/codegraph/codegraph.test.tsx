import { beforeEach, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { CodegraphImpactResult, CodegraphMapResult, GraphFile, GraphFlowStep } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { createCodegraphMock } from "../../ipc/mock/codegraph";
import { BOUNDARIES, detailShown, EDGE_KINDS, fileSelection, type GraphFilters } from "../../state/codegraphStore";
import { arrowCurve, drawScene, fitLabel, popupOf, THEME_TOKENS, type Theme } from "./draw";
import { FlowMode, groupSteps } from "./FlowMode";
import { groupImpact, ImpactMode } from "./ImpactMode";
import { layoutGraph, updateLayout, type Box, type GraphLayout, type LayoutInput } from "./layout";
import { MapMode } from "./MapMode";
import { SlotError } from "./SlotError";
import { CodeGraphSettingsView } from "./CodeGraphSettingsPanel";
import { formatDuration, RuntimeMode, visibleTraces, waterfall } from "./RuntimeMode";
import {
  buildScene,
  closedFrames,
  COLLAPSE_PX,
  fitCamera,
  HUB_EDGES,
  NAMED_PX,
  partsOf,
  frameAt,
  hitTest,
  hoverName,
  reframe,
  indexBoxes,
  neighborhood,
  OVERVIEW_EDGES,
  visibleEdges,
  zoomAt,
} from "./scene";
import { DetailPanel } from "./DetailPanel";

const noop = () => {};
const mock = createCodegraphMock(noop);
const workspace_id = "ws";
const map = mock["codegraph/map"]({ workspace_id, include_tests: true });
const filters: GraphFilters = { kinds: EDGE_KINDS, boundaries: BOUNDARIES, showTests: false, resolvedOnly: false };

const overlap = (a: Box, b: Box) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
const inside = (a: Box, outer: Box) =>
  a.x >= outer.x && a.y >= outer.y && a.x + a.w <= outer.x + outer.w && a.y + a.h <= outer.y + outer.h;

function violations(layout: GraphLayout): string[] {
  const found: string[] = [];
  layout.frames.forEach((frame, index) => {
    const children = [
      ...layout.frames.filter((item) => item.parent === index),
      ...layout.files.filter((item) => item.frame === index),
    ];
    children.forEach((child, at) => {
      if (!inside(child, frame)) found.push(`${child.path} leaves ${frame.path}`);
      for (const other of children.slice(at + 1)) {
        if (overlap(child, other)) found.push(`${child.path} overlaps ${other.path}`);
      }
    });
  });
  return found;
}

const input = (paths: string[]): LayoutInput[] => paths.map((path) => ({ path, boundary: "backend" }));

test("cards and frames never overlap and stay inside their folder", () => {
  const layout = layoutGraph(map.files);
  expect(layout.files).toHaveLength(map.files.length);
  expect(violations(layout)).toEqual([]);
});

test("a delta keeps surviving cards in their column and only pushes outward", () => {
  const before = layoutGraph(map.files);
  const added = input([
    "crates/agent/src/brand_new.rs",
    "crates/agent/src/deeper/still/one.rs",
    "crates/agent/src/deeper/still/two.rs",
    "another/root/file.rs",
    ...Array.from({ length: 30 }, (_, index) => `scripts/added_${index}.ts`),
  ]);
  const removed = map.files[10]!.path;
  const after = updateLayout(before, [...map.files.filter((file) => file.path !== removed), ...added]);
  expect(violations(after)).toEqual([]);
  expect(after.files).toHaveLength(map.files.length - 1 + added.length);
  const now = new Map(after.files.map((file) => [file.path, file]));
  expect(now.has(removed)).toBe(false);
  for (const file of before.files) {
    const kept = now.get(file.path);
    if (!kept) continue;
    expect(kept.x).toBeGreaterThanOrEqual(file.x);
    expect(kept.y).toBeGreaterThanOrEqual(file.y);
  }
});

test("a single changed file leaves every other card exactly where it was", () => {
  const before = layoutGraph(map.files);
  expect(updateLayout(before, map.files).files).toEqual(before.files);
});

const small: CodegraphMapResult = {
  snapshot: 1,
  truncated: false,
  files_total: 3,
  files: ["a/one.rs", "a/two.rs", "b/three.rs"].map(
    (path): GraphFile => ({ path, language: "rust", boundary: "backend", lines: 1, symbols: 1, partial: false }),
  ),
  links: [
    { from: 0, to: 2, kind: "call", resolved: 2, ambiguous: 0 },
    { from: 1, to: 2, kind: "call", resolved: 0, ambiguous: 1 },
    { from: 2, to: 0, kind: "import", resolved: 1, ambiguous: 0 },
  ],
};

test("edges fold per folder pair and the two directions stay separate", () => {
  const layout = layoutGraph(small.files);
  const scene = buildScene(layout, small, filters, 1);
  expect(scene.edges.map((edge) => [edge.count, edge.ambiguous])).toEqual([
    [3, false],
    [1, false],
  ]);
  const resolvedOnly = buildScene(layout, small, { ...filters, resolvedOnly: true }, 1);
  expect(resolvedOnly.edges.map((edge) => edge.count)).toEqual([2, 1]);
  const onlyImports = buildScene(layout, small, { ...filters, kinds: ["import"] }, 1);
  expect(onlyImports.edges).toHaveLength(1);
});

test("selecting a file shows its own edges with their direction", () => {
  const scene = buildScene(layoutGraph(small.files), small, filters, 1, "a/two.rs");
  const own = scene.edges.filter((edge) => edge.highlight);
  expect(own).toHaveLength(1);
  expect(own[0]).toMatchObject({ highlight: "out", ambiguous: true });
});

test("the overview keeps only the heaviest edges until a folder is focused", () => {
  const layout = layoutGraph(map.files);
  const scene = buildScene(layout, map, filters, 0.2);
  const overview = visibleEdges(scene, undefined);
  expect(overview).toHaveLength(OVERVIEW_EDGES);
  expect(overview.every((item) => !item.lit)).toBe(true);
  expect(scene.hiddenEdges).toBe(scene.overview.length - OVERVIEW_EDGES);
  const card = layout.files[5]!;
  const frame = frameAt(scene, card.x + 2, card.y + 2)!;
  expect(frame).toBe(card.frame);
  const focused = visibleEdges(scene, frame);
  expect(focused.length).toBeGreaterThan(0);
  expect(focused.every((item) => item.lit && [item.edge.from, item.edge.to].includes(`d${frame}`))).toBe(true);
  expect(Object.values(scene.boundaryCounts[0]!).reduce((sum, count) => sum + count, 0)).toBe(map.files.length);
});

test("a selection shows only its own edges and can be framed", () => {
  const layout = layoutGraph(small.files);
  const scene = buildScene(layout, small, filters, 1, "a/one.rs");
  expect(visibleEdges(scene, undefined).every((item) => item.edge.highlight)).toBe(true);
  const box = neighborhood(scene)!;
  for (const file of [layout.files[0]!, layout.files[2]!]) expect(inside(file, box)).toBe(true);
});

const onBorder = ([x, y]: [number, number], box: Box) =>
  Math.min(Math.abs(x - box.x), Math.abs(x - box.x - box.w), Math.abs(y - box.y), Math.abs(y - box.y - box.h)) < 0.01 &&
  x >= box.x - 0.01 && x <= box.x + box.w + 0.01 && y >= box.y - 0.01 && y <= box.y + box.h + 0.01;

test("a closed folder is small on screen and says what it holds", () => {
  const layout = layoutGraph(map.files);
  const zoom = 0.2;
  const closed = closedFrames(layout, zoom);
  const scene = buildScene(layout, map, filters, zoom);
  layout.frames.forEach((frame, index) => {
    if (closed[index] === index) expect(frame.w * zoom).toBeLessThan(COLLAPSE_PX);
    expect(scene.contents[index]!.length).toBeGreaterThan(0);
  });
});

test("arrows start and end on the box borders and point into the target", () => {
  const big = { x: 0, y: 0, w: 1000, h: 1200 };
  const small = { x: 1010, y: 500, w: 80, h: 60 };
  for (const [from, to] of [[big, small], [small, big], [big, { x: 100, y: 200, w: 200, h: 100 }], [{ x: 100, y: 200, w: 200, h: 100 }, big]] as const) {
    const [start, middle, end] = arrowCurve(from, to, 120)!;
    expect(onBorder(start, from)).toBe(true);
    expect(onBorder(end, to)).toBe(true);
    // The last leg heads from outside the border into the target, or into the wall of an enclosing one.
    const ahead = { x: end[0] + (end[0] - middle[0]) * 0.001, y: end[1] + (end[1] - middle[1]) * 0.001, w: 0, h: 0 };
    expect(inside(ahead, to)).toBe(!inside(from, to));
  }
  expect(arrowCurve({ x: 0, y: 0, w: 100, h: 100 }, { x: 50, y: 50, w: 100, h: 100 }, 10)).toBeUndefined();
});

test("the folders of the selected file stay open at any zoom", () => {
  const layout = layoutGraph(map.files);
  const file = layout.files[5]!;
  const scene = buildScene(layout, map, filters, 0.01, file.path);
  expect(scene.closedBy[file.frame]).toBe(-1);
});

const hub: CodegraphMapResult = {
  ...small,
  files: ["core/hub.rs", ...Array.from({ length: 60 }, (_, index) => `users/u${index}.rs`)].map(
    (path): GraphFile => ({ path, language: "rust", boundary: "backend", lines: 1, symbols: 1, partial: false }),
  ),
  links: Array.from({ length: 60 }, (_, index) => ({ from: index + 1, to: 0, kind: "call" as const, resolved: index + 1, ambiguous: 0 })),
};

test("a hub draws its heaviest connections and groups the rest by folder", () => {
  const layout = layoutGraph(hub.files);
  const scene = buildScene(layout, hub, filters, 1, "core/hub.rs");
  const own = scene.edges.filter((edge) => edge.highlight);
  expect([scene.selectedShown, scene.selectedTotal]).toEqual([HUB_EDGES, 60]);
  expect(own).toHaveLength(HUB_EDGES + 1);
  const grouped = own.at(-1)!;
  expect(layout.frames[Number(grouped.from.slice(1))]!.path).toBe("users");
  expect(own.reduce((sum, edge) => sum + edge.count, 0)).toBe((60 * 61) / 2);
});

test("the overview links the main parts, splitting one that holds most files", () => {
  const paths = [
    ...["a", "b", "c"].flatMap((crate) => [0, 1, 2].map((n) => `crates/${crate}/f${n}.rs`)),
    ...["tools", "apps"].flatMap((name) => [0, 1, 2, 3, 4].map((n) => `${name}/f${n}.ts`)),
  ];
  const layout = layoutGraph(input(paths));
  const parts = [...new Set(partsOf(layout))].filter((index) => index >= 0).map((index) => layout.frames[index]!.path);
  expect(parts.sort()).toEqual(["apps", "crates/a", "crates/b", "crates/c", "tools"]);
});

test("small folders share one named box until each can show its name", () => {
  const big = Array.from({ length: 40 }, (_, index) => `app/core/f${index}.rs`);
  const tiny = ["a", "b", "c"].map((name) => `app/${name}/one.rs`);
  const layout = layoutGraph(input([...big, ...tiny]));
  expect(violations(layout)).toEqual([]);
  const group = layout.frames.findIndex((frame) => frame.others !== undefined);
  expect(layout.frames[group]!.others).toBe(3);
  const inGroup = layout.frames.filter((frame) => frame.parent === group);
  expect(inGroup.map((frame) => frame.label)).toEqual(["a", "b", "c"]);
  const narrow = Math.min(...inGroup.map((frame) => frame.w));
  expect(closedFrames(layout, (NAMED_PX - 1) / narrow)[group]).toBe(group);
  expect(closedFrames(layout, (NAMED_PX + 40) / narrow)[group]).toBe(-1);
  // A handful of files needs no grouping.
  expect(layoutGraph(input(tiny)).frames.some((frame) => frame.others !== undefined)).toBe(false);
});

test("the symbol list never covers its own card", () => {
  const layout = layoutGraph(map.files);
  const card = layout.files[5]!;
  const scene = buildScene(layout, map, filters, 1, card.path);
  const symbols = mock["codegraph/inspect"]({ workspace_id, target: card.path }).symbols;
  const view = { width: 800, height: 600 };
  // The card near the bottom edge leaves no room below it.
  for (const top of [20, 550]) {
    const camera = { k: 1, x: card.x - 300, y: card.y - top };
    const popup = popupOf(scene, camera, symbols, view)!;
    expect(overlap(popup, { x: 300, y: top, w: card.w, h: card.h })).toBe(false);
    expect(inside(popup, { x: 0, y: 0, w: view.width, h: view.height })).toBe(true);
  }
});

test("a layout follows the shape of the canvas", () => {
  const files = input(Array.from({ length: 200 }, (_, index) => `d${index % 20}/f${index}.rs`));
  const tall = layoutGraph(files, 0.6).frames[0]!;
  const wide = layoutGraph(files, 2.4).frames[0]!;
  expect(tall.w / tall.h).toBeLessThan(wide.w / wide.h);
});

test("imports are listed apart from calls, each with its own count", () => {
  const file = map.files[map.links.find((link) => link.kind === "import")!.to]!;
  const data = mock["codegraph/inspect"]({ workspace_id, target: file.path });
  const html = renderToStaticMarkup(
    <DetailPanel selection={fileSelection(file.path)} inspect={{ loading: false, data }} onPick={noop} onOpen={noop} onRetry={noop} onFlow={noop} onImpact={noop} onMore={noop} />,
  );
  const calls = data.incoming.filter((edge) => ["call", "rpc", "render"].includes(edge.kind)).length;
  const imports = data.incoming.filter((edge) => edge.kind === "import").length;
  expect(html).toContain(vi.codegraph.counted(vi.codegraph.edgeGroups.calls.incoming, calls));
  expect(html).toContain(vi.codegraph.counted(vi.codegraph.edgeGroups.imports.incoming, imports));
});

test("hit testing finds a card, and a closed folder when zoomed out", () => {
  const layout = layoutGraph(map.files);
  const spatial = indexBoxes(layout.files);
  const near = buildScene(layout, map, filters, 1);
  const card = layout.files[5]!;
  expect(hitTest(near, spatial, card.x + 2, card.y + 2)).toEqual({ type: "file", index: 5 });
  const far = buildScene(layout, map, filters, 0.05);
  expect(hitTest(far, spatial, card.x + 2, card.y + 2)?.type).toBe("frame");
  expect(hitTest(near, spatial, -500, -500)).toBeUndefined();
});

test("zooming keeps the point under the cursor in place", () => {
  const camera = fitCamera({ x: 0, y: 0, w: 1000, h: 1000 }, 500, 500);
  const zoomed = zoomAt(camera, 2, 100, 100);
  expect(zoomed.x + 100 / zoomed.k).toBeCloseTo(camera.x + 100 / camera.k);
});

const mapProps = { filters, onSelect: noop, onOpen: noop, onRetry: noop };

test("map mode renders data, empty and error states", () => {
  const data = renderToStaticMarkup(
    <MapMode {...mapProps} map={{ loading: false, data: small }} layout={layoutGraph(small.files)} />,
  );
  expect(data).toContain('role="listbox"');
  expect(data).toContain("three.rs");
  expect(data.match(/<canvas/g)).toHaveLength(1);
  expect(renderToStaticMarkup(<MapMode {...mapProps} map={{ loading: false, data: { ...small, files: [], links: [] } }} />))
    .toContain(vi.codegraph.emptyMap);
  const failed = renderToStaticMarkup(<MapMode {...mapProps} map={{ loading: false, error: "hỏng" }} />);
  expect(failed).toContain(vi.codegraph.loadFailed("hỏng"));
  expect(failed).toContain(vi.codegraph.retry);
});

const flowProps = {
  view: "data" as const,
  depth: 5,
  goalQuery: "",
  goalHits: { loading: false },
  onView: noop,
  onStart: noop,
  onDepth: noop,
  onGoalQuery: noop,
  onGoal: noop,
  onPick: noop,
  onOpen: noop,
};

test("flow mode renders steps with data, empty and error states", () => {
  const entry = `${map.files[0]!.path}#module_00_fn0`;
  const data = mock["codegraph/flow"]({ workspace_id, entry });
  const html = renderToStaticMarkup(<FlowMode {...flowProps} flow={{ loading: false, data }} />);
  expect(html).toContain(vi.codegraph.dataIn);
  expect(html).toContain(vi.codegraph.controls.if);
  expect(html).toContain(vi.codegraph.stops.depth);
  expect(renderToStaticMarkup(<FlowMode {...flowProps} flow={{ loading: false }} />)).toContain(vi.codegraph.flowEmpty);
  expect(renderToStaticMarkup(<FlowMode {...flowProps} flow={{ loading: false, error: "x" }} />)).toContain('role="alert"');
});

const runtimeProps = { enabled: false, onToggle: noop, onList: noop, onTrace: noop, onPick: noop };

test("runtime mode renders a waterfall, empty and error states", () => {
  mock["codegraph/trace_control"]({ enabled: true });
  const traces = mock["codegraph/trace_list"]({});
  const trace = mock["codegraph/trace_get"]({ trace_id: "trace-1" });
  const html = renderToStaticMarkup(
    <RuntimeMode {...runtimeProps} traces={{ loading: false, data: traces }} trace={{ loading: false, data: trace }} />,
  );
  expect(html).toContain("tool.exec");
  expect(html).toContain(vi.codegraph.droppedSpans(2));
  const empty = renderToStaticMarkup(
    <RuntimeMode {...runtimeProps} traces={{ loading: false, data: { traces: [] } }} trace={{ loading: false }} />,
  );
  expect(empty).toContain(vi.codegraph.tracesEmpty);
  expect(renderToStaticMarkup(<RuntimeMode {...runtimeProps} traces={{ loading: false, error: "x" }} trace={{ loading: false }} />))
    .toContain('role="alert"');
});

test("older results say so instead of reloading by themselves", () => {
  const data = mock["codegraph/impact"]({ workspace_id, targets: [] });
  const stale = renderToStaticMarkup(<ImpactMode {...impactProps} latest={data.snapshot + 1} impact={{ loading: false, data }} />);
  expect(stale).toContain(vi.codegraph.stale(data.snapshot));
  expect(renderToStaticMarkup(<ImpactMode {...impactProps} latest={data.snapshot} impact={{ loading: false, data }} />))
    .not.toContain(vi.codegraph.reloadData);
});

test("the agent tool setting says what it does and reflects the stored value", () => {
  const html = renderToStaticMarkup(<CodeGraphSettingsView enabled saving={false} failed={false} onToggle={noop} />);
  expect(html).toContain('checked=""');
  expect(html).toContain(vi.codegraph.settingHint);
});

test("durations use Vietnamese number formatting", () => {
  expect(formatDuration(1_840_000)).toBe("1,84 s");
  expect(formatDuration(3_200)).toBe("3,2 ms");
});

test("spans nest under their parent and orphans surface as roots", () => {
  const span = (span_id: number, parent_id: number | undefined, start_us: number) => ({
    span_id, parent_id, name: `s${span_id}`, category: "tool", start_us, duration_us: 10, error: false,
  });
  const rows = waterfall([span(3, 1, 50), span(1, undefined, 0), span(2, 9, 20)], 100);
  expect(rows.map((row) => [row.span.span_id, row.depth, row.orphan])).toEqual([
    [1, 0, false],
    [3, 1, false],
    [2, 0, true],
  ]);
});

const impactProps = { onReload: noop, onChanges: noop, onTarget: noop, onPick: noop };

test("impact mode groups results, marks uncertainty and handles empty and error", () => {
  const data: CodegraphImpactResult = mock["codegraph/impact"]({ workspace_id, targets: [] });
  const groups = groupImpact(data);
  expect(groups.direct.length + groups.indirect.length + groups.tests.length).toBe(data.items.length);
  const html = renderToStaticMarkup(
    <ImpactMode {...impactProps} impact={{ loading: false, data }} selection={fileSelection("a/one.rs")} />,
  );
  expect(html).toContain(vi.codegraph.impactGroups.indirect);
  if (data.items.some((item) => !item.certain)) expect(html).toContain(vi.codegraph.ambiguous);
  expect(html).not.toContain("sẽ hỏng");
  expect(renderToStaticMarkup(<ImpactMode {...impactProps} impact={{ loading: false }} />)).toContain(vi.codegraph.impactEmpty);
  expect(renderToStaticMarkup(<ImpactMode {...impactProps} impact={{ loading: false, error: "x" }} />)).toContain('role="alert"');
});

let calls = 0;
const context = new Proxy({} as Record<string, unknown>, {
  get: (target, key: string) =>
    target[key] ?? (key === "measureText" ? (text: string) => ({ width: text.length * 6 }) : () => void (calls += 1)),
  set: (target, key: string, value) => ((target[key] = value), true),
}) as unknown as CanvasRenderingContext2D;
const theme = Object.fromEntries(Object.keys(THEME_TOKENS).map((key) => [key, "#000"])) as Theme;

beforeEach(() => {
  calls = 0;
});

test("benchmark: layout and paint of 1,000 files and 5,000 links", () => {
  const files: GraphFile[] = Array.from({ length: 1000 }, (_, index) => ({
    path: `crates/c${index % 25}/src/m${index}.rs`,
    language: "rust",
    boundary: "backend",
    lines: 1,
    symbols: 1,
    partial: false,
  }));
  const links = Array.from({ length: 5000 }, (_, index) => ({
    from: index % 1000,
    to: (index * 37 + 11) % 1000,
    kind: "call" as const,
    resolved: 1,
    ambiguous: 0,
  }));
  const data = { snapshot: 1, files, links, truncated: false, files_total: files.length };
  let started = performance.now();
  const layout = layoutGraph(files);
  const layoutMs = performance.now() - started;
  const spatial = indexBoxes(layout.files);
  const root = layout.frames[0]!;
  const timings: string[] = [`layout ${layoutMs.toFixed(1)} ms`];
  for (const [name, camera] of [
    ["overview", fitCamera(root, 1200, 800)],
    ["close", { x: 0, y: 0, k: 1 }],
  ] as const) {
    started = performance.now();
    const scene = buildScene(layout, data, filters, camera.k, files[0]!.path);
    const sceneMs = performance.now() - started;
    started = performance.now();
    for (let frame = 0; frame < 20; frame += 1) drawScene(context, scene, spatial, { width: 1200, height: 800, camera, theme });
    timings.push(`${name}: scene ${sceneMs.toFixed(1)} ms, paint ${((performance.now() - started) / 20).toFixed(2)} ms`);
  }
  started = performance.now();
  updateLayout(layout, [...files, { ...files[0]!, path: "crates/c1/src/new.rs" }]);
  timings.push(`delta ${(performance.now() - started).toFixed(1)} ms`);
  console.log(`codegraph benchmark: ${timings.join("; ")}`);
  expect(calls).toBeGreaterThan(0);
  expect(layoutMs).toBeLessThan(1000);
});

test("a target that is gone says how to carry on instead of offering a retry", () => {
  const slot = { loading: false, error: "unknown target `src/report.ts#report`; did you mean: src/report.ts" };
  const html = renderToStaticMarkup(<SlotError slot={slot} onRetry={noop} />);
  expect(html).toContain(vi.codegraph.targetGone("report"));
  expect(html).not.toContain(vi.codegraph.retry);
});

test("a cut impact list does not claim an empty group has nothing", () => {
  const node = { file: "a.rs", name: "a", line: 1 };
  const data: CodegraphImpactResult = { snapshot: 1, changed: [node], items: [], total: 5, truncated: true };
  const html = renderToStaticMarkup(<ImpactMode {...impactProps} impact={{ loading: false, data }} />);
  expect(html).toContain(vi.codegraph.cutOff);
  expect(html).not.toContain(`>${vi.codegraph.none}<`);
});

test("the candidates of one ambiguous call fold into a single step", () => {
  const step = (index: number, name: string, line: number, status: "resolved" | "ambiguous") =>
    ({ index, depth: 1, call_file: "a.rs", call_line: line, status, node: { file: `${index}.rs`, name, line: 1 } }) as GraphFlowStep;
  const groups = groupSteps([
    step(0, "subscribe", 9, "ambiguous"),
    step(1, "subscribe", 9, "ambiguous"),
    step(2, "subscribe", 12, "ambiguous"),
    step(3, "read", 12, "resolved"),
    step(4, "read", 12, "resolved"),
  ]);
  expect(groups.map((group) => group.map((item) => item.index))).toEqual([[0, 1], [2], [3], [4]]);
});

test("traces can be narrowed to failures and ordered by duration", () => {
  const trace = (trace_id: string, name: string, duration_us: number, error: boolean) =>
    ({ trace_id, name, duration_us, error, spans: 1, started_ms: 0, dropped_spans: 0 });
  const all = [trace("1", "git/status", 10, false), trace("2", "codegraph/inspect", 5, true), trace("3", "codegraph/search", 30, false)];
  const ids = (name: string, errorsOnly: boolean, slowest: boolean) =>
    visibleTraces(all, { name, errorsOnly, slowest }).map((item) => item.trace_id);
  expect(ids("", false, false)).toEqual(["1", "2", "3"]);
  expect(ids("", false, true)).toEqual(["3", "1", "2"]);
  expect(ids("CodeGraph", false, false)).toEqual(["2", "3"]);
  expect(ids("", true, false)).toEqual(["2"]);
});

test("an empty map during the first scan says it is still scanning", () => {
  const empty = { loading: false, data: { ...small, snapshot: 0, files: [], links: [] } };
  const html = renderToStaticMarkup(<MapMode {...mapProps} map={empty} />);
  expect(html).toContain(vi.codegraph.stillIndexing);
  expect(html).not.toContain(vi.codegraph.emptyMap);
});

test("a map of several thousand files still fits a small window", () => {
  const box = { x: 0, y: 0, w: 11500, h: 15400 };
  const camera = fitCamera(box, 480, 550);
  expect(box.h * camera.k).toBeLessThanOrEqual(550);
});

test("the overview leaves out guesses while anything is certain", () => {
  const files = ["a/one.rs", "b/two.rs", "c/three.rs"].map((path) => ({ ...small.files[0]!, path }));
  const link = (from: number, to: number, resolved: number, ambiguous: number) =>
    ({ from, to, kind: "call" as const, resolved, ambiguous });
  const overviewOf = (links: CodegraphMapResult["links"]) =>
    buildScene(layoutGraph(files), { ...small, files, links }, filters, 0.1).overview.map((edge) => [edge.count, edge.ambiguous]);
  expect(overviewOf([link(0, 1, 2, 7), link(0, 2, 0, 9)])).toEqual([[2, false]]);
  expect(overviewOf([link(0, 2, 0, 9)])).toEqual([[9, true]]);
});

test("messages from the host are shown in Vietnamese, unknown ones as they are", () => {
  const { hostMessage } = vi.codegraph;
  expect(hostMessage("the repository is too large: 12 files are not in the graph")).toBe("Repo quá lớn: 12 file không có trong bản đồ.");
  expect(hostMessage("a type check needs 8 GB of free memory")).toBe("Phân tích kiểu cần 8 GB RAM trống.");
  expect(hostMessage("rust-analyzer exited with code 1")).toBe("rust-analyzer exited with code 1");
  const { hitReason, skippedFile } = vi.codegraph;
  expect(skippedFile("a.rs", "file is too large")).toBe("a.rs: file quá lớn");
  expect(["words 2/3", "rpc handler", "something new"].map(hitReason)).toEqual(["khớp 2/3 từ", "hàm xử lý RPC", "something new"]);
});

test("a folder name shrinks, then takes its short form, then is cut", () => {
  const measure = (text: string, size: number) => text.length * size * 0.5;
  const fit = (names: string[], max: number) => fitLabel(measure, names, max, [12, 9]);
  expect(fit(["assistant"], 60)).toEqual({ text: "assistant", size: 12 });
  expect(fit(["assistant"], 42)).toEqual({ text: "assistant", size: 9 });
  expect(fit(["3 small folders", "+3"], 20)).toEqual({ text: "+3", size: 12 });
  expect(fit(["assistant"], 30)).toEqual({ text: "assis…", size: 9 });
  expect(fit(["assistant"], 5)).toBeUndefined();
});

test("hovering names a file or folder by its full path", () => {
  const scene = buildScene(layoutGraph(small.files, 1), small, filters, 1);
  expect(hoverName(scene, { type: "file", index: 0 })).toBe(scene.layout.files[0]!.path);
  expect(hoverName(scene, { type: "frame", index: 1 })).toBe(scene.layout.frames[1]!.path);
  expect(hoverName(scene, undefined)).toBe("");
});

test("the detail panel takes room only when it is on and something is chosen", () => {
  const chosen = fileSelection("a.rs");
  expect(detailShown({ detail: true }, undefined)).toBe(false);
  expect(detailShown({ detail: true }, chosen)).toBe(true);
  expect(detailShown({ detail: false }, chosen)).toBe(false);
});

test("a resized canvas refits a whole-map view and keeps a chosen card in sight", () => {
  const root = { x: 0, y: 0, w: 4000, h: 2000 };
  const wide = { width: 800, height: 600 };
  const narrow = { width: 500, height: 600 };
  expect(reframe(fitCamera(root, 800, 600), wide, narrow, root, root, undefined)).toEqual(fitCamera(root, 500, 600));

  const camera = { x: 0, y: 0, k: 1 };
  const card = { x: 600, y: 100, w: 180, h: 40 };
  const after = reframe(camera, wide, narrow, root, root, card);
  expect(after.k).toBe(1);
  expect(card.x - after.x).toBeGreaterThanOrEqual(0);
  expect(card.x + card.w - after.x).toBeLessThanOrEqual(500);
  expect(after.y).toBe(0);
  // Already in sight, or scrolled away by the user: the view stays.
  expect(reframe(camera, wide, narrow, root, root, { ...card, x: 100 })).toEqual(camera);
  expect(reframe(camera, wide, narrow, root, root, { ...card, x: 3000 })).toEqual(camera);
});

test("a whole-map view follows the map as the first scan fills it in", () => {
  const size = { width: 800, height: 600 };
  const partial = { x: 0, y: 0, w: 200, h: 100 };
  const full = { x: 0, y: 0, w: 9000, h: 12000 };
  expect(reframe(fitCamera(partial, 800, 600), size, size, partial, full, undefined)).toEqual(fitCamera(full, 800, 600));
  const moved = { x: 40, y: 0, k: 1 };
  expect(reframe(moved, size, size, partial, full, undefined)).toEqual(moved);
});
