import { Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { SpotlightView } from "./components/SpotlightView";
import { inkantApi, isTauriRuntime } from "./lib/bridge";
import type { AssetSummary } from "./types";

const StudioView = lazy(() =>
  import("./components/StudioView").then((m) => ({ default: m.StudioView })),
);

const THEME_STORAGE_KEY = "inkant:theme:v1";

function readInitialDark(): boolean {
  if (typeof window === "undefined") return true;
  try {
    const saved = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "light") return false;
    if (saved === "dark") return true;
  } catch {
    // ignore storage restrictions
  }
  return true;
}

/** Wraps raw clipboard snippets containing Jinja syntax so Spotlight rendering never fails (#41 Med#1). */
function sanitizeCapturedBody(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "请把以下内容提炼为 3 条可执行要点：\n\n{{ input }}";
  }
  const hasJinjaDelims = trimmed.includes("{{") || trimmed.includes("{%");
  const hasExplicitInput = /\{\{\s*input\s*\}\}/.test(trimmed);
  if (hasJinjaDelims && !hasExplicitInput) {
    return `请分析以下内容：\n\n{% raw %}\n${trimmed}\n{% endraw %}`;
  }
  return trimmed;
}

export function App() {
  const searchParams =
    typeof window !== "undefined" ? new URLSearchParams(window.location.search) : null;
  const initialMode = searchParams?.get("mode") === "studio" ? "studio" : "spotlight";
  const initialAssetId = searchParams?.get("assetId") ?? undefined;

  const [mode, setMode] = useState<"spotlight" | "studio">(initialMode);
  const [dark, setDark] = useState<boolean>(readInitialDark);
  const [assets, setAssets] = useState<AssetSummary[]>([]);
  const [studioTarget, setStudioTarget] = useState<{ id: string; nonce: number } | undefined>(
    initialAssetId ? { id: initialAssetId, nonce: 0 } : undefined,
  );
  const [hotkeyWarning, setHotkeyWarning] = useState<string | null>(null);
  const [quickCapturing, setQuickCapturing] = useState(false);
  const quickCaptureLockRef = useRef(false);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, dark ? "dark" : "light");
    } catch {
      // ignore storage restrictions
    }
  }, [dark]);

  // Keep theme in sync across Spotlight & Studio windows via storage events
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_STORAGE_KEY && (e.newValue === "dark" || e.newValue === "light")) {
        setDark(e.newValue === "dark");
      }
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, []);

  const reloadAssets = useCallback(async () => {
    try {
      const list = await inkantApi.listAssets();
      setAssets(list);
    } catch (err) {
      console.error("Failed to reload Inkant assets:", err);
    }
  }, []);

  useEffect(() => {
    void reloadAssets();
  }, [reloadAssets]);

  // Check global hotkey registration health on desktop startup (#41 High#1)
  useEffect(() => {
    if (!isTauriRuntime()) return;
    void inkantApi
      .getBootstrapInfo()
      .then((info) => {
        if (info.hotkey_registered === false) {
          setHotkeyWarning(
            info.hotkey_error ||
              `全局快捷键 ${info.default_hotkey} 已被其他软件占用，可通过系统托盘唤起窗口`,
          );
        } else {
          setHotkeyWarning(null);
        }
      })
      .catch(() => {
        // non-fatal bootstrap check
      });
  }, []);

  // Listen to backend Tauri events for cross-window vault sync & asset selection
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    void import("@tauri-apps/api/event")
      .then(async ({ listen }) => {
        const unVault = await listen("vault-updated", () => {
          void reloadAssets();
        });
        if (disposed) {
          unVault();
          return;
        }
        unlisteners.push(unVault);

        const unSelect = await listen<unknown>("select-asset", (event) => {
          const payload = event.payload;
          const nextId =
            typeof payload === "string"
              ? payload
              : typeof payload === "object" &&
                  payload !== null &&
                  "assetId" in payload &&
                  typeof (payload as { assetId?: unknown }).assetId === "string"
                ? (payload as { assetId: string }).assetId
                : undefined;
          if (nextId) {
            setStudioTarget((prev) => ({ id: nextId, nonce: (prev?.nonce ?? 0) + 1 }));
          }
        });
        if (disposed) {
          unSelect();
          return;
        }
        unlisteners.push(unSelect);
      })
      .catch(() => {
        // ignore if event bridge is unavailable
      });

    return () => {
      disposed = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [reloadAssets]);

  const handleOpenStudio = useCallback((assetId?: string) => {
    if (isTauriRuntime()) {
      void inkantApi.openStudioWindow(assetId);
      return;
    }
    if (assetId) {
      setStudioTarget((prev) => ({ id: assetId, nonce: (prev?.nonce ?? 0) + 1 }));
    }
    setMode("studio");
  }, []);

  const handleBackToSpotlight = useCallback(() => {
    if (isTauriRuntime()) {
      void inkantApi.closeStudioAndFocusSpotlight();
      return;
    }
    setMode("spotlight");
  }, []);

  const handleQuickCapture = useCallback(async (): Promise<{ ok: boolean; error?: string }> => {
    if (quickCaptureLockRef.current) return { ok: false };
    quickCaptureLockRef.current = true;
    setQuickCapturing(true);
    try {
      let clip = "";
      try {
        const read = await inkantApi.readClipboardText();
        if (read && read.trim()) clip = read;
      } catch {
        // Headless / permission fallback
      }
      const body = sanitizeCapturedBody(clip);
      const id = `captured-${Date.now().toString(36)}`;
      await inkantApi.saveAsset({
        id,
        title: "剪贴板快捕提示词",
        alias: null,
        kind: "prompt",
        tags: ["快捕"],
        description: "通过快捷按钮从剪贴板一键捕获",
        variables: body.includes("{{ input }}")
          ? [{ name: "input", label: "输入内容", type: "textarea", options: [], source: "clipboard" }]
          : [],
        body,
        snapshot_label: "剪贴板快捕",
      });
      await reloadAssets();
      handleOpenStudio(id);
      return { ok: true };
    } catch (err) {
      return { ok: false, error: String(err) };
    } finally {
      quickCaptureLockRef.current = false;
      setQuickCapturing(false);
    }
  }, [handleOpenStudio, reloadAssets]);

  if (mode === "studio") {
    return (
      <Suspense
        fallback={
          <div
            className="flex h-full items-center justify-center font-mono text-xs"
            style={{ color: "var(--ink-fg-muted)" }}
          >
            正在加载 Inkant Studio...
          </div>
        }
      >
        <StudioView
          assets={assets}
          initialAssetTarget={studioTarget}
          dark={dark}
          onToggleDark={() => setDark((d) => !d)}
          onBackToSpotlight={handleBackToSpotlight}
          onReloadAssets={reloadAssets}
        />
      </Suspense>
    );
  }

  return (
    <SpotlightView
      assets={assets}
      dark={dark}
      hotkeyWarning={hotkeyWarning}
      quickCapturing={quickCapturing}
      onToggleDark={() => setDark((d) => !d)}
      onSwitchToStudio={handleOpenStudio}
      onQuickCapture={handleQuickCapture}
      onReloadAssets={reloadAssets}
    />
  );
}
