import { useCallback, useEffect, useRef, useState } from "react";

export type ToastTone = "ok" | "error";

export interface TimedToastState {
  text: string;
  tone: ToastTone;
}

/**
 * Manages a transient toast message with automatic timer cancellation
 * on re-trigger and component unmount, eliminating setTimeout leaks.
 */
export function useTimedToast(defaultDurationMs = 2200) {
  const [toast, setToast] = useState<TimedToastState | null>(null);
  const timerRef = useRef<number | null>(null);

  const clearToast = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    setToast(null);
  }, []);

  const showToast = useCallback(
    (text: string, tone: ToastTone = "ok", durationMs = defaultDurationMs) => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
      setToast({ text, tone });
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setToast(null);
      }, durationMs);
    },
    [defaultDurationMs],
  );

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
    };
  }, []);

  return { toast, showToast, clearToast };
}
