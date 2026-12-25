import type { ComponentProps, ReactNode } from "react";
import { cx } from "@/shared/lib/cx";
import css from "./Button.module.css";

type ButtonProps = ComponentProps<"button"> & { tone?: "plain" | "primary" | "danger" };

export function Button({ tone = "plain", className, ...props }: ButtonProps) {
  return <button type="button" className={cx(css.button, css[tone], className)} {...props} />;
}

type IconButtonProps = Omit<ComponentProps<"button">, "children"> & {
  /** Read aloud and shown on hover. */
  label: string;
  children: ReactNode;
  badge?: number;
};

export function IconButton({ label, badge = 0, className, children, ...props }: IconButtonProps) {
  return (
    <button type="button" className={cx(css.icon, className)} aria-label={label} title={label} {...props}>
      {children}
      {badge > 0 && <Badge count={badge} />}
    </button>
  );
}

export const Badge = ({ count }: { count: number }) => <span className={css.badge}>{count > 99 ? "99+" : count}</span>;
