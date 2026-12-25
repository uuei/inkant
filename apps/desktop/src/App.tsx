import { Suspense, lazy, useCallback, useEffect, useState } from "react";
import { SpotlightView } from "./components/SpotlightView";
import { inkantApi } from "./lib/bridge";
import type { AssetSummary } from "./types";

const StudioView = lazy(() =>
  import("./components/StudioView").then((m) => ({ default: m.StudioView })),
);

export function App() {
  const initialMode =
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("mode") === "studio"
      ? "studio"
      : "spotlight";

  const [mode, setMode] = useState<"spotlight" | "studio">(initialMode);
  const [dark, setDark] = useState(true);
  const [assets, setAssets] = useState<AssetSummary[]>([]);
  const [studioTargetId, setStudioTargetId] = useState<string | undefined>(undefined);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
  }, [dark]);

  const reloadAssets = useCallback(async () => {
    const list = await inkantApi.listAssets();
    setAssets(list);
  }, []);

  useEffect(() => {
    void reloadAssets();
  }, [reloadAssets]);

  const handleQuickCapture = async () => {
    let clip = "请把以下内容提炼为 3 条可执行要点：\n\n{{ input }}";
    try {
      const read = await navigator.clipboard.readText();
      if (read.trim()) clip = read;
    } catch {
      // Headless / permission fallback
    }
    const id = `captured-${Date.now().toString(36)}`;
    await inkantApi.saveAsset({
      id,
      title: "剪贴板快捕提示词",
      alias: null,
      kind: "prompt",
      tags: ["快捕"],
      description: "通过全局快捷键从剪贴板一键捕获",
      variables: [],
      body: clip,
      snapshot_label: "剪贴板快捕",
    });
    await reloadAssets();
    setStudioTargetId(id);
    setMode("studio");
  };

  if (mode === "studio") {
    return (
      <Suspense
        fallback={
          <div className="flex h-full items-center justify-center text-xs opacity-60">
            正在加载 Inkant Studio...
          </div>
        }
      >
        <StudioView
          assets={assets}
          initialAssetId={studioTargetId}
          dark={dark}
          onToggleDark={() => setDark((d) => !d)}
          onBackToSpotlight={() => setMode("spotlight")}
          onReloadAssets={reloadAssets}
        />
      </Suspense>
    );
  }

  return (
    <SpotlightView
      assets={assets}
      dark={dark}
      onToggleDark={() => setDark((d) => !d)}
      onSwitchToStudio={(assetId) => {
        setStudioTargetId(assetId);
        setMode("studio");
      }}
      onQuickCapture={() => void handleQuickCapture()}
    />
  );
}
