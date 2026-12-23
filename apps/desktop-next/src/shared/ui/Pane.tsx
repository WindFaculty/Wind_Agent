import type { ComponentProps, ReactNode } from "react";
import { cx } from "@/shared/lib/cx";
import css from "./Pane.module.css";

/** A floating panel. `side` is the quieter surface used beside the main one. */
export function Pane({ side = false, className, ...props }: ComponentProps<"section"> & { side?: boolean }) {
  return <section className={cx(css.pane, side && css.side, className)} {...props} />;
}

export function PaneHead({ title, children }: { title: ReactNode; children?: ReactNode }) {
  return (
    <header className={css.head}>
      {typeof title === "string" ? <h2 className={css.title}>{title}</h2> : <div className={css.title}>{title}</div>}
      {children}
    </header>
  );
}

export const PaneSection = ({ className, ...props }: ComponentProps<"section">) => (
  <section className={cx(css.section, className)} {...props} />
);

/** Says what is missing and what to do about it. */
export const Empty = ({ children }: { children: ReactNode }) => <div className={css.empty}>{children}</div>;
