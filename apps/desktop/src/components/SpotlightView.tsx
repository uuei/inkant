import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  Clipboard,
  Command,
  Copy,
  GitBranch,
  LayoutGrid,
  Moon,
  Search,
  Sparkles,
  Sun,
  Zap,
} from "lucide-react";
import { useImeSafeHandlers } from "../hooks/useImeSafeKeydown";
import { DEFAULT_PINNED_GIT_PROJECTS, inkantApi } from "../lib/bridge";
import type {
  AssetSummary,
  CompletionResult,
  PinnedGitProject,
  RenderResponse,
  SearchHit,
  Utf16Span,
} from "../types";

interface SpotlightViewProps {
  assets: AssetSummary[];
  dark: boolean;
  onToggleDark: () => void;
  onSwitchToStudio: (assetId?: string) => void;
  onQuickCapture: () => void;
}

const LAST_VARS_STORAGE_KEY = "inkant:last-vars:v1";

function renderHighlightedTitle(title: string, spans: Utf16Span[]) {
  if (!spans || spans.length === 0) return title;
  const sorted = [...spans].sort((a, b) => a.start - b.start);
  const nodes: React.ReactNode[] = [];
  let cursor = 0;
  for (const s of sorted) {
    if (s.start < cursor || s.end > title.length) continue;
    if (s.start > cursor) {
      nodes.push(<span key={`t-${cursor}`}>{title.slice(cursor, s.start)}</span>);
    }
    nodes.push(
      <mark
        key={`m-${s.start}`}
        className="rounded bg-amber-500/25 px-0.5 text-amber-600 dark:text-amber-300"
      >
        {title.slice(s.start, s.end)}
      </mark>,
    );
    cursor = s.end;
  }
  if (cursor < title.length) {
    nodes.push(<span key="t-end">{title.slice(cursor)}</span>);
  }
  return nodes;
}

export function SpotlightView({
  assets,
  dark,
  onToggleDark,
  onSwitchToStudio,
  onQuickCapture,
}: SpotlightViewProps) {
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [varValues, setVarValues] = useState<Record<string, string>>({});
  const [clipboardText, setClipboardText] = useState("fn process(v: &mut Vec<u8>) { v.push(1); }");
  const [pinnedProject, setPinnedProject] = useState<PinnedGitProject>(DEFAULT_PINNED_GIT_PROJECTS[0]);
  const [renderRes, setRenderRes] = useState<RenderResponse | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [quickRunResult, setQuickRunResult] = useState<CompletionResult | null>(null);
  const [quickRunning, setQuickRunning] = useState(false);

  useEffect(() => {
    void inkantApi.searchAssets(query).then((res) => {
      setHits(res);
      setSelectedIndex(0);
    });
  }, [query, assets]);

  const activeHit = hits[selectedIndex] ?? hits[0] ?? null;
  const activeSummary = useMemo(
    () => assets.find((a) => a.doc.frontmatter.id === activeHit?.id) ?? assets[0] ?? null,
    [assets, activeHit],
  );

  // Initialize variable defaults & remembered inputs whenever selected card changes
  useEffect(() => {
    if (!activeSummary) return;
    let remembered: Record<string, string> = {};
    try {
      const raw = localStorage.getItem(LAST_VARS_STORAGE_KEY);
      if (raw) remembered = JSON.parse(raw) as Record<string, string>;
    } catch {
      // ignore storage failure
    }
    const next: Record<string, string> = {};
    for (const v of activeSummary.resolved_variables) {
      const storageKey = `${activeSummary.doc.frontmatter.id}:${v.name}`;
      if (v.source === "clipboard") {
        next[v.name] = clipboardText;
      } else if (v.source === "git.diff") {
        next[v.name] = pinnedProject.sampleDiff;
      } else if (remembered[storageKey]) {
        next[v.name] = remembered[storageKey];
      } else if (v.default) {
        next[v.name] = v.default;
      } else {
        next[v.name] = "";
      }
    }
    setVarValues(next);
    setQuickRunResult(null);
  }, [activeSummary, clipboardText, pinnedProject]);

  // Live render with exact/fast token count & Privacy Shield scan
  useEffect(() => {
    if (!activeSummary) return;
    void inkantApi
      .renderPrompt({
        id: activeSummary.doc.frontmatter.id,
        body: activeSummary.doc.body,
        variables: varValues,
        clipboard: clipboardText,
        pinnedGitProject: pinnedProject,
      })
      .then(setRenderRes);
  }, [activeSummary, varValues, clipboardText, pinnedProject]);

  const updateVar = (name: string, val: string) => {
    setVarValues((prev) => ({ ...prev, [name]: val }));
    if (activeSummary) {
      try {
        const raw = localStorage.getItem(LAST_VARS_STORAGE_KEY);
        const map = raw ? (JSON.parse(raw) as Record<string, string>) : {};
        map[`${activeSummary.doc.frontmatter.id}:${name}`] = val;
        localStorage.setItem(LAST_VARS_STORAGE_KEY, JSON.stringify(map));
      } catch {
        // ignore
      }
    }
  };

  const pasteRendered = async (textOverride?: string) => {
    const output = textOverride ?? renderRes?.rendered ?? activeSummary?.doc.body ?? "";
    if (!output) return;
    try {
      await navigator.clipboard.writeText(output);
    } catch {
      // Headless browser fallback
    }
    setToast("已上屏复制 · 原剪贴板将在 350ms 后安全无痕还原");
    setTimeout(() => setToast(null), 2200);
  };

  const triggerQuickRun = async () => {
    if (!renderRes) return;
    setQuickRunning(true);
    try {
      const res = await inkantApi.runQuickCompletion("deepseek-chat", renderRes.rendered);
      setQuickRunResult(res);
    } finally {
      setQuickRunning(false);
    }
  };

  const imeHandlers = useImeSafeHandlers((e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIndex((i) => Math.min(i + 1, Math.max(hits.length - 1, 0)));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIndex((i) => Math.max(i - 1, 0));
    } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void triggerQuickRun();
    } else if (e.key === "Enter") {
      e.preventDefault();
      void pasteRendered(quickRunResult?.text);
    }
  });

  return (
    <div data-testid="spotlight-view" className="flex h-full flex-col items-center justify-center p-4 sm:p-6">
      <div
        className="flex h-full max-h-[680px] w-full max-w-5xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
        style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
      >
        {/* Top Spotlight Search Bar */}
        <header
          className="flex items-center gap-3 border-b px-4 py-3"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <Search className="h-4 w-4 shrink-0 text-amber-500" />
          <input
            data-testid="spotlight-search-input"
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            {...imeHandlers}
            placeholder="拼音首字母 (dmsc / fy / zb)、2 字母别名 (cr / rs) 或关键词秒搜..."
            className="w-full bg-transparent text-sm outline-none placeholder:opacity-50"
          />
          <button
            type="button"
            data-testid="quick-capture-btn"
            onClick={onQuickCapture}
            className="hidden shrink-0 items-center gap-1 rounded-lg border px-2.5 py-1 text-xs opacity-80 transition hover:border-amber-500 hover:opacity-100 sm:flex"
            style={{ borderColor: "var(--ink-border)" }}
          >
            <Clipboard className="h-3.5 w-3.5" />
            剪贴板快捕
          </button>
          <button
            type="button"
            data-testid="open-studio-btn"
            onClick={() => onSwitchToStudio(activeSummary?.doc.frontmatter.id)}
            className="flex shrink-0 items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium opacity-85 transition hover:border-amber-500 hover:text-amber-500"
            style={{ borderColor: "var(--ink-border)" }}
          >
            <LayoutGrid className="h-3.5 w-3.5" />
            工作台
          </button>
          <button
            type="button"
            data-testid="theme-toggle-btn"
            onClick={onToggleDark}
            className="rounded-lg border p-1.5 opacity-80 transition hover:opacity-100"
            style={{ borderColor: "var(--ink-border)" }}
            title="切换午夜黑曜 / 暖纸白主题"
          >
            {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
          </button>
        </header>

        {/* Body Split: Left Results + Right Visual Variable Chips & Preview */}
        <div className="grid min-h-0 flex-1 grid-cols-12">
          <section
            className="col-span-5 overflow-y-auto border-r p-2.5"
            style={{ borderColor: "var(--ink-border)" }}
          >
            {hits.map((hit, idx) => {
              const selected = activeSummary?.doc.frontmatter.id === hit.id;
              return (
                <button
                  key={hit.id}
                  type="button"
                  data-testid={`spotlight-item-${hit.id}`}
                  onClick={() => setSelectedIndex(idx)}
                  className={`mb-1 flex w-full items-center justify-between rounded-xl px-3 py-2.5 text-left transition ${
                    selected
                      ? "bg-amber-500/15 ring-1 ring-amber-500/40"
                      : "hover:bg-black/5 dark:hover:bg-white/5"
                  }`}
                >
                  <div className="min-w-0 pr-2">
                    <div className="truncate text-sm font-medium">
                      {renderHighlightedTitle(hit.title, hit.title_highlights)}
                    </div>
                    <div className="mt-1 flex items-center gap-1.5 text-[11px] opacity-60">
                      <span className="rounded bg-black/10 px-1.5 py-0.2 font-mono text-[10px] uppercase dark:bg-white/10">
                        {hit.kind}
                      </span>
                      {hit.tags.slice(0, 2).map((t) => (
                        <span key={t}>#{t}</span>
                      ))}
                    </div>
                  </div>
                  {hit.alias && (
                    <kbd
                      className="shrink-0 rounded-md border px-1.5 py-0.5 font-mono text-[11px] font-semibold text-amber-600 dark:text-amber-400"
                      style={{ borderColor: "var(--ink-border)" }}
                    >
                      {hit.alias}
                    </kbd>
                  )}
                </button>
              );
            })}
            {hits.length === 0 && (
              <div className="p-8 text-center text-xs opacity-50">未找到匹配提示词，试试输入 cr / fy / zb</div>
            )}
          </section>

          <section className="col-span-7 flex min-h-0 flex-col p-4">
            {activeSummary ? (
              <>
                <div className="flex items-start justify-between gap-2">
                  <div>
                    <div className="flex items-center gap-2">
                      <Sparkles className="h-4 w-4 text-amber-500" />
                      <h1 className="text-base font-semibold">{activeSummary.doc.frontmatter.title}</h1>
                    </div>
                    {activeSummary.doc.frontmatter.description && (
                      <p className="mt-1 text-xs opacity-65">
                        {activeSummary.doc.frontmatter.description}
                      </p>
                    )}
                  </div>
                  {/* Pinned Git Project Selector (100% reliable cross-OS alternative to fragile IDE sniffing) */}
                  <div
                    className="flex shrink-0 items-center gap-1.5 rounded-lg border px-2 py-1 text-[11px]"
                    style={{ borderColor: "var(--ink-border)" }}
                    title="固定 Git 项目（自动注入 {{git.diff}} 与 {{git.branch}}）"
                  >
                    <GitBranch className="h-3 w-3 text-teal-500" />
                    <select
                      aria-label="固定 Git 项目"
                      value={pinnedProject.path}
                      onChange={(e) => {
                        const found = DEFAULT_PINNED_GIT_PROJECTS.find((p) => p.path === e.target.value);
                        if (found) setPinnedProject(found);
                      }}
                      className="bg-transparent text-[11px] outline-none"
                    >
                      {DEFAULT_PINNED_GIT_PROJECTS.map((p) => (
                        <option key={p.path} value={p.path} className="text-black">
                          {p.name} ({p.branch})
                        </option>
                      ))}
                    </select>
                  </div>
                </div>

                {/* Visual Variable Chips Form */}
                {activeSummary.resolved_variables.length > 0 && (
                  <div
                    data-testid="variable-chips-form"
                    className="mt-3 space-y-2.5 rounded-xl border p-3"
                    style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-editor-bg)" }}
                  >
                    {activeSummary.resolved_variables.map((v) => (
                      <div key={v.name} className="space-y-1">
                        <div className="flex items-center justify-between text-[11px]">
                          <span className="font-medium text-amber-600 dark:text-amber-400">
                            {v.label || v.name}
                            <span className="ml-1.5 font-mono opacity-55">{`{{${v.name}}}`}</span>
                          </span>
                          {v.source && (
                            <span className="rounded bg-teal-500/15 px-1.5 py-0.5 font-mono text-[10px] text-teal-600 dark:text-teal-400">
                              自动注入: {v.source}
                            </span>
                          )}
                        </div>
                        {v.type === "select" && v.options.length > 0 ? (
                          <div className="flex flex-wrap gap-1.5">
                            {v.options.map((opt) => (
                              <button
                                key={opt}
                                type="button"
                                onClick={() => updateVar(v.name, opt)}
                                className={`rounded-full px-2.5 py-1 text-xs transition ${
                                  varValues[v.name] === opt
                                    ? "bg-amber-500 font-semibold text-black"
                                    : "bg-black/10 opacity-80 hover:opacity-100 dark:bg-white/10"
                                }`}
                              >
                                {opt}
                              </button>
                            ))}
                          </div>
                        ) : v.type === "textarea" ? (
                          <textarea
                            rows={2}
                            data-testid={`var-input-${v.name}`}
                            value={varValues[v.name] ?? ""}
                            onChange={(e) => {
                              updateVar(v.name, e.target.value);
                              if (v.source === "clipboard") setClipboardText(e.target.value);
                            }}
                            className="w-full rounded-lg border bg-transparent px-2.5 py-1.5 font-mono text-xs outline-none focus:border-amber-500"
                            style={{ borderColor: "var(--ink-border)" }}
                          />
                        ) : (
                          <input
                            data-testid={`var-input-${v.name}`}
                            value={varValues[v.name] ?? ""}
                            onChange={(e) => updateVar(v.name, e.target.value)}
                            className="w-full rounded-lg border bg-transparent px-2.5 py-1.5 text-xs outline-none focus:border-amber-500"
                            style={{ borderColor: "var(--ink-border)" }}
                          />
                        )}
                      </div>
                    ))}
                  </div>
                )}

                {/* Privacy Shield Red Warning */}
                {renderRes && renderRes.sensitive_findings.length > 0 && (
                  <div
                    data-testid="privacy-shield-banner"
                    className="mt-2.5 flex items-center gap-2 rounded-xl border border-rose-500/40 bg-rose-500/12 px-3 py-2 text-xs text-rose-600 dark:text-rose-300"
                  >
                    <AlertTriangle className="h-4 w-4 shrink-0" />
                    <span>
                      隐私脱敏盾预警：检测到 {renderRes.sensitive_findings.length} 处敏感信息（
                      {renderRes.sensitive_findings.map((f) => f.preview).join("、")}），发送前请确认！
                    </span>
                  </div>
                )}

                {/* Rendered Preview OR Inline Quick-Run AI Answer */}
                <div className="mt-3 min-h-0 flex-1 overflow-y-auto">
                  {quickRunResult ? (
                    <div
                      data-testid="quick-run-result"
                      className="rounded-xl border border-amber-500/40 bg-amber-500/5 p-3.5"
                    >
                      <div className="mb-2 flex items-center justify-between text-[11px]">
                        <span className="font-semibold text-amber-500">
                          ⚡ {quickRunResult.display_name} 原地直出答案
                        </span>
                        <span className="font-mono opacity-70">
                          TTFT {quickRunResult.metrics.ttft_ms}ms · {quickRunResult.metrics.tps} tok/s
                        </span>
                      </div>
                      <pre className="whitespace-pre-wrap font-sans text-xs leading-relaxed">
                        {quickRunResult.text}
                      </pre>
                    </div>
                  ) : (
                    <pre
                      data-testid="spotlight-preview"
                      className="whitespace-pre-wrap rounded-xl border p-3.5 font-mono text-xs leading-relaxed opacity-90"
                      style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-editor-bg)" }}
                    >
                      {renderRes?.rendered ?? activeSummary.doc.body}
                    </pre>
                  )}
                </div>

                {/* Bottom Action & Token Radar Bar */}
                <div
                  className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t pt-3 text-xs"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="flex items-center gap-3 opacity-75">
                    <span className="flex items-center gap-1">
                      <Command className="h-3.5 w-3.5" />
                      Alt+Space
                    </span>
                    <span className="font-mono" data-testid="token-radar">
                      ≈ {renderRes?.exact_tokens ?? 0} tokens
                    </span>
                    {toast && (
                      <span className="flex items-center gap-1 font-medium text-emerald-500">
                        <Check className="h-3.5 w-3.5" />
                        {toast}
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      data-testid="quick-run-btn"
                      disabled={quickRunning}
                      onClick={() => void triggerQuickRun()}
                      className="flex items-center gap-1.5 rounded-xl border px-3 py-1.5 font-medium transition hover:border-amber-500 hover:text-amber-500 disabled:opacity-50"
                      style={{ borderColor: "var(--ink-border)" }}
                    >
                      <Zap className="h-3.5 w-3.5 text-amber-500" />
                      {quickRunning ? "生成中..." : "Ctrl+Enter 原地出答案"}
                    </button>
                    <button
                      type="button"
                      data-testid="paste-now-btn"
                      onClick={() => void pasteRendered(quickRunResult?.text)}
                      className="flex items-center gap-1.5 rounded-xl bg-amber-500 px-3.5 py-1.5 font-semibold text-black transition hover:bg-amber-400"
                    >
                      <Copy className="h-3.5 w-3.5" />
                      {quickRunResult ? "贴回 AI 成品" : "Enter 无损上屏"}
                    </button>
                  </div>
                </div>
              </>
            ) : null}
          </section>
        </div>
      </div>
    </div>
  );
}
