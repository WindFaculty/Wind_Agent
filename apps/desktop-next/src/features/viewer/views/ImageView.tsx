import { Empty } from "@/shared/ui/Pane";
import css from "../Viewer.module.css";
import { usePreview } from "./usePreview";

/**
 * A picture of the project. It gets a frame like a page does, because the app
 * itself may not load anything from a local port. Nothing in it may run.
 */
export function ImageView({ workspaceId, path }: { workspaceId: string; path: string }) {
  const { page, problem } = usePreview(workspaceId, path);
  if (problem !== undefined) return <Empty>{problem}</Empty>;
  if (!page) return <Empty>Đang mở ảnh.</Empty>;
  return <iframe className={css.picture} title={path} sandbox="" {...page} />;
}
