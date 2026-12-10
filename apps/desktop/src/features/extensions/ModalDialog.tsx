import { useEffect, useId, useRef, type ReactNode, type RefObject } from "react";

export function ModalDialog({
  title,
  busy = false,
  onClose,
  initialFocusRef,
  className = "ext-dialog",
  testId,
  children,
}: {
  title: string;
  busy?: boolean;
  onClose: () => void;
  initialFocusRef?: RefObject<HTMLElement | null>;
  className?: string;
  testId?: string;
  children: ReactNode;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const headingId = useId();

  useEffect(() => {
    const element = dialogRef.current;
    if (!element) return;
    const opener = typeof document !== "undefined" ? document.activeElement : null;
    if (typeof element.showModal === "function" && !element.open) {
      element.showModal();
    }
    initialFocusRef?.current?.focus();
    return () => {
      if (typeof element.close === "function" && element.open) {
        element.close();
      }
      if (opener instanceof HTMLElement) opener.focus();
    };
  }, [initialFocusRef]);

  return (
    <dialog
      ref={dialogRef}
      className={className}
      aria-labelledby={headingId}
      data-testid={testId}
      onCancel={(event) => {
        event.preventDefault();
        if (!busy) onClose();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !busy) {
          event.preventDefault();
          onClose();
        }
      }}
    >
      <h3 id={headingId}>{title}</h3>
      {children}
    </dialog>
  );
}
