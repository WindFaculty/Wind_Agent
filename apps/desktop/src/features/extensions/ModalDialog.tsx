import { useEffect, useId, useRef, type ReactNode, type RefObject } from "react";

export function focusModal(element: HTMLDialogElement, initialFocus?: HTMLElement | null) {
  const opener = element.ownerDocument.activeElement;
  if (typeof element.showModal === "function" && !element.open) element.showModal();
  initialFocus?.focus();
  return () => {
    if (typeof element.close === "function" && element.open) element.close();
    if (opener?.isConnected && "focus" in opener && typeof opener.focus === "function") opener.focus();
  };
}

export function requestModalClose(event: { key?: string; preventDefault(): void }, busy: boolean, onClose: () => void) {
  if (event.key !== undefined && event.key !== "Escape") return;
  event.preventDefault();
  if (!busy) onClose();
}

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
    return focusModal(element, initialFocusRef?.current);
  }, [initialFocusRef]);

  return (
    <dialog
      ref={dialogRef}
      className={className}
      aria-labelledby={headingId}
      data-testid={testId}
      onCancel={(event) => requestModalClose(event, busy, onClose)}
      onKeyDown={(event) => requestModalClose(event, busy, onClose)}
    >
      <h3 id={headingId}>{title}</h3>
      {children}
    </dialog>
  );
}
