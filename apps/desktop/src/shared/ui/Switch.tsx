import type { ComponentProps } from "react";
import css from "./Switch.module.css";

type Props = Omit<ComponentProps<"button">, "onChange"> & { label: string; on: boolean; onChange(on: boolean): void };

export const Switch = ({ label, on, onChange, ...props }: Props) => (
  <button
    type="button"
    role="switch"
    className={css.switch}
    aria-checked={on}
    aria-label={label}
    title={label}
    onClick={() => onChange(!on)}
    {...props}
  />
);
