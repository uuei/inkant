import { useMemo, useState } from "react";
import { Download, Image as ImageIcon, Sparkles, X } from "lucide-react";
import type { PromptDoc } from "../types";
import { estimateTokensFast } from "../lib/bridge";

interface ShareCardModalProps {
  open: boolean;
  onClose: () => void;
  doc: PromptDoc;
}

type CardSkin = "obsidian" | "paper" | "terminal";

const SKINS: Record<
  CardSkin,
  { label: string; bg1: string; bg2: string; cardBg: string; fg: string; muted: string; accent: string; chipBg: string }
> = {
  obsidian: {
    label: "午夜毛玻璃",
    bg1: "#0f172a",
    bg2: "#1e1b4b",
    cardBg: "#11141d",
    fg: "#f1f5f9",
    muted: "#94a3b8",
    accent: "#f59e0b",
    chipBg: "rgba(245,158,11,0.22)",
  },
  paper: {
    label: "暖宣纸墨",
    bg1: "#e7dfd1",
    bg2: "#d6cab7",
    cardBg: "#fffdf8",
    fg: "#1c1917",
    muted: "#78716c",
    accent: "#b45309",
    chipBg: "rgba(180,83,9,0.14)",
  },
  terminal: {
    label: "极简终端",
    bg1: "#052e16",
    bg2: "#09090b",
    cardBg: "#0a0d0f",
    fg: "#e4e4e7",
    muted: "#71717a",
    accent: "#34d399",
    chipBg: "rgba(52,211,153,0.18)",
  },
};

function escapeXml(str: string): string {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function buildDeterministicQrCells(seed: string): Array<[number, number]> {
  const cells: Array<[number, number]> = [];
  let h = 2166136261;
  for (let i = 0; i < seed.length; i++) {
    h ^= seed.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const size = 9;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const corner =
        (x < 3 && y < 3) || (x >= size - 3 && y < 3) || (x < 3 && y >= size - 3);
      if (corner) {
        const border = x === 0 || y === 0 || x === 2 || y === 2 || x === size - 1 || y === size - 1 || x === size - 3 || y === size - 3;
        if (border || (x === 1 && y === 1) || (x === size - 2 && y === 1) || (x === 1 && y === size - 2)) {
          cells.push([x, y]);
        }
      } else {
        const bit = ((h ^ (x * 31 + y * 17)) >>> ((x + y) % 16)) & 1;
        if (bit === 1) cells.push([x, y]);
      }
    }
  }
  return cells;
}

export function ShareCardModal({ open, onClose, doc }: ShareCardModalProps) {
  const [skin, setSkin] = useState<CardSkin>("obsidian");
  const [exportMsg, setExportMsg] = useState<string | null>(null);

  const tokens = useMemo(() => estimateTokensFast(doc.body), [doc.body]);
  const qrCells = useMemo(() => buildDeterministicQrCells(doc.frontmatter.id), [doc.frontmatter.id]);

  if (!open) return null;

  const theme = SKINS[skin];
  const previewLines = doc.body.split("\n").slice(0, 12);

  const buildSvgString = (): string => {
    const width = 840;
    const height = Math.max(460, 260 + previewLines.length * 24);
    const bodySvg = previewLines
      .map(
        (line, idx) =>
          `<text x="72" y="${195 + idx * 24}" fill="${theme.fg}" font-size="14" font-family="ui-monospace, Consolas, monospace" opacity="0.92">${escapeXml(line.slice(0, 74))}</text>`,
      )
      .join("\n");
    const qrSvg = qrCells
      .map(
        ([x, y]) =>
          `<rect x="${width - 118 + x * 5}" y="${height - 102 + y * 5}" width="4.2" height="4.2" rx="1" fill="${theme.fg}" opacity="0.85" />`,
      )
      .join("");

    return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${theme.bg1}"/>
      <stop offset="100%" stop-color="${theme.bg2}"/>
    </linearGradient>
  </defs>
  <rect width="${width}" height="${height}" rx="28" fill="url(#bg)"/>
  <rect x="44" y="42" width="${width - 88}" height="${height - 84}" rx="20" fill="${theme.cardBg}" stroke="${theme.muted}" stroke-opacity="0.24"/>
  <circle cx="76" cy="76" r="6" fill="#ef4444" opacity="0.8"/>
  <circle cx="96" cy="76" r="6" fill="#f59e0b" opacity="0.8"/>
  <circle cx="116" cy="76" r="6" fill="#10b981" opacity="0.8"/>
  <text x="${width - 72}" y="80" text-anchor="end" fill="${theme.accent}" font-size="12" font-family="system-ui, sans-serif" font-weight="600">≈ ${tokens} tokens · ${escapeXml(doc.frontmatter.kind.toUpperCase())}</text>
  <text x="72" y="132" fill="${theme.fg}" font-size="24" font-family="system-ui, PingFang SC, sans-serif" font-weight="700">${escapeXml(doc.frontmatter.title)}</text>
  <text x="72" y="158" fill="${theme.muted}" font-size="13" font-family="system-ui, sans-serif">${escapeXml(doc.frontmatter.tags.map((t) => `#${t}`).join("  "))}</text>
  ${bodySvg}
  <text x="72" y="${height - 76}" fill="${theme.accent}" font-size="14" font-family="system-ui, sans-serif" font-weight="700">Inkant（墨咒）</text>
  <text x="72" y="${height - 56}" fill="${theme.muted}" font-size="11.5" font-family="ui-monospace, monospace">inkant://import/${escapeXml(doc.frontmatter.id)} · Built in Rust</text>
  ${qrSvg}
</svg>`;
  };

  const downloadSvg = () => {
    const svg = buildSvgString();
    const blob = new Blob([svg], { type: "image/svg+xml;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `inkant-${doc.frontmatter.id}.svg`;
    a.click();
    URL.revokeObjectURL(url);
    setExportMsg("已导出矢量 SVG 分享卡片");
    setTimeout(() => setExportMsg(null), 2000);
  };

  const downloadPng = () => {
    const svg = buildSvgString();
    const img = new window.Image();
    const svgBlob = new Blob([svg], { type: "image/svg+xml;charset=utf-8" });
    const url = URL.createObjectURL(svgBlob);
    img.onload = () => {
      const canvas = document.createElement("canvas");
      canvas.width = img.width * 2;
      canvas.height = img.height * 2;
      const ctx = canvas.getContext("2d");
      if (ctx) {
        ctx.scale(2, 2);
        ctx.drawImage(img, 0, 0);
        const pngUrl = canvas.toDataURL("image/png");
        const a = document.createElement("a");
        a.href = pngUrl;
        a.download = `inkant-${doc.frontmatter.id}@2x.png`;
        a.click();
      }
      URL.revokeObjectURL(url);
      setExportMsg("已导出 2x 高清 PNG 卡片");
      setTimeout(() => setExportMsg(null), 2000);
    };
    img.src = url;
  };

  const highlightPreview = (line: string) => {
    const parts = line.split(/(\{\{[^}]+\}\}|@include\([^)]+\))/g);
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
    <div
      data-testid="share-card-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-6 backdrop-blur-sm"
    >
      <div
        className="w-full max-w-3xl overflow-hidden rounded-2xl border shadow-2xl"
        style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
      >
        <div
          className="flex items-center justify-between border-b px-5 py-3.5"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <div className="flex items-center gap-2">
            <Sparkles className="h-4 w-4 text-amber-500" />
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
                    ? "border-amber-500 bg-amber-500/15 font-medium text-amber-500"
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

        <div className="p-6">
          <div
            className="rounded-2xl p-7 shadow-inner"
            style={{ background: `linear-gradient(135deg, ${theme.bg1}, ${theme.bg2})` }}
          >
            <div
              className="rounded-2xl border p-6 shadow-xl"
              style={{
                backgroundColor: theme.cardBg,
                borderColor: "rgba(255,255,255,0.12)",
                color: theme.fg,
              }}
            >
              <div className="flex items-center justify-between">
                <div className="flex gap-1.5">
                  <span className="h-2.5 w-2.5 rounded-full bg-rose-500/80" />
                  <span className="h-2.5 w-2.5 rounded-full bg-amber-500/80" />
                  <span className="h-2.5 w-2.5 rounded-full bg-emerald-500/80" />
                </div>
                <span className="font-mono text-xs font-medium" style={{ color: theme.accent }}>
                  ≈ {tokens} tokens · {doc.frontmatter.kind.toUpperCase()}
                </span>
              </div>

              <h3 className="mt-4 text-xl font-bold">{doc.frontmatter.title}</h3>
              <div className="mt-1 flex flex-wrap gap-2 text-xs" style={{ color: theme.muted }}>
                {doc.frontmatter.tags.map((t) => (
                  <span key={t}>#{t}</span>
                ))}
              </div>

              <div className="mt-4 space-y-1 font-mono text-xs leading-relaxed opacity-95">
                {previewLines.map((line, idx) => (
                  <div key={idx} className="min-h-[1.2em] break-words">
                    {highlightPreview(line)}
                  </div>
                ))}
              </div>

              <div className="mt-6 flex items-end justify-between border-t border-white/10 pt-4">
                <div>
                  <div className="text-sm font-bold" style={{ color: theme.accent }}>
                    Inkant（墨咒）
                  </div>
                  <div className="font-mono text-[11px]" style={{ color: theme.muted }}>
                    inkant://import/{doc.frontmatter.id} · Local-First Rust Prompt Hub
                  </div>
                </div>
                <svg width="46" height="46" viewBox="0 0 46 46" aria-label="Import QR">
                  {qrCells.map(([x, y], i) => (
                    <rect
                      key={i}
                      x={x * 5}
                      y={y * 5}
                      width="4.2"
                      height="4.2"
                      rx="1"
                      fill={theme.fg}
                      opacity="0.85"
                    />
                  ))}
                </svg>
              </div>
            </div>
          </div>

          <div className="mt-4 flex items-center justify-between">
            <span className="text-xs text-emerald-500">{exportMsg ?? "适合小红书 / X / V2EX / 即刻高清晒图"}</span>
            <div className="flex gap-2">
              <button
                type="button"
                data-testid="export-svg-btn"
                onClick={downloadSvg}
                className="flex items-center gap-1.5 rounded-xl border px-3.5 py-2 text-xs font-medium transition hover:border-amber-500"
                style={{ borderColor: "var(--ink-border)" }}
              >
                <Download className="h-3.5 w-3.5" />
                导出矢量 SVG
              </button>
              <button
                type="button"
                data-testid="export-png-btn"
                onClick={downloadPng}
                className="flex items-center gap-1.5 rounded-xl bg-amber-500 px-4 py-2 text-xs font-semibold text-black transition hover:bg-amber-400"
              >
                <ImageIcon className="h-3.5 w-3.5" />
                导出 2x 高清 PNG
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
