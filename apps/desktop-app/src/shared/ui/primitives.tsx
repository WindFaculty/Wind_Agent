import type { ButtonHTMLAttributes, InputHTMLAttributes, ReactNode, SelectHTMLAttributes, TextareaHTMLAttributes } from "react";
import { cx } from "../lib/cx";
import type { Reading, ToneName } from "../types/common";
import { Icon, type IconName } from "./icons";

/* ------------------------------------------------------------------ tone -- */

const TONE_TEXT: Record<ToneName, string> = {
  neutral: "text-muted",
  accent: "text-accent",
  info: "text-info",
  ok: "text-ok",
  warn: "text-warn",
  bad: "text-bad",
};

const TONE_BG: Record<ToneName, string> = {
  neutral: "bg-surface-3",
  accent: "bg-accent-soft",
  info: "bg-info-soft",
  ok: "bg-ok-soft",
  warn: "bg-warn-soft",
  bad: "bg-bad-soft",
};

const TONE_BORDER: Record<ToneName, string> = {
  neutral: "border-line-strong",
  accent: "border-accent/40",
  info: "border-info/40",
  ok: "border-ok/40",
  warn: "border-warn/40",
  bad: "border-bad/40",
};

const TONE_DOT: Record<ToneName, string> = {
  neutral: "bg-subtle",
  accent: "bg-accent",
  info: "bg-info",
  ok: "bg-ok",
  warn: "bg-warn",
  bad: "bg-bad",
};

export function toneText(tone: ToneName): string {
  return TONE_TEXT[tone];
}

/* ---------------------------------------------------------------- button -- */

type ButtonVariant = "default" | "primary" | "danger" | "ghost";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: "sm" | "md";
  loading?: boolean;
  icon?: IconName;
}

const BUTTON_VARIANTS: Record<ButtonVariant, string> = {
  default:
    "bg-surface-2 border-line text-text hover:bg-surface-3 hover:border-line-strong",
  primary:
    "bg-accent border-accent text-white hover:bg-accent-strong hover:border-accent-strong",
  danger:
    "bg-bad-soft border-bad/40 text-bad hover:bg-bad hover:text-white",
  ghost:
    "bg-transparent border-transparent text-muted hover:text-text hover:bg-surface-2",
};

export function Button({ variant = "default", size = "md", loading, icon, className, children, disabled, ...rest }: ButtonProps) {
  return (
    <button
      type="button"
      disabled={disabled || loading}
      className={cx(
        "inline-flex shrink-0 items-center justify-center gap-1.5 rounded-md border font-medium transition-colors",
        "disabled:cursor-not-allowed disabled:opacity-50",
        size === "sm" ? "h-7 px-2.5 text-xs" : "h-8 px-3 text-[13px]",
        BUTTON_VARIANTS[variant],
        className,
      )}
      {...rest}
    >
      {loading ? <Spinner size={13} /> : icon ? <Icon name={icon} size={14} /> : null}
      {children}
    </button>
  );
}

interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  icon: IconName;
  label: string;
  size?: number;
  variant?: ButtonVariant;
}

export function IconButton({ icon, label, size = 15, variant = "ghost", className, ...rest }: IconButtonProps) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      className={cx(
        "inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md border transition-colors",
        BUTTON_VARIANTS[variant],
        className,
      )}
      {...rest}
    >
      <Icon name={icon} size={size} />
    </button>
  );
}

export function Spinner({ size = 14, className }: { size?: number; className?: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      className={cx("animate-spin", className)}
      aria-label="loading"
    >
      <circle cx="12" cy="12" r="9" stroke="currentColor" strokeOpacity="0.25" strokeWidth="3" />
      <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" strokeWidth="3" strokeLinecap="round" />
    </svg>
  );
}

/* ----------------------------------------------------------------- forms -- */

const FIELD_BASE =
  "w-full rounded-md border border-line bg-bg-subtle px-2.5 text-[13px] text-text transition-colors placeholder:text-subtle focus:border-accent focus:outline-none disabled:opacity-50";

interface FieldProps {
  label?: string;
  hint?: ReactNode;
  htmlFor?: string;
  children: ReactNode;
  className?: string;
}

export function Field({ label, hint, htmlFor, children, className }: FieldProps) {
  return (
    <div className={cx("flex flex-col gap-1", className)}>
      {label ? (
        <label htmlFor={htmlFor} className="font-mono text-[10px] font-semibold uppercase tracking-wider text-muted">
          {label}
        </label>
      ) : null}
      {children}
      {hint ? <div className="text-[11px] leading-snug text-subtle">{hint}</div> : null}
    </div>
  );
}

interface InputProps extends InputHTMLAttributes<HTMLInputElement> {
  label?: string;
  hint?: ReactNode;
  icon?: IconName;
}

export function Input({ label, hint, icon, className, id, ...rest }: InputProps) {
  const input = (
    <div className="relative">
      {icon ? (
        <Icon name={icon} size={14} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-subtle" />
      ) : null}
      <input id={id} className={cx(FIELD_BASE, "h-8", icon && "pl-8", className)} {...rest} />
    </div>
  );
  if (!label && !hint) return input;
  return (
    <Field label={label} hint={hint} htmlFor={id}>
      {input}
    </Field>
  );
}

interface TextAreaProps extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  label?: string;
  hint?: ReactNode;
}

export function TextArea({ label, hint, className, id, ...rest }: TextAreaProps) {
  const area = <textarea id={id} className={cx(FIELD_BASE, "py-2 leading-relaxed", className)} {...rest} />;
  if (!label && !hint) return area;
  return (
    <Field label={label} hint={hint} htmlFor={id}>
      {area}
    </Field>
  );
}

export interface SelectOption {
  label: string;
  value: string;
}

interface SelectProps extends Omit<SelectHTMLAttributes<HTMLSelectElement>, "children"> {
  label?: string;
  hint?: ReactNode;
  options: SelectOption[];
}

export function Select({ label, hint, options, className, id, ...rest }: SelectProps) {
  const select = (
    <select id={id} className={cx(FIELD_BASE, "h-8 cursor-pointer", className)} {...rest}>
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </select>
  );
  if (!label && !hint) return select;
  return (
    <Field label={label} hint={hint} htmlFor={id}>
      {select}
    </Field>
  );
}

interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label?: string;
  disabled?: boolean;
}

export function Switch({ checked, onChange, label, disabled }: SwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cx(
        "relative h-5 w-9 shrink-0 rounded-full border transition-colors disabled:opacity-50",
        checked ? "border-accent bg-accent" : "border-line-strong bg-surface-3",
      )}
    >
      <span
        className={cx(
          "absolute top-0.5 h-3.5 w-3.5 rounded-full bg-white transition-all",
          checked ? "left-[18px]" : "left-0.5",
        )}
      />
    </button>
  );
}

/* -------------------------------------------------------------- feedback -- */

interface BadgeProps {
  tone?: ToneName;
  children: ReactNode;
  dot?: boolean;
  className?: string;
}

export function Badge({ tone = "neutral", children, dot, className }: BadgeProps) {
  return (
    <span
      className={cx(
        "inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full border px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wider",
        TONE_BG[tone],
        TONE_BORDER[tone],
        TONE_TEXT[tone],
        className,
      )}
    >
      {dot ? <span className={cx("h-1.5 w-1.5 rounded-full", TONE_DOT[tone])} /> : null}
      {children}
    </span>
  );
}

export function StatusDot({ tone = "neutral", pulse, className, title }: { tone?: ToneName; pulse?: boolean; className?: string; title?: string }) {
  return (
    <span
      title={title}
      className={cx("inline-block h-2 w-2 shrink-0 rounded-full", TONE_DOT[tone], pulse && "animate-pulse", className)}
    />
  );
}

export function Skeleton({ variant = "text", className, count = 1 }: { variant?: "text" | "card" | "table"; className?: string; count?: number }) {
  const base = "animate-pulse rounded bg-surface-3";
  const shape =
    variant === "text" ? "h-4 w-full" : variant === "card" ? "h-24 w-full rounded-lg" : "h-40 w-full rounded-lg";
  return (
    <div className={cx("flex flex-col gap-2", className)} aria-label="loading">
      {Array.from({ length: count }, (_, index) => (
        <div key={index} className={cx(base, shape)} style={variant === "text" ? { width: `${100 - index * 8}%` } : undefined} />
      ))}
    </div>
  );
}

interface EmptyStateProps {
  icon?: IconName;
  title: string;
  description?: string;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({ icon = "circle", title, description, action, className }: EmptyStateProps) {
  return (
    <div className={cx("flex flex-col items-center justify-center gap-2 rounded-lg border border-dashed border-line px-6 py-10 text-center", className)}>
      <Icon name={icon} size={22} className="text-subtle" />
      <div className="text-[13px] font-medium text-heading">{title}</div>
      {description ? <div className="max-w-md text-xs leading-relaxed text-muted">{description}</div> : null}
      {action ? <div className="mt-1 flex gap-2">{action}</div> : null}
    </div>
  );
}

interface ErrorPanelProps {
  title?: string;
  message: string;
  hint?: string | null;
  detail?: string | null;
  onRetry?: () => void;
  action?: ReactNode;
  className?: string;
}

export function ErrorPanel({ title = "Something went wrong", message, hint, detail, onRetry, action, className }: ErrorPanelProps) {
  return (
    <div className={cx("flex flex-col gap-2 rounded-lg border border-bad/40 bg-bad-soft px-4 py-3", className)} role="alert">
      <div className="flex items-center gap-2 text-[13px] font-semibold text-bad">
        <Icon name="alert" size={15} />
        {title}
      </div>
      <div className="text-xs leading-relaxed text-text">{message}</div>
      {hint ? <div className="text-[11px] leading-relaxed text-muted">{hint}</div> : null}
      {detail ? (
        <details className="text-[11px] text-muted">
          <summary className="cursor-pointer select-none">Details</summary>
          <pre className="mt-1 overflow-auto whitespace-pre-wrap font-mono text-[10.5px] text-subtle">{detail}</pre>
        </details>
      ) : null}
      {onRetry || action ? (
        <div className="mt-1 flex gap-2">
          {onRetry ? (
            <Button size="sm" icon="refresh" onClick={onRetry}>
              Retry
            </Button>
          ) : null}
          {action}
        </div>
      ) : null}
    </div>
  );
}

/* ---------------------------------------------------------------- layout -- */

interface CardProps {
  title?: ReactNode;
  subtitle?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
  bodyClassName?: string;
  dense?: boolean;
}

export function Card({ title, subtitle, actions, children, className, bodyClassName, dense }: CardProps) {
  return (
    <section className={cx("rounded-lg border border-line bg-surface-1", className)}>
      {title || actions ? (
        <header className="flex items-center gap-2 border-b border-line px-3.5 py-2.5">
          <div className="min-w-0 flex-1">
            {typeof title === "string" ? (
              <h2 className="truncate text-[13px] font-semibold text-heading">{title}</h2>
            ) : (
              title
            )}
            {subtitle ? <div className="mt-0.5 truncate text-[11px] text-muted">{subtitle}</div> : null}
          </div>
          {actions ? <div className="flex shrink-0 items-center gap-1.5">{actions}</div> : null}
        </header>
      ) : null}
      <div className={cx(dense ? "p-3" : "p-3.5", bodyClassName)}>{children}</div>
    </section>
  );
}

interface MetricCardProps {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  tone?: ToneName;
  icon?: IconName;
  className?: string;
}

export function MetricCard({ label, value, sub, tone = "neutral", icon, className }: MetricCardProps) {
  return (
    <div className={cx("relative flex min-w-0 flex-col gap-0.5 rounded-lg border border-line bg-surface-2 px-3 py-2.5", className)}>
      {icon ? <Icon name={icon} size={13} className={cx("absolute right-2.5 top-2.5 opacity-50", TONE_TEXT[tone])} /> : null}
      <div className="font-mono text-[9.5px] font-semibold uppercase tracking-widest text-muted">{label}</div>
      <div className={cx("break-words text-[17px] font-bold leading-tight", TONE_TEXT[tone])}>{value}</div>
      {sub ? <div className="break-words text-[10.5px] text-subtle">{sub}</div> : null}
    </div>
  );
}

interface PageHeaderProps {
  title: string;
  description?: string;
  actions?: ReactNode;
  crumbs?: ReactNode;
  className?: string;
}

export function PageHeader({ title, description, actions, crumbs, className }: PageHeaderProps) {
  return (
    <header className={cx("flex flex-col gap-1", className)}>
      {crumbs}
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-[19px] font-bold tracking-tight text-heading">{title}</h1>
          {description ? <p className="mt-0.5 text-xs leading-relaxed text-muted">{description}</p> : null}
        </div>
        {actions ? <div className="flex shrink-0 items-center gap-2">{actions}</div> : null}
      </div>
    </header>
  );
}

interface SectionProps {
  title: string;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}

export function Section({ title, actions, children, className }: SectionProps) {
  return (
    <section className={cx("flex flex-col gap-2.5", className)}>
      <div className="flex items-center gap-2 border-b border-line pb-1.5">
        <h3 className="flex-1 font-mono text-[10.5px] font-semibold uppercase tracking-widest text-muted">{title}</h3>
        {actions}
      </div>
      {children}
    </section>
  );
}

/* ------------------------------------------------------------- data bits -- */

export function KV({ rows, className }: { rows: { label: string; value: ReactNode; mono?: boolean }[]; className?: string }) {
  return (
    <dl className={cx("flex flex-col", className)}>
      {rows.map((row) => (
        <div key={row.label} className="flex items-baseline justify-between gap-3 border-b border-line/60 py-1.5 last:border-b-0">
          <dt className="shrink-0 font-mono text-[10px] uppercase tracking-wider text-muted">{row.label}</dt>
          <dd className={cx("min-w-0 break-words text-right text-[12px]", row.mono ? "font-mono text-[11px]" : "")}>{row.value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function ProgressBar({ value, max = 100, tone = "accent", label, className }: { value: number; max?: number; tone?: ToneName; label?: string; className?: string }) {
  const pct = max > 0 ? Math.min(100, Math.max(0, (value / max) * 100)) : 0;
  return (
    <div className={cx("flex items-center gap-2", className)}>
      <div className="h-1.5 min-w-16 flex-1 overflow-hidden rounded-full bg-surface-3">
        <div className={cx("h-full rounded-full transition-[width]", TONE_DOT[tone])} style={{ width: `${pct}%` }} />
      </div>
      {label ? <span className="shrink-0 font-mono text-[10px] text-muted">{label}</span> : null}
    </div>
  );
}

export function Tooltip({ content, children, side = "top" }: { content: ReactNode; children: ReactNode; side?: "top" | "bottom" }) {
  return (
    <span className="group/tip relative inline-flex">
      {children}
      <span
        role="tooltip"
        className={cx(
          "pointer-events-none absolute left-1/2 z-50 hidden -translate-x-1/2 whitespace-nowrap rounded border border-line-strong bg-surface-3 px-2 py-1 text-[11px] text-text shadow-lg group-hover/tip:block",
          side === "top" ? "bottom-full mb-1.5" : "top-full mt-1.5",
        )}
      >
        {content}
      </span>
    </span>
  );
}

export function CodeBlock({ code, label, className }: { code: string; label?: string; className?: string }) {
  return (
    <div className={cx("overflow-hidden rounded-md border border-line bg-bg-subtle", className)}>
      {label ? <div className="border-b border-line px-2.5 py-1 font-mono text-[10px] uppercase tracking-wider text-muted">{label}</div> : null}
      <pre className="max-h-72 overflow-auto p-2.5 font-mono text-[11px] leading-relaxed text-text">{code}</pre>
    </div>
  );
}

/* ----------------------------------------------------------- reading UI -- */

/**
 * Renders a `Reading<T>`. Unavailable values show the reason, never a zero.
 * This is the one place the honesty rule is implemented; every telemetry tile
 * goes through it.
 */
export function ReadingValue<T>({ value, render, className }: { value: Reading<T>; render: (value: T) => ReactNode; className?: string }) {
  if (value.available) return <>{render(value.value)}</>;
  return (
    <Tooltip content={value.reason}>
      <span className={cx("text-muted", className)}>unknown</span>
    </Tooltip>
  );
}

/* ----------------------------------------------------------------- toast -- */

export interface ToastItem {
  id: string;
  tone: ToneName;
  message: string;
}

export function Toaster({ toasts, onDismiss }: { toasts: ToastItem[]; onDismiss: (id: string) => void }) {
  if (toasts.length === 0) return null;
  return (
    <div className="pointer-events-none fixed bottom-4 right-4 z-[70] flex w-80 flex-col gap-2">
      {toasts.map((toast) => (
        <div
          key={toast.id}
          className={cx(
            "pointer-events-auto flex items-start gap-2 rounded-lg border px-3 py-2 text-xs shadow-lg",
            TONE_BORDER[toast.tone],
            TONE_BG[toast.tone],
          )}
        >
          <Icon
            name={toast.tone === "bad" ? "alert" : toast.tone === "ok" ? "check-circle" : "info"}
            size={14}
            className={cx("mt-0.5 shrink-0", TONE_TEXT[toast.tone])}
          />
          <span className="min-w-0 flex-1 leading-relaxed text-text">{toast.message}</span>
          <button type="button" onClick={() => onDismiss(toast.id)} className="shrink-0 text-muted hover:text-text" aria-label="dismiss">
            <Icon name="close" size={12} />
          </button>
        </div>
      ))}
    </div>
  );
}
