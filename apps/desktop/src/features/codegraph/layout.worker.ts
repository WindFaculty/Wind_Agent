import { layoutGraph, updateLayout, type GraphLayout, type LayoutInput } from "./layout";

export interface LayoutRequest {
  id: number;
  files: LayoutInput[];
  previous?: GraphLayout;
  aspect?: number;
}

const scope = self as unknown as {
  onmessage: (event: MessageEvent<LayoutRequest>) => void;
  postMessage(message: { id: number; layout: GraphLayout }): void;
};

scope.onmessage = (event) => {
  const { id, files, previous, aspect } = event.data;
  scope.postMessage({ id, layout: previous ? updateLayout(previous, files) : layoutGraph(files, aspect) });
};
