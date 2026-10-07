import type { ReactNode } from "react";
import { NavLink } from "react-router";
import { cx } from "../lib/cx";
import { Icon, type IconName } from "./icons";

export interface TabItem {
  id: string;
  label: string;
  icon?: IconName;
  badge?: ReactNode;
  disabled?: boolean;
}

interface TabsProps {
  items: TabItem[];
  value: string;
  onValueChange: (id: string) => void;
  className?: string;
}

/** In-page segmented tabs (bottom observability panel, provider detail, ...). */
export function Tabs({ items, value, onValueChange, className }: TabsProps) {
  return (
    <div role="tablist" className={cx("flex items-center gap-0.5 border-b border-line", className)}>
      {items.map((item) => {
        const active = item.id === value;
        return (
          <button
            key={item.id}
            role="tab"
            type="button"
            aria-selected={active}
            disabled={item.disabled}
            onClick={() => onValueChange(item.id)}
            className={cx(
              "-mb-px inline-flex h-8 items-center gap-1.5 border-b-2 px-2.5 text-xs font-medium transition-colors",
              active
                ? "border-accent text-heading"
                : "border-transparent text-muted hover:border-line-strong hover:text-text",
              item.disabled && "cursor-not-allowed opacity-40",
            )}
          >
            {item.icon ? <Icon name={item.icon} size={13} /> : null}
            {item.label}
            {item.badge != null ? <span className="font-mono text-[10px] text-subtle">{item.badge}</span> : null}
          </button>
        );
      })}
    </div>
  );
}

export interface NavTabItem {
  to: string;
  label: string;
  icon?: IconName;
  end?: boolean;
}

/** Route-level sub-navigation (Film Studio, Router, Local Decision, Settings). */
export function TabNav({ items, className }: { items: NavTabItem[]; className?: string }) {
  return (
    <nav className={cx("flex items-center gap-0.5 overflow-x-auto border-b border-line", className)}>
      {items.map((item) => (
        <NavLink
          key={item.to}
          to={item.to}
          end={item.end}
          className={({ isActive }) =>
            cx(
              "-mb-px inline-flex h-8 shrink-0 items-center gap-1.5 border-b-2 px-2.5 text-xs font-medium transition-colors",
              isActive
                ? "border-accent text-heading"
                : "border-transparent text-muted hover:border-line-strong hover:text-text",
            )
          }
        >
          {item.icon ? <Icon name={item.icon} size={13} /> : null}
          {item.label}
        </NavLink>
      ))}
    </nav>
  );
}
