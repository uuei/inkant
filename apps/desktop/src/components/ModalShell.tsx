import { useEffect, useRef } from "react";
import type { ReactNode } from "react";

interface ModalShellProps {
  open: boolean;
  onClose: () => void;
  testId: string;
  ariaLabel: string;
  panelClassName: string;
  children: ReactNode;
}

const POST_COMPOSITION_GUARD_MS = 60;

/**
 * Shared accessible modal wrapper providing role="dialog", aria-modal="true",
 * IME-safe Escape-key dismissal (with 60ms post-compositionend guard for WKWebView/WebView2),
 * backdrop click dismissal, and geek hairline panel craft.
 */
export function ModalShell({
  open,
  onClose,
  testId,
  ariaLabel,
  panelClassName,
  children,
}: ModalShellProps) {
  const composingRef = useRef(false);
  const lastCompositionEndRef = useRef(0);

  useEffect(() => {
    if (!open) return;
    composingRef.current = false;

    const onCompStart = () => {
      composingRef.current = true;
    };
    const onCompEnd = () => {
      composingRef.current = false;
      lastCompositionEndRef.current = performance.now();
    };
    const onBlur = () => {
      composingRef.current = false;
    };
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      const recentlyEnded =
        performance.now() - lastCompositionEndRef.current < POST_COMPOSITION_GUARD_MS;
      if (
        e.key === "Escape" &&
        !composingRef.current &&
        !e.isComposing &&
        e.keyCode !== 229 &&
        !recentlyEnded
      ) {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };

    window.addEventListener("compositionstart", onCompStart, true);
    window.addEventListener("compositionend", onCompEnd, true);
    window.addEventListener("blur", onBlur, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("compositionstart", onCompStart, true);
      window.removeEventListener("compositionend", onCompEnd, true);
      window.removeEventListener("blur", onBlur, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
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
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-3 backdrop-blur-[2px] sm:p-5"
    >
      <div
        className={`ink-modal ${panelClassName}`}
        style={{
          backgroundColor: "var(--ink-surface-2)",
          borderColor: "var(--ink-border)",
          color: "var(--ink-fg)",
        }}
      >
        {children}
      </div>
    </div>
  );
}
