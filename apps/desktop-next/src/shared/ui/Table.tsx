import type { ComponentProps } from "react";
import { cx } from "@/shared/lib/cx";
import css from "./Table.module.css";

/** Scrolls sideways on its own when the window is narrow. Numbers go in cells with `data-number`. */
export const Table = ({ className, ...props }: ComponentProps<"table">) => (
  <div className={css.scroll}>
    <table className={cx(css.table, className)} {...props} />
  </div>
);
