import { useMemo, useState } from "react";
import { ClipboardCopy, Download, Image as ImageIcon, Sparkles, X } from "lucide-react";
import { ModalShell } from "./ModalShell";
import { useTimedToast } from "../hooks/useTimedToast";
import type { PromptDoc } from "../types";
import { estimateTokensFast } from "../lib/bridge";

interface ShareCardModalProps {
  open: boolean;
  onClose: () => void;
  doc: PromptDoc;
}

type CardSkin = "obsidian" | "paper" | "terminal";

interface SkinTheme {
  label: string;
  bg1: string;
  bg2: string;
  cardBg: string;
  cardBorder: string;
  dividerBorder: string;
  fg: string;
  muted: string;
  accent: string;
  chipBg: string;
  sealBg: string;
  sealFg: string;
}

const SKINS: Record<CardSkin, SkinTheme> = {
  obsidian: {
    label: "午夜毛玻璃",
    bg1: "#0f172a",
    bg2: "#1e1b4b",
    cardBg: "#11141d",
    cardBorder: "rgba(255,255,255,0.14)",
    dividerBorder: "rgba(255,255,255,0.10)",
    fg: "#f1f5f9",
    muted: "#94a3b8",
    accent: "#f59e0b",
    chipBg: "rgba(245,158,11,0.22)",
    sealBg: "rgba(245,158,11,0.18)",
    sealFg: "#fbbf24",
  },
  paper: {
    label: "暖宣纸墨",
    bg1: "#e7dfd1",
    bg2: "#d6cab7",
    cardBg: "#fffdf8",
    cardBorder: "rgba(28,25,23,0.18)",
    dividerBorder: "rgba(28,25,23,0.12)",
    fg: "#1c1917",
    muted: "#6b635a",
    accent: "#b45309",
    chipBg: "rgba(180,83,9,0.14)",
    sealBg: "rgba(180,83,9,0.12)",
    sealFg: "#92400e",
  },
  terminal: {
    label: "极简终端",
    bg1: "#052e16",
    bg2: "#09090b",
    cardBg: "#0a0d0f",
    cardBorder: "rgba(52,211,153,0.22)",
    dividerBorder: "rgba(52,211,153,0.14)",
    fg: "#e4e4e7",
    muted: "#8a8a93",
    accent: "#34d399",
    chipBg: "rgba(52,211,153,0.18)",
    sealBg: "rgba(52,211,153,0.16)",
    sealFg: "#34d399",
  },
};

const SVG_SANS_FONT =
  "'Inter', 'Microsoft YaHei UI', 'PingFang SC', 'Noto Sans CJK SC', system-ui, sans-serif";
const SVG_MONO_FONT =
  "'JetBrains Mono', 'Cascadia Code', 'Fira Code', 'Microsoft YaHei UI', 'PingFang SC', 'Noto Sans CJK SC', ui-monospace, Consolas, monospace";

const TOKEN_SPLIT_RE = /(\{\{[^}\n]+\}\}|@include\([a-zA-Z0-9_\-/]+\))/g;
const CARD_WIDTH = 840;
const MAX_BODY_VISUAL_UNITS = 74;
const MAX_BODY_LINES = 18;
const MAX_TITLE_VISUAL_UNITS = 44;

/** Strips XML 1.0 illegal control characters and escapes all XML special entities including apostrophe. */
function escapeXml(str: string): string {
  const sanitized = str.replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\uFFFE\uFFFF]/g, "");
  return sanitized
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

/** Visual column width for a single Unicode code point: CJK/Fullwidth/Emoji = 2, combining = 0, ASCII = 1. */
function codePointVisualWidth(cp: number): number {
  if (
    (cp >= 0x0300 && cp <= 0x036f) ||
    (cp >= 0xfe00 && cp <= 0xfe0f) ||
    cp === 0x200d
  ) {
    return 0;
  }
  if (
    cp >= 0x1100 &&
    (cp <= 0x115f ||
      cp === 0x2329 ||
      cp === 0x232a ||
      (cp >= 0x2e80 && cp <= 0x3247 && cp !== 0x303f) ||
      (cp >= 0x3250 && cp <= 0x4dbf) ||
      (cp >= 0x4e00 && cp <= 0xa4c6) ||
      (cp >= 0xa960 && cp <= 0xa97c) ||
      (cp >= 0xac00 && cp <= 0xd7a3) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xfe10 && cp <= 0xfe19) ||
      (cp >= 0xfe30 && cp <= 0xfe6b) ||
      (cp >= 0xff01 && cp <= 0xff60) ||
      (cp >= 0xffe0 && cp <= 0xffe6) ||
      cp >= 0x1f300)
  ) {
    return 2;
  }
  return 1;
}

/** Wraps a single logical line by visual column width using Unicode code points (never splits Emoji surrogate pairs). */
function wrapLineByVisualWidth(line: string, maxUnits: number): string[] {
  if (line.length === 0) return [""];
  const wrapped: string[] = [];
  let current = "";
  let width = 0;

  for (const ch of line) {
    const w = codePointVisualWidth(ch.codePointAt(0) ?? 0);
    if (width + w > maxUnits && current.length > 0) {
      wrapped.push(current);
      current = ch;
      width = w;
    } else {
      current += ch;
      width += w;
    }
  }
  if (current.length > 0 || wrapped.length === 0) {
    wrapped.push(current);
  }
  return wrapped;
}

function truncateByVisualWidth(text: string, maxUnits: number): string {
  let out = "";
  let width = 0;
  for (const ch of text) {
    const w = codePointVisualWidth(ch.codePointAt(0) ?? 0);
    if (width + w > maxUnits - 2) {
      return `${out}…`;
    }
    out += ch;
    width += w;
  }
  return out;
}

function wrapBodyForCard(body: string): { lines: string[]; truncated: boolean } {
  const allWrapped: string[] = [];
  for (const logicalLine of body.replace(/\r\n/g, "\n").split("\n")) {
    allWrapped.push(...wrapLineByVisualWidth(logicalLine, MAX_BODY_VISUAL_UNITS));
  }
  if (allWrapped.length > MAX_BODY_LINES) {
    const sliced = allWrapped.slice(0, MAX_BODY_LINES - 1);
    sliced.push(`…（共 ${allWrapped.length} 行，导入 Inkant 查看完整模板）`);
    return { lines: sliced, truncated: true };
  }
  return { lines: allWrapped, truncated: false };
}

function buildHighlightedTspans(line: string, theme: SkinTheme): string {
  if (line.length === 0) return " ";
  const parts = line.split(TOKEN_SPLIT_RE);
  return parts
    .filter((part) => part.length > 0)
    .map((part) => {
      if (part.startsWith("{{") || part.startsWith("@include(")) {
        return `<tspan fill="${theme.accent}" font-weight="700">${escapeXml(part)}</tspan>`;
      }
      return `<tspan>${escapeXml(part)}</tspan>`;
    })
    .join("");
}

export function ShareCardModal({ open, onClose, doc }: ShareCardModalProps) {
  const [skin, setSkin] = useState<CardSkin>("obsidian");
  const [busy, setBusy] = useState(false);
  const { toast, showToast } = useTimedToast(2400);

  const tokens = useMemo(() => estimateTokensFast(doc.body), [doc.body]);
  const wrappedBody = useMemo(() => wrapBodyForCard(doc.body), [doc.body]);
  const previewTitle = useMemo(
    () => truncateByVisualWidth(doc.frontmatter.title, MAX_TITLE_VISUAL_UNITS),
    [doc.frontmatter.title],
  );

  const theme = SKINS[skin];

  const buildSvg = (): { svg: string; width: number; height: number } => {
    const width = CARD_WIDTH;
    const lineHeight = 23;
    const bodyStartY = 198;
    const bodyHeight = Math.max(1, wrappedBody.lines.length) * lineHeight;
    const footerTopY = bodyStartY + bodyHeight + 24;
    const height = Math.max(460, footerTopY + 114);

    const bodySvg = wrappedBody.lines
      .map((line, idx) => {
        const y = bodyStartY + idx * lineHeight;
        return `  <text x="72" y="${y}" xml:space="preserve" fill="${theme.fg}" font-size="14" font-family="${SVG_MONO_FONT}" opacity="0.94">${buildHighlightedTspans(line, theme)}</text>`;
      })
      .join("\n");

    const importUri = `inkant://import/${doc.frontmatter.id}`;
    const tagsText = doc.frontmatter.tags.map((t) => `#${t}`).join("  ");

    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${theme.bg1}"/>
      <stop offset="100%" stop-color="${theme.bg2}"/>
    </linearGradient>
  </defs>
  <rect width="${width}" height="${height}" rx="28" fill="url(#bg)"/>
  <rect x="44" y="42" width="${width - 88}" height="${height - 84}" rx="20" fill="${theme.cardBg}" stroke="${theme.cardBorder}" stroke-width="1.2"/>
  <circle cx="76" cy="76" r="6" fill="#ef4444" opacity="0.85"/>
  <circle cx="96" cy="76" r="6" fill="#f59e0b" opacity="0.85"/>
  <circle cx="116" cy="76" r="6" fill="#10b981" opacity="0.85"/>
  <text x="${width - 72}" y="80" text-anchor="end" fill="${theme.accent}" font-size="12" font-family="${SVG_MONO_FONT}" font-weight="600">≈ ${tokens} tokens · ${escapeXml(doc.frontmatter.kind.toUpperCase())}</text>
  <text x="72" y="132" fill="${theme.fg}" font-size="22" font-family="${SVG_SANS_FONT}" font-weight="700">${escapeXml(previewTitle)}</text>
  <text x="72" y="158" fill="${theme.muted}" font-size="13" font-family="${SVG_SANS_FONT}">${escapeXml(truncateByVisualWidth(tagsText, 68))}</text>
${bodySvg}
  <line x1="72" y1="${footerTopY}" x2="${width - 72}" y2="${footerTopY}" stroke="${theme.dividerBorder}" stroke-width="1"/>
  <rect x="72" y="${footerTopY + 18}" width="36" height="36" rx="10" fill="${theme.sealBg}" stroke="${theme.accent}" stroke-opacity="0.45"/>
  <text x="90" y="${footerTopY + 42}" text-anchor="middle" fill="${theme.sealFg}" font-size="18" font-family="${SVG_SANS_FONT}" font-weight="800">墨</text>
  <text x="120" y="${footerTopY + 34}" fill="${theme.accent}" font-size="14" font-family="${SVG_SANS_FONT}" font-weight="700">Inkant（墨咒）</text>
  <text x="120" y="${footerTopY + 52}" fill="${theme.muted}" font-size="11.5" font-family="${SVG_MONO_FONT}">Local-First Rust Prompt Hub</text>
  <rect x="${width - 332}" y="${footerTopY + 21}" width="260" height="30" rx="15" fill="${theme.sealBg}" stroke="${theme.accent}" stroke-opacity="0.35"/>
  <text x="${width - 202}" y="${footerTopY + 40}" text-anchor="middle" fill="${theme.sealFg}" font-size="11" font-family="${SVG_MONO_FONT}" font-weight="600">${escapeXml(truncateByVisualWidth(importUri, 34))}</text>
</svg>`;
    return { svg, width, height };
  };

  const renderSvgToPngBlob = (): Promise<Blob> => {
    const { svg, width, height } = buildSvg();
    return new Promise((resolve, reject) => {
      const svgBlob = new Blob([svg], { type: "image/svg+xml;charset=utf-8" });
      const url = URL.createObjectURL(svgBlob);
      const img = new window.Image();

      img.onload = () => {
        try {
          const scale = 2;
          const canvas = document.createElement("canvas");
          canvas.width = width * scale;
          canvas.height = height * scale;
          const ctx = canvas.getContext("2d");
          if (!ctx) {
            URL.revokeObjectURL(url);
            reject(new Error("无法创建 Canvas 2D 上下文"));
            return;
          }
          ctx.scale(scale, scale);
          ctx.drawImage(img, 0, 0, width, height);
          URL.revokeObjectURL(url);
          canvas.toBlob((blob) => {
            if (blob) resolve(blob);
            else reject(new Error("PNG 编码失败"));
          }, "image/png");
        } catch (err) {
          URL.revokeObjectURL(url);
          reject(err);
        }
      };

      img.onerror = () => {
        URL.revokeObjectURL(url);
        reject(new Error("SVG 图像光栅化失败，请检查内容字符"));
      };

      img.src = url;
    });
  };

  const downloadSvg = () => {
    const { svg } = buildSvg();
    const blob = new Blob([svg], { type: "image/svg+xml;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `inkant-${doc.frontmatter.id}.svg`;
    a.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    showToast("已导出矢量 SVG 分享卡片", "ok");
  };

  const downloadPng = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const blob = await renderSvgToPngBlob();
      const pngUrl = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = pngUrl;
      a.download = `inkant-${doc.frontmatter.id}@2x.png`;
      a.click();
      window.setTimeout(() => URL.revokeObjectURL(pngUrl), 1000);
      showToast("已导出 2x 高清 PNG 卡片", "ok");
    } catch (err) {
      showToast(`PNG 导出失败：${String(err)}`, "error", 3000);
    } finally {
      setBusy(false);
    }
  };

  const copyPngToClipboard = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const blob = await renderSvgToPngBlob();
      if (typeof ClipboardItem === "undefined" || !navigator.clipboard?.write) {
        throw new Error("当前环境不支持图片剪贴板 API，请使用「导出 2x 高清 PNG」");
      }
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
      showToast("已复制 2x 高清 PNG 到剪贴板，可直接 Ctrl+V 粘贴", "ok");
    } catch (err) {
      showToast(`复制 PNG 失败：${String(err)}`, "error", 3200);
    } finally {
      setBusy(false);
    }
  };

  const highlightPreview = (line: string) => {
    if (line.length === 0) return "\u00A0";
    const parts = line.split(TOKEN_SPLIT_RE);
    return parts.map((part, i) =>
      part.startsWith("{{") || part.startsWith("@include(") ? (
        <span
          key={i}
          className="rounded px-1 py-0.5 font-semibold"
          style={{ backgroundColor: theme.chipBg, color: theme.accent }}
        >
          {part}
        </span>
      ) : (
        <span key={i}>{part}</span>
      ),
    );
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      testId="share-card-modal"
      ariaLabel="提示词分享卡片"
      panelClassName="flex max-h-[90vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
    >
      <div
        className="flex items-center justify-between border-b px-5 py-3.5"
        style={{ borderColor: "var(--ink-border)" }}
      >
        <div className="flex items-center gap-2">
          <Sparkles className="h-4 w-4 text-amber-700 dark:text-amber-400" />
          <h2 className="text-sm font-semibold">Ray.so 级提示词分享卡片</h2>
        </div>
        <div className="flex items-center gap-2">
          {(Object.keys(SKINS) as CardSkin[]).map((k) => (
            <button
              key={k}
              type="button"
              data-testid={`skin-${k}`}
              onClick={() => setSkin(k)}
              className={`rounded-lg border px-2.5 py-1 text-xs transition ${
                skin === k
                  ? "border-amber-500 bg-amber-500/15 font-medium text-amber-700 dark:text-amber-400"
                  : "opacity-75 hover:opacity-100"
              }`}
              style={skin !== k ? { borderColor: "var(--ink-border)" } : undefined}
            >
              {SKINS[k].label}
            </button>
          ))}
          <button
            type="button"
            onClick={onClose}
            className="ml-2 rounded-lg p-1 opacity-70 hover:opacity-100"
            aria-label="关闭分享卡片"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-6">
        <div
          className="rounded-2xl p-6 shadow-inner sm:p-7"
          style={{ background: `linear-gradient(135deg, ${theme.bg1}, ${theme.bg2})` }}
        >
          <div
            className="rounded-2xl border p-6 shadow-xl"
            style={{
              backgroundColor: theme.cardBg,
              borderColor: theme.cardBorder,
              color: theme.fg,
            }}
          >
            <div className="flex items-center justify-between">
              <div className="flex gap-1.5">
                <span className="h-2.5 w-2.5 rounded-full bg-rose-500/85" />
                <span className="h-2.5 w-2.5 rounded-full bg-amber-500/85" />
                <span className="h-2.5 w-2.5 rounded-full bg-emerald-500/85" />
              </div>
              <span className="font-mono text-xs font-medium" style={{ color: theme.accent }}>
                ≈ {tokens} tokens · {doc.frontmatter.kind.toUpperCase()}
              </span>
            </div>

            <h3 className="mt-4 break-words text-xl font-bold">{previewTitle}</h3>
            <div className="mt-1 flex flex-wrap gap-2 text-xs" style={{ color: theme.muted }}>
              {doc.frontmatter.tags.map((t) => (
                <span key={t}>#{t}</span>
              ))}
            </div>

            <div className="mt-4 space-y-1 font-mono text-xs leading-relaxed opacity-95">
              {wrappedBody.lines.map((line, idx) => (
                <div key={idx} className="min-h-[1.2em] whitespace-pre-wrap break-words">
                  {highlightPreview(line)}
                </div>
              ))}
            </div>

            <div
              className="mt-6 flex flex-wrap items-center justify-between gap-3 border-t pt-4"
              style={{ borderColor: theme.dividerBorder }}
            >
              <div className="flex items-center gap-2.5">
                <div
                  className="flex h-8 w-8 items-center justify-center rounded-lg border text-sm font-extrabold"
                  style={{
                    backgroundColor: theme.sealBg,
                    borderColor: theme.cardBorder,
                    color: theme.sealFg,
                  }}
                >
                  墨
                </div>
                <div>
                  <div className="text-sm font-bold leading-tight" style={{ color: theme.accent }}>
                    Inkant（墨咒）
                  </div>
                  <div className="font-mono text-[11px]" style={{ color: theme.muted }}>
                    Local-First Rust Prompt Hub
                  </div>
                </div>
              </div>
              <span
                data-testid="share-protocol-badge"
                className="rounded-full border px-3 py-1 font-mono text-[11px] font-semibold"
                style={{
                  backgroundColor: theme.sealBg,
                  borderColor: theme.cardBorder,
                  color: theme.sealFg,
                }}
              >
                inkant://import/{doc.frontmatter.id}
              </span>
            </div>
          </div>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
          <span
            className={`text-xs ${
              toast?.tone === "error"
                ? "text-rose-600 dark:text-rose-400"
                : "text-emerald-700 dark:text-emerald-400"
            }`}
          >
            {toast?.text ?? "适合小红书 / 微信 / 飞书 / X / 即刻高清晒图"}
          </span>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              data-testid="export-svg-btn"
              onClick={downloadSvg}
              className="flex items-center gap-1.5 rounded-xl border px-3 py-2 text-xs font-medium transition hover:border-amber-500"
              style={{ borderColor: "var(--ink-border)" }}
            >
              <Download className="h-3.5 w-3.5" />
              导出矢量 SVG
            </button>
            <button
              type="button"
              data-testid="copy-png-btn"
              disabled={busy}
              onClick={() => void copyPngToClipboard()}
              className="flex items-center gap-1.5 rounded-xl border px-3 py-2 text-xs font-medium transition hover:border-amber-500 hover:text-amber-700 disabled:opacity-50 dark:hover:text-amber-400"
              style={{ borderColor: "var(--ink-border)" }}
            >
              <ClipboardCopy className="h-3.5 w-3.5" />
              一键复制高清 PNG
            </button>
            <button
              type="button"
              data-testid="export-png-btn"
              disabled={busy}
              onClick={() => void downloadPng()}
              className="flex items-center gap-1.5 rounded-xl bg-amber-500 px-4 py-2 text-xs font-semibold text-black transition hover:bg-amber-400 disabled:opacity-50"
            >
              <ImageIcon className="h-3.5 w-3.5" />
              导出 2x 高清 PNG
            </button>
          </div>
        </div>
      </div>
    </ModalShell>
  );
}
