import { useMemo, useState } from "react";
import {
  Check,
  ClipboardCopy,
  Download,
  FileCode2,
  Image as ImageIcon,
  Layers,
  X,
} from "lucide-react";
import { ModalShell } from "./ModalShell";
import { useTimedToast } from "../hooks/useTimedToast";
import type { PromptDoc } from "../types";
import {
  blobToBase64,
  estimateTokensFast,
  inkantApi,
  utf8ToBase64,
} from "../lib/bridge";
import { promptDocToPortableMarkdown } from "../lib/markdownPortable";

interface ShareCardModalProps {
  open: boolean;
  onClose: () => void;
  doc: PromptDoc;
}

type CardSkin = "obsidian" | "paper" | "terminal" | "tokyo-graphite" | "blueprint";

interface SkinTheme {
  label: string;
  dot: string;
  bg1: string;
  bg2: string;
  cardBg: string;
  headerBg: string;
  cardBorder: string;
  specular: string;
  dividerBorder: string;
  fg: string;
  muted: string;
  accent: string;
  chipBg: string;
  chipBorder: string;
  sealBg: string;
  sealFg: string;
  blueprintMarks?: boolean;
}

const SKINS: Record<CardSkin, SkinTheme> = {
  obsidian: {
    label: "黑曜墨影",
    dot: "#F59E0B",
    bg1: "#181C24",
    bg2: "#0B0D11",
    cardBg: "#10131A",
    headerBg: "#0D1016",
    cardBorder: "rgba(255,255,255,0.12)",
    specular: "rgba(255,255,255,0.08)",
    dividerBorder: "rgba(255,255,255,0.08)",
    fg: "#ECEFF4",
    muted: "#7C8598",
    accent: "#F59E0B",
    chipBg: "rgba(245,158,11,0.16)",
    chipBorder: "rgba(245,158,11,0.34)",
    sealBg: "rgba(245,158,11,0.14)",
    sealFg: "#FBBF24",
  },
  paper: {
    label: "暖宣朱墨",
    dot: "#B45309",
    bg1: "#E8DFD0",
    bg2: "#D9CEBA",
    cardBg: "#FAF7F1",
    headerBg: "#F3EDE2",
    cardBorder: "rgba(36,29,21,0.16)",
    specular: "rgba(255,255,255,0.85)",
    dividerBorder: "rgba(36,29,21,0.11)",
    fg: "#1F1B16",
    muted: "#6E6458",
    accent: "#B45309",
    chipBg: "rgba(180,83,9,0.11)",
    chipBorder: "rgba(180,83,9,0.28)",
    sealBg: "rgba(180,83,9,0.11)",
    sealFg: "#9A3412",
  },
  terminal: {
    label: "荧光终端",
    dot: "#34D399",
    bg1: "#0F1A15",
    bg2: "#060908",
    cardBg: "#0A0E0C",
    headerBg: "#080B09",
    cardBorder: "rgba(52,211,153,0.22)",
    specular: "rgba(52,211,153,0.12)",
    dividerBorder: "rgba(52,211,153,0.13)",
    fg: "#E4EAE6",
    muted: "#6E857A",
    accent: "#34D399",
    chipBg: "rgba(52,211,153,0.15)",
    chipBorder: "rgba(52,211,153,0.32)",
    sealBg: "rgba(52,211,153,0.13)",
    sealFg: "#34D399",
  },
  "tokyo-graphite": {
    label: "东京石墨",
    dot: "#F97316",
    bg1: "#262A33",
    bg2: "#171A21",
    cardBg: "#13161D",
    headerBg: "#101319",
    cardBorder: "rgba(255,255,255,0.11)",
    specular: "rgba(255,255,255,0.09)",
    dividerBorder: "rgba(255,255,255,0.08)",
    fg: "#E8EBF0",
    muted: "#8A93A2",
    accent: "#F97316",
    chipBg: "rgba(249,115,22,0.16)",
    chipBorder: "rgba(249,115,22,0.35)",
    sealBg: "rgba(249,115,22,0.15)",
    sealFg: "#FB923C",
  },
  blueprint: {
    label: "蓝图制图",
    dot: "#38BDF8",
    bg1: "#14263D",
    bg2: "#0B1626",
    cardBg: "#102035",
    headerBg: "#0D1A2C",
    cardBorder: "rgba(125,211,252,0.26)",
    specular: "rgba(186,230,253,0.14)",
    dividerBorder: "rgba(125,211,252,0.16)",
    fg: "#F0F7FF",
    muted: "#8FB3D6",
    accent: "#38BDF8",
    chipBg: "rgba(56,189,248,0.15)",
    chipBorder: "rgba(56,189,248,0.35)",
    sealBg: "rgba(56,189,248,0.14)",
    sealFg: "#7DD3FC",
    blueprintMarks: true,
  },
};

const SVG_SANS_FONT =
  "'Inter', 'Microsoft YaHei UI', 'PingFang SC', 'Noto Sans CJK SC', system-ui, sans-serif";
const SVG_MONO_FONT =
  "'JetBrains Mono', 'Cascadia Code', 'Fira Code', 'Microsoft YaHei UI', 'PingFang SC', 'Noto Sans CJK SC', ui-monospace, Consolas, monospace";

const TOKEN_SPLIT_RE = /(\{\{[^}\n]+\}\}|@include\([a-zA-Z0-9_\-/]+\))/g;
const CARD_WIDTH = 840;
const MAX_BODY_VISUAL_UNITS = 72;
const MAX_BODY_LINES = 18;
const MAX_TITLE_VISUAL_UNITS = 44;

function escapeXml(str: string): string {
  const sanitized = str.replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\uFFFE\uFFFF]/g, "");
  return sanitized
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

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

function visualWidthOf(text: string): number {
  let sum = 0;
  for (const ch of text) {
    sum += codePointVisualWidth(ch.codePointAt(0) ?? 0);
  }
  return sum;
}

/**
 * Token-aware soft wrapping: never splits `{{ var }}` or `@include(slug)` pills across lines
 * unless a single token alone exceeds `maxUnits` (#41 Med#6).
 */
function wrapLineTokenAware(line: string, maxUnits: number): string[] {
  if (line.length === 0) return [""];
  const segments = line.split(TOKEN_SPLIT_RE).filter((s) => s.length > 0);
  const wrapped: string[] = [];
  let current = "";
  let width = 0;

  for (const seg of segments) {
    const isAtomicPill = seg.startsWith("{{") || seg.startsWith("@include(");
    const segWidth = visualWidthOf(seg);

    if (isAtomicPill && segWidth <= maxUnits) {
      if (width + segWidth > maxUnits && current.length > 0) {
        wrapped.push(current);
        current = seg;
        width = segWidth;
      } else {
        current += seg;
        width += segWidth;
      }
      continue;
    }

    for (const ch of seg) {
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
  }
  if (current.length > 0 || wrapped.length === 0) {
    wrapped.push(current);
  }
  return wrapped;
}

function truncateByVisualWidth(text: string, maxUnits: number): string {
  if (visualWidthOf(text) <= maxUnits) return text;
  let out = "";
  let width = 0;
  for (const ch of text) {
    const w = codePointVisualWidth(ch.codePointAt(0) ?? 0);
    if (width + w > maxUnits - 1) {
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
    allWrapped.push(...wrapLineTokenAware(logicalLine, MAX_BODY_VISUAL_UNITS));
  }
  if (allWrapped.length > MAX_BODY_LINES) {
    const sliced = allWrapped.slice(0, MAX_BODY_LINES - 1);
    sliced.push(`…（共 ${allWrapped.length} 行，导入 Inkant 查看完整模板）`);
    return { lines: sliced, truncated: true };
  }
  return { lines: allWrapped, truncated: false };
}

/** Measures approximate pixel width of a 14px monospace span: ASCII half-width = 8.4px, CJK/fullwidth = 14.0px (#54 P1-6). */
function measureMonoPx14(text: string): number {
  let px = 0;
  for (const ch of text) {
    const w = codePointVisualWidth(ch.codePointAt(0) ?? 0);
    if (w === 2) px += 14.0;
    else if (w === 1) px += 8.4;
  }
  return px;
}

function buildLineSvgWithPills(
  line: string,
  xStart: number,
  yBaseline: number,
  theme: SkinTheme,
): string {
  if (line.length === 0) return "";
  const parts = line.split(TOKEN_SPLIT_RE).filter((p) => p.length > 0);
  const pills: string[] = [];
  let cursorPx = 0;

  const tspans = parts
    .map((part) => {
      const partPx = measureMonoPx14(part);
      const isPill = part.startsWith("{{") || part.startsWith("@include(");
      if (isPill) {
        const rx = xStart + cursorPx - 3;
        const rw = Math.max(18, partPx + 6);
        pills.push(
          `  <rect x="${rx.toFixed(1)}" y="${(yBaseline - 14.5).toFixed(1)}" width="${rw.toFixed(1)}" height="19" rx="4" fill="${theme.chipBg}" stroke="${theme.chipBorder}" stroke-width="0.9"/>`,
        );
        cursorPx += partPx;
        return `<tspan fill="${theme.accent}" font-weight="700">${escapeXml(part)}</tspan>`;
      }
      cursorPx += partPx;
      return `<tspan>${escapeXml(part)}</tspan>`;
    })
    .join("");

  return `${pills.join("\n")}${pills.length ? "\n" : ""}  <text x="${xStart}" y="${yBaseline}" xml:space="preserve" fill="${theme.fg}" font-size="14" font-family="${SVG_MONO_FONT}" opacity="0.95">${tspans}</text>`;
}

export function ShareCardModal({ open, onClose, doc }: ShareCardModalProps) {
  const [skin, setSkin] = useState<CardSkin>("obsidian");
  const [busy, setBusy] = useState(false);
  const [copiedMd, setCopiedMd] = useState(false);
  const { toast, showToast } = useTimedToast(2400);

  const tokens = useMemo(() => estimateTokensFast(doc.body), [doc.body]);
  const wrappedBody = useMemo(() => wrapBodyForCard(doc.body), [doc.body]);
  const previewTitle = useMemo(
    () => truncateByVisualWidth(doc.frontmatter.title, MAX_TITLE_VISUAL_UNITS),
    [doc.frontmatter.title],
  );

  const theme = SKINS[skin];
  const fileLabel = `${doc.frontmatter.id}.md`;

  const buildSvg = (): { svg: string; width: number; height: number } => {
    const width = CARD_WIDTH;
    const lineHeight = 25;
    const cardX = 44;
    const cardY = 40;
    const cardW = width - 88;
    const headerH = 38;
    const bodyStartY = cardY + headerH + 92;
    const bodyHeight = Math.max(1, wrappedBody.lines.length) * lineHeight;
    const footerTopY = bodyStartY + bodyHeight + 22;
    const cardH = footerTopY + 72 - cardY;
    const height = cardY + cardH + 40;

    const bodySvg = wrappedBody.lines
      .map((line, idx) =>
        buildLineSvgWithPills(line, 72, bodyStartY + idx * lineHeight, theme),
      )
      .filter(Boolean)
      .join("\n");

    const importUri = `inkant://import/${doc.frontmatter.id}`;
    const tagsText = doc.frontmatter.tags.map((t) => `#${t}`).join("  ");

    const blueprintMarksSvg = theme.blueprintMarks
      ? `
  <g stroke="${theme.accent}" stroke-opacity="0.55" stroke-width="1">
    <path d="M${cardX - 10} ${cardY}h6M${cardX - 7} ${cardY - 3}v6"/>
    <path d="M${cardX + cardW + 4} ${cardY}h6M${cardX + cardW + 7} ${cardY - 3}v6"/>
    <path d="M${cardX - 10} ${cardY + cardH}h6M${cardX - 7} ${cardY + cardH - 3}v6"/>
    <path d="M${cardX + cardW + 4} ${cardY + cardH}h6M${cardX + cardW + 7} ${cardY + cardH - 3}v6"/>
  </g>`
      : "";

    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${theme.bg1}"/>
      <stop offset="100%" stop-color="${theme.bg2}"/>
    </linearGradient>
    <clipPath id="cardClip">
      <rect x="${cardX}" y="${cardY}" width="${cardW}" height="${cardH}" rx="14"/>
    </clipPath>
  </defs>
  <rect width="${width}" height="${height}" rx="20" fill="url(#bg)"/>
  ${blueprintMarksSvg}
  <rect x="${cardX}" y="${cardY}" width="${cardW}" height="${cardH}" rx="14" fill="${theme.cardBg}" stroke="${theme.cardBorder}" stroke-width="1.2"/>
  <g clip-path="url(#cardClip)">
    <rect x="${cardX}" y="${cardY}" width="${cardW}" height="${headerH}" fill="${theme.headerBg}"/>
    <line x1="${cardX}" y1="${cardY + 1}" x2="${cardX + cardW}" y2="${cardY + 1}" stroke="${theme.specular}" stroke-width="1"/>
    <line x1="${cardX}" y1="${cardY + headerH}" x2="${cardX + cardW}" y2="${cardY + headerH}" stroke="${theme.dividerBorder}" stroke-width="1"/>
  </g>
  <circle cx="72" cy="${cardY + 19}" r="4.5" fill="none" stroke="${theme.muted}" stroke-width="1.2" opacity="0.65"/>
  <circle cx="88" cy="${cardY + 19}" r="4.5" fill="none" stroke="${theme.muted}" stroke-width="1.2" opacity="0.65"/>
  <circle cx="104" cy="${cardY + 19}" r="4.5" fill="none" stroke="${theme.muted}" stroke-width="1.2" opacity="0.65"/>
  <text x="${width / 2}" y="${cardY + 23}" text-anchor="middle" fill="${theme.muted}" font-size="11.5" font-family="${SVG_MONO_FONT}">${escapeXml(truncateByVisualWidth(fileLabel, 36))}</text>
  <text x="${width - 72}" y="${cardY + 23}" text-anchor="end" fill="${theme.accent}" font-size="11" font-family="${SVG_MONO_FONT}" font-weight="600">${tokens} TOK · ${escapeXml(doc.frontmatter.kind.toUpperCase())}</text>
  <text x="72" y="${cardY + headerH + 38}" fill="${theme.fg}" font-size="21" font-family="${SVG_SANS_FONT}" font-weight="700">${escapeXml(previewTitle)}</text>
  <text x="72" y="${cardY + headerH + 62}" fill="${theme.muted}" font-size="12.5" font-family="${SVG_MONO_FONT}">${escapeXml(truncateByVisualWidth(tagsText, 68))}</text>
${bodySvg}
  <line x1="72" y1="${footerTopY}" x2="${width - 72}" y2="${footerTopY}" stroke="${theme.dividerBorder}" stroke-width="1"/>
  <rect x="72" y="${footerTopY + 16}" width="32" height="32" rx="7" fill="${theme.sealBg}" stroke="${theme.chipBorder}"/>
  <text x="88" y="${footerTopY + 38}" text-anchor="middle" fill="${theme.sealFg}" font-size="16" font-family="${SVG_SANS_FONT}" font-weight="800">墨</text>
  <text x="114" y="${footerTopY + 30}" fill="${theme.accent}" font-size="13.5" font-family="${SVG_SANS_FONT}" font-weight="700">Inkant（墨咒）</text>
  <text x="114" y="${footerTopY + 46}" fill="${theme.muted}" font-size="11" font-family="${SVG_MONO_FONT}">Local-First Rust Prompt Hub</text>
  <rect x="${width - 318}" y="${footerTopY + 18}" width="246" height="28" rx="6" fill="${theme.sealBg}" stroke="${theme.chipBorder}"/>
  <text x="${width - 195}" y="${footerTopY + 36}" text-anchor="middle" fill="${theme.sealFg}" font-size="10.5" font-family="${SVG_MONO_FONT}" font-weight="600">${escapeXml(truncateByVisualWidth(importUri, 34))}</text>
</svg>`;
    return { svg, width, height };
  };

  /**
   * Uses data:image/svg+xml URI instead of blob: URL so WKWebView / WebKitGTK never
   * taints the Canvas when rasterizing to 2x PNG (#41 Med#6).
   */
  const renderSvgToPngBlob = (): Promise<Blob> => {
    const { svg, width, height } = buildSvg();
    return new Promise((resolve, reject) => {
      const dataUrl = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
      const img = new window.Image();
      img.onload = () => {
        try {
          const scale = 2;
          const canvas = document.createElement("canvas");
          canvas.width = width * scale;
          canvas.height = height * scale;
          const ctx = canvas.getContext("2d");
          if (!ctx) {
            reject(new Error("无法创建 Canvas 2D 上下文"));
            return;
          }
          ctx.scale(scale, scale);
          ctx.drawImage(img, 0, 0, width, height);
          canvas.toBlob((blob) => {
            if (blob) resolve(blob);
            else reject(new Error("PNG 编码失败"));
          }, "image/png");
        } catch (err) {
          reject(err);
        }
      };
      img.onerror = () => {
        reject(new Error("SVG 图像光栅化失败，请检查内容字符"));
      };
      img.src = dataUrl;
    });
  };

  const downloadSvg = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const { svg } = buildSvg();
      const saved = await inkantApi.saveBinaryFile(
        `inkant-${doc.frontmatter.id}.svg`,
        utf8ToBase64(svg),
        "image/svg+xml;charset=utf-8",
      );
      showToast(`已导出矢量 SVG：${saved}`, "ok");
    } catch (err) {
      showToast(`SVG 导出失败：${String(err)}`, "error", 3000);
    } finally {
      setBusy(false);
    }
  };

  const downloadPng = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const blob = await renderSvgToPngBlob();
      const base64 = await blobToBase64(blob);
      const saved = await inkantApi.saveBinaryFile(
        `inkant-${doc.frontmatter.id}@2x.png`,
        base64,
        "image/png",
      );
      showToast(`已导出 2x 高清 PNG：${saved}`, "ok");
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
        throw new Error("当前环境不支持图片剪贴板 API，请使用「导出 2x PNG」");
      }
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
      showToast("已复制 2x 高清 PNG 到剪贴板", "ok");
    } catch (err) {
      showToast(`复制 PNG 失败：${String(err)}`, "error", 3200);
    } finally {
      setBusy(false);
    }
  };

  const copyPortableMarkdown = async () => {
    try {
      const md = promptDocToPortableMarkdown(doc);
      await inkantApi.copyTextOnly(md);
      setCopiedMd(true);
      showToast("已复制便携 .md 卡片，可在生态中心「inkant-md」一键导入", "ok");
      window.setTimeout(() => setCopiedMd(false), 1600);
    } catch (err) {
      showToast(`复制便携 .md 失败：${String(err)}`, "error", 3000);
    }
  };

  const highlightPreview = (line: string) => {
    if (line.length === 0) return "\u00A0";
    const parts = line.split(TOKEN_SPLIT_RE);
    return parts.map((part, i) =>
      part.startsWith("{{") || part.startsWith("@include(") ? (
        <span
          key={i}
          className="rounded-[4px] border px-1 py-0.5 font-semibold"
          style={{
            backgroundColor: theme.chipBg,
            borderColor: theme.chipBorder,
            color: theme.accent,
          }}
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
      ariaLabel="工艺分享卡片"
      panelClassName="flex max-h-[90vh] w-full max-w-3xl flex-col overflow-hidden rounded-[12px]"
    >
      <div
        className="flex flex-wrap items-center justify-between gap-2 border-b px-4 py-3"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <div className="flex items-center gap-2">
          <Layers className="h-4 w-4" style={{ color: "var(--ink-accent-fg)" }} />
          <h2 className="text-sm font-semibold">工艺分享卡片 · Export</h2>
        </div>

        {/* 5 Compact Geek Skin Chips */}
        <div className="flex flex-wrap items-center gap-1.5">
          {(Object.keys(SKINS) as CardSkin[]).map((k) => {
            const active = skin === k;
            return (
              <button
                key={k}
                type="button"
                data-testid={`skin-${k}`}
                onClick={() => setSkin(k)}
                className="flex items-center gap-1.5 rounded-[6px] border px-2 py-1 text-[11px] font-medium transition"
                style={{
                  borderColor: active ? "var(--ink-accent)" : "var(--ink-border)",
                  backgroundColor: active ? "var(--ink-surface-3)" : "transparent",
                  color: active ? "var(--ink-fg)" : "var(--ink-fg-muted)",
                }}
              >
                <span
                  className="h-2 w-2 shrink-0 rounded-full"
                  style={{ backgroundColor: SKINS[k].dot }}
                />
                <span>{SKINS[k].label}</span>
              </button>
            );
          })}
          <button
            type="button"
            onClick={onClose}
            className="ink-btn ml-1 p-1"
            aria-label="关闭分享卡片"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-5">
        <div
          className="relative rounded-[12px] p-5 sm:p-6"
          style={{ background: `linear-gradient(135deg, ${theme.bg1}, ${theme.bg2})` }}
        >
          {theme.blueprintMarks && (
            <>
              <span
                aria-hidden="true"
                className="pointer-events-none absolute left-2.5 top-2.5 font-mono text-[10px] leading-none"
                style={{ color: theme.accent, opacity: 0.6 }}
              >
                +
              </span>
              <span
                aria-hidden="true"
                className="pointer-events-none absolute right-2.5 top-2.5 font-mono text-[10px] leading-none"
                style={{ color: theme.accent, opacity: 0.6 }}
              >
                +
              </span>
              <span
                aria-hidden="true"
                className="pointer-events-none absolute bottom-2.5 left-2.5 font-mono text-[10px] leading-none"
                style={{ color: theme.accent, opacity: 0.6 }}
              >
                +
              </span>
              <span
                aria-hidden="true"
                className="pointer-events-none absolute bottom-2.5 right-2.5 font-mono text-[10px] leading-none"
                style={{ color: theme.accent, opacity: 0.6 }}
              >
                +
              </span>
            </>
          )}
          <div
            className="relative overflow-hidden rounded-[10px] border shadow-xl"
            style={{
              backgroundColor: theme.cardBg,
              borderColor: theme.cardBorder,
              boxShadow: `inset 0 1px 0 ${theme.specular}, 0 18px 40px -12px rgba(0,0,0,0.45)`,
              color: theme.fg,
            }}
          >
            {/* 36px Window Title Bar */}
            <div
              className="flex h-9 items-center justify-between border-b px-4"
              style={{
                backgroundColor: theme.headerBg,
                borderColor: theme.dividerBorder,
              }}
            >
              <div className="flex gap-1.5">
                <span
                  className="h-2.5 w-2.5 rounded-full border"
                  style={{ borderColor: theme.muted, opacity: 0.65 }}
                />
                <span
                  className="h-2.5 w-2.5 rounded-full border"
                  style={{ borderColor: theme.muted, opacity: 0.65 }}
                />
                <span
                  className="h-2.5 w-2.5 rounded-full border"
                  style={{ borderColor: theme.muted, opacity: 0.65 }}
                />
              </div>
              <span className="truncate px-2 font-mono text-[11px]" style={{ color: theme.muted }}>
                {fileLabel}
              </span>
              <span
                className="ink-num shrink-0 font-mono text-[10.5px] font-semibold"
                style={{ color: theme.accent }}
              >
                {tokens} TOK · {doc.frontmatter.kind.toUpperCase()}
              </span>
            </div>

            <div className="p-5">
              <h3 className="break-words text-lg font-bold tracking-tight">{previewTitle}</h3>
              {doc.frontmatter.tags.length > 0 && (
                <div className="mt-1 flex flex-wrap gap-2 font-mono text-[11.5px]" style={{ color: theme.muted }}>
                  {doc.frontmatter.tags.map((t) => (
                    <span key={t}>#{t}</span>
                  ))}
                </div>
              )}

              <div className="mt-4 space-y-1.5 font-mono text-xs leading-[1.75]">
                {wrappedBody.lines.map((line, idx) => (
                  <div key={idx} className="min-h-[1.25em] whitespace-pre-wrap break-words">
                    {highlightPreview(line)}
                  </div>
                ))}
              </div>

              <div
                className="mt-5 flex flex-wrap items-center justify-between gap-3 border-t pt-3.5"
                style={{ borderColor: theme.dividerBorder }}
              >
                <div className="flex items-center gap-2.5">
                  <div
                    className="flex h-7 w-7 items-center justify-center rounded-[6px] border text-sm font-extrabold"
                    style={{
                      backgroundColor: theme.sealBg,
                      borderColor: theme.chipBorder,
                      color: theme.sealFg,
                    }}
                  >
                    墨
                  </div>
                  <div>
                    <div className="text-xs font-bold leading-tight" style={{ color: theme.accent }}>
                      Inkant（墨咒）
                    </div>
                    <div className="font-mono text-[10.5px]" style={{ color: theme.muted }}>
                      Local-First Rust Prompt Hub
                    </div>
                  </div>
                </div>
                <span
                  data-testid="share-protocol-badge"
                  className="rounded-[6px] border px-2.5 py-1 font-mono text-[10.5px] font-semibold"
                  style={{
                    backgroundColor: theme.sealBg,
                    borderColor: theme.chipBorder,
                    color: theme.sealFg,
                  }}
                >
                  inkant://import/{doc.frontmatter.id}
                </span>
              </div>
            </div>
          </div>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
          <span
            className="text-xs"
            style={{
              color: toast
                ? toast.tone === "error"
                  ? "var(--ink-danger-fg)"
                  : "var(--ink-ok-fg)"
                : "var(--ink-fg-muted)",
            }}
          >
            {toast?.text ?? "矢量 SVG 与 2x PNG 与上方预览 1:1 一致，支持便携 .md 跨设备分享"}
          </span>
          <div className="flex flex-wrap gap-1.5">
            <button
              type="button"
              data-testid="copy-portable-md-btn"
              onClick={() => void copyPortableMarkdown()}
              className="ink-btn px-2.5 py-1.5 text-xs font-medium"
            >
              {copiedMd ? <Check className="h-3.5 w-3.5 text-[var(--ink-ok-fg)]" /> : <FileCode2 className="h-3.5 w-3.5" />}
              复制便携 .md
            </button>
            <button
              type="button"
              data-testid="export-svg-btn"
              disabled={busy}
              onClick={() => void downloadSvg()}
              className="ink-btn px-2.5 py-1.5 text-xs font-medium"
            >
              <Download className="h-3.5 w-3.5" />
              导出 SVG
            </button>
            <button
              type="button"
              data-testid="copy-png-btn"
              disabled={busy}
              onClick={() => void copyPngToClipboard()}
              className="ink-btn px-2.5 py-1.5 text-xs font-medium"
            >
              <ClipboardCopy className="h-3.5 w-3.5" />
              复制 PNG
            </button>
            <button
              type="button"
              data-testid="export-png-btn"
              disabled={busy}
              onClick={() => void downloadPng()}
              className="ink-btn-primary px-3.5 py-1.5 text-xs"
            >
              <ImageIcon className="h-3.5 w-3.5" />
              导出 2x PNG
            </button>
          </div>
        </div>
      </div>
    </ModalShell>
  );
}
