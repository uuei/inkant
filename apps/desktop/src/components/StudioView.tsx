import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  BookOpen,
  Code2,
  Cpu,
  History,
  Layers,
  Moon,
  Plug,
  Plus,
  Save,
  Search,
  Share2,
  ShieldAlert,
  Sparkles,
  Sun,
  Terminal,
  Trash2,
  Wand2,
} from "lucide-react";
import { AiLabDrawer } from "./AiLabDrawer";
import { AgentHubModal } from "./AgentHubModal";
import { OnboardingPlayground } from "./OnboardingPlayground";
import { PromptCodeEditor, type PromptCodeEditorHandle } from "./PromptCodeEditor";
import { ShareCardModal } from "./ShareCardModal";
import { TimeMachineModal } from "./TimeMachineModal";
import { useTimedToast } from "../hooks/useTimedToast";
import { estimateTokensFast, inkantApi, scanSensitiveLocal } from "../lib/bridge";
import type { AssetKind, AssetSummary } from "../types";

interface StudioViewProps {
  assets: AssetSummary[];
  initialAssetTarget?: { id: string; nonce: number };
  dark: boolean;
  onToggleDark: () => void;
  onBackToSpotlight: () => void;
  onReloadAssets: () => Promise<void>;
}

interface DraftBaseline {
  title: string;
  alias: string;
  tags: string;
  body: string;
}

export function StudioView({
  assets,
  initialAssetTarget,
  dark,
  onToggleDark,
  onBackToSpotlight,
  onReloadAssets,
}: StudioViewProps) {
  const [kindFilter, setKindFilter] = useState<"all" | AssetKind | "playground">("all");
  const [devMode, setDevMode] = useState(false);
  const [rawSourceMode, setRawSourceMode] = useState(false);
  const [search, setSearch] = useState("");
  const [selectedId, setSelectedId] = useState<string>(
    initialAssetTarget?.id ?? assets[0]?.doc.frontmatter.id ?? "code-review",
  );

  const [titleDraft, setTitleDraft] = useState("");
  const [aliasDraft, setAliasDraft] = useState("");
  const [tagsDraft, setTagsDraft] = useState("");
  const [bodyDraft, setBodyDraft] = useState("");
  const [savedBaseline, setSavedBaseline] = useState<DraftBaseline>({
    title: "",
    alias: "",
    tags: "",
    body: "",
  });
  const [saving, setSaving] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);

  const [aiLabOpen, setAiLabOpen] = useState(false);
  const [timeMachineOpen, setTimeMachineOpen] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const [agentHubOpen, setAgentHubOpen] = useState(false);

  const { toast: saveToast, showToast } = useTimedToast(2400);
  const editorRef = useRef<PromptCodeEditorHandle | null>(null);

  // Follow external select-asset events from Spotlight / Tauri (including repeated same-ID selection via nonce)
  useEffect(() => {
    if (initialAssetTarget?.id) {
      setSelectedId(initialAssetTarget.id);
      setKindFilter((prev) => (prev === "playground" ? "all" : prev));
    }
  }, [initialAssetTarget]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return assets.filter((a) => {
      const fm = a.doc.frontmatter;
      if (kindFilter !== "all" && kindFilter !== "playground" && fm.kind !== kindFilter) {
        return false;
      }
      if (!q) return true;
      return (
        fm.title.toLowerCase().includes(q) ||
        (fm.alias ?? "").toLowerCase().includes(q) ||
        fm.tags.some((t) => t.toLowerCase().includes(q)) ||
        a.doc.body.toLowerCase().includes(q)
      );
    });
  }, [assets, kindFilter, search]);

  const active = useMemo(
    () => assets.find((a) => a.doc.frontmatter.id === selectedId) ?? filtered[0] ?? assets[0] ?? null,
    [assets, filtered, selectedId],
  );

  const activeId = active?.doc.frontmatter.id ?? null;
  const activeRef = useRef(active);
  activeRef.current = active;
  const activeIdRef = useRef(activeId);
  activeIdRef.current = activeId;

  // Reset editor drafts ONLY when switching to a different card ID,
  // so reloading assets after import/pack install NEVER clobbers unsaved edits.
  useEffect(() => {
    const current = activeRef.current;
    setConfirmDeleteId(null);
    if (!current) {
      setTitleDraft("");
      setAliasDraft("");
      setTagsDraft("");
      setBodyDraft("");
      setSavedBaseline({ title: "", alias: "", tags: "", body: "" });
      return;
    }
    const nextBaseline: DraftBaseline = {
      title: current.doc.frontmatter.title,
      alias: current.doc.frontmatter.alias ?? "",
      tags: current.doc.frontmatter.tags.join(", "),
      body: current.doc.body,
    };
    setTitleDraft(nextBaseline.title);
    setAliasDraft(nextBaseline.alias);
    setTagsDraft(nextBaseline.tags);
    setBodyDraft(nextBaseline.body);
    setSavedBaseline(nextBaseline);
  }, [activeId]);

  const isDirty = useMemo(() => {
    if (!active) return false;
    return (
      titleDraft !== savedBaseline.title ||
      aliasDraft !== savedBaseline.alias ||
      tagsDraft !== savedBaseline.tags ||
      bodyDraft !== savedBaseline.body
    );
  }, [active, titleDraft, aliasDraft, tagsDraft, bodyDraft, savedBaseline]);

  const tokens = useMemo(() => estimateTokensFast(bodyDraft), [bodyDraft]);
  const findings = useMemo(() => scanSensitiveLocal(bodyDraft), [bodyDraft]);

  // Pre-substitute declared variable defaults for Arena / Few-Shot testing
  const renderedForLab = useMemo(() => {
    if (!active) return bodyDraft;
    const defaults = new Map<string, string>();
    for (const v of active.resolved_variables) {
      if (v.default) defaults.set(v.name, v.default);
    }
    if (defaults.size === 0) return bodyDraft;
    return bodyDraft.replace(/\{\{\s*([^}\n|]+?)\s*(?:\|[^}\n]+)?\}\}/g, (full, name: string) => {
      const val = defaults.get(name.trim());
      return val !== undefined ? val : full;
    });
  }, [active, bodyDraft]);

  const handleSave = useCallback(
    async (bodyOverride?: string, snapshotLabel?: string, expectedAssetId?: string) => {
      const current = activeRef.current;
      if (!current) return;
      const targetId = current.doc.frontmatter.id;
      if (expectedAssetId && expectedAssetId !== targetId) {
        // Card switched before async callback fired — refuse cross-card overwrite
        return;
      }

      const nextTitle = titleDraft.trim() || current.doc.frontmatter.title;
      const nextAlias = aliasDraft.trim() || null;
      const nextTags = tagsDraft
        .split(/[,，]/)
        .map((s) => s.trim())
        .filter(Boolean);
      const nextBody = bodyOverride ?? bodyDraft;

      setSaving(true);
      try {
        await inkantApi.saveAsset({
          id: targetId,
          title: nextTitle,
          alias: nextAlias,
          kind: current.doc.frontmatter.kind,
          tags: nextTags,
          description: current.doc.frontmatter.description,
          variables: current.doc.frontmatter.variables,
          body: nextBody,
          snapshot_label: snapshotLabel ?? null,
        });

        if (activeIdRef.current === targetId) {
          if (bodyOverride !== undefined) setBodyDraft(bodyOverride);
          setSavedBaseline({
            title: nextTitle,
            alias: nextAlias ?? "",
            tags: nextTags.join(", "),
            body: nextBody,
          });
        }
        await onReloadAssets();
        showToast("已原子写入本地 Markdown 并留存时光机快照", "ok");
      } catch (err) {
        showToast(`保存失败：${String(err)}`, "error", 3200);
      } finally {
        setSaving(false);
      }
    },
    [titleDraft, aliasDraft, tagsDraft, bodyDraft, onReloadAssets, showToast],
  );

  // Global Ctrl+S / Cmd+S shortcut inside Studio
  useEffect(() => {
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (
        (e.ctrlKey || e.metaKey) &&
        e.key.toLowerCase() === "s" &&
        !e.isComposing &&
        e.keyCode !== 229
      ) {
        if (timeMachineOpen || shareOpen || agentHubOpen || kindFilter === "playground") return;
        e.preventDefault();
        void handleSave();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [handleSave, timeMachineOpen, shareOpen, agentHubOpen, kindFilter]);

  const handleCreateNew = async () => {
    const id = `prompt-${Date.now().toString(36)}`;
    try {
      await inkantApi.saveAsset({
        id,
        title: "新建提示词卡片",
        alias: null,
        kind:
          kindFilter === "skill" || kindFilter === "rule" || kindFilter === "persona"
            ? kindFilter
            : "prompt",
        tags: ["新建"],
        description: "点击右侧「AI 炼丹」把大白话一键升级为专业模板",
        variables: [
          { name: "input", label: "输入内容", type: "textarea", options: [], source: "clipboard" },
        ],
        body: "请帮我完成以下任务：\n\n{{ input }}",
        snapshot_label: "创建卡片",
      });
      await onReloadAssets();
      setSelectedId(id);
      if (kindFilter === "playground") setKindFilter("all");
      showToast("已新建卡片并自动聚焦", "ok");
    } catch (err) {
      showToast(`新建卡片失败：${String(err)}`, "error", 3200);
    }
  };

  const handleDeleteActive = async () => {
    if (!active || deleting) return;
    const targetId = active.doc.frontmatter.id;
    const targetTitle = active.doc.frontmatter.title;
    setDeleting(true);
    try {
      await inkantApi.deleteAsset(targetId);
      setConfirmDeleteId(null);
      const nextFallback = assets.find((a) => a.doc.frontmatter.id !== targetId);
      if (nextFallback) {
        setSelectedId(nextFallback.doc.frontmatter.id);
      }
      await onReloadAssets();
      showToast(`已删除卡片「${targetTitle}」`, "ok");
    } catch (err) {
      showToast(`删除失败：${String(err)}`, "error", 3200);
    } finally {
      setDeleting(false);
    }
  };

  const insertChip = (snippet: string) => {
    if (!rawSourceMode && editorRef.current) {
      editorRef.current.insertAtCursor(snippet);
      return;
    }
    setBodyDraft(
      (prev) => `${prev}${prev.endsWith("\n") || prev.length === 0 ? "" : "\n"}${snippet}`,
    );
  };

  const rawMarkdownPreview = active
    ? `---\nid: ${active.doc.frontmatter.id}\ntitle: ${titleDraft}\nalias: ${aliasDraft || "null"}\nkind: ${active.doc.frontmatter.kind}\ntags: [${tagsDraft}]\n---\n\n${bodyDraft}`
    : "";

  return (
    <div data-testid="studio-view" className="relative flex h-full w-full overflow-hidden">
      {/* Left Navigation Rail (L1 clean by default + L3 Developer/Agent switch) */}
      <aside
        className="flex w-52 shrink-0 flex-col border-r p-3 lg:w-56"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface)" }}
      >
        <div className="mb-4 flex items-center justify-between px-1.5">
          <div className="flex items-center gap-2">
            <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-amber-500 font-bold text-black">
              墨
            </div>
            <div>
              <div className="text-sm font-bold leading-tight">Inkant</div>
              <div className="text-[10px] opacity-60">Local-First · Rust</div>
            </div>
          </div>
          <button
            type="button"
            onClick={onToggleDark}
            className="rounded-lg border p-1.5 opacity-75 hover:opacity-100"
            style={{ borderColor: "var(--ink-border)" }}
            aria-label="切换主题"
          >
            {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
          </button>
        </div>

        <button
          type="button"
          data-testid="back-to-spotlight-btn"
          onClick={onBackToSpotlight}
          className="mb-3 flex items-center justify-between rounded-xl border px-3 py-2 text-xs font-medium transition hover:border-amber-500 hover:text-amber-700 dark:hover:text-amber-400"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <span className="flex items-center gap-1.5">
            <Search className="h-3.5 w-3.5 text-amber-700 dark:text-amber-400" />
            瞬发悬浮窗
          </span>
          <kbd className="font-mono text-[10px] opacity-65">Alt+Space</kbd>
        </button>

        <nav className="space-y-1 text-xs">
          {[
            { id: "all", label: "全部卡片", icon: Layers, count: assets.length },
            {
              id: "prompt",
              label: "提示词 Prompts",
              icon: Sparkles,
              count: assets.filter((a) => a.doc.frontmatter.kind === "prompt").length,
            },
            {
              id: "persona",
              label: "专家角色 Personas",
              icon: BookOpen,
              count: assets.filter((a) => a.doc.frontmatter.kind === "persona").length,
            },
            {
              id: "skill",
              label: "技能包 SKILL.md",
              icon: Cpu,
              count: assets.filter((a) => a.doc.frontmatter.kind === "skill").length,
            },
            {
              id: "rule",
              label: "规范 Rules",
              icon: Terminal,
              count: assets.filter((a) => a.doc.frontmatter.kind === "rule").length,
            },
          ].map((nav) => {
            const Icon = nav.icon;
            const current = kindFilter === nav.id;
            return (
              <button
                key={nav.id}
                type="button"
                data-testid={`nav-${nav.id}`}
                onClick={() => setKindFilter(nav.id as typeof kindFilter)}
                className={`flex w-full items-center justify-between rounded-xl px-2.5 py-2 transition ${
                  current
                    ? "bg-amber-500/15 font-semibold text-amber-700 dark:text-amber-400"
                    : "opacity-80 hover:bg-black/5 hover:opacity-100 dark:hover:bg-white/5"
                }`}
              >
                <span className="flex items-center gap-2">
                  <Icon className="h-3.5 w-3.5" />
                  {nav.label}
                </span>
                <span className="font-mono text-[10px] opacity-65">{nav.count}</span>
              </button>
            );
          })}
        </nav>

        <div className="my-3 border-t" style={{ borderColor: "var(--ink-border)" }} />

        <button
          type="button"
          data-testid="nav-playground"
          onClick={() => setKindFilter("playground")}
          className={`mb-1 flex items-center gap-2 rounded-xl px-2.5 py-2 text-xs transition ${
            kindFilter === "playground"
              ? "bg-amber-500/15 font-semibold text-amber-700 dark:text-amber-400"
              : "opacity-80 hover:bg-black/5 dark:hover:bg-white/5"
          }`}
        >
          <Wand2 className="h-3.5 w-3.5 text-amber-700 dark:text-amber-400" />
          10 秒试射靶场
        </button>

        <button
          type="button"
          data-testid="open-agent-hub-btn"
          onClick={() => setAgentHubOpen(true)}
          className="flex items-center gap-2 rounded-xl px-2.5 py-2 text-xs opacity-80 transition hover:bg-black/5 hover:text-amber-700 dark:hover:bg-white/5 dark:hover:text-amber-400"
        >
          <Plug className="h-3.5 w-3.5 text-teal-600 dark:text-teal-400" />
          连接 AI 助手 & 市场
        </button>

        <div className="mt-auto pt-3">
          <label
            className="flex cursor-pointer items-center justify-between rounded-xl border px-2.5 py-2 text-[11px]"
            style={{ borderColor: "var(--ink-border)" }}
          >
            <span className="opacity-80">开发者 / 源码视图</span>
            <input
              type="checkbox"
              data-testid="dev-mode-toggle"
              checked={devMode}
              onChange={(e) => {
                setDevMode(e.target.checked);
                if (!e.target.checked) setRawSourceMode(false);
              }}
              className="accent-amber-500"
            />
          </label>
        </div>
      </aside>

      {/* Main Content Area */}
      {kindFilter === "playground" ? (
        <main className="flex flex-1 overflow-y-auto p-6">
          <OnboardingPlayground onComplete={() => setKindFilter("all")} />
        </main>
      ) : (
        <div className="flex min-w-0 flex-1">
          {/* Middle Column: Card List */}
          <section
            className={`flex shrink-0 flex-col border-r transition-all ${
              aiLabOpen ? "w-52 xl:w-56" : "w-56 lg:w-64"
            }`}
            style={{ borderColor: "var(--ink-border)" }}
          >
            <div
              className="flex items-center gap-2 border-b p-3"
              style={{ borderColor: "var(--ink-border)" }}
            >
              <div
                className="flex flex-1 items-center gap-2 rounded-xl border px-2.5 py-1.5"
                style={{ borderColor: "var(--ink-border)" }}
              >
                <Search className="h-3.5 w-3.5 shrink-0 opacity-55" />
                <input
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="筛选卡片..."
                  className="min-w-0 w-full bg-transparent text-xs outline-none"
                />
              </div>
              <button
                type="button"
                data-testid="new-card-btn"
                onClick={() => void handleCreateNew()}
                className="shrink-0 rounded-xl bg-amber-500 p-2 text-black hover:bg-amber-400"
                title="新建提示词"
                aria-label="新建提示词"
              >
                <Plus className="h-3.5 w-3.5" />
              </button>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto p-2">
              {filtered.map((item) => {
                const fm = item.doc.frontmatter;
                const isSelected = active?.doc.frontmatter.id === fm.id;
                return (
                  <button
                    key={fm.id}
                    type="button"
                    data-testid={`studio-card-${fm.id}`}
                    onClick={() => setSelectedId(fm.id)}
                    className={`mb-1.5 w-full rounded-xl border p-3 text-left transition ${
                      isSelected
                        ? "border-amber-500/50 bg-amber-500/12"
                        : "border-transparent hover:bg-black/5 dark:hover:bg-white/5"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="flex min-w-0 items-center gap-1.5 truncate text-xs font-semibold">
                        {isSelected && isDirty && (
                          <span
                            data-testid="unsaved-dot"
                            title="有未保存改动（Ctrl+S 保存）"
                            className="h-2 w-2 shrink-0 rounded-full bg-rose-500"
                          />
                        )}
                        <span className="truncate">{fm.title}</span>
                      </span>
                      {fm.alias && (
                        <kbd className="shrink-0 rounded bg-black/10 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-700 dark:bg-white/10 dark:text-amber-400">
                          {fm.alias}
                        </kbd>
                      )}
                    </div>
                    <div className="mt-1 line-clamp-2 text-[11px] opacity-65">
                      {fm.description || item.doc.body.slice(0, 72)}
                    </div>
                  </button>
                );
              })}
            </div>
          </section>

          {/* Right Column: Visual / CodeMirror 6 Editor */}
          <main className="flex min-w-0 flex-1 flex-col">
            {active ? (
              <>
                <header
                  className="flex flex-col gap-2 border-b px-5 py-3"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <input
                      data-testid="editor-title-input"
                      value={titleDraft}
                      onChange={(e) => setTitleDraft(e.target.value)}
                      className="min-w-0 flex-1 bg-transparent text-base font-bold outline-none"
                    />
                    <input
                      value={aliasDraft}
                      onChange={(e) => setAliasDraft(e.target.value)}
                      placeholder="短别名"
                      className="w-16 shrink-0 rounded-lg border bg-transparent px-2 py-1 text-center font-mono text-xs outline-none focus:border-amber-500"
                      style={{ borderColor: "var(--ink-border)" }}
                    />
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                    <div className="flex flex-wrap items-center gap-1.5">
                      {devMode && (
                        <button
                          type="button"
                          data-testid="toggle-raw-md-btn"
                          onClick={() => setRawSourceMode((s) => !s)}
                          className={`flex items-center gap-1 rounded-lg border px-2.5 py-1 ${
                            rawSourceMode
                              ? "border-amber-500 text-amber-700 dark:text-amber-400"
                              : "opacity-80"
                          }`}
                          style={!rawSourceMode ? { borderColor: "var(--ink-border)" } : undefined}
                        >
                          <Code2 className="h-3.5 w-3.5" />
                          MD 源码
                        </button>
                      )}
                      <button
                        type="button"
                        data-testid="open-time-machine-btn"
                        onClick={() => setTimeMachineOpen(true)}
                        className="flex items-center gap-1 rounded-lg border px-2.5 py-1 opacity-85 hover:border-amber-500"
                        style={{ borderColor: "var(--ink-border)" }}
                      >
                        <History className="h-3.5 w-3.5" />
                        时光机
                      </button>
                      <button
                        type="button"
                        data-testid="open-share-card-btn"
                        onClick={() => setShareOpen(true)}
                        className="flex items-center gap-1 rounded-lg border px-2.5 py-1 opacity-85 hover:border-amber-500"
                        style={{ borderColor: "var(--ink-border)" }}
                      >
                        <Share2 className="h-3.5 w-3.5" />
                        分享卡片
                      </button>
                      <button
                        type="button"
                        data-testid="open-ai-lab-btn"
                        onClick={() => setAiLabOpen((o) => !o)}
                        className={`flex items-center gap-1 rounded-lg border px-2.5 py-1 font-medium ${
                          aiLabOpen
                            ? "border-amber-500 bg-amber-500/15 text-amber-700 dark:text-amber-400"
                            : "hover:border-amber-500"
                        }`}
                        style={!aiLabOpen ? { borderColor: "var(--ink-border)" } : undefined}
                      >
                        <Wand2 className="h-3.5 w-3.5" />
                        AI 实验室
                      </button>
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      {confirmDeleteId === active.doc.frontmatter.id ? (
                        <>
                          <button
                            type="button"
                            data-testid="confirm-delete-card-btn"
                            disabled={deleting}
                            onClick={() => void handleDeleteActive()}
                            className="rounded-lg bg-rose-600 px-2.5 py-1 font-medium text-white hover:bg-rose-500 disabled:opacity-50"
                          >
                            {deleting ? "删除中..." : "确认删除"}
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteId(null)}
                            className="rounded-lg border px-2 py-1 opacity-75 hover:opacity-100"
                            style={{ borderColor: "var(--ink-border)" }}
                          >
                            取消
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          data-testid="delete-card-btn"
                          onClick={() => setConfirmDeleteId(active.doc.frontmatter.id)}
                          className="rounded-lg border p-1.5 opacity-70 transition hover:border-rose-500/60 hover:text-rose-600 dark:hover:text-rose-400"
                          style={{ borderColor: "var(--ink-border)" }}
                          title="删除当前卡片"
                          aria-label="删除当前卡片"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                      <button
                        type="button"
                        data-testid="save-card-btn"
                        disabled={saving}
                        onClick={() => void handleSave()}
                        className="relative flex shrink-0 items-center gap-1.5 rounded-lg bg-amber-500 px-3 py-1 font-semibold text-black hover:bg-amber-400 disabled:opacity-60"
                        title="保存改动 (Ctrl+S)"
                      >
                        {isDirty && (
                          <span className="h-1.5 w-1.5 rounded-full bg-rose-700" aria-hidden="true" />
                        )}
                        <Save className="h-3.5 w-3.5" />
                        {saving ? "保存中..." : isDirty ? "保存*" : "保存"}
                      </button>
                    </div>
                  </div>
                </header>

                {/* Quick Chip Insertion Toolbar (L2 progressive enhancement) */}
                <div
                  className="flex flex-wrap items-center justify-between gap-2 border-b px-5 py-2 text-[11px]"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="opacity-60">快速插入胶囊：</span>
                    {[
                      { label: "+ 填空位", snippet: "{{ topic }}" },
                      { label: "+ 剪贴板", snippet: "{{ clipboard }}" },
                      { label: "+ 固定 Git Diff", snippet: "```diff\n{{ git.diff }}\n```" },
                      { label: "+ 网页正文", snippet: "{{ url.readable }}" },
                      { label: "+ @include(no-ai-slop)", snippet: "@include(no-ai-slop)" },
                    ].map((chip) => (
                      <button
                        key={chip.label}
                        type="button"
                        onClick={() => insertChip(chip.snippet)}
                        className="rounded-md border px-2 py-0.5 font-mono transition hover:border-amber-500 hover:text-amber-700 dark:hover:text-amber-400"
                        style={{ borderColor: "var(--ink-border)" }}
                      >
                        {chip.label}
                      </button>
                    ))}
                  </div>
                  <div className="flex items-center gap-3 font-mono opacity-75">
                    <span>≈ {tokens} tokens</span>
                    {findings.length > 0 && (
                      <span className="flex items-center gap-1 text-rose-600 dark:text-rose-400">
                        <ShieldAlert className="h-3.5 w-3.5" />
                        {findings.length} 敏感预警
                      </span>
                    )}
                  </div>
                </div>

                {saveToast && (
                  <div
                    className={`mx-5 mt-3 rounded-xl px-3.5 py-2 text-xs ${
                      saveToast.tone === "error"
                        ? "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                        : "bg-emerald-500/15 text-emerald-700 dark:text-emerald-400"
                    }`}
                  >
                    {saveToast.text}
                  </div>
                )}

                <div className="min-h-0 flex-1 p-5">
                  {rawSourceMode ? (
                    <pre
                      data-testid="raw-md-source"
                      className="h-full overflow-auto rounded-xl border p-4 font-mono text-xs leading-relaxed"
                      style={{
                        borderColor: "var(--ink-border)",
                        backgroundColor: "var(--ink-editor-bg)",
                      }}
                    >
                      {rawMarkdownPreview}
                    </pre>
                  ) : (
                    <PromptCodeEditor
                      key={active.doc.frontmatter.id}
                      ref={editorRef}
                      value={bodyDraft}
                      onChange={setBodyDraft}
                    />
                  )}
                </div>

                <footer
                  className="flex items-center justify-between gap-3 border-t px-5 py-2 text-[11px] opacity-70"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="flex min-w-0 flex-1 items-center gap-1.5">
                    <span className="shrink-0 whitespace-nowrap">标签：</span>
                    <input
                      value={tagsDraft}
                      onChange={(e) => setTagsDraft(e.target.value)}
                      className="min-w-0 flex-1 bg-transparent outline-none"
                    />
                  </div>
                  <span className="shrink-0 truncate font-mono">{active.doc.path} · Markdown</span>
                </footer>
              </>
            ) : (
              <div className="m-auto text-center text-xs opacity-60">
                暂无卡片，点击左侧「+」按钮创建你的第一张提示词卡片
              </div>
            )}
          </main>

          {/* Collapsible Right AI Lab Drawer (inline on xl+, floating overlay on narrower viewports) */}
          {active && (
            <AiLabDrawer
              open={aiLabOpen}
              onClose={() => setAiLabOpen(false)}
              assetId={active.doc.frontmatter.id}
              promptBody={bodyDraft}
              renderedPrompt={renderedForLab}
              onApplyPolished={(targetId, next) => {
                void handleSave(next, "AI 炼丹升级", targetId);
              }}
              onCaptureFewShot={(targetId, sampleInput, sampleOutput) => {
                const bodyAtClick = bodyDraft;
                void inkantApi
                  .appendFewShot(bodyAtClick, sampleInput, sampleOutput)
                  .then((updated) => {
                    if (activeIdRef.current !== targetId) return;
                    void handleSave(updated, "收为 Few-Shot 范例", targetId);
                  })
                  .catch((err) => {
                    showToast(`追加 Few-Shot 失败：${String(err)}`, "error", 3000);
                  });
              }}
            />
          )}
        </div>
      )}

      {active && (
        <>
          <TimeMachineModal
            open={timeMachineOpen}
            onClose={() => setTimeMachineOpen(false)}
            assetId={active.doc.frontmatter.id}
            currentBody={bodyDraft}
            onRollback={(restored, label) =>
              void handleSave(restored, label, active.doc.frontmatter.id)
            }
          />
          <ShareCardModal
            open={shareOpen}
            onClose={() => setShareOpen(false)}
            doc={{
              ...active.doc,
              frontmatter: {
                ...active.doc.frontmatter,
                title: titleDraft || active.doc.frontmatter.title,
              },
              body: bodyDraft,
            }}
          />
        </>
      )}

      <AgentHubModal
        open={agentHubOpen}
        onClose={() => setAgentHubOpen(false)}
        assets={assets}
        onAssetsMutated={onReloadAssets}
      />
    </div>
  );
}
