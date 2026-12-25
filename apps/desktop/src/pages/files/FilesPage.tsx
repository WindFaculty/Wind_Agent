import { useState } from "react";
import { fileDoc, useDocs, type Area } from "@/entities/document";
import { FileTree } from "@/features/file-tree";
import { Viewer } from "@/features/viewer";
import { useMedia } from "@/shared/lib/useMedia";
import { Columns } from "@/shared/ui/Columns";
import { Segmented } from "@/shared/ui/Segmented";
import css from "./FilesPage.module.css";

type Part = "tree" | "view";
const PARTS = [
  ["tree", "File"],
  ["view", "Xem"],
] as const;

/** The project's files beside one or two of them. */
export function FilesPage({ workspaceId }: { workspaceId: string }) {
  const narrow = useMedia("(max-width: 1000px)");
  const areas = useDocs((state) => state.areas);
  const open = useDocs((state) => state.open);
  const [part, setPart] = useState<Part>(areas.left.current === undefined ? "tree" : "view");
  // Half that opens what the tree picks: the one used last.
  const [active, setActive] = useState<Area>("left");
  const split = areas.right.docs.length > 0 && !narrow;
  const target = split ? active : "left";
  const shown = areas[target].docs.find((doc) => doc.id === areas[target].current);

  const tree = (
    <FileTree
      workspaceId={workspaceId}
      current={shown?.kind === "file" ? shown.path : undefined}
      onOpen={(path) => {
        open(target, fileDoc(workspaceId, path));
        setPart("view");
      }}
    />
  );
  const half = (area: Area) => (
    <div className={css.half} onPointerDownCapture={() => setActive(area)} onFocusCapture={() => setActive(area)}>
      <Viewer
        area={area}
        {...(area === "left" &&
          !narrow && {
            onSplit: (doc) => {
              open("right", doc);
              setActive("right");
            },
          })}
      />
    </div>
  );

  if (narrow)
    return (
      <div className={css.narrow}>
        <Segmented label="Phần đang xem" value={part} options={PARTS} onChange={setPart} />
        {part === "tree" ? tree : half("left")}
      </div>
    );
  return (
    <Columns
      id={split ? "files-split" : "files"}
      columns={[
        { id: "tree", size: 264, min: 200, content: tree },
        { id: "left", min: 320, content: half("left") },
        ...(split ? [{ id: "right", min: 320, content: half("right") }] : []),
      ]}
    />
  );
}
