import { type KeyboardEvent, type PointerEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CodegraphMapResult, GraphSymbol } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { GraphFilters, GraphSelection } from "../../state/codegraphStore";
import { fileSelection } from "../../state/codegraphStore";
import { drawScene, POPUP_CLOSE, POPUP_ROW, popupOf, THEME_TOKENS, type Theme } from "./draw";
import type { Box, GraphLayout } from "./layout";
import {
  buildScene,
  CARD_TEXT_ZOOM,
  closedFrames,
  fitCamera,
  foldKey,
  frameAt,
  hitTest,
  hoverName,
  reframe,
  indexBoxes,
  neighborFile,
  neighborhood,
  zoomAt,
  type Camera,
} from "./scene";

/** Custom properties hold `light-dark()`, which canvas cannot parse: resolve each through `color`. */
function readTheme(element: HTMLElement): Theme {
  const probe = document.createElement("span");
  element.append(probe);
  const theme = {} as Theme;
  for (const [name, token] of Object.entries(THEME_TOKENS)) {
    probe.style.color = `var(${token})`;
    theme[name as keyof Theme] = getComputedStyle(probe).color;
  }
  probe.remove();
  return theme;
}

const cameras = new Map<string, Camera>();
/** The map each camera last saw: the first scan hands it over in pieces. */
const roots = new Map<string, Box>();

export interface GraphCanvasProps {
  viewKey?: string;
  layout: GraphLayout;
  map: CodegraphMapResult;
  filters: GraphFilters;
  selection?: GraphSelection;
  symbols?: GraphSymbol[];
  onSelect(selection: GraphSelection | undefined): void;
  onOpen(selection: GraphSelection): void;
}

export function GraphCanvas({ viewKey = "", layout, map, filters, selection, symbols, onSelect, onOpen }: GraphCanvasProps) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [camera, setCamera] = useState<Camera | undefined>(() => cameras.get(viewKey));
  if (camera) cameras.set(viewKey, camera);
  const [themeVersion, setThemeVersion] = useState(0);
  const [focusFrame, setFocusFrame] = useState<number>();
  /** The file whose symbol list was closed; choosing another one shows it again. */
  const [dismissed, setDismissed] = useState<string>();
  const listed = dismissed !== undefined && dismissed === selection?.file ? undefined : symbols;
  const themeRef = useRef<Theme | undefined>(undefined);
  const drag = useRef<{ x: number; y: number; moved: boolean } | undefined>(undefined);
  const frameRef = useRef(0);

  const zoom = camera?.k ?? 1;
  // Folding depends on which frames are closed, not on the exact zoom.
  const folded = useMemo(() => foldKey(layout, zoom, selection?.file), [layout, zoom, selection?.file]);
  const scene = useMemo(
    () => buildScene(layout, map, filters, zoom, selection?.file),
    [layout, map, filters, folded, selection?.file],
  );
  const spatial = useMemo(() => indexBoxes(layout.files), [layout]);

  useEffect(() => {
    const wrap = wrapRef.current;
    if (!wrap) return;
    const observer = new ResizeObserver(() => setSize({ width: wrap.clientWidth, height: wrap.clientHeight }));
    observer.observe(wrap);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const changed = (): void => {
      themeRef.current = undefined;
      setThemeVersion((version) => version + 1);
    };
    const observer = new MutationObserver(changed);
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    const query = window.matchMedia("(prefers-color-scheme: light)");
    query.addEventListener("change", changed);
    return () => {
      observer.disconnect();
      query.removeEventListener("change", changed);
    };
  }, []);

  const root = layout.frames[0];
  useEffect(() => {
    if (!camera && root && size.width > 0 && size.height > 0) setCamera(fitCamera(root, size.width, size.height));
  }, [camera, root, size]);

  const sizeRef = useRef(size);
  sizeRef.current = size;
  const measured = size.width > 0;
  // Bring a selection made elsewhere (list, search, detail panel) into view.
  useEffect(() => {
    const file = layout.files.find((item) => item.path === selection?.file);
    const size = sizeRef.current;
    if (!file || !size.width) return;
    setCamera((current) => {
      if (!current) return current;
      const x = (file.x - current.x) * current.k;
      const y = (file.y - current.y) * current.k;
      const inside = x >= 0 && y >= 0 && x + file.w * current.k <= size.width && y + file.h * current.k <= size.height;
      const open = closedFrames(layout, current.k)[file.frame]! < 0;
      if (inside && open && current.k >= CARD_TEXT_ZOOM) return current;
      const k = Math.max(current.k, 0.8);
      return { k, x: file.x + file.w / 2 - size.width / 2 / k, y: file.y + file.h / 2 - size.height / 2 / k };
    });
  }, [selection?.file, layout, measured]);

  // The detail panel resizes the canvas and a scan grows the map; the zoom must not jump.
  const lastSize = useRef(size);
  useEffect(() => {
    if (!root || !size.width || !size.height) return;
    const from = lastSize.current.width ? lastSize.current : size;
    const wasRoot = roots.get(viewKey) ?? root;
    lastSize.current = size;
    roots.set(viewKey, root);
    if (wasRoot === root && from.width === size.width && from.height === size.height) return;
    const selected = layout.files.find((item) => item.path === selection?.file);
    setCamera((current) => current && reframe(current, from, size, wasRoot, root, selected));
  }, [size, root]);

  useEffect(() => {
    cancelAnimationFrame(frameRef.current);
    frameRef.current = requestAnimationFrame(() => {
      const canvas = canvasRef.current;
      const ctx = canvas?.getContext("2d");
      if (!canvas || !ctx || !camera) return;
      const ratio = window.devicePixelRatio || 1;
      const width = Math.round(size.width * ratio);
      const height = Math.round(size.height * ratio);
      if (canvas.width !== width) canvas.width = width;
      if (canvas.height !== height) canvas.height = height;
      ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
      themeRef.current ??= readTheme(wrapRef.current as HTMLElement);
      drawScene(ctx, scene, spatial, {
        ...size,
        camera,
        theme: themeRef.current,
        symbols: listed,
        selectedSymbol: selection?.target,
        focusFrame,
      });
    });
    return () => cancelAnimationFrame(frameRef.current);
  }, [scene, spatial, camera, size, listed, selection?.target, themeVersion, focusFrame]);

  useEffect(() => setFocusFrame(undefined), [selection?.target, layout]);

  // React registers wheel listeners as passive; zooming must cancel page scroll.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (event: WheelEvent): void => {
      event.preventDefault();
      const factor = Math.exp(-event.deltaY * 0.0015);
      setCamera((current) => current && zoomAt(current, factor, event.offsetX, event.offsetY));
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, []);

  const selectFile = useCallback(
    (index: number) => {
      const file = layout.files[index];
      if (file) onSelect(fileSelection(file.path));
    },
    [layout, onSelect],
  );

  function symbolSelection(symbol: GraphSymbol): GraphSelection {
    return { target: symbol.id, file: selection!.file, name: symbol.name, line: symbol.start_line };
  }

  function at(px: number, py: number): { symbol?: GraphSymbol; close?: boolean; hit?: ReturnType<typeof hitTest> } {
    if (!camera) return {};
    const popup = popupOf(scene, camera, listed, size);
    if (popup && px >= popup.x && px <= popup.x + popup.w && py >= popup.y && py <= popup.y + popup.h) {
      const row = Math.floor((py - popup.y - 4) / POPUP_ROW) - 1;
      return row < 0 ? { close: px >= popup.x + popup.w - POPUP_CLOSE } : { symbol: popup.rows[row] };
    }
    return { hit: hitTest(scene, spatial, camera.x + px / camera.k, camera.y + py / camera.k) };
  }

  function onPointerUp(event: PointerEvent<HTMLCanvasElement>): void {
    const moved = drag.current?.moved;
    drag.current = undefined;
    if (moved) return;
    const { symbol, close, hit } = at(event.nativeEvent.offsetX, event.nativeEvent.offsetY);
    if (close !== undefined) {
      if (close) setDismissed(selection?.file);
    } else if (symbol && selection) onSelect(symbolSelection(symbol));
    else if (hit?.type === "file") selectFile(hit.index);
    else if (hit?.type === "frame" && (scene.closedBy[hit.index] as number) === hit.index) {
      const frame = layout.frames[hit.index]!;
      setCamera(fitCamera(frame, size.width, size.height));
    } else onSelect(undefined);
  }

  function onKeyDown(event: KeyboardEvent<HTMLCanvasElement>): void {
    const arrows: Record<string, [number, number]> = {
      ArrowLeft: [-1, 0],
      ArrowRight: [1, 0],
      ArrowUp: [0, -1],
      ArrowDown: [0, 1],
    };
    const arrow = arrows[event.key];
    if (arrow) {
      selectFile(scene.selectedFile < 0 ? 0 : neighborFile(scene, scene.selectedFile, ...arrow));
    } else if (event.key === "PageDown" || event.key === "PageUp") {
      const folders = layout.frames.flatMap((frame, index) =>
        frame.parent >= 0 && scene.closedBy[index]! < 0 ? [index] : [],
      );
      const at = focusFrame === undefined ? -1 : folders.indexOf(focusFrame);
      const step = event.key === "PageDown" ? 1 : -1;
      setFocusFrame(folders[(at < 0 && step < 0 ? folders.length - 1 : at + step + folders.length) % folders.length]);
    } else if (event.key === "Enter" && selection) onOpen(selection);
    else if (event.key === "Escape") {
      setFocusFrame(undefined);
      onSelect(undefined);
    }
    else if (event.key === "+" || event.key === "=" || event.key === "-") {
      const factor = event.key === "-" ? 0.8 : 1.25;
      setCamera((current) => current && zoomAt(current, factor, size.width / 2, size.height / 2));
    } else if (event.key === "0" && root) setCamera(fitCamera(root, size.width, size.height));
    else return;
    event.preventDefault();
  }

  const near = selection ? neighborhood(scene) : undefined;

  return (
    <div className="cg-canvas-col">
      <div ref={wrapRef} className="cg-canvas">
      <canvas
        ref={canvasRef}
        tabIndex={0}
        role="application"
        aria-label={vi.codegraph.canvasLabel}
        data-testid="codegraph-canvas"
        onKeyDown={onKeyDown}
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId);
          drag.current = { x: event.clientX, y: event.clientY, moved: false };
        }}
        onPointerMove={(event) => {
          const start = drag.current;
          if (!start) {
            if (camera) {
              const { offsetX, offsetY } = event.nativeEvent;
              setFocusFrame(frameAt(scene, camera.x + offsetX / camera.k, camera.y + offsetY / camera.k));
              event.currentTarget.title = hoverName(scene, at(offsetX, offsetY).hit);
            }
            return;
          }
          const dx = event.clientX - start.x;
          const dy = event.clientY - start.y;
          if (!start.moved && Math.abs(dx) + Math.abs(dy) < 4) return;
          drag.current = { x: event.clientX, y: event.clientY, moved: true };
          setCamera((current) => current && { ...current, x: current.x - dx / current.k, y: current.y - dy / current.k });
        }}
        onPointerUp={onPointerUp}
        onPointerCancel={() => (drag.current = undefined)}
        onPointerLeave={() => setFocusFrame(undefined)}
        onDoubleClick={(event) => {
          const { symbol, hit } = at(event.nativeEvent.offsetX, event.nativeEvent.offsetY);
          if (symbol && selection) onOpen(symbolSelection(symbol));
          else if (hit?.type === "file") onOpen(fileSelection(layout.files[hit.index]!.path));
        }}
      />
      </div>
      <div className="cg-canvasbar">
        {near ? (
          <button type="button" onClick={() => setCamera(fitCamera(near, size.width, size.height))}>
            {vi.codegraph.fitNeighbors}
          </button>
        ) : null}
        {root ? (
          <button type="button" onClick={() => setCamera(fitCamera(root, size.width, size.height))}>
            {vi.codegraph.fitAll}
          </button>
        ) : null}
        <span className="muted">
          {focusFrame !== undefined && layout.frames[focusFrame]
            ? vi.codegraph.focusedFrame(
                layout.frames[focusFrame]!.path.replace(/\*$/, vi.codegraph.otherFolders(layout.frames[focusFrame]!.others ?? 0)),
              )
            : selection && scene.selectedTotal > scene.selectedShown
              ? vi.codegraph.selectedEdges(scene.selectedShown, scene.selectedTotal)
            : !selection && scene.hiddenEdges > 0
              ? vi.codegraph.hiddenEdges(scene.hiddenEdges)
              : vi.codegraph.canvasHint}
        </span>
      </div>
    </div>
  );
}
