import { useEffect, useRef, useState, type ReactNode } from "react";
import { cx } from "../lib/cx";
import { Icon, type IconName } from "./icons";
import { IconButton } from "./primitives";

function useEscape(onClose: () => void, active: boolean) {
  useEffect(() => {
    if (!active) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, onClose]);
}

interface ModalProps {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  width?: number;
}

export function Modal({ open, onClose, title, children, footer, width = 460 }: ModalProps) {
  useEscape(onClose, open);
  if (!open) return null;
  return (
    <div className="fixed inset-0 z-[60] flex items-center justify-center bg-black/50 p-6" onMouseDown={onClose} role="dialog" aria-modal="true" aria-label={title}>
      <div
        className="flex max-h-[85vh] w-full flex-col rounded-lg border border-line-strong bg-surface-1 shadow-2xl"
        style={{ maxWidth: width }}
        onMouseDown={(event) => event.stopPropagation()}
      >
        <header className="flex items-center gap-2 border-b border-line px-4 py-2.5">
          <h2 className="flex-1 text-[13px] font-semibold text-heading">{title}</h2>
          <IconButton icon="close" label="Close" onClick={onClose} />
        </header>
        <div className="min-h-0 flex-1 overflow-auto p-4">{children}</div>
        {footer ? <footer className="flex items-center justify-end gap-2 border-t border-line px-4 py-2.5">{footer}</footer> : null}
      </div>
    </div>
  );
}

interface DrawerProps {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  side?: "right" | "bottom";
  size?: number;
}

export function Drawer({ open, onClose, title, children, footer, side = "right", size = 440 }: DrawerProps) {
  useEscape(onClose, open);
  if (!open) return null;
  return (
    <div className="fixed inset-0 z-[55] bg-black/40" onMouseDown={onClose}>
      <aside
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onMouseDown={(event) => event.stopPropagation()}
        className={cx(
          "absolute flex flex-col border-line-strong bg-surface-1 shadow-2xl",
          side === "right" ? "inset-y-0 right-0 border-l" : "inset-x-0 bottom-0 border-t",
        )}
        style={side === "right" ? { width: size } : { height: size }}
      >
        <header className="flex items-center gap-2 border-b border-line px-4 py-2.5">
          <h2 className="flex-1 truncate text-[13px] font-semibold text-heading">{title}</h2>
          <IconButton icon="close" label="Close" onClick={onClose} />
        </header>
        <div className="min-h-0 flex-1 overflow-auto p-4">{children}</div>
        {footer ? <footer className="flex items-center justify-end gap-2 border-t border-line px-4 py-2.5">{footer}</footer> : null}
      </aside>
    </div>
  );
}

export interface ContextMenuItem {
  label: string;
  icon?: IconName;
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
}

export function ContextMenu({ items, children }: { items: ContextMenuItem[]; children: ReactNode }) {
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!at) return;
    const close = (event: MouseEvent) => {
      if (ref.current && !ref.current.contains(event.target as Node)) setAt(null);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setAt(null);
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [at]);

  return (
    <span
      className="contents"
      onContextMenu={(event) => {
        event.preventDefault();
        setAt({ x: event.clientX, y: event.clientY });
      }}
    >
      {children}
      {at ? (
        <div
          ref={ref}
          role="menu"
          className="fixed z-[65] min-w-40 overflow-hidden rounded-md border border-line-strong bg-surface-2 py-1 shadow-xl"
          style={{ left: Math.min(at.x, window.innerWidth - 180), top: Math.min(at.y, window.innerHeight - items.length * 30 - 16) }}
        >
          {items.map((item) => (
            <button
              key={item.label}
              type="button"
              role="menuitem"
              disabled={item.disabled}
              onClick={() => {
                setAt(null);
                item.onSelect();
              }}
              className={cx(
                "flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-xs transition-colors disabled:opacity-40",
                item.danger ? "text-bad hover:bg-bad-soft" : "text-text hover:bg-surface-3",
              )}
            >
              {item.icon ? <Icon name={item.icon} size={13} /> : null}
              {item.label}
            </button>
          ))}
        </div>
      ) : null}
    </span>
  );
}
