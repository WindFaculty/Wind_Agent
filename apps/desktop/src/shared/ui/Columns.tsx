import { Fragment, type ReactNode } from "react";
import { Group, Panel, Separator, useDefaultLayout } from "react-resizable-panels";
import css from "./Columns.module.css";

export interface Column {
  id: string;
  /** Pixels, or a string such as "33%". */
  size?: number | string;
  min: number;
  content: ReactNode;
}

/** Panels side by side with widths the user can drag. Widths are remembered per `id`. */
export function Columns({ id, columns }: { id: string; columns: Column[] }) {
  const layout = useDefaultLayout({ id: `columns:${id}`, panelIds: columns.map((column) => column.id) });
  return (
    <Group {...layout} className={css.group}>
      {columns.map((column, index) => (
        <Fragment key={column.id}>
          {index > 0 && <Separator className={css.grip} aria-label="Đổi độ rộng cột" />}
          <Panel id={column.id} minSize={column.min} {...(column.size !== undefined && { defaultSize: column.size })}>
            {column.content}
          </Panel>
        </Fragment>
      ))}
    </Group>
  );
}
