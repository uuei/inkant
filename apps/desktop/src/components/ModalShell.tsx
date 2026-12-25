import { useEffect } from "react";
import type { ReactNode } from "react";

interface ModalShellProps {
  open: boolean;
  onClose: () => void;
  testId: string;
  ariaLabel: string;
  panelClassName: string;
  children: ReactNode;
}

/**
 * Shared accessible modal wrapper providing role="dialog", aria-modal="true",
 * Escape-key dismissal, and backdrop click dismissal.
 */
export function ModalShell({
  open,
  onClose,
  testId,
  ariaLabel,
  panelClassName,
  children,
}: ModalShellProps) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape" && !e.isComposing && e.keyCode !== 229) {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      data-testid={testId}
      role="dialog"
      aria-modal="true"
      aria-label={ariaLabel}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm sm:p-6"
    >
      <div
        className={panelClassName}
        style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
      >
        {children}
      </div>
    </div>
  );
}
