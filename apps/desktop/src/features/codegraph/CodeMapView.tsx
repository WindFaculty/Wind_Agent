import "../../styles/codegraph.css";
import { useCallback, useEffect, useRef } from "react";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { detailShown, selectionOf, useCodegraphStore, type GraphSelection } from "../../state/codegraphStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { DetailPanel } from "./DetailPanel";
import { FlowMode } from "./FlowMode";
import { ImpactMode } from "./ImpactMode";
import { MapMode } from "./MapMode";
import { openSource } from "./openSource";
import { RuntimeMode } from "./RuntimeMode";
import { TopBar } from "./TopBar";
import { useLayout } from "./useLayout";

export function CodeMapView({ workspaceId }: { workspaceId: string }) {
  const state = useCodegraphStore();
  const changed = useWorkspaceStore((store) => store.lastCodegraph);
  const changeToken = changed?.workspaceId === workspaceId ? changed.token : 0;
  const ready = state.workspaceId === workspaceId;
  const mainRef = useRef<HTMLDivElement>(null);
  const showList = state.panels.list;
  const canvasShape = useCallback(() => {
    const main = mainRef.current;
    // The file list and the bar under the canvas are not part of it.
    const width = (main?.clientWidth ?? 0) - (showList ? 220 : 0);
    const height = (main?.clientHeight ?? 0) - 30;
    return width > 0 && height > 0 ? Math.min(3, Math.max(0.4, width / height)) : undefined;
  }, [showList]);
  const layout = useLayout(workspaceId, ready ? state.map.data?.files : undefined, canvasShape);

  useEffect(() => {
    useCodegraphStore.getState().open(workspaceId);
  }, [workspaceId]);

  useEffect(() => {
    const store = useCodegraphStore.getState();
    const host = activeHost();
    void store.refresh(host);
    void store.loadMap(host);
    if (changeToken && store.selection) void store.select(host, store.selection);
  }, [workspaceId, changeToken, state.filters.showTests]);

  const select = useCallback((selection: GraphSelection | undefined) => {
    void useCodegraphStore.getState().select(activeHost(), selection);
  }, []);
  const openAt = useCallback(
    (file: string, line: number) => {
      void openSource(workspaceId, file, line).catch((error: unknown) => {
        useCodegraphStore.setState({ actionError: error instanceof Error ? error.message : String(error) });
      });
    },
    [workspaceId],
  );
  const open = useCallback((selection: GraphSelection) => openAt(selection.file, selection.line), [openAt]);

  useEffect(() => {
    if (state.mode === "runtime" && ready) void useCodegraphStore.getState().loadTraces(activeHost());
  }, [state.mode, ready]);

  const detail = detailShown(state.panels, state.selection);
  if (!ready) return <p className="empty-state">{vi.common.loading}</p>;
  return (
    <div className="cg-view" data-testid="codegraph-view">
      <TopBar
        mode={state.mode}
        filters={state.filters}
        query={state.query}
        search={state.search}
        status={state.status}
        actionError={state.actionError}
        panels={state.panels}
        onPanel={state.togglePanel}
        onMode={state.setMode}
        onQuery={(query) => void state.runSearch(activeHost(), query)}
        onHit={(hit) => {
          void state.runSearch(activeHost(), "");
          select(selectionOf(hit.node));
        }}
        onFilters={state.setFilters}
        onSemantic={() => void state.refreshSemantic(activeHost())}
        onRetry={() => void state.refresh(activeHost())}
      />
      <div className={detail ? "cg-body" : "cg-body cg-no-detail"}>
        <div ref={mainRef} className="cg-main">
          {state.mode === "map" ? (
            <MapMode
              viewKey={workspaceId}
              showList={state.panels.list}
              map={state.map}
              layout={layout}
              filters={state.filters}
              selection={state.selection}
              symbols={state.inspect.data?.file.path === state.selection?.file ? state.inspect.data?.symbols : undefined}
              onSelect={select}
              onOpen={open}
              onRetry={() => void state.loadMap(activeHost())}
            />
          ) : null}
          {state.mode === "flow" ? (
            <FlowMode
              flow={state.flow}
              view={state.flowView}
              selection={state.selection}
              latest={state.status.data?.snapshot}
              depth={state.flowDepth}
              goal={state.flowGoal}
              goalQuery={state.goalQuery}
              goalHits={state.goal}
              onDepth={(depth) => void state.setFlowOptions(activeHost(), { depth })}
              onGoalQuery={(query) => void state.searchGoal(activeHost(), query)}
              onGoal={(goal) => void state.setFlowOptions(activeHost(), { goal })}
              onView={state.setFlowView}
              onStart={(symbolId) => void state.loadFlow(activeHost(), symbolId)}
              onPick={(node) => select(selectionOf(node))}
              onOpen={openAt}
            />
          ) : null}
          {state.mode === "runtime" ? (
            <RuntimeMode
              enabled={state.status.data?.trace_enabled ?? false}
              traces={state.traces}
              trace={state.trace}
              onToggle={(enabled) => void state.setTracing(activeHost(), enabled)}
              onList={() => void state.loadTraces(activeHost())}
              onTrace={(traceId) => void state.loadTrace(activeHost(), traceId)}
              onPick={(node) => select(selectionOf(node))}
            />
          ) : null}
          {state.mode === "impact" ? (
            <ImpactMode
              impact={state.impact}
              selection={state.selection}
              latest={state.status.data?.snapshot}
              onReload={() => void state.loadImpact(activeHost(), state.impactTargets)}
              onChanges={() => void state.loadImpact(activeHost(), [])}
              onTarget={(target) => void state.loadImpact(activeHost(), [target])}
              onPick={(node) => select(selectionOf(node))}
            />
          ) : null}
        </div>
        {detail ? <DetailPanel
          selection={state.selection}
          inspect={state.inspect}
          onPick={(node) => select(selectionOf(node))}
          onOpen={open}
          onRetry={() => select(state.selection)}
          onFlow={(symbolId) => {
            state.setMode("flow");
            void state.loadFlow(activeHost(), symbolId);
          }}
          onMore={(direction) => void state.expandEdges(activeHost(), direction)}
          onImpact={(target) => {
            state.setMode("impact");
            void state.loadImpact(activeHost(), [target]);
          }}
        /> : null}
      </div>
    </div>
  );
}
