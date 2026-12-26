import { useState } from "react";
import { Check, Copy } from "lucide-react";
import { BENCHMARK_COST_MODELS } from "../lib/bridge";
import { modKeyLabel } from "../lib/markdownPortable";
import type { CursorPosition } from "./PromptCodeEditor";

interface TelemetryHudBarProps {
  filePath: string | null;
  cursor: CursorPosition;
  lintScore: number | null;
  lintGrade: string | null;
  lintCount: number;
  sensitiveCount: number;
  tokens: number;
  onOpenLint: () => void;
  onOpenShortcuts: () => void;
  onCopyPath?: () => void;
}

export function TelemetryHudBar({
  filePath,
  cursor,
  lintScore,
  lintGrade,
  lintCount,
  sensitiveCount,
  tokens,
  onOpenLint,
  onOpenShortcuts,
  onCopyPath,
}: TelemetryHudBarProps) {
  const [costModelIdx, setCostModelIdx] = useState(0);
  const [copiedPath, setCopiedPath] = useState(false);

  const model = BENCHMARK_COST_MODELS[costModelIdx % BENCHMARK_COST_MODELS.length];
  const estCostUsd = (tokens / 1e6) * model.inputUsdPerMillion;
  const mod = modKeyLabel();

  const handleCopyPath = async () => {
    if (!filePath) return;
    try {
      await navigator.clipboard?.writeText(filePath);
      setCopiedPath(true);
      onCopyPath?.();
      window.setTimeout(() => setCopiedPath(false), 1200);
    } catch {
      // ignore clipboard restrictions
    }
  };

  const lintHealthy = lintScore !== null && lintScore >= 85 && lintCount === 0;
  const lintWarning = lintScore !== null && (lintScore < 85 || lintCount > 0);

  return (
    <footer
      data-testid="telemetry-hud-bar"
      className="flex h-7 shrink-0 items-center justify-between gap-2 border-t px-3 font-mono text-[11px] select-none"
      style={{
        backgroundColor: "var(--ink-surface-0)",
        borderColor: "var(--ink-border)",
        color: "var(--ink-fg-muted)",
      }}
    >
      {/* Left: File path + Encoding + Cursor Ln/Col */}
      <div className="flex min-w-0 items-center gap-2.5">
        <button
          type="button"
          onClick={() => void handleCopyPath()}
          disabled={!filePath}
          title={filePath ? `点击复制路径：vault/${filePath}` : "未选择文件"}
          className="flex min-w-0 items-center gap-1.5 transition hover:text-[var(--ink-fg)] disabled:cursor-default"
        >
          <span className={`ink-led ${filePath ? "ink-led-ok" : "ink-led-muted"}`} />
          <span className="max-w-[160px] truncate sm:max-w-[260px]">
            {filePath ? `vault/${filePath}` : "no file"}
          </span>
          {copiedPath ? (
            <Check className="h-3 w-3 shrink-0 text-[var(--ink-ok-fg)]" />
          ) : (
            filePath && <Copy className="h-2.5 w-2.5 shrink-0 opacity-50" />
          )}
        </button>

        <span className="hidden h-3 w-px sm:inline-block" style={{ backgroundColor: "var(--ink-border)" }} />
        <span className="hidden shrink-0 sm:inline">UTF-8 · LF</span>

        <span className="h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />
        <span data-testid="hud-cursor-pos" className="ink-num shrink-0">
          Ln {cursor.line}, Col {cursor.col}
        </span>
      </div>

      {/* Right: Lint Score + Privacy Shield + Tokens/Cost + Shortcut Keycap */}
      <div className="flex shrink-0 items-center gap-2.5">
        <button
          type="button"
          data-testid="hud-lint-badge"
          onClick={onOpenLint}
          title="打开实时体检 Linter 面板"
          className="flex items-center gap-1.5 transition hover:text-[var(--ink-fg)]"
        >
          <span
            className={`ink-led ${
              lintHealthy ? "ink-led-ok" : lintWarning ? "ink-led-accent" : "ink-led-muted"
            }`}
          />
          <span
            className="ink-num font-medium"
            style={{
              color: lintHealthy
                ? "var(--ink-ok-fg)"
                : lintWarning
                  ? "var(--ink-accent-fg)"
                  : "var(--ink-fg-muted)",
            }}
          >
            {lintScore !== null
              ? `Lint ${lintScore} · ${lintGrade ?? ""}`
              : "Lint --"}
          </span>
        </button>

        <span className="h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />

        <button
          type="button"
          data-testid="hud-shield-badge"
          onClick={onOpenLint}
          title={sensitiveCount > 0 ? "检测到敏感信息，点击查看脱敏建议" : "本地隐私脱敏盾正常"}
          className="flex items-center gap-1.5 transition hover:text-[var(--ink-fg)]"
        >
          <span className={`ink-led ${sensitiveCount > 0 ? "ink-led-danger" : "ink-led-ok"}`} />
          <span
            className="ink-num"
            style={{ color: sensitiveCount > 0 ? "var(--ink-danger-fg)" : "var(--ink-ok-fg)" }}
          >
            {sensitiveCount > 0 ? `${sensitiveCount} 敏感预警` : "Shield Clean"}
          </span>
        </button>

        <span className="h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />

        <button
          type="button"
          data-testid="hud-cost-btn"
          onClick={() => setCostModelIdx((i) => (i + 1) % BENCHMARK_COST_MODELS.length)}
          title="点击循环切换基准估算模型 (DeepSeek / Claude / GPT / Gemini / Ollama)"
          className="ink-num flex items-center gap-1 transition hover:text-[var(--ink-fg)]"
        >
          <span style={{ color: "var(--ink-fg-secondary)" }}>{tokens} tok</span>
          <span className="hidden md:inline">
            · ~${estCostUsd < 0.00001 && estCostUsd > 0 ? "<0.00001" : estCostUsd.toFixed(5)}
          </span>
          <span className="hidden lg:inline" style={{ color: "var(--ink-fg-faint)" }}>
            ({model.shortName})
          </span>
        </button>

        <span className="h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />

        <button
          type="button"
          data-testid="hud-shortcuts-btn"
          onClick={onOpenShortcuts}
          title="查看快捷键图鉴"
          className="flex items-center transition hover:opacity-100"
          aria-label="快捷键图鉴"
        >
          <kbd className="ink-kbd">{mod === "⌘" ? "⌘/" : "Ctrl+/"}</kbd>
        </button>
      </div>
    </footer>
  );
}
