import type { ReactNode } from "react";
import { cx } from "@/shared/lib/cx";
import css from "./State.module.css";

export type Tone = "idle" | "run" | "done" | "need" | "stop";

/** A dot with words: never colour alone. */
export const State = ({ tone, children }: { tone: Tone; children: ReactNode }) => (
  <span className={cx(css.state, css[tone])}>{children}</span>
);

/** `value` is a ratio from 0 to 1. */
export const Meter = ({ value, label, tone = "run" }: { value: number; label: string; tone?: "run" | "need" }) => (
  <div className={cx(css.meter, css[tone])} role="progressbar" aria-label={label} aria-valuenow={Math.round(value * 100)}>
    <i style={{ width: `${value * 100}%` }} />
  </div>
);
