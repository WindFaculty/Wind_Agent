import { useId, useRef, type ComponentProps, type ReactNode } from "react";
import { cx } from "@/shared/lib/cx";
import css from "./Popover.module.css";

interface Props {
  /** Receives what the opening button needs. */
  trigger(props: Pick<ComponentProps<"button">, "popoverTarget" | "style">): ReactNode;
  align?: "start" | "end";
  children(close: () => void): ReactNode;
}

/** Uses the browser's own popover: Escape and a click outside close it. */
export function Popover({ trigger, align = "start", children }: Props) {
  const id = useId();
  const anchor = `--${id.replace(/\W/g, "")}`;
  const body = useRef<HTMLDivElement>(null);
  return (
    <>
      {trigger({ popoverTarget: id, style: { anchorName: anchor } })}
      <div ref={body} id={id} popover="auto" className={css.popover} data-align={align} style={{ positionAnchor: anchor }}>
        {children(() => body.current?.hidePopover())}
      </div>
    </>
  );
}

export function PopoverItem({ current, className, ...props }: ComponentProps<"button"> & { current?: boolean }) {
  return <button type="button" className={cx(css.item, className)} aria-current={current || undefined} {...props} />;
}
