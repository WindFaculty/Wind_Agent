import type { ReactNode } from "react";
import { cx } from "../shared/lib/cx";

/**
 * Scroll container for ordinary pages. Workspace pages (Agent, Film Studio)
 * use the full height themselves and skip this wrapper.
 */
export function PageContainer({ children, className, wide }: { children: ReactNode; className?: string; wide?: boolean }) {
  return (
    <div className={cx("h-full overflow-y-auto", className)}>
      <div className={cx("mx-auto flex flex-col gap-5 px-6 py-5", wide ? "max-w-[1500px]" : "max-w-[1200px]")}>{children}</div>
    </div>
  );
}

/** Full-height workspace body: no page padding, panes own their scroll. */
export function WorkspaceLayout({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cx("flex h-full min-h-0 flex-col", className)}>{children}</div>;
}
