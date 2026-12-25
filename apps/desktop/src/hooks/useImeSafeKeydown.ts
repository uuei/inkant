import { useCallback, useRef } from "react";
import type { CompositionEvent, KeyboardEvent } from "react";

const POST_COMPOSITION_GUARD_MS = 30;

/**
 * Guards Enter / Escape shortcuts against Chinese IME composition races
 * (including WKWebView / WebView2 keyCode === 229 and compositionend timing).
 */
export function useImeSafeHandlers(onSafeKeyDown: (e: KeyboardEvent<HTMLElement>) => void) {
  const isComposingRef = useRef(false);
  const lastCompositionEndRef = useRef(0);

  const onCompositionStart = useCallback((_e: CompositionEvent<HTMLElement>) => {
    isComposingRef.current = true;
  }, []);

  const onCompositionEnd = useCallback((_e: CompositionEvent<HTMLElement>) => {
    isComposingRef.current = false;
    lastCompositionEndRef.current = performance.now();
  }, []);

  const onKeyDown = useCallback(
    (e: KeyboardEvent<HTMLElement>) => {
      const nativeEvent = e.nativeEvent as globalThis.KeyboardEvent & { keyCode?: number };
      const recentlyEnded = performance.now() - lastCompositionEndRef.current < POST_COMPOSITION_GUARD_MS;

      if (
        isComposingRef.current ||
        nativeEvent.isComposing ||
        nativeEvent.keyCode === 229 ||
        recentlyEnded
      ) {
        return;
      }
      onSafeKeyDown(e);
    },
    [onSafeKeyDown],
  );

  return { onCompositionStart, onCompositionEnd, onKeyDown };
}
