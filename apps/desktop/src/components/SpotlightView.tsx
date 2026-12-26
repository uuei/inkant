import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Clipboard,
  Copy,
  Flame,
  FolderGit2,
  GitBranch,
  Globe,
  LayoutGrid,
  Loader2,
  Moon,
  Search,
  ShieldCheck,
  Square,
  Star,
  Sun,
  Zap,
} from "lucide-react";
import { CommandPaletteModal, type PaletteCommand } from "./CommandPaletteModal";
import { ShortcutCheatsheetModal } from "./ShortcutCheatsheetModal";
import { useImeSafeHandlers } from "../hooks/useImeSafeKeydown";
import { useTimedToast } from "../hooks/useTimedToast";
import {
  DEFAULT_PINNED_GIT_PROJECTS,
  createRunId,
  inkantApi,
  isTauriRuntime,
} from "../lib/bridge";
import { altKeyLabel, modKeyLabel } from "../lib/markdownPortable";
import type {
  AssetKind,
  AssetSummary,
  CompletionResult,
  LlmStreamEvent,
  ModelProfileStatus,
  PinnedGitProject,
  RenderResponse,
  SearchFilter,
  SearchHit,
  Utf16Span,
} from "../types";

interface SpotlightViewProps {
  assets: AssetSummary[];
  dark: boolean;
  hotkeyWarning?: string | null;
  quickCapturing?: boolean;
  onToggleDark: () => void;
  onSwitchToStudio: (assetId?: string) => void;
  onQuickCapture: () => Promise<{ ok: boolean; error?: string }>;
  onReloadAssets: () => Promise<void>;
}

interface QuickStreamState {
  runId: string;
  modelId: string;
  displayName: string;
  text: string;
  ttftMs: number;
  elapsedMs: number;
  tps: number;
  costUsd: number;
  streaming: boolean;
  cancelled: boolean;
}

const LAST_VARS_STORAGE_KEY = "inkant:last-vars:v1";
const PINNED_GIT_STORAGE_KEY = "inkant:pinned-git-path:v1";
const RENDER_DEBOUNCE_MS = 80;
const BROWSER_DEMO_CLIPBOARD = "fn process(v: &mut Vec<u8>) { v.push(1); }";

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
        className="rounded-[3px] px-0.5"
        style={{
          backgroundColor: "var(--ink-accent-soft)",
          color: "var(--ink-accent-fg)",
        }}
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

/**
 * In Tauri runtime NEVER pre-populate fake Windows demo repo paths (#41 High#3).
 * Only browser preview mode uses DEFAULT_PINNED_GIT_PROJECTS[0].
 */
function loadInitialPinnedProject(): PinnedGitProject | null {
  try {
    const savedPath = window.localStorage.getItem(PINNED_GIT_STORAGE_KEY);
    if (savedPath && savedPath.trim()) {
      if (!isTauriRuntime()) {
        const preset = DEFAULT_PINNED_GIT_PROJECTS.find((p) => p.path === savedPath);
        if (preset) return preset;
      }
      const tail = savedPath.split(/[/\\]/).filter(Boolean).pop() ?? savedPath;
      return { name: tail, path: savedPath, branch: "HEAD", sampleDiff: "" };
    }
  } catch {
    // ignore storage restrictions
  }
  return isTauriRuntime() ? null : DEFAULT_PINNED_GIT_PROJECTS[0];
}

function buildInitialVarValues(
  summary: AssetSummary,
  clipboard: string,
  pinnedGit: PinnedGitProject | null,
  readableUrl: string,
): Record<string, string> {
  let remembered: Record<string, string> = {};
  try {
    const raw = window.localStorage.getItem(LAST_VARS_STORAGE_KEY);
    if (raw) remembered = JSON.parse(raw) as Record<string, string>;
  } catch {
    // ignore storage failure
  }

  const next: Record<string, string> = {};
  for (const v of summary.resolved_variables) {
    const storageKey = `${summary.doc.frontmatter.id}:${v.name}`;
    if (v.source === "clipboard") {
      next[v.name] = clipboard;
    } else if (v.source === "git.diff") {
      next[v.name] = pinnedGit?.sampleDiff ?? "";
    } else if (v.source === "url.readable" && readableUrl) {
      next[v.name] = readableUrl;
    } else if (v.remember !== false && Object.prototype.hasOwnProperty.call(remembered, storageKey)) {
      next[v.name] = remembered[storageKey];
    } else if (v.default) {
      next[v.name] = v.default;
    } else {
      next[v.name] = "";
    }
  }
  return next;
}

/** Parses geek search prefixes (`@pin`, `#tag`, `kind:skill`) alongside UI chip filters. */
function parseSearchInputAndFilter(
  rawQuery: string,
  chipFilter: "all" | "pinned" | "frequent",
  tagChip: string | null,
): { cleanQuery: string; filter: SearchFilter } {
  const filter: SearchFilter = {};
  if (chipFilter === "pinned") filter.pinned_only = true;
  if (chipFilter === "frequent") filter.frequent_only = true;
  if (tagChip) filter.tag = tagChip;

  const remaining: string[] = [];
  for (const token of rawQuery.trim().split(/\s+/).filter(Boolean)) {
    const lower = token.toLowerCase();
    if (lower === "@pin" || lower === "@pinned") {
      filter.pinned_only = true;
      continue;
    }
    if (lower === "@freq" || lower === "@hot") {
      filter.frequent_only = true;
      continue;
    }
    if (lower.startsWith("kind:")) {
      const k = lower.slice(5) as AssetKind;
      if (k === "prompt" || k === "persona" || k === "skill" || k === "rule") {
        filter.kind = k;
        continue;
      }
    }
    if (token.startsWith("#") && token.length > 1) {
      filter.tag = token.slice(1);
      continue;
    }
    remaining.push(token);
  }
  return { cleanQuery: remaining.join(" "), filter };
}

export function SpotlightView({
  assets,
  dark,
  hotkeyWarning,
  quickCapturing = false,
  onToggleDark,
  onSwitchToStudio,
  onQuickCapture,
  onReloadAssets,
}: SpotlightViewProps) {
  const [query, setQuery] = useState("");
  const [chipFilter, setChipFilter] = useState<"all" | "pinned" | "frequent">("all");
  const [activeTagFilter, setActiveTagFilter] = useState<string | null>(null);
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [varValues, setVarValues] = useState<Record<string, string>>({});
  const [varsReadyForId, setVarsReadyForId] = useState<string | null>(null);

  // Tauri runtime starts empty to avoid injecting fake Rust code (#41 High#2)
  const [clipboardText, setClipboardText] = useState(() =>
    isTauriRuntime() ? "" : BROWSER_DEMO_CLIPBOARD,
  );
  const [pinnedProject, setPinnedProject] = useState<PinnedGitProject | null>(
    loadInitialPinnedProject,
  );
  const [customGitOpen, setCustomGitOpen] = useState(false);
  const [customGitInput, setCustomGitInput] = useState(() => loadInitialPinnedProject()?.path ?? "");
  const [gitLoading, setGitLoading] = useState(false);
  const [gitError, setGitError] = useState<string | null>(null);

  const [urlInput, setUrlInput] = useState("");
  const [readableUrlText, setReadableUrlText] = useState("");
  const [urlFetching, setUrlFetching] = useState(false);
  const [urlError, setUrlError] = useState<string | null>(null);

  const [renderRes, setRenderRes] = useState<RenderResponse | null>(null);
  const [renderError, setRenderError] = useState<string | null>(null);
  const [quickStream, setQuickStream] = useState<QuickStreamState | null>(null);
  const [quickRunError, setQuickRunError] = useState<string | null>(null);
  const [pendingSensitiveRunPrompt, setPendingSensitiveRunPrompt] = useState<string | null>(null);
  const [quickModelId, setQuickModelId] = useState("deepseek-chat");
  const [models, setModels] = useState<ModelProfileStatus[]>([]);
  const [redacting, setRedacting] = useState(false);

  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);

  const { toast, showToast } = useTimedToast(2400);

  // Monotonic request guards & pending flags
  const searchReqIdRef = useRef(0);
  const searchPendingRef = useRef(false);
  const renderReqIdRef = useRef(0);
  const renderPendingRef = useRef(false);
  const renderResForIdRef = useRef<string | null>(null);
  const quickRunReqIdRef = useRef(0);
  const activeRunIdRef = useRef<string | null>(null);
  const quickRunningRef = useRef(false);
  const pastingRef = useRef(false);
  const lastRenderedIdRef = useRef<string | null>(null);
  const editedClipboardVarRef = useRef(false);
  const wasHiddenOrResetRef = useRef(false);
  const userPickedModelRef = useRef(false);

  // Component-level IME refs so Chinese pinyin pre-edit never resets
  const winComposingRef = useRef(false);
  const winLastCompositionEndRef = useRef(0);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const firstVarInputRef = useRef<HTMLElement | null>(null);

  const assetsRef = useRef(assets);
  assetsRef.current = assets;
  const queryRef = useRef(query);
  queryRef.current = query;
  const chipFilterRef = useRef(chipFilter);
  chipFilterRef.current = chipFilter;
  const activeTagFilterRef = useRef(activeTagFilter);
  activeTagFilterRef.current = activeTagFilter;
  const hitsRef = useRef(hits);
  hitsRef.current = hits;
  const varValuesRef = useRef(varValues);
  varValuesRef.current = varValues;
  const varsReadyForIdRef = useRef(varsReadyForId);
  varsReadyForIdRef.current = varsReadyForId;
  const clipboardTextRef = useRef(clipboardText);
  clipboardTextRef.current = clipboardText;
  const pinnedProjectRef = useRef(pinnedProject);
  pinnedProjectRef.current = pinnedProject;
  const readableUrlTextRef = useRef(readableUrlText);
  readableUrlTextRef.current = readableUrlText;
  const quickModelIdRef = useRef(quickModelId);
  quickModelIdRef.current = quickModelId;
  const quickStreamRef = useRef(quickStream);
  quickStreamRef.current = quickStream;
  const quickRunErrorRef = useRef(quickRunError);
  quickRunErrorRef.current = quickRunError;
  const paletteOpenRef = useRef(paletteOpen);
  paletteOpenRef.current = paletteOpen;
  const shortcutsOpenRef = useRef(shortcutsOpen);
  shortcutsOpenRef.current = shortcutsOpen;

  const { cleanQuery, filter: activeFilter } = useMemo(
    () => parseSearchInputAndFilter(query, chipFilter, activeTagFilter),
    [query, chipFilter, activeTagFilter],
  );
  const activeFilterRef = useRef(activeFilter);
  activeFilterRef.current = activeFilter;
  const cleanQueryRef = useRef(cleanQuery);
  cleanQueryRef.current = cleanQuery;

  const topTags = useMemo(() => {
    const counts = new Map<string, number>();
    for (const a of assets) {
      for (const t of a.doc.frontmatter.tags) {
        counts.set(t, (counts.get(t) ?? 0) + 1);
      }
    }
    return [...counts.entries()]
      .sort((a, b) => b[1] - a[1])
      .slice(0, 4)
      .map(([tag]) => tag);
  }, [assets]);

  const cancelActiveStream = useCallback(() => {
    if (activeRunIdRef.current) {
      const id = activeRunIdRef.current;
      activeRunIdRef.current = null;
      void inkantApi.cancelLlmRun(id);
    }
    quickRunningRef.current = false;
  }, []);

  const refreshModels = useCallback(() => {
    void inkantApi
      .listModelProfiles()
      .then((list) => {
        setModels(list);
        if (isTauriRuntime()) {
          const currentStatus = list.find((m) => m.profile.id === quickModelIdRef.current);
          const currentReady = Boolean(currentStatus?.has_api_key);
          const cloudReady = list.find((m) => m.has_api_key && m.profile.provider !== "ollama");
          const anyReady = cloudReady ?? list.find((m) => m.has_api_key);
          if (
            anyReady &&
            (!currentReady ||
              (!userPickedModelRef.current &&
                currentStatus?.profile.provider === "ollama" &&
                cloudReady))
          ) {
            setQuickModelId(anyReady.profile.id);
          }
        }
      })
      .catch(() => {
        // ignore non-critical profile preload failure
      });
  }, []);

  const pendingSelectAssetIdRef = useRef<string | null>(null);

  // Search assets with filter + monotonic request guard
  useEffect(() => {
    const reqId = ++searchReqIdRef.current;
    searchPendingRef.current = true;
    void inkantApi
      .searchAssets(cleanQuery, activeFilter)
      .then((res) => {
        if (reqId !== searchReqIdRef.current) return;
        searchPendingRef.current = false;
        setHits(res);
        const pendingId = pendingSelectAssetIdRef.current;
        if (pendingId) {
          pendingSelectAssetIdRef.current = null;
          const foundIdx = res.findIndex((h) => h.id === pendingId);
          setSelectedIndex(foundIdx >= 0 ? foundIdx : 0);
        } else {
          setSelectedIndex(0);
        }
        setSearchError(null);
      })
      .catch((err) => {
        if (reqId !== searchReqIdRef.current) return;
        searchPendingRef.current = false;
        pendingSelectAssetIdRef.current = null;
        setHits([]);
        setSelectedIndex(0);
        setSearchError(String(err));
      });
  }, [cleanQuery, activeFilter, assets]);

  const hasFilterOrQuery =
    cleanQuery.length > 0 ||
    Boolean(
      activeFilter.kind ||
        activeFilter.tag ||
        activeFilter.pinned_only ||
        activeFilter.frequent_only,
    );
  const activeHit = hits[selectedIndex] ?? hits[0] ?? null;
  const activeSummary = useMemo(() => {
    if (hasFilterOrQuery && hits.length === 0) return null;
    if (activeHit) {
      return assets.find((a) => a.doc.frontmatter.id === activeHit.id) ?? null;
    }
    return hasFilterOrQuery ? null : (assets[0] ?? null);
  }, [assets, activeHit, hasFilterOrQuery, hits.length]);

  const activeId = activeSummary?.doc.frontmatter.id ?? null;
  const activeSummaryRef = useRef(activeSummary);
  activeSummaryRef.current = activeSummary;

  const loadGitRepo = useCallback(
    async (repoPath: string, displayName?: string, silent = false) => {
      const trimmed = repoPath.trim();
      if (!trimmed) {
        if (!silent) setGitError("请输入有效的本地 Git 仓库路径");
        return;
      }
      setGitLoading(true);
      if (!silent) setGitError(null);
      try {
        const info = await inkantApi.readGitRepoInfo(trimmed);
        // Prefer full 64 KiB `diff` over truncated `diff_preview` (#41 High#3)
        const fullDiff = info.diff ?? info.diff_preview;
        const tail = displayName ?? (trimmed.split(/[/\\]/).filter(Boolean).pop() || trimmed);
        const updated: PinnedGitProject = {
          name: tail,
          path: info.repo_path,
          branch: info.branch || "HEAD",
          sampleDiff: fullDiff,
        };
        renderPendingRef.current = true;
        setPinnedProject(updated);
        pinnedProjectRef.current = updated;
        setCustomGitInput(info.repo_path);
        setGitError(null);
        try {
          window.localStorage.setItem(PINNED_GIT_STORAGE_KEY, info.repo_path);
        } catch {
          // ignore
        }
        const summary = activeSummaryRef.current;
        if (summary) {
          const gitVars = summary.resolved_variables.filter((v) => v.source === "git.diff");
          if (gitVars.length > 0) {
            setVarValues((prev) => {
              const next = { ...prev };
              for (const v of gitVars) {
                next[v.name] = fullDiff;
              }
              return next;
            });
          }
        }
        if (!silent) {
          showToast(`已加载 Git 仓库 ${tail} (${updated.branch})`, "ok");
        }
      } catch (err) {
        if (!silent) setGitError(String(err));
      } finally {
        setGitLoading(false);
      }
    },
    [showToast],
  );

  // Sync system clipboard: in Tauri, null clears stale clipboard text (#41 High#2)
  const syncClipboard = useCallback((forceOverwrite = false) => {
    void inkantApi
      .readClipboardText()
      .then((text) => {
        if (!isTauriRuntime() && text === null) {
          return;
        }
        const nextClip = text ?? "";
        setClipboardText(nextClip);
        clipboardTextRef.current = nextClip;
        const summary = activeSummaryRef.current;
        if (!summary || (!forceOverwrite && editedClipboardVarRef.current)) return;
        const clipVars = summary.resolved_variables.filter((v) => v.source === "clipboard");
        if (clipVars.length > 0) {
          renderPendingRef.current = true;
          setVarValues((prev) => {
            const next = { ...prev };
            for (const v of clipVars) {
              next[v.name] = nextClip;
            }
            return next;
          });
        }
      })
      .catch(() => {
        // ignore clipboard permission errors
      });
  }, []);

  const resetTransientSessionState = useCallback(() => {
    cancelActiveStream();
    editedClipboardVarRef.current = false;
    wasHiddenOrResetRef.current = true;
    quickRunReqIdRef.current += 1;
    setQuickStream(null);
    setQuickRunError(null);
    setPendingSensitiveRunPrompt(null);
  }, [cancelActiveStream]);

  const hideSpotlightAndReset = useCallback(() => {
    resetTransientSessionState();
    void inkantApi.hideSpotlightWindow();
  }, [resetTransientSessionState]);

  const hideSpotlightAndResetRef = useRef(hideSpotlightAndReset);
  hideSpotlightAndResetRef.current = hideSpotlightAndReset;

  // Initial sync + resident window re-show / hide handling + Git auto-refresh on Tauri
  useEffect(() => {
    let disposed = false;
    let unlistenShown: (() => void) | null = null;
    let unlistenHidden: (() => void) | null = null;

    syncClipboard(false);
    refreshModels();
    if (isTauriRuntime() && pinnedProjectRef.current?.path) {
      void loadGitRepo(pinnedProjectRef.current.path, pinnedProjectRef.current.name, true);
    }

    const onSpotlightReShown = (alwaysFocusSearch: boolean) => {
      if (disposed) return;
      const shouldResetFocus = alwaysFocusSearch || wasHiddenOrResetRef.current;
      if (shouldResetFocus) {
        resetTransientSessionState();
        wasHiddenOrResetRef.current = false;
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }
      syncClipboard(shouldResetFocus);
      refreshModels();
      if (isTauriRuntime() && pinnedProjectRef.current?.path) {
        void loadGitRepo(pinnedProjectRef.current.path, pinnedProjectRef.current.name, true);
      }
    };

    const onWindowFocus = () => onSpotlightReShown(false);
    window.addEventListener("focus", onWindowFocus);

    if (isTauriRuntime()) {
      void import("@tauri-apps/api/event")
        .then(async ({ listen }) => {
          const unShow = await listen("spotlight-shown", () => onSpotlightReShown(true));
          if (disposed) {
            unShow();
            return;
          }
          unlistenShown = unShow;

          const unHide = await listen("spotlight-hidden", () => {
            if (!disposed) resetTransientSessionState();
          });
          if (disposed) {
            unHide();
          } else {
            unlistenHidden = unHide;
          }
        })
        .catch(() => {});
    }

    return () => {
      disposed = true;
      window.removeEventListener("focus", onWindowFocus);
      unlistenShown?.();
      unlistenHidden?.();
      cancelActiveStream();
    };
  }, [syncClipboard, refreshModels, loadGitRepo, cancelActiveStream, resetTransientSessionState]);

  useEffect(() => {
    itemRefs.current[selectedIndex]?.scrollIntoView({ block: "nearest" });
  }, [selectedIndex, hits.length]);

  // Initialize variables when switching active card + refresh Git diff if card needs git.diff
  useEffect(() => {
    const summary = activeSummaryRef.current;
    cancelActiveStream();
    quickRunReqIdRef.current += 1;
    setQuickStream(null);
    setQuickRunError(null);
    setPendingSensitiveRunPrompt(null);
    setUrlError(null);
    editedClipboardVarRef.current = false;

    if (!summary) {
      setVarValues({});
      setVarsReadyForId(null);
      setRenderRes(null);
      setRenderError(null);
      lastRenderedIdRef.current = null;
      renderResForIdRef.current = null;
      renderPendingRef.current = false;
      return;
    }

    const next = buildInitialVarValues(
      summary,
      clipboardTextRef.current,
      pinnedProjectRef.current,
      readableUrlTextRef.current,
    );
    renderPendingRef.current = true;
    setVarValues(next);
    setVarsReadyForId(summary.doc.frontmatter.id);

    const needsGit =
      summary.resolved_variables.some((v) => v.source === "git.diff") ||
      summary.doc.body.includes("git.");
    if (isTauriRuntime() && needsGit && pinnedProjectRef.current?.path) {
      void loadGitRepo(pinnedProjectRef.current.path, pinnedProjectRef.current.name, true);
    }
  }, [activeId, cancelActiveStream, loadGitRepo]);

  // Live render debounce
  useEffect(() => {
    if (!activeSummary) {
      renderReqIdRef.current += 1;
      renderPendingRef.current = false;
      renderResForIdRef.current = null;
      setRenderRes(null);
      setRenderError(null);
      return;
    }

    if (varsReadyForId !== activeSummary.doc.frontmatter.id) {
      renderPendingRef.current = true;
      renderResForIdRef.current = null;
      setRenderRes(null);
      setRenderError(null);
      return;
    }

    const cardChanged = lastRenderedIdRef.current !== activeSummary.doc.frontmatter.id;
    if (cardChanged) {
      lastRenderedIdRef.current = activeSummary.doc.frontmatter.id;
      renderResForIdRef.current = null;
      setRenderRes(null);
      setRenderError(null);
    }

    renderPendingRef.current = true;
    const delay = cardChanged ? 0 : RENDER_DEBOUNCE_MS;
    const reqId = ++renderReqIdRef.current;
    const targetId = activeSummary.doc.frontmatter.id;
    const timer = window.setTimeout(() => {
      void inkantApi
        .renderPrompt({
          id: targetId,
          body: activeSummary.doc.body,
          variables: varValues,
          clipboard: clipboardText,
          pinnedGitProject: pinnedProject,
          readableUrlText,
        })
        .then((res) => {
          if (reqId !== renderReqIdRef.current) return;
          renderPendingRef.current = false;
          renderResForIdRef.current = targetId;
          setRenderRes(res);
          setRenderError(null);
        })
        .catch((err) => {
          if (reqId !== renderReqIdRef.current) return;
          renderPendingRef.current = false;
          renderResForIdRef.current = null;
          setRenderRes(null);
          setRenderError(String(err));
        });
    }, delay);

    return () => window.clearTimeout(timer);
  }, [activeSummary, varValues, varsReadyForId, clipboardText, pinnedProject, readableUrlText]);

  const updateVar = useCallback(
    (name: string, val: string, source?: string | null, remember?: boolean | null) => {
      if (source === "clipboard") {
        editedClipboardVarRef.current = true;
      }
      renderPendingRef.current = true;
      setPendingSensitiveRunPrompt(null);
      setVarValues((prev) => ({ ...prev, [name]: val }));
      const summary = activeSummaryRef.current;
      if (summary && source !== "clipboard" && source !== "git.diff" && remember !== false) {
        try {
          const raw = window.localStorage.getItem(LAST_VARS_STORAGE_KEY);
          const map = raw ? (JSON.parse(raw) as Record<string, string>) : {};
          map[`${summary.doc.frontmatter.id}:${name}`] = val;
          window.localStorage.setItem(LAST_VARS_STORAGE_KEY, JSON.stringify(map));
        } catch {
          // ignore storage quota errors
        }
      }
    },
    [],
  );

  const handleFetchUrl = useCallback(
    async (varName?: string) => {
      const target = urlInput.trim();
      if (!target) {
        setUrlError("请输入以 http:// 或 https:// 开头的网页地址");
        return;
      }
      setUrlFetching(true);
      setUrlError(null);
      try {
        const content = await inkantApi.fetchReadableUrl(target);
        setReadableUrlText(content);
        readableUrlTextRef.current = content;
        if (varName) {
          updateVar(varName, content, "url.readable");
        }
        showToast("已安全抓取网页正文并注入变量", "ok");
      } catch (err) {
        setUrlError(String(err));
      } finally {
        setUrlFetching(false);
      }
    },
    [urlInput, updateVar, showToast],
  );

  const resolveLatestRender = useCallback(
    async (overrideAssetId?: string): Promise<{
      summary: AssetSummary;
      rendered: RenderResponse;
    } | null> => {
      let targetSummary = overrideAssetId
        ? (assetsRef.current.find((a) => a.doc.frontmatter.id === overrideAssetId) ?? null)
        : activeSummaryRef.current;

      if (!overrideAssetId && searchPendingRef.current) {
        const freshHits = await inkantApi.searchAssets(
          cleanQueryRef.current,
          activeFilterRef.current,
        );
        if (
          (cleanQueryRef.current.length > 0 ||
            activeFilterRef.current.pinned_only ||
            activeFilterRef.current.frequent_only ||
            activeFilterRef.current.tag ||
            activeFilterRef.current.kind) &&
          freshHits.length === 0
        ) {
          return null;
        }
        targetSummary = freshHits[0]
          ? (assetsRef.current.find((a) => a.doc.frontmatter.id === freshHits[0].id) ?? null)
          : null;
      }
      if (!targetSummary) return null;

      const targetId = targetSummary.doc.frontmatter.id;
      const effectiveVars =
        varsReadyForIdRef.current === targetId
          ? varValuesRef.current
          : buildInitialVarValues(
              targetSummary,
              clipboardTextRef.current,
              pinnedProjectRef.current,
              readableUrlTextRef.current,
            );

      const needsFlush =
        Boolean(overrideAssetId) ||
        renderPendingRef.current ||
        !renderRes ||
        renderResForIdRef.current !== targetId ||
        Boolean(renderError);

      if (!needsFlush && renderRes) {
        return { summary: targetSummary, rendered: renderRes };
      }

      const reqId = ++renderReqIdRef.current;
      const latest = await inkantApi.renderPrompt({
        id: targetId,
        body: targetSummary.doc.body,
        variables: effectiveVars,
        clipboard: clipboardTextRef.current,
        pinnedGitProject: pinnedProjectRef.current,
        readableUrlText: readableUrlTextRef.current,
      });
      if (!overrideAssetId && reqId === renderReqIdRef.current) {
        renderPendingRef.current = false;
        renderResForIdRef.current = targetId;
        setRenderRes(latest);
        setRenderError(null);
      }
      return { summary: targetSummary, rendered: latest };
    },
    [renderError, renderRes],
  );

  const pasteRendered = useCallback(
    async (textOverride?: string, successToast?: string, overrideAssetId?: string) => {
      if (pastingRef.current) return;
      pastingRef.current = true;
      try {
        let output = textOverride ?? "";
        let targetAssetId: string | null =
          overrideAssetId ?? activeSummaryRef.current?.doc.frontmatter.id ?? null;

        if (!textOverride) {
          try {
            const resolved = await resolveLatestRender(overrideAssetId);
            if (!resolved) return;
            output = resolved.rendered.rendered;
            targetAssetId = resolved.summary.doc.frontmatter.id;
          } catch (err) {
            renderPendingRef.current = false;
            renderResForIdRef.current = null;
            setRenderRes(null);
            setRenderError(String(err));
            showToast("模板渲染存在语法错误，已中止上屏", "error");
            return;
          }
        }

        if (!output) return;
        const result = await inkantApi.pasteAndHide(output, targetAssetId);
        resetTransientSessionState();
        const isManualFallback =
          result.mode === "tauri" &&
          (!result.pasted || result.restore_outcome.toLowerCase().includes("manual"));
        showToast(
          successToast ??
            (isManualFallback
              ? "已写入剪贴板（请手动 Ctrl+V 粘贴）"
              : result.mode === "tauri"
                ? "已无损上屏并记录频次"
                : "已上屏复制 · 原剪贴板将无痕还原"),
          "ok",
        );
      } catch (err) {
        showToast(`上屏失败：${String(err)}`, "error");
      } finally {
        pastingRef.current = false;
      }
    },
    [resetTransientSessionState, resolveLatestRender, showToast],
  );

  const copyOnlyWithoutHide = useCallback(async () => {
    try {
      const streamText =
        !searchPendingRef.current && quickStreamRef.current?.text
          ? quickStreamRef.current.text
          : "";
      let text = streamText;
      if (!text) {
        const resolved = await resolveLatestRender();
        if (!resolved) return;
        text = resolved.rendered.rendered;
      }
      if (!text) return;
      await inkantApi.copyTextOnly(text);
      showToast("已纯复制到剪贴板（未隐藏悬浮窗）", "ok");
    } catch (err) {
      showToast(`复制失败：${String(err)}`, "error");
    }
  }, [resolveLatestRender, showToast]);

  const handleTogglePinActive = useCallback(async () => {
    const current = activeSummaryRef.current;
    if (!current) return;
    const nextPinned = !Boolean(current.doc.frontmatter.pinned);
    try {
      await inkantApi.toggleAssetPin(current.doc.frontmatter.id, nextPinned);
      await onReloadAssets();
      showToast(nextPinned ? "已置顶该卡片" : "已取消置顶", "ok");
    } catch (err) {
      showToast(`置顶操作失败：${String(err)}`, "error");
    }
  }, [onReloadAssets, showToast]);

  const handleRedactAndPaste = useCallback(async () => {
    if (redacting) return;
    setRedacting(true);
    try {
      let raw = quickStreamRef.current?.text ?? "";
      if (!raw) {
        const resolved = await resolveLatestRender();
        if (!resolved) return;
        raw = resolved.rendered.rendered;
      }
      if (!raw) return;
      const redacted = await inkantApi.redactSensitive(raw);
      await pasteRendered(redacted, "已自动脱敏为 [REDACTED:*] 并无损上屏");
    } catch (err) {
      showToast(`脱敏失败：${String(err)}`, "error");
    } finally {
      setRedacting(false);
    }
  }, [pasteRendered, redacting, resolveLatestRender, showToast]);

  const executeStreamingQuickRun = useCallback(
    async (promptToSend: string, targetAssetId: string, preAcquiredReqId?: number) => {
      // Always cancel any prior stream before launching a new runId (#54 P1-2a)
      cancelActiveStream();
      const reqId = preAcquiredReqId ?? ++quickRunReqIdRef.current;
      const runId = createRunId("quick");
      activeRunIdRef.current = runId;
      quickRunningRef.current = true;
      setQuickRunError(null);
      setPendingSensitiveRunPrompt(null);

      const isStale = () =>
        reqId !== quickRunReqIdRef.current ||
        activeSummaryRef.current?.doc.frontmatter.id !== targetAssetId;

      const selectedModel = models.find((m) => m.profile.id === quickModelIdRef.current)?.profile;
      setQuickStream({
        runId,
        modelId: quickModelIdRef.current,
        displayName: selectedModel?.display_name ?? quickModelIdRef.current,
        text: "",
        ttftMs: 0,
        elapsedMs: 0,
        tps: 0,
        costUsd: 0,
        streaming: true,
        cancelled: false,
      });

      const onEvent = (ev: LlmStreamEvent) => {
        if (isStale()) return;
        if (ev.event === "started") {
          setQuickStream((prev) =>
            prev
              ? { ...prev, displayName: ev.data.display_name, streaming: true }
              : {
                  runId,
                  modelId: ev.data.model_id,
                  displayName: ev.data.display_name,
                  text: "",
                  ttftMs: 0,
                  elapsedMs: 0,
                  tps: 0,
                  costUsd: 0,
                  streaming: true,
                  cancelled: false,
                },
          );
        } else if (ev.event === "delta") {
          setQuickStream((prev) => ({
            runId,
            modelId: ev.data.model_id,
            displayName: prev?.displayName ?? ev.data.model_id,
            text: (prev?.text ?? "") + ev.data.delta,
            ttftMs: ev.data.ttft_ms,
            elapsedMs: ev.data.elapsed_ms,
            tps: ev.data.tps,
            costUsd: ev.data.estimated_cost_usd,
            streaming: true,
            cancelled: false,
          }));
        } else if (ev.event === "finished") {
          const res: CompletionResult = ev.data.result;
          if (res.cancelled && !res.text.trim()) {
            setQuickStream(null);
          } else {
            setQuickStream({
              runId,
              modelId: res.model_id,
              displayName: res.display_name,
              text: res.text,
              ttftMs: res.metrics.ttft_ms,
              elapsedMs: res.metrics.total_ms,
              tps: res.metrics.tps,
              costUsd: res.metrics.estimated_cost_usd,
              streaming: false,
              cancelled: Boolean(res.cancelled),
            });
          }
        } else if (ev.event === "error") {
          setQuickRunError(ev.data.message);
          setQuickStream((prev) => (prev ? { ...prev, streaming: false } : null));
        }
      };

      try {
        const finalRes = await inkantApi.streamQuickCompletion(
          {
            runId,
            modelId: quickModelIdRef.current,
            userPrompt: promptToSend,
            systemPrompt: null,
          },
          onEvent,
        );
        if (isStale()) return;
        if (finalRes.cancelled && !finalRes.text.trim()) {
          setQuickStream(null);
          return;
        }
        setQuickStream({
          runId,
          modelId: finalRes.model_id,
          displayName: finalRes.display_name,
          text: finalRes.text,
          ttftMs: finalRes.metrics.ttft_ms,
          elapsedMs: finalRes.metrics.total_ms,
          tps: finalRes.metrics.tps,
          costUsd: finalRes.metrics.estimated_cost_usd,
          streaming: false,
          cancelled: Boolean(finalRes.cancelled),
        });
      } catch (err) {
        if (isStale()) return;
        setQuickStream((prev) => (prev && prev.text ? { ...prev, streaming: false } : null));
        setQuickRunError(String(err));
      } finally {
        if (activeRunIdRef.current === runId) {
          activeRunIdRef.current = null;
        }
        if (reqId === quickRunReqIdRef.current) {
          quickRunningRef.current = false;
        }
      }
    },
    [cancelActiveStream, models],
  );

  const confirmSensitiveQuickRun = useCallback(
    async (redactFirst: boolean) => {
      if (quickRunningRef.current || !pendingSensitiveRunPrompt) return;
      const summary = activeSummaryRef.current;
      if (!summary) return;
      const targetId = summary.doc.frontmatter.id;
      const reqId = ++quickRunReqIdRef.current;
      quickRunningRef.current = true;
      const rawPrompt = pendingSensitiveRunPrompt;
      setPendingSensitiveRunPrompt(null);
      try {
        const promptToSend = redactFirst
          ? await inkantApi.redactSensitive(rawPrompt)
          : rawPrompt;
        if (
          reqId !== quickRunReqIdRef.current ||
          activeSummaryRef.current?.doc.frontmatter.id !== targetId
        ) {
          return;
        }
        await executeStreamingQuickRun(promptToSend, targetId, reqId);
      } catch (err) {
        if (reqId === quickRunReqIdRef.current) {
          quickRunningRef.current = false;
          setQuickRunError(String(err));
        }
      }
    },
    [executeStreamingQuickRun, pendingSensitiveRunPrompt],
  );

  const triggerQuickRun = useCallback(
    async (bypassSensitiveCheck = false) => {
      if (quickRunningRef.current) {
        cancelActiveStream();
        return;
      }
      const summary = activeSummaryRef.current;
      if (!summary) return;

      // Acquire lock & capture targetId/reqId BEFORE first await (#54 P1-2a/b)
      const targetId = summary.doc.frontmatter.id;
      const reqId = ++quickRunReqIdRef.current;
      quickRunningRef.current = true;
      setQuickRunError(null);

      try {
        const resolved = await resolveLatestRender();
        if (
          reqId !== quickRunReqIdRef.current ||
          activeSummaryRef.current?.doc.frontmatter.id !== targetId ||
          !resolved ||
          resolved.summary.doc.frontmatter.id !== targetId
        ) {
          if (reqId === quickRunReqIdRef.current) quickRunningRef.current = false;
          return;
        }
        // Privacy shield guard before sending secrets to cloud LLM (#41 Med#8)
        if (!bypassSensitiveCheck && resolved.rendered.sensitive_findings.length > 0) {
          quickRunningRef.current = false;
          setPendingSensitiveRunPrompt(resolved.rendered.rendered);
          return;
        }
        await executeStreamingQuickRun(resolved.rendered.rendered, targetId, reqId);
      } catch (err) {
        if (reqId === quickRunReqIdRef.current) {
          quickRunningRef.current = false;
          setQuickRunError(String(err));
        }
      }
    },
    [cancelActiveStream, executeStreamingQuickRun, resolveLatestRender],
  );

  const handleQuickCaptureClick = useCallback(async () => {
    const res = await onQuickCapture();
    if (!res.ok && res.error) {
      showToast(`剪贴板快捕失败：${res.error}`, "error", 3000);
    }
  }, [onQuickCapture, showToast]);

  const triggerQuickRunRef = useRef(triggerQuickRun);
  triggerQuickRunRef.current = triggerQuickRun;
  const pasteRenderedRef = useRef(pasteRendered);
  pasteRenderedRef.current = pasteRendered;
  const copyOnlyRef = useRef(copyOnlyWithoutHide);
  copyOnlyRef.current = copyOnlyWithoutHide;
  const togglePinRef = useRef(handleTogglePinActive);
  togglePinRef.current = handleTogglePinActive;
  const switchStudioRef = useRef(onSwitchToStudio);
  switchStudioRef.current = onSwitchToStudio;

  // Window-level IME-safe shortcuts registered ONCE
  useEffect(() => {
    const onCompStart = () => {
      winComposingRef.current = true;
    };
    const onCompEnd = () => {
      winComposingRef.current = false;
      winLastCompositionEndRef.current = performance.now();
    };
    const onBlur = () => {
      winComposingRef.current = false;
    };
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      const recentlyEnded = performance.now() - winLastCompositionEndRef.current < 60;
      if (winComposingRef.current || e.isComposing || e.keyCode === 229 || recentlyEnded) {
        return;
      }

      const mod = e.ctrlKey || e.metaKey;

      // Ctrl/Cmd+K -> Command Palette
      if (mod && !e.shiftKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setShortcutsOpen(false);
        setPaletteOpen((v) => !v);
        return;
      }
      // Ctrl/Cmd+/ -> Shortcut Cheatsheet
      if (mod && e.key === "/") {
        e.preventDefault();
        setPaletteOpen(false);
        setShortcutsOpen((v) => !v);
        return;
      }

      if (paletteOpenRef.current || shortcutsOpenRef.current) return;

      // Alt+1..9 (by physical e.code Digit1..Digit9 for macOS Option safety) -> instant paste Nth card
      if (e.altKey && !mod && !e.shiftKey && /^Digit[1-9]$/.test(e.code)) {
        const idx = Number(e.code.slice(5)) - 1;
        const target = hitsRef.current[idx];
        if (target) {
          e.preventDefault();
          void pasteRenderedRef.current(undefined, `Alt+${idx + 1} 已直贴「${target.title}」`, target.id);
        }
        return;
      }

      if (mod && !e.shiftKey && e.key.toLowerCase() === "e") {
        e.preventDefault();
        switchStudioRef.current(activeSummaryRef.current?.doc.frontmatter.id);
        return;
      }

      if (mod && !e.shiftKey && e.key.toLowerCase() === "p") {
        e.preventDefault();
        void togglePinRef.current();
        return;
      }

      if (mod && e.shiftKey && e.key.toLowerCase() === "c") {
        e.preventDefault();
        void copyOnlyRef.current();
        return;
      }

      if (e.key === "Escape") {
        e.preventDefault();
        if (quickRunningRef.current) {
          // 1st Esc while streaming -> cancel stream and preserve partial output!
          if (activeRunIdRef.current) {
            void inkantApi.cancelLlmRun(activeRunIdRef.current);
          }
          return;
        }
        if (quickStreamRef.current || quickRunErrorRef.current) {
          setQuickStream(null);
          setQuickRunError(null);
          setPendingSensitiveRunPrompt(null);
          searchInputRef.current?.focus();
        } else if (
          queryRef.current.trim().length > 0 ||
          chipFilterRef.current !== "all" ||
          activeTagFilterRef.current !== null
        ) {
          setQuery("");
          setChipFilter("all");
          setActiveTagFilter(null);
          searchInputRef.current?.focus();
        } else {
          hideSpotlightAndResetRef.current();
        }
        return;
      }

      if (e.key === "Enter" && mod) {
        e.preventDefault();
        void triggerQuickRunRef.current(false);
      }
    };

    window.addEventListener("compositionstart", onCompStart, true);
    window.addEventListener("compositionend", onCompEnd, true);
    window.addEventListener("blur", onBlur, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("compositionstart", onCompStart, true);
      window.removeEventListener("compositionend", onCompEnd, true);
      window.removeEventListener("blur", onBlur, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, []);

  const searchImeHandlers = useImeSafeHandlers(
    useCallback(
      (e: KeyboardEvent<HTMLElement>) => {
        if (e.key === "ArrowDown") {
          e.preventDefault();
          setSelectedIndex((i) => Math.min(i + 1, Math.max(hits.length - 1, 0)));
        } else if (e.key === "ArrowUp") {
          e.preventDefault();
          setSelectedIndex((i) => Math.max(i - 1, 0));
        } else if (e.key === "Tab" && !e.shiftKey && firstVarInputRef.current) {
          e.preventDefault();
          firstVarInputRef.current.focus();
        } else if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
          e.preventDefault();
          if (activeSummary || searchPendingRef.current) {
            // Never pass stale quickStream text when search is pending (#41 Med#1)
            const textOverride = searchPendingRef.current ? undefined : quickStream?.text;
            void pasteRendered(textOverride);
          }
        }
      },
      [activeSummary, hits.length, pasteRendered, quickStream],
    ),
  );

  const singleLineVarImeHandlers = useImeSafeHandlers(
    useCallback(
      (e: KeyboardEvent<HTMLElement>) => {
        if (e.key === "Enter" && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
          e.preventDefault();
          const textOverride = searchPendingRef.current ? undefined : quickStream?.text;
          void pasteRendered(textOverride);
        }
      },
      [pasteRendered, quickStream],
    ),
  );

  firstVarInputRef.current = null;
  let assignedFirstVarRef = false;
  const assignFirstVarRef = (el: HTMLElement | null) => {
    if (!assignedFirstVarRef && el) {
      firstVarInputRef.current = el;
      assignedFirstVarRef = true;
    }
  };

  // Show URL fetcher when a variable has source="url.readable" OR body references url.readable (#41 High#8)
  const hasExplicitUrlVar = Boolean(
    activeSummary?.resolved_variables.some((v) => v.source === "url.readable"),
  );
  const bodyHasDirectUrlReadable = Boolean(
    activeSummary && !hasExplicitUrlVar && activeSummary.doc.body.includes("url.readable"),
  );

  const activeModelMeta = models.find((m) => m.profile.id === quickModelId)?.profile;
  const estPromptCostUsd =
    ((renderRes?.exact_tokens ?? 0) / 1e6) * (activeModelMeta?.input_usd_per_million ?? 0.27);
  const isStreaming = Boolean(quickStream?.streaming);
  const mod = modKeyLabel();
  const alt = altKeyLabel();

  const paletteCommands = useMemo<PaletteCommand[]>(
    () => [
      {
        id: "open-studio",
        label: "打开 Studio 提示词工作台",
        group: "导航",
        shortcut: `${mod}+E`,
        keywords: "studio edit 工作台 编辑",
        action: () => onSwitchToStudio(activeSummary?.doc.frontmatter.id),
      },
      {
        id: "toggle-pin",
        label: activeSummary?.doc.frontmatter.pinned ? "取消置顶当前卡片" : "置顶当前卡片",
        group: "卡片",
        shortcut: `${mod}+P`,
        keywords: "pin star 置顶",
        action: () => void handleTogglePinActive(),
      },
      {
        id: "copy-only",
        label: "纯复制当前渲染成品（不隐藏窗口）",
        group: "动作",
        shortcut: `${mod}+⇧+C`,
        keywords: "copy 复制",
        action: () => void copyOnlyWithoutHide(),
      },
      {
        id: "quick-capture",
        label: "从剪贴板一键快捕新卡片",
        group: "新建",
        keywords: "capture clip 快捕",
        action: () => void handleQuickCaptureClick(),
      },
      {
        id: "toggle-theme",
        label: dark ? "切换为暖宣纸（浅色）主题" : "切换为午夜石墨黑曜（暗色）主题",
        group: "外观",
        keywords: "theme dark light 主题",
        action: onToggleDark,
      },
      {
        id: "open-shortcuts",
        label: "查看快捷键图鉴",
        group: "帮助",
        shortcut: `${mod}/`,
        keywords: "shortcut keymap 快捷键",
        action: () => setShortcutsOpen(true),
      },
    ],
    [
      activeSummary,
      copyOnlyWithoutHide,
      dark,
      handleQuickCaptureClick,
      handleTogglePinActive,
      mod,
      onSwitchToStudio,
      onToggleDark,
    ],
  );

  const isDesktopTauri = isTauriRuntime();
  const sensitiveCount = renderRes?.sensitive_findings.length ?? 0;

  return (
    <div
      data-testid="spotlight-view"
      className={
        isDesktopTauri
          ? "flex h-full w-full flex-col overflow-hidden"
          : "flex h-full w-full flex-col items-center justify-center p-0 lg:p-6"
      }
      style={{ backgroundColor: "var(--ink-surface-0)" }}
    >
      <div
        className={
          isDesktopTauri
            ? "flex h-full w-full flex-col overflow-hidden"
            : "ink-panel flex h-full w-full flex-col overflow-hidden lg:max-h-[640px] lg:max-w-[920px] lg:rounded-[12px]"
        }
        style={{ backgroundColor: "var(--ink-surface-2)" }}
      >
        {/* Optional Global Hotkey Conflict Banner (Tauri) */}
        {hotkeyWarning && (
          <div
            className="flex items-center gap-2 border-b px-3.5 py-1.5 text-[11px]"
            style={{
              borderColor: "var(--ink-accent-border)",
              backgroundColor: "var(--ink-accent-soft)",
              color: "var(--ink-accent-fg)",
            }}
          >
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">{hotkeyWarning}</span>
          </div>
        )}

        {/* Top Spotlight Search Bar (46px) */}
        <header
          className="flex h-[46px] shrink-0 items-center gap-2.5 border-b px-3.5"
          style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
        >
          <Search className="h-4 w-4 shrink-0" style={{ color: "var(--ink-accent-fg)" }} />
          <input
            ref={searchInputRef}
            data-testid="spotlight-search-input"
            autoFocus
            value={query}
            onChange={(e) => {
              // Immediately invalidate stale Quick Run result & in-flight stream callbacks (#41 Med#1)
              quickRunReqIdRef.current += 1;
              cancelActiveStream();
              setQuickStream(null);
              setQuickRunError(null);
              setPendingSensitiveRunPrompt(null);
              setQuery(e.target.value);
            }}
            {...searchImeHandlers}
            placeholder="拼音首字母 (dmsc / fy / zb)、短别名 (cr / rs) 或 @pin #标签 kind:skill..."
            className="min-w-0 flex-1 bg-transparent text-[13px] outline-none placeholder:text-[var(--ink-fg-faint)]"
            style={{ color: "var(--ink-fg)" }}
          />
          <button
            type="button"
            data-testid="quick-capture-btn"
            disabled={quickCapturing}
            onClick={() => void handleQuickCaptureClick()}
            className="ink-btn shrink-0 px-2 py-1 text-[11.5px] font-medium"
            title="从当前剪贴板一键捕获为提示词卡片"
          >
            <Clipboard className="h-3.5 w-3.5" />
            <span className="hidden sm:inline">{quickCapturing ? "捕获中..." : "剪贴板快捕"}</span>
          </button>
          <button
            type="button"
            data-testid="open-studio-btn"
            onClick={() => onSwitchToStudio(activeSummary?.doc.frontmatter.id)}
            className="ink-btn shrink-0 px-2.5 py-1 text-[11.5px] font-medium"
            title={`进入工作台 (${mod}+E)`}
          >
            <LayoutGrid className="h-3.5 w-3.5" />
            <span>工作台</span>
          </button>
          <button
            type="button"
            data-testid="theme-toggle-btn"
            onClick={onToggleDark}
            className="ink-btn shrink-0 p-1.5"
            title="切换午夜石墨黑曜 / 暖宣纸主题"
            aria-label="切换主题"
          >
            {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
          </button>
        </header>

        {/* Lightweight Single-Line Filter Strip (28px) */}
        <div
          className="flex h-7 shrink-0 items-center justify-between gap-2 border-b px-3 text-[11px]"
          style={{ borderColor: "var(--ink-border-subtle)", backgroundColor: "var(--ink-surface-1)" }}
        >
          <div className="flex min-w-0 flex-nowrap items-center gap-1 overflow-x-auto">
            {(
              [
                { id: "all", label: "全部" },
                { id: "pinned", label: "置顶", icon: Star },
                { id: "frequent", label: "常用", icon: Flame },
              ] as const
            ).map((f) => {
              const active = chipFilter === f.id && !activeTagFilter;
              const Icon = "icon" in f ? f.icon : null;
              return (
                <button
                  key={f.id}
                  type="button"
                  data-testid={`spotlight-filter-${f.id}`}
                  onClick={() => {
                    setChipFilter(f.id);
                    setActiveTagFilter(null);
                  }}
                  className="flex shrink-0 items-center gap-1 rounded-[4px] px-2 py-0.5 font-medium transition"
                  style={{
                    backgroundColor: active ? "var(--ink-accent-soft)" : "transparent",
                    color: active ? "var(--ink-accent-fg)" : "var(--ink-fg-muted)",
                  }}
                >
                  {Icon && <Icon className="h-2.5 w-2.5" />}
                  {f.label}
                </button>
              );
            })}
            <span className="mx-0.5 h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />
            {topTags.map((tag) => {
              const active = activeTagFilter === tag;
              return (
                <button
                  key={tag}
                  type="button"
                  onClick={() => setActiveTagFilter((prev) => (prev === tag ? null : tag))}
                  className="shrink-0 rounded-[4px] px-1.5 py-0.5 font-mono text-[10.5px] transition"
                  style={{
                    backgroundColor: active ? "var(--ink-include-bg)" : "transparent",
                    color: active ? "var(--ink-include-fg)" : "var(--ink-fg-faint)",
                  }}
                >
                  #{tag}
                </button>
              );
            })}
          </div>
          <span
            className="ink-num hidden shrink-0 font-mono text-[10px] sm:inline"
            style={{ color: "var(--ink-fg-faint)" }}
          >
            {alt}+1–9 直贴 · {mod}+K 命令
          </span>
        </div>

        {/* Main Split Body: Fixed Left Column (244px / 296px) + Flexible Right Pane */}
        <div className="flex min-h-0 flex-1">
          {/* Left Result List */}
          <section
            className="w-[244px] shrink-0 overflow-y-auto border-r p-2 lg:w-[296px]"
            style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
          >
            {searchError && (
              <div
                className="mb-2 rounded-[6px] border p-2 text-xs"
                style={{
                  borderColor: "var(--ink-danger)",
                  backgroundColor: "var(--ink-danger-soft)",
                  color: "var(--ink-danger-fg)",
                }}
              >
                检索异常：{searchError}
              </div>
            )}
            {hits.map((hit, idx) => {
              const selected = activeSummary?.doc.frontmatter.id === hit.id;
              return (
                <button
                  key={hit.id}
                  ref={(el) => {
                    itemRefs.current[idx] = el;
                  }}
                  type="button"
                  tabIndex={-1}
                  data-testid={`spotlight-item-${hit.id}`}
                  onClick={() => setSelectedIndex(idx)}
                  className="mb-1 flex w-full items-center justify-between gap-2 rounded-[6px] border px-2.5 py-2 text-left transition"
                  style={{
                    borderColor: selected ? "var(--ink-accent-border)" : "transparent",
                    backgroundColor: selected ? "var(--ink-surface-3)" : "transparent",
                    boxShadow: selected ? "inset 0 1px 0 var(--ink-specular)" : "none",
                  }}
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      {hit.pinned && (
                        <Star
                          className="h-3 w-3 shrink-0 fill-current"
                          style={{ color: "var(--ink-accent-fg)" }}
                        />
                      )}
                      <span className="truncate text-[12.5px] font-medium" style={{ color: "var(--ink-fg)" }}>
                        {renderHighlightedTitle(hit.title, hit.title_highlights)}
                      </span>
                    </div>
                    <div
                      className="mt-1 flex items-center gap-1.5 text-[10.5px]"
                      style={{ color: "var(--ink-fg-muted)" }}
                    >
                      <span
                        className="rounded-[3px] border px-1 py-0 font-mono text-[9.5px] uppercase leading-[15px]"
                        style={{
                          borderColor: "var(--ink-border)",
                          color: "var(--ink-fg-secondary)",
                        }}
                      >
                        {hit.kind}
                      </span>
                      {hit.tags.slice(0, 2).map((t) => (
                        <span key={t} className="truncate">
                          #{t}
                        </span>
                      ))}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    {idx < 9 && !hit.alias && (
                      <span
                        className="ink-num font-mono text-[10px]"
                        style={{ color: "var(--ink-fg-faint)" }}
                      >
                        {idx + 1}
                      </span>
                    )}
                    {hit.alias && <kbd className="ink-kbd-accent">{hit.alias}</kbd>}
                  </div>
                </button>
              );
            })}
            {hits.length === 0 && !searchError && (
              <div className="px-4 py-8 text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
                未找到匹配提示词，试试输入 cr / fy / zb，或按 Esc 清空筛选
              </div>
            )}
          </section>

          {/* Right Detail, Variable Chips & Live Preview / Streaming Answer */}
          <section className="flex min-w-0 flex-1 flex-col p-3.5">
            {activeSummary ? (
              <>
                {/* Card Header + Compact Git Chip */}
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span
                        className="shrink-0 rounded-[4px] border px-1.5 py-0.5 font-mono text-[10px] font-semibold uppercase"
                        style={{
                          borderColor: "var(--ink-accent-border)",
                          backgroundColor: "var(--ink-accent-soft)",
                          color: "var(--ink-accent-fg)",
                        }}
                      >
                        {activeSummary.doc.frontmatter.kind}
                      </span>
                      <h1 className="truncate text-sm font-bold" style={{ color: "var(--ink-fg)" }}>
                        {activeSummary.doc.frontmatter.title}
                      </h1>
                      <button
                        type="button"
                        data-testid="spotlight-pin-btn"
                        onClick={() => void handleTogglePinActive()}
                        className="shrink-0 rounded-[4px] p-1 transition hover:bg-[var(--ink-hover-bg)]"
                        title={`置顶/取消置顶 (${mod}+P)`}
                        aria-label="置顶当前卡片"
                      >
                        <Star
                          className="h-3.5 w-3.5"
                          style={{
                            color: activeSummary.doc.frontmatter.pinned
                              ? "var(--ink-accent-fg)"
                              : "var(--ink-fg-faint)",
                            fill: activeSummary.doc.frontmatter.pinned ? "currentColor" : "none",
                          }}
                        />
                      </button>
                    </div>
                    {activeSummary.doc.frontmatter.description && (
                      <p className="mt-0.5 truncate text-[11.5px]" style={{ color: "var(--ink-fg-muted)" }}>
                        {activeSummary.doc.frontmatter.description}
                      </p>
                    )}
                  </div>

                  {/* Clean Single-Line Git Chip (no overlap / truncation) */}
                  <div className="flex shrink-0 items-center gap-1">
                    {!isDesktopTauri ? (
                      <div className="relative">
                        <GitBranch
                          className="pointer-events-none absolute left-2 top-1/2 h-3 w-3 -translate-y-1/2"
                          style={{ color: "var(--ink-include-fg)" }}
                        />
                        <select
                          aria-label="固定 Git 项目"
                          value={
                            pinnedProject &&
                            DEFAULT_PINNED_GIT_PROJECTS.some((p) => p.path === pinnedProject.path)
                              ? pinnedProject.path
                              : "__custom__"
                          }
                          onChange={(e) => {
                            if (e.target.value === "__custom__") {
                              setCustomGitOpen(true);
                              return;
                            }
                            const found = DEFAULT_PINNED_GIT_PROJECTS.find(
                              (p) => p.path === e.target.value,
                            );
                            if (found) void loadGitRepo(found.path, found.name);
                          }}
                          className="ink-select max-w-[168px] truncate py-1 pl-6 pr-6 font-mono text-[11px]"
                        >
                          {DEFAULT_PINNED_GIT_PROJECTS.map((p) => (
                            <option key={p.path} value={p.path}>
                              {p.name} · {p.branch}
                            </option>
                          ))}
                          {pinnedProject &&
                            !DEFAULT_PINNED_GIT_PROJECTS.some((p) => p.path === pinnedProject.path) && (
                              <option value="__custom__">
                                {pinnedProject.name} · {pinnedProject.branch}
                              </option>
                            )}
                        </select>
                        <ChevronDown
                          className="pointer-events-none absolute right-1.5 top-1/2 h-3 w-3 -translate-y-1/2"
                          style={{ color: "var(--ink-fg-muted)" }}
                        />
                      </div>
                    ) : (
                      <button
                        type="button"
                        onClick={() => setCustomGitOpen((v) => !v)}
                        className="ink-btn max-w-[168px] px-2 py-1 font-mono text-[11px]"
                        title="绑定本地 Git 仓库以注入 {{git.diff}}"
                      >
                        <GitBranch className="h-3 w-3 shrink-0" style={{ color: "var(--ink-include-fg)" }} />
                        <span className="truncate">
                          {pinnedProject
                            ? `${pinnedProject.name} · ${pinnedProject.branch}`
                            : "绑定 Git 仓库"}
                        </span>
                      </button>
                    )}

                    <button
                      type="button"
                      data-testid="toggle-custom-git-btn"
                      onClick={() => setCustomGitOpen((v) => !v)}
                      className="ink-btn p-1.5"
                      style={
                        customGitOpen
                          ? { borderColor: "var(--ink-include-border)", color: "var(--ink-include-fg)" }
                          : undefined
                      }
                      title="指定本地 Git 仓库路径"
                      aria-label="指定本地 Git 仓库路径"
                    >
                      <FolderGit2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>

                {customGitOpen && (
                  <div className="mt-2 flex items-center gap-1.5">
                    <input
                      data-testid="git-repo-path-input"
                      value={customGitInput}
                      onChange={(e) => setCustomGitInput(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                          e.preventDefault();
                          void loadGitRepo(customGitInput);
                        }
                      }}
                      placeholder="输入本地 Git 仓库绝对路径（如 /path/to/repo）"
                      className="ink-input min-w-0 flex-1 px-2.5 py-1 font-mono text-[11px]"
                    />
                    <button
                      type="button"
                      data-testid="load-git-repo-btn"
                      disabled={gitLoading}
                      onClick={() => void loadGitRepo(customGitInput)}
                      className="ink-btn-primary shrink-0 px-2.5 py-1 text-[11px]"
                    >
                      {gitLoading ? "读取中..." : "读取 Diff"}
                    </button>
                  </div>
                )}
                {gitError && (
                  <div className="mt-1 text-[11px]" style={{ color: "var(--ink-danger-fg)" }}>
                    Git 仓库读取失败：{gitError}
                  </div>
                )}

                {/* Visual Variable Chips Form (bounded height so preview stays visible) */}
                {(activeSummary.resolved_variables.length > 0 || bodyHasDirectUrlReadable) && (
                  <div
                    data-testid="variable-chips-form"
                    className="ink-panel mt-2.5 max-h-[172px] space-y-2 overflow-y-auto rounded-[8px] p-2.5"
                    style={{ backgroundColor: "var(--ink-surface-1)" }}
                  >
                    {bodyHasDirectUrlReadable && (
                      <div className="space-y-1">
                        <div className="flex items-center justify-between text-[11px]">
                          <span className="font-medium" style={{ color: "var(--ink-include-fg)" }}>
                            网页正文抓取
                            <span className="ml-1.5 font-mono opacity-75">{"{{ url.readable }}"}</span>
                          </span>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <div className="relative flex min-w-0 flex-1 items-center">
                            <Globe
                              className="pointer-events-none absolute left-2 h-3 w-3"
                              style={{ color: "var(--ink-include-fg)" }}
                            />
                            <input
                              ref={assignFirstVarRef}
                              data-testid="url-readable-input"
                              value={urlInput}
                              onChange={(e) => setUrlInput(e.target.value)}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                                  e.preventDefault();
                                  void handleFetchUrl();
                                }
                              }}
                              placeholder="粘贴 https:// 网页地址，安全抓取干净正文..."
                              className="ink-input w-full py-1 pl-6 pr-2 font-mono text-[11px]"
                            />
                          </div>
                          <button
                            type="button"
                            data-testid="fetch-url-btn"
                            disabled={urlFetching}
                            onClick={() => void handleFetchUrl()}
                            className="ink-btn-primary shrink-0 px-2.5 py-1 text-[11px]"
                          >
                            {urlFetching && <Loader2 className="h-3 w-3 animate-spin" />}
                            {urlFetching ? "抓取中..." : "抓取正文"}
                          </button>
                        </div>
                        {urlError && (
                          <div className="text-[11px]" style={{ color: "var(--ink-danger-fg)" }}>
                            网页抓取失败：{urlError}
                          </div>
                        )}
                      </div>
                    )}

                    {activeSummary.resolved_variables.map((v) => (
                      <div key={v.name} className="space-y-1">
                        <div className="flex items-center justify-between text-[11px]">
                          <span className="font-medium" style={{ color: "var(--ink-accent-fg)" }}>
                            {v.label || v.name}
                            <span
                              className="ml-1.5 font-mono text-[10.5px]"
                              style={{ color: "var(--ink-fg-faint)" }}
                            >{`{{${v.name}}}`}</span>
                          </span>
                          {v.source && (
                            <span
                              className="rounded-[4px] border px-1.5 py-0 font-mono text-[10px]"
                              style={{
                                borderColor: "var(--ink-include-border)",
                                backgroundColor: "var(--ink-include-bg)",
                                color: "var(--ink-include-fg)",
                              }}
                            >
                              auto: {v.source}
                            </span>
                          )}
                        </div>

                        {v.source === "url.readable" && (
                          <div className="space-y-1">
                            <div className="flex items-center gap-1.5">
                              <div className="relative flex min-w-0 flex-1 items-center">
                                <Globe
                                  className="pointer-events-none absolute left-2 h-3 w-3"
                                  style={{ color: "var(--ink-include-fg)" }}
                                />
                                <input
                                  ref={assignFirstVarRef}
                                  data-testid="url-readable-input"
                                  value={urlInput}
                                  onChange={(e) => setUrlInput(e.target.value)}
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                                      e.preventDefault();
                                      void handleFetchUrl(v.name);
                                    }
                                  }}
                                  placeholder="粘贴 https:// 网页地址，一键抓取干净正文..."
                                  className="ink-input w-full py-1 pl-6 pr-2 font-mono text-[11px]"
                                />
                              </div>
                              <button
                                type="button"
                                data-testid="fetch-url-btn"
                                disabled={urlFetching}
                                onClick={() => void handleFetchUrl(v.name)}
                                className="ink-btn-primary shrink-0 px-2.5 py-1 text-[11px]"
                              >
                                {urlFetching && <Loader2 className="h-3 w-3 animate-spin" />}
                                {urlFetching ? "抓取中..." : "抓取正文"}
                              </button>
                            </div>
                            {urlError && (
                              <div className="text-[11px]" style={{ color: "var(--ink-danger-fg)" }}>
                                网页抓取失败：{urlError}
                              </div>
                            )}
                          </div>
                        )}

                        {v.type === "select" && v.options.length > 0 ? (
                          <div className="flex flex-wrap gap-1">
                            {v.options.map((opt) => {
                              const selected = varValues[v.name] === opt;
                              return (
                                <button
                                  key={opt}
                                  type="button"
                                  onClick={() => updateVar(v.name, opt, v.source, v.remember)}
                                  className="rounded-[5px] border px-2 py-0.5 text-[11.5px] font-medium transition"
                                  style={{
                                    borderColor: selected ? "var(--ink-accent)" : "var(--ink-border)",
                                    backgroundColor: selected
                                      ? "var(--ink-accent)"
                                      : "var(--ink-surface-2)",
                                    color: selected
                                      ? "var(--ink-accent-on)"
                                      : "var(--ink-fg-secondary)",
                                  }}
                                >
                                  {opt}
                                </button>
                              );
                            })}
                          </div>
                        ) : v.type === "textarea" ? (
                          <textarea
                            ref={assignFirstVarRef}
                            rows={2}
                            data-testid={`var-input-${v.name}`}
                            value={varValues[v.name] ?? ""}
                            onChange={(e) => updateVar(v.name, e.target.value, v.source, v.remember)}
                            className="ink-input w-full px-2.5 py-1.5 font-mono text-xs"
                          />
                        ) : (
                          <input
                            ref={assignFirstVarRef}
                            data-testid={`var-input-${v.name}`}
                            value={varValues[v.name] ?? ""}
                            onChange={(e) => updateVar(v.name, e.target.value, v.source, v.remember)}
                            {...singleLineVarImeHandlers}
                            className="ink-input w-full px-2.5 py-1 text-xs"
                          />
                        )}
                      </div>
                    ))}
                  </div>
                )}

                {/* Privacy Shield Red Warning + 1-Click Redact */}
                {sensitiveCount > 0 && renderRes && (
                  <div
                    data-testid="privacy-shield-banner"
                    className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-[6px] border px-2.5 py-1.5 text-[11.5px]"
                    style={{
                      borderColor: "var(--ink-danger)",
                      backgroundColor: "var(--ink-danger-soft)",
                      color: "var(--ink-danger-fg)",
                    }}
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-1.5">
                      <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                      <span className="truncate">
                        隐私脱敏盾：检测到 {sensitiveCount} 处敏感信息（
                        {renderRes.sensitive_findings.map((f) => f.preview).join("、")}）
                      </span>
                    </div>
                    <button
                      type="button"
                      data-testid="redact-and-paste-btn"
                      disabled={redacting}
                      onClick={() => void handleRedactAndPaste()}
                      className="flex shrink-0 items-center gap-1 rounded-[5px] px-2 py-0.5 text-[11px] font-semibold text-white transition disabled:opacity-50"
                      style={{ backgroundColor: "var(--ink-danger)" }}
                    >
                      <ShieldCheck className="h-3 w-3" />
                      {redacting ? "脱敏中..." : "脱敏并上屏"}
                    </button>
                  </div>
                )}

                {/* Privacy Confirmation Before Cloud Quick-Run (#41 Med#8) */}
                {pendingSensitiveRunPrompt && (
                  <div
                    data-testid="sensitive-quickrun-confirm"
                    className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-[6px] border px-2.5 py-1.5 text-[11.5px]"
                    style={{
                      borderColor: "var(--ink-accent)",
                      backgroundColor: "var(--ink-accent-soft)",
                      color: "var(--ink-accent-fg)",
                    }}
                  >
                    <span>内容含敏感信息，是否先脱敏后再发给云端模型？</span>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        data-testid="confirm-redacted-quickrun-btn"
                        disabled={isStreaming}
                        onClick={() => void confirmSensitiveQuickRun(true)}
                        className="ink-btn-primary px-2 py-0.5 text-[11px]"
                      >
                        脱敏后直出
                      </button>
                      <button
                        type="button"
                        disabled={isStreaming}
                        onClick={() => void confirmSensitiveQuickRun(false)}
                        className="ink-btn px-2 py-0.5 text-[11px]"
                      >
                        仍原文发送
                      </button>
                      <button
                        type="button"
                        onClick={() => setPendingSensitiveRunPrompt(null)}
                        className="ink-btn px-2 py-0.5 text-[11px]"
                      >
                        取消
                      </button>
                    </div>
                  </div>
                )}

                {renderError && (
                  <div
                    data-testid="render-error-banner"
                    className="mt-2 flex items-start gap-2 rounded-[6px] border px-2.5 py-1.5 text-[11.5px]"
                    style={{
                      borderColor: "var(--ink-danger)",
                      backgroundColor: "var(--ink-danger-soft)",
                      color: "var(--ink-danger-fg)",
                    }}
                  >
                    <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                    <div className="min-w-0 break-words">
                      <span className="font-semibold">模板语法错误：</span>
                      <span className="font-mono text-[11px]">{renderError}</span>
                    </div>
                  </div>
                )}

                {quickRunError && (
                  <div
                    data-testid="quick-run-error-banner"
                    className="mt-2 flex items-center justify-between gap-2 rounded-[6px] border px-2.5 py-1.5 text-[11.5px]"
                    style={{
                      borderColor: "var(--ink-danger)",
                      backgroundColor: "var(--ink-danger-soft)",
                      color: "var(--ink-danger-fg)",
                    }}
                  >
                    <span className="min-w-0 truncate font-mono text-[11px]">
                      直出失败：{quickRunError}
                    </span>
                    <button
                      type="button"
                      onClick={() => setQuickRunError(null)}
                      className="ink-btn shrink-0 px-2 py-0.5 text-[10.5px]"
                    >
                      关闭
                    </button>
                  </div>
                )}

                {/* Rendered Preview OR Live Streaming Quick-Run Answer */}
                <div className="mt-2.5 min-h-[112px] flex-1 overflow-y-auto">
                  {quickStream ? (
                    <div
                      data-testid="quick-run-result"
                      className="ink-panel h-full overflow-y-auto rounded-[8px] p-3"
                      style={{
                        borderColor: "var(--ink-accent-border)",
                        backgroundColor: "var(--ink-surface-1)",
                      }}
                    >
                      <div className="mb-2 flex items-center justify-between gap-2 text-[11px]">
                        <div className="flex items-center gap-1.5">
                          <span
                            className={`ink-led ${quickStream.streaming ? "ink-led-accent" : "ink-led-ok"}`}
                          />
                          <span className="font-semibold" style={{ color: "var(--ink-accent-fg)" }}>
                            {quickStream.displayName}
                          </span>
                          {quickStream.cancelled && (
                            <span
                              className="rounded-[3px] px-1 font-mono text-[10px]"
                              style={{
                                backgroundColor: "var(--ink-surface-0)",
                                color: "var(--ink-fg-muted)",
                              }}
                            >
                              已中止 · 保留已生成内容
                            </span>
                          )}
                        </div>
                        <span
                          className="ink-num font-mono text-[10.5px]"
                          style={{ color: "var(--ink-fg-muted)" }}
                        >
                          TTFT {quickStream.ttftMs}ms · {quickStream.tps.toFixed(1)} tok/s · $
                          {quickStream.costUsd.toFixed(5)}
                        </span>
                      </div>
                      <pre
                        className="whitespace-pre-wrap break-words font-sans text-xs leading-relaxed"
                        style={{ color: "var(--ink-fg)" }}
                      >
                        {quickStream.text || (quickStream.streaming ? "连接模型首字中..." : "")}
                        {quickStream.streaming && <span className="ink-stream-cursor" />}
                      </pre>
                    </div>
                  ) : renderError ? (
                    <div
                      data-testid="spotlight-preview"
                      className="rounded-[8px] border p-3.5 text-xs"
                      style={{
                        borderColor: "var(--ink-border)",
                        backgroundColor: "var(--ink-surface-0)",
                        color: "var(--ink-fg-muted)",
                      }}
                    >
                      请点击右上角「工作台」修复模板语法后重试。
                    </div>
                  ) : (
                    <pre
                      data-testid="spotlight-preview"
                      className="min-h-full whitespace-pre-wrap break-words rounded-[8px] border p-3 font-mono text-xs leading-relaxed"
                      style={{
                        borderColor: "var(--ink-border)",
                        backgroundColor: "var(--ink-surface-0)",
                        color: "var(--ink-fg-secondary)",
                      }}
                    >
                      {renderRes ? renderRes.rendered : "正在渲染实时预览..."}
                    </pre>
                  )}
                </div>
              </>
            ) : (
              <div className="m-auto text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
                <p>没有选中的提示词卡片</p>
                <p className="mt-1" style={{ color: "var(--ink-fg-faint)" }}>
                  按 Esc 清空筛选，或点击右上角「工作台」新建卡片
                </p>
              </div>
            )}
          </section>
        </div>

        {/* Full-Width Single-Line 38px Raycast Telemetry & Action HUD */}
        <footer
          className="flex h-[38px] shrink-0 items-center justify-between gap-2 border-t px-3 text-[11px]"
          style={{
            borderColor: "var(--ink-border)",
            backgroundColor: "var(--ink-surface-0)",
            color: "var(--ink-fg-muted)",
          }}
        >
          {/* Left telemetry / inline toast overlay */}
          <div className="flex min-w-0 items-center gap-2 overflow-hidden">
            {toast ? (
              <span
                className="flex min-w-0 items-center gap-1.5 truncate font-medium"
                style={{
                  color: toast.tone === "error" ? "var(--ink-danger-fg)" : "var(--ink-ok-fg)",
                }}
              >
                <Check className="h-3.5 w-3.5 shrink-0" />
                <span className="truncate">{toast.text}</span>
              </span>
            ) : (
              <>
                <span className="flex shrink-0 items-center gap-1.5 font-mono">
                  <span className={`ink-led ${sensitiveCount > 0 ? "ink-led-danger" : "ink-led-ok"}`} />
                  <span
                    className="hidden sm:inline"
                    style={{ color: sensitiveCount > 0 ? "var(--ink-danger-fg)" : "var(--ink-ok-fg)" }}
                  >
                    {sensitiveCount > 0 ? `${sensitiveCount} 敏感` : "Shield"}
                  </span>
                </span>
                <span className="h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />
                <span
                  data-testid="token-radar"
                  className="ink-num shrink-0 font-mono"
                  style={{ color: "var(--ink-fg-secondary)" }}
                >
                  {renderRes?.exact_tokens ?? 0} tok
                  <span className="hidden md:inline" style={{ color: "var(--ink-fg-faint)" }}>
                    {" "}
                    · ~${estPromptCostUsd.toFixed(5)}
                  </span>
                </span>
                {models.length > 0 && (
                  <>
                    <span className="h-3 w-px shrink-0" style={{ backgroundColor: "var(--ink-border)" }} />
                    <div className="relative shrink-0">
                      <select
                        aria-label="原地直出模型"
                        value={quickModelId}
                        onChange={(e) => {
                          userPickedModelRef.current = true;
                          setQuickModelId(e.target.value);
                        }}
                        className="ink-select max-w-[138px] truncate py-0.5 pl-2 pr-5 font-mono text-[10.5px]"
                      >
                        {models.map((m) => (
                          <option key={m.profile.id} value={m.profile.id}>
                            {m.profile.display_name}
                            {m.has_api_key ? "" : " (未配Key)"}
                          </option>
                        ))}
                      </select>
                      <ChevronDown
                        className="pointer-events-none absolute right-1.5 top-1/2 h-2.5 w-2.5 -translate-y-1/2"
                        style={{ color: "var(--ink-fg-muted)" }}
                      />
                    </div>
                  </>
                )}
                <button
                  type="button"
                  onClick={() => setShortcutsOpen(true)}
                  className="hidden shrink-0 items-center sm:inline-flex"
                  title="快捷键图鉴"
                >
                  <kbd className="ink-kbd">{mod === "⌘" ? "⌘/" : "Ctrl+/"}</kbd>
                </button>
              </>
            )}
          </div>

          {/* Right single-line action buttons */}
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              data-testid="quick-run-btn"
              disabled={!activeSummary || Boolean(renderError)}
              onClick={() => void triggerQuickRun(false)}
              className="ink-btn px-2.5 py-1 text-[11.5px] font-medium"
              style={
                isStreaming
                  ? {
                      borderColor: "var(--ink-danger)",
                      backgroundColor: "var(--ink-danger-soft)",
                      color: "var(--ink-danger-fg)",
                    }
                  : undefined
              }
            >
              {isStreaming ? (
                <>
                  <Square className="h-3 w-3 fill-current" />
                  <span>停止</span>
                  <kbd className="ink-kbd">Esc</kbd>
                </>
              ) : (
                <>
                  <Zap className="h-3 w-3" style={{ color: "var(--ink-accent-fg)" }} />
                  <span>原地直出</span>
                  <kbd className="ink-kbd hidden sm:inline-flex">{mod}↵</kbd>
                </>
              )}
            </button>
            <button
              type="button"
              data-testid="paste-now-btn"
              disabled={!activeSummary || (Boolean(renderError) && !quickStream?.text)}
              onClick={() =>
                void pasteRendered(searchPendingRef.current ? undefined : quickStream?.text)
              }
              className="ink-btn-primary px-3 py-1 text-[11.5px]"
            >
              <Copy className="h-3 w-3" />
              <span>{quickStream?.text ? "贴回 AI 成品" : "无损上屏"}</span>
              <kbd className="ink-kbd-on-accent">↵</kbd>
            </button>
          </div>
        </footer>
      </div>

      <CommandPaletteModal
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        commands={paletteCommands}
        assets={assets}
        onSelectAsset={(assetId) => {
          pendingSelectAssetIdRef.current = assetId;
          const hadFilter =
            query.trim().length > 0 || chipFilter !== "all" || activeTagFilter !== null;
          if (hadFilter) {
            setQuery("");
            setChipFilter("all");
            setActiveTagFilter(null);
          } else {
            const idx = hits.findIndex((h) => h.id === assetId);
            if (idx >= 0) {
              pendingSelectAssetIdRef.current = null;
              setSelectedIndex(idx);
            }
          }
        }}
      />

      <ShortcutCheatsheetModal open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
    </div>
  );
}
