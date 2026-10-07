import { useMemo, useState, type ReactNode } from "react";
import { cx } from "../lib/cx";
import { Icon } from "./icons";
import { EmptyState } from "./primitives";

export interface Column<T> {
  key: string;
  header: string;
  render: (row: T) => ReactNode;
  /** CSS width, e.g. "120px" or "20%". */
  width?: string;
  align?: "left" | "right";
  mono?: boolean;
  sortable?: boolean;
  sortValue?: (row: T) => string | number;
}

interface DataTableProps<T> {
  columns: Column<T>[];
  rows: T[];
  rowKey: (row: T) => string;
  empty?: ReactNode;
  onRowClick?: (row: T) => void;
  selectedKey?: string | null;
  dense?: boolean;
  className?: string;
}

type SortState = { key: string; direction: "asc" | "desc" } | null;

export function DataTable<T>({ columns, rows, rowKey, empty, onRowClick, selectedKey, dense, className }: DataTableProps<T>) {
  const [sort, setSort] = useState<SortState>(null);

  const sorted = useMemo(() => {
    if (!sort) return rows;
    const column = columns.find((candidate) => candidate.key === sort.key);
    if (!column?.sortValue) return rows;
    const copy = [...rows];
    copy.sort((a, b) => {
      const av = column.sortValue!(a);
      const bv = column.sortValue!(b);
      const order = typeof av === "number" && typeof bv === "number" ? av - bv : String(av).localeCompare(String(bv));
      return sort.direction === "asc" ? order : -order;
    });
    return copy;
  }, [rows, sort, columns]);

  if (rows.length === 0 && empty) return <>{empty}</>;

  return (
    <div className={cx("overflow-x-auto rounded-md border border-line", className)}>
      <table className="w-full border-collapse text-[12px]">
        <thead>
          <tr className="bg-surface-2">
            {columns.map((column) => {
              const active = sort?.key === column.key;
              return (
                <th
                  key={column.key}
                  style={column.width ? { width: column.width } : undefined}
                  className={cx(
                    "whitespace-nowrap border-b border-line px-2.5 py-1.5 font-mono text-[10px] font-semibold uppercase tracking-wider text-muted",
                    column.align === "right" ? "text-right" : "text-left",
                  )}
                >
                  {column.sortable ? (
                    <button
                      type="button"
                      onClick={() =>
                        setSort((current) =>
                          current?.key === column.key
                            ? { key: column.key, direction: current.direction === "asc" ? "desc" : "asc" }
                            : { key: column.key, direction: "asc" },
                        )
                      }
                      className="inline-flex items-center gap-1 uppercase hover:text-text"
                    >
                      {column.header}
                      <Icon
                        name={active ? (sort.direction === "asc" ? "arrow-up" : "arrow-down") : "chevron-down"}
                        size={11}
                        className={active ? "text-accent" : "text-subtle"}
                      />
                    </button>
                  ) : (
                    column.header
                  )}
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody>
          {sorted.map((row) => {
            const key = rowKey(row);
            const selected = selectedKey != null && key === selectedKey;
            return (
              <tr
                key={key}
                onClick={onRowClick ? () => onRowClick(row) : undefined}
                className={cx(
                  "border-b border-line/60 transition-colors last:border-b-0",
                  onRowClick && "cursor-pointer",
                  selected ? "bg-accent-soft" : onRowClick && "hover:bg-surface-2",
                )}
              >
                {columns.map((column) => (
                  <td
                    key={column.key}
                    className={cx(
                      dense ? "px-2.5 py-1" : "px-2.5 py-1.5",
                      column.align === "right" ? "text-right" : "text-left",
                      column.mono && "font-mono text-[11px]",
                    )}
                  >
                    {column.render(row)}
                  </td>
                ))}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

export function TableEmpty({ message = "No rows" }: { message?: string }) {
  return <EmptyState title={message} />;
}
