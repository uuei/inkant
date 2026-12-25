import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import {
  AlertTriangle,
  Check,
  Clipboard,
  Command,
  Copy,
  FolderGit2,
  GitBranch,
  Globe,
  LayoutGrid,
  Loader2,
  Moon,
  Search,
  ShieldCheck,
  Sparkles,
  Sun,
  Zap,
} from "lucide-react";
import { useImeSafeHandlers } from "../hooks/useImeSafeKeydown";
import { useTimedToast } from "../hooks/useTimedToast";
import { DEFAULT_PINNED_GIT_PROJECTS, inkantApi, isTauriRuntime } from "../lib/bridge";
import type {
  AssetSummary,
  CompletionResult,
  ModelProfileStatus,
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
const PINNED_GIT_STORAGE_KEY = "inkant:pinned-git-path:v1";
const RENDER_DEBOUNCE_MS = 80;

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
        className="rounded bg-amber-500/25 px-0.5 text-amber-800 dark:text-amber-300"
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

function loadInitialPinnedProject(): PinnedGitProject {
  try {
    const savedPath = window.localStorage.getItem(PINNED_GIT_STORAGE_KEY);
    if (savedPath && savedPath.trim()) {
      const preset = DEFAULT_PINNED_GIT_PROJECTS.find((p) => p.path === savedPath);
      if (preset) return preset;
      const tail = savedPath.split(/[/\\]/).filter(Boolean).pop() ?? savedPath;
      return { name: tail, path: savedPath, branch: "HEAD", sampleDiff: "" };
    }
  } catch {
    // ignore storage restrictions
  }
  return DEFAULT_PINNED_GIT_PROJECTS[0];
}

function buildInitialVarValues(
  summary: AssetSummary,
  clipboard: string,
  pinnedGit: PinnedGitProject,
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
      next[v.name] = pinnedGit.sampleDiff;
    } else if (v.source === "url.readable" && readableUrl) {
      next[v.name] = readableUrl;
    } else if (Object.prototype.hasOwnProperty.call(remembered, storageKey)) {
      next[v.name] = remembered[storageKey];
    } else if (v.default) {
      next[v.name] = v.default;
    } else {
      next[v.name] = "";
    }
  }
  return next;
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
  const [searchError, setSearchError] = useState<string | null>(null);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [varValues, setVarValues] = useState<Record<string, string>>({});
  const [varsReadyForId, setVarsReadyForId] = useState<string | null>(null);
  const [clipboardText, setClipboardText] = useState("fn process(v: &mut Vec<u8>) { v.push(1); }");
  const [pinnedProject, setPinnedProject] = useState<PinnedGitProject>(loadInitialPinnedProject);
  const [customGitOpen, setCustomGitOpen] = useState(false);
  const [customGitInput, setCustomGitInput] = useState(pinnedProject.path);
  const [gitLoading, setGitLoading] = useState(false);
  const [gitError, setGitError] = useState<string | null>(null);

  const [urlInput, setUrlInput] = useState("");
  const [readableUrlText, setReadableUrlText] = useState("");
  const [urlFetching, setUrlFetching] = useState(false);
  const [urlError, setUrlError] = useState<string | null>(null);

  const [renderRes, setRenderRes] = useState<RenderResponse | null>(null);
  const [renderError, setRenderError] = useState<string | null>(null);
  const [quickRunResult, setQuickRunResult] = useState<CompletionResult | null>(null);
  const [quickRunError, setQuickRunError] = useState<string | null>(null);
  const [quickRunning, setQuickRunning] = useState(false);
  const [quickModelId, setQuickModelId] = useState("deepseek-chat");
  const [models, setModels] = useState<ModelProfileStatus[]>([]);
  const [redacting, setRedacting] = useState(false);

  const { toast, showToast } = useTimedToast(2400);

  // Monotonic request guards & pending flags for race-free async operations
  const searchReqIdRef = useRef(0);
  const searchPendingRef = useRef(false);
  const renderReqIdRef = useRef(0);
  const renderPendingRef = useRef(false);
  const renderResForIdRef = useRef<string | null>(null);
  const quickRunReqIdRef = useRef(0);
  const quickRunningRef = useRef(false);
  const pastingRef = useRef(false);
  const lastRenderedIdRef = useRef<string | null>(null);
  const editedClipboardVarRef = useRef(false);
  const wasHiddenOrResetRef = useRef(false);
  const userPickedModelRef = useRef(false);

  // Component-level IME refs so query/var updates NEVER reset active Chinese composition state
  const winComposingRef = useRef(false);
  const winLastCompositionEndRef = useRef(0);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const firstVarInputRef = useRef<HTMLElement | null>(null);

  // Latest-state refs for stable callbacks & window event listeners
  const assetsRef = useRef(assets);
  assetsRef.current = assets;
  const queryRef = useRef(query);
  queryRef.current = query;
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
  const quickRunResultRef = useRef(quickRunResult);
  quickRunResultRef.current = quickRunResult;
  const quickRunErrorRef = useRef(quickRunError);
  quickRunErrorRef.current = quickRunError;

  // Refresh model profiles (used on mount and whenever resident Spotlight is re-shown)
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

  // Search assets with monotonic request ID guard
  useEffect(() => {
    const reqId = ++searchReqIdRef.current;
    searchPendingRef.current = true;
    void inkantApi
      .searchAssets(query)
      .then((res) => {
        if (reqId !== searchReqIdRef.current) return;
        searchPendingRef.current = false;
        setHits(res);
        setSelectedIndex(0);
        setSearchError(null);
      })
      .catch((err) => {
        if (reqId !== searchReqIdRef.current) return;
        searchPendingRef.current = false;
        setHits([]);
        setSelectedIndex(0);
        setSearchError(String(err));
      });
  }, [query, assets]);

  // Zero-hit query MUST yield null activeSummary (never fall back to assets[0])
  const hasQuery = query.trim().length > 0;
  const activeHit = hits[selectedIndex] ?? hits[0] ?? null;
  const activeSummary = useMemo(() => {
    if (hasQuery && hits.length === 0) return null;
    if (activeHit) {
      return assets.find((a) => a.doc.frontmatter.id === activeHit.id) ?? null;
    }
    return hasQuery ? null : (assets[0] ?? null);
  }, [assets, activeHit, hasQuery, hits.length]);

  const activeId = activeSummary?.doc.frontmatter.id ?? null;
  const activeSummaryRef = useRef(activeSummary);
  activeSummaryRef.current = activeSummary;

  const syncClipboard = useCallback((forceOverwrite = false) => {
    void inkantApi
      .readClipboardText()
      .then((text) => {
        if (!text) return;
        setClipboardText(text);
        clipboardTextRef.current = text;
        const summary = activeSummaryRef.current;
        if (!summary || (!forceOverwrite && editedClipboardVarRef.current)) return;
        const clipVars = summary.resolved_variables.filter((v) => v.source === "clipboard");
        if (clipVars.length > 0) {
          renderPendingRef.current = true;
          setVarValues((prev) => {
            const next = { ...prev };
            for (const v of clipVars) {
              next[v.name] = text;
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
    editedClipboardVarRef.current = false;
    wasHiddenOrResetRef.current = true;
    quickRunReqIdRef.current += 1;
    quickRunningRef.current = false;
    setQuickRunning(false);
    setQuickRunResult(null);
    setQuickRunError(null);
  }, []);

  const hideSpotlightAndReset = useCallback(() => {
    resetTransientSessionState();
    void inkantApi.hideSpotlightWindow();
  }, [resetTransientSessionState]);

  const hideSpotlightAndResetRef = useRef(hideSpotlightAndReset);
  hideSpotlightAndResetRef.current = hideSpotlightAndReset;

  // Initial sync + resident window re-show handling ("spotlight-shown" & window focus)
  useEffect(() => {
    let disposed = false;
    let unlistenShown: (() => void) | null = null;

    syncClipboard(false);
    refreshModels();

    const onSpotlightReShown = (alwaysFocusSearch: boolean) => {
      if (disposed) return;
      const shouldResetFocus = alwaysFocusSearch || wasHiddenOrResetRef.current;
      if (shouldResetFocus) {
        wasHiddenOrResetRef.current = false;
        editedClipboardVarRef.current = false;
        setQuickRunResult(null);
        setQuickRunError(null);
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }
      syncClipboard(shouldResetFocus);
      refreshModels();
    };

    const onWindowFocus = () => {
      onSpotlightReShown(false);
    };

    window.addEventListener("focus", onWindowFocus);

    if (isTauriRuntime()) {
      void import("@tauri-apps/api/event")
        .then(async ({ listen }) => {
          const un = await listen("spotlight-shown", () => {
            onSpotlightReShown(true);
          });
          if (disposed) {
            un();
          } else {
            unlistenShown = un;
          }
        })
        .catch(() => {
          // ignore if event bridge unavailable
        });
    }

    return () => {
      disposed = true;
      window.removeEventListener("focus", onWindowFocus);
      unlistenShown?.();
    };
  }, [syncClipboard, refreshModels]);

  // Scroll selected search hit into view when navigating with keyboard arrows
  useEffect(() => {
    itemRefs.current[selectedIndex]?.scrollIntoView({ block: "nearest" });
  }, [selectedIndex, hits.length]);

  // Initialize variable defaults & remembered inputs ONLY when selected card ID changes
  useEffect(() => {
    const summary = activeSummaryRef.current;
    // Invalidate any in-flight quick-run when switching cards
    quickRunReqIdRef.current += 1;
    quickRunningRef.current = false;
    setQuickRunning(false);
    setQuickRunResult(null);
    setQuickRunError(null);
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
  }, [activeId]);

  // Live render: wait until varValues match activeSummary.id, then delay=0 on first frame & 80ms while typing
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

    return () => {
      window.clearTimeout(timer);
    };
  }, [activeSummary, varValues, varsReadyForId, clipboardText, pinnedProject, readableUrlText]);

  const updateVar = useCallback((name: string, val: string, source?: string | null) => {
    if (source === "clipboard") {
      editedClipboardVarRef.current = true;
    }
    renderPendingRef.current = true;
    setVarValues((prev) => ({ ...prev, [name]: val }));
    const summary = activeSummaryRef.current;
    if (summary && source !== "clipboard" && source !== "git.diff") {
      try {
        const raw = window.localStorage.getItem(LAST_VARS_STORAGE_KEY);
        const map = raw ? (JSON.parse(raw) as Record<string, string>) : {};
        map[`${summary.doc.frontmatter.id}:${name}`] = val;
        window.localStorage.setItem(LAST_VARS_STORAGE_KEY, JSON.stringify(map));
      } catch {
        // ignore storage quota errors
      }
    }
  }, []);

  const loadGitRepo = useCallback(
    async (repoPath: string, displayName?: string) => {
      const trimmed = repoPath.trim();
      if (!trimmed) {
        setGitError("请输入有效的本地 Git 仓库路径");
        return;
      }
      setGitLoading(true);
      setGitError(null);
      try {
        const info = await inkantApi.readGitRepoInfo(trimmed);
        const tail = displayName ?? (trimmed.split(/[/\\]/).filter(Boolean).pop() || trimmed);
        const updated: PinnedGitProject = {
          name: tail,
          path: info.repo_path,
          branch: info.branch || "HEAD",
          sampleDiff: info.diff_preview,
        };
        renderPendingRef.current = true;
        setPinnedProject(updated);
        setCustomGitInput(info.repo_path);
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
                next[v.name] = info.diff_preview;
              }
              return next;
            });
          }
        }
        showToast(`已加载 Git 仓库 ${tail} (${updated.branch})`, "ok");
      } catch (err) {
        setGitError(String(err));
      } finally {
        setGitLoading(false);
      }
    },
    [showToast],
  );

  const handleFetchUrl = useCallback(
    async (varName: string) => {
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
        updateVar(varName, content, "url.readable");
        showToast("已安全抓取网页正文并注入变量", "ok");
      } catch (err) {
        setUrlError(String(err));
      } finally {
        setUrlFetching(false);
      }
    },
    [urlInput, updateVar, showToast],
  );

  // Flush latest search & render synchronously on demand so rapid `cr` -> `Enter`
  // NEVER pastes raw unrendered `{{ var }}` template text or stale values.
  const resolveLatestRender = useCallback(async (): Promise<{
    summary: AssetSummary;
    rendered: RenderResponse;
  } | null> => {
    let targetSummary = activeSummaryRef.current;
    if (searchPendingRef.current) {
      const freshHits = await inkantApi.searchAssets(queryRef.current);
      if (queryRef.current.trim().length > 0 && freshHits.length === 0) {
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
    if (reqId === renderReqIdRef.current) {
      renderPendingRef.current = false;
      renderResForIdRef.current = targetId;
      setRenderRes(latest);
      setRenderError(null);
    }
    return { summary: targetSummary, rendered: latest };
  }, [renderError, renderRes]);

  const pasteRendered = useCallback(
    async (textOverride?: string, successToast?: string) => {
      if (pastingRef.current) return;
      pastingRef.current = true;
      try {
        let output = textOverride ?? "";
        let targetAssetId: string | null = activeSummaryRef.current?.doc.frontmatter.id ?? null;

        if (!textOverride) {
          try {
            const resolved = await resolveLatestRender();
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
        showToast(
          successToast ??
            (result.mode === "tauri"
              ? "已触发无损上屏并记录使用频次"
              : "已上屏复制 · 原剪贴板将在 350ms 后安全无痕还原"),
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

  const handleRedactAndPaste = useCallback(async () => {
    if (redacting) return;
    setRedacting(true);
    try {
      let raw = quickRunResult?.text ?? "";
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
  }, [pasteRendered, quickRunResult, redacting, resolveLatestRender, showToast]);

  const triggerQuickRun = useCallback(async () => {
    if (quickRunningRef.current || !activeSummary) return;
    quickRunningRef.current = true;
    setQuickRunning(true);
    setQuickRunError(null);
    const reqId = ++quickRunReqIdRef.current;
    try {
      const targetId = activeSummary.doc.frontmatter.id;
      const effectiveVars =
        varsReadyForIdRef.current === targetId
          ? varValuesRef.current
          : buildInitialVarValues(
              activeSummary,
              clipboardTextRef.current,
              pinnedProjectRef.current,
              readableUrlTextRef.current,
            );
      // Ensure latest prompt is rendered even if invoked before 80ms debounce flushes
      const latest = await inkantApi.renderPrompt({
        id: targetId,
        body: activeSummary.doc.body,
        variables: effectiveVars,
        clipboard: clipboardTextRef.current,
        pinnedGitProject: pinnedProjectRef.current,
        readableUrlText: readableUrlTextRef.current,
      });
      if (reqId !== quickRunReqIdRef.current) return;
      renderPendingRef.current = false;
      renderResForIdRef.current = targetId;
      setRenderRes(latest);
      setRenderError(null);

      const res = await inkantApi.runQuickCompletion(quickModelId, latest.rendered);
      if (reqId !== quickRunReqIdRef.current) return;
      setQuickRunResult(res);
    } catch (err) {
      if (reqId !== quickRunReqIdRef.current) return;
      setQuickRunResult(null);
      setQuickRunError(String(err));
    } finally {
      if (reqId === quickRunReqIdRef.current) {
        quickRunningRef.current = false;
        setQuickRunning(false);
      }
    }
  }, [activeSummary, quickModelId]);

  const triggerQuickRunRef = useRef(triggerQuickRun);
  triggerQuickRunRef.current = triggerQuickRun;

  // Window-level IME-safe shortcuts: registered ONCE with `[]` deps and component-level refs
  // so typing Chinese pinyin pre-edit updates NEVER tear down or reset IME guard state.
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
      if (e.key === "Escape") {
        e.preventDefault();
        if (quickRunResultRef.current || quickRunErrorRef.current) {
          setQuickRunResult(null);
          setQuickRunError(null);
          searchInputRef.current?.focus();
        } else if (queryRef.current.trim().length > 0) {
          setQuery("");
          searchInputRef.current?.focus();
        } else {
          hideSpotlightAndResetRef.current();
        }
        return;
      }
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        e.preventDefault();
        void triggerQuickRunRef.current();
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

  // Search box IME-safe shortcuts: arrows, Enter, and Tab straight to first variable input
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
            void pasteRendered(quickRunResult?.text);
          }
        }
      },
      [activeSummary, hits.length, pasteRendered, quickRunResult],
    ),
  );

  // Single-line variable input IME-safe Enter to paste immediately
  const singleLineVarImeHandlers = useImeSafeHandlers(
    useCallback(
      (e: KeyboardEvent<HTMLElement>) => {
        if (e.key === "Enter" && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
          e.preventDefault();
          void pasteRendered(quickRunResult?.text);
        }
      },
      [pasteRendered, quickRunResult],
    ),
  );

  // Reset firstVarInputRef each render before variable controls assign it
  firstVarInputRef.current = null;
  let assignedFirstVarRef = false;
  const assignFirstVarRef = (el: HTMLElement | null) => {
    if (!assignedFirstVarRef && el) {
      firstVarInputRef.current = el;
      assignedFirstVarRef = true;
    }
  };

  return (
    <div
      data-testid="spotlight-view"
      className="flex h-full flex-col items-center justify-center p-3 sm:p-6"
    >
      <div
        className="flex h-full max-h-[680px] w-full max-w-5xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
        style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
      >
        {/* Top Spotlight Search Bar */}
        <header
          className="flex items-center gap-3 border-b px-4 py-3"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <Search className="h-4 w-4 shrink-0 text-amber-700 dark:text-amber-400" />
          <input
            ref={searchInputRef}
            data-testid="spotlight-search-input"
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            {...searchImeHandlers}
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
            className="flex shrink-0 items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium opacity-85 transition hover:border-amber-500 hover:text-amber-700 dark:hover:text-amber-400"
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
            aria-label="切换主题"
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
            {searchError && (
              <div className="mb-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-2.5 text-xs text-rose-700 dark:text-rose-300">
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
                    <div className="mt-1 flex items-center gap-1.5 text-[11px] opacity-65">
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
                      className="shrink-0 rounded-md border px-1.5 py-0.5 font-mono text-[11px] font-semibold text-amber-700 dark:text-amber-400"
                      style={{ borderColor: "var(--ink-border)" }}
                    >
                      {hit.alias}
                    </kbd>
                  )}
                </button>
              );
            })}
            {hits.length === 0 && !searchError && (
              <div className="p-8 text-center text-xs opacity-60">
                未找到匹配提示词，试试输入 cr / fy / zb，或按 Esc 清空搜索词
              </div>
            )}
          </section>

          <section className="col-span-7 flex min-h-0 flex-col p-4">
            {activeSummary ? (
              <>
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="flex items-center gap-2">
                      <Sparkles className="h-4 w-4 shrink-0 text-amber-700 dark:text-amber-400" />
                      <h1 className="truncate text-base font-semibold">
                        {activeSummary.doc.frontmatter.title}
                      </h1>
                    </div>
                    {activeSummary.doc.frontmatter.description && (
                      <p className="mt-1 text-xs opacity-70">
                        {activeSummary.doc.frontmatter.description}
                      </p>
                    )}
                  </div>
                  {/* Pinned Git Project Selector + Custom Repo Path */}
                  <div className="flex shrink-0 items-center gap-1">
                    <div
                      className="flex items-center gap-1.5 rounded-lg border px-2 py-1 text-[11px]"
                      style={{ borderColor: "var(--ink-border)" }}
                      title="固定 Git 项目（自动注入 {{git.diff}} 与 {{git.branch}}）"
                    >
                      <GitBranch className="h-3 w-3 text-teal-600 dark:text-teal-400" />
                      <select
                        aria-label="固定 Git 项目"
                        value={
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
                          if (found) {
                            void loadGitRepo(found.path, found.name);
                          }
                        }}
                        className="max-w-[140px] bg-transparent text-[11px] outline-none"
                      >
                        {DEFAULT_PINNED_GIT_PROJECTS.map((p) => (
                          <option key={p.path} value={p.path}>
                            {p.name} ({p.branch})
                          </option>
                        ))}
                        {!DEFAULT_PINNED_GIT_PROJECTS.some((p) => p.path === pinnedProject.path) && (
                          <option value="__custom__">
                            {pinnedProject.name} ({pinnedProject.branch})
                          </option>
                        )}
                      </select>
                    </div>
                    <button
                      type="button"
                      data-testid="toggle-custom-git-btn"
                      onClick={() => setCustomGitOpen((v) => !v)}
                      className={`rounded-lg border p-1.5 text-[11px] transition ${
                        customGitOpen
                          ? "border-teal-500 text-teal-600 dark:text-teal-400"
                          : "opacity-75 hover:opacity-100"
                      }`}
                      style={!customGitOpen ? { borderColor: "var(--ink-border)" } : undefined}
                      title="指定本地 Git 仓库路径"
                      aria-label="指定本地 Git 仓库路径"
                    >
                      <FolderGit2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>

                {customGitOpen && (
                  <div
                    className="mt-2 flex items-center gap-1.5 rounded-xl border px-2.5 py-1.5 text-xs"
                    style={{
                      borderColor: "var(--ink-border)",
                      backgroundColor: "var(--ink-editor-bg)",
                    }}
                  >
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
                      placeholder="输入本地 Git 仓库绝对路径（如 /path/to/repo 或 C:\code\app）"
                      className="min-w-0 flex-1 bg-transparent font-mono text-[11px] outline-none"
                    />
                    <button
                      type="button"
                      data-testid="load-git-repo-btn"
                      disabled={gitLoading}
                      onClick={() => void loadGitRepo(customGitInput)}
                      className="shrink-0 rounded-lg bg-teal-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-teal-500 disabled:opacity-50"
                    >
                      {gitLoading ? "读取中..." : "读取 Diff"}
                    </button>
                  </div>
                )}
                {gitError && (
                  <div className="mt-1.5 text-[11px] text-rose-600 dark:text-rose-400">
                    Git 仓库读取失败：{gitError}
                  </div>
                )}

                {/* Visual Variable Chips Form */}
                {activeSummary.resolved_variables.length > 0 && (
                  <div
                    data-testid="variable-chips-form"
                    className="mt-3 space-y-2.5 rounded-xl border p-3"
                    style={{
                      borderColor: "var(--ink-border)",
                      backgroundColor: "var(--ink-editor-bg)",
                    }}
                  >
                    {activeSummary.resolved_variables.map((v) => (
                      <div key={v.name} className="space-y-1">
                        <div className="flex items-center justify-between text-[11px]">
                          <span className="font-medium text-amber-700 dark:text-amber-400">
                            {v.label || v.name}
                            <span className="ml-1.5 font-mono opacity-65">{`{{${v.name}}}`}</span>
                          </span>
                          {v.source && (
                            <span className="rounded bg-teal-500/15 px-1.5 py-0.5 font-mono text-[10px] text-teal-700 dark:text-teal-400">
                              自动注入: {v.source}
                            </span>
                          )}
                        </div>

                        {v.source === "url.readable" && (
                          <div className="space-y-1">
                            <div className="flex items-center gap-1.5">
                              <div
                                className="flex min-w-0 flex-1 items-center gap-1.5 rounded-lg border px-2 py-1"
                                style={{ borderColor: "var(--ink-border)" }}
                              >
                                <Globe className="h-3 w-3 shrink-0 text-teal-600 dark:text-teal-400" />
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
                                  className="min-w-0 flex-1 bg-transparent font-mono text-[11px] outline-none"
                                />
                              </div>
                              <button
                                type="button"
                                data-testid="fetch-url-btn"
                                disabled={urlFetching}
                                onClick={() => void handleFetchUrl(v.name)}
                                className="flex shrink-0 items-center gap-1 rounded-lg bg-teal-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-teal-500 disabled:opacity-50"
                              >
                                {urlFetching && <Loader2 className="h-3 w-3 animate-spin" />}
                                {urlFetching ? "抓取中..." : "抓取正文"}
                              </button>
                            </div>
                            {urlError && (
                              <div className="text-[11px] text-rose-600 dark:text-rose-400">
                                网页抓取失败：{urlError}
                              </div>
                            )}
                          </div>
                        )}

                        {v.type === "select" && v.options.length > 0 ? (
                          <div className="flex flex-wrap gap-1.5">
                            {v.options.map((opt) => (
                              <button
                                key={opt}
                                type="button"
                                onClick={() => updateVar(v.name, opt, v.source)}
                                className={`rounded-full px-2.5 py-1 text-xs transition ${
                                  varValues[v.name] === opt
                                    ? "bg-amber-500 font-semibold text-black"
                                    : "bg-black/10 opacity-85 hover:opacity-100 dark:bg-white/10"
                                }`}
                              >
                                {opt}
                              </button>
                            ))}
                          </div>
                        ) : v.type === "textarea" ? (
                          <textarea
                            ref={assignFirstVarRef}
                            rows={2}
                            data-testid={`var-input-${v.name}`}
                            value={varValues[v.name] ?? ""}
                            onChange={(e) => updateVar(v.name, e.target.value, v.source)}
                            className="w-full rounded-lg border bg-transparent px-2.5 py-1.5 font-mono text-xs outline-none focus:border-amber-500"
                            style={{ borderColor: "var(--ink-border)" }}
                          />
                        ) : (
                          <input
                            ref={assignFirstVarRef}
                            data-testid={`var-input-${v.name}`}
                            value={varValues[v.name] ?? ""}
                            onChange={(e) => updateVar(v.name, e.target.value, v.source)}
                            {...singleLineVarImeHandlers}
                            className="w-full rounded-lg border bg-transparent px-2.5 py-1.5 text-xs outline-none focus:border-amber-500"
                            style={{ borderColor: "var(--ink-border)" }}
                          />
                        )}
                      </div>
                    ))}
                  </div>
                )}

                {/* Privacy Shield Red Warning + 1-Click Redact & Paste */}
                {renderRes && renderRes.sensitive_findings.length > 0 && (
                  <div
                    data-testid="privacy-shield-banner"
                    className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-rose-500/40 bg-rose-500/12 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      <AlertTriangle className="h-4 w-4 shrink-0" />
                      <span className="break-words">
                        隐私脱敏盾预警：检测到 {renderRes.sensitive_findings.length} 处敏感信息（
                        {renderRes.sensitive_findings.map((f) => f.preview).join("、")}）
                      </span>
                    </div>
                    <button
                      type="button"
                      data-testid="redact-and-paste-btn"
                      disabled={redacting}
                      onClick={() => void handleRedactAndPaste()}
                      className="flex shrink-0 items-center gap-1 rounded-lg bg-rose-600 px-2.5 py-1 text-[11px] font-semibold text-white transition hover:bg-rose-500 disabled:opacity-50"
                    >
                      <ShieldCheck className="h-3.5 w-3.5" />
                      {redacting ? "脱敏中..." : "一键脱敏并上屏"}
                    </button>
                  </div>
                )}

                {/* Template Render Error Banner */}
                {renderError && (
                  <div
                    data-testid="render-error-banner"
                    className="mt-2.5 flex items-start gap-2 rounded-xl border border-rose-500/40 bg-rose-500/12 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
                  >
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                    <div className="min-w-0 break-words">
                      <div className="font-semibold">模板渲染出错（已清空陈旧预览以防误粘贴）</div>
                      <div className="mt-0.5 font-mono text-[11px] opacity-90">{renderError}</div>
                    </div>
                  </div>
                )}

                {/* Quick Run Error Banner */}
                {quickRunError && (
                  <div
                    data-testid="quick-run-error-banner"
                    className="mt-2.5 flex items-start justify-between gap-2 rounded-xl border border-rose-500/40 bg-rose-500/12 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
                  >
                    <div className="min-w-0 break-words">
                      <div className="font-semibold">原地直出运行失败（按 Esc 退回预览）</div>
                      <div className="mt-0.5 font-mono text-[11px] opacity-90">{quickRunError}</div>
                    </div>
                    <button
                      type="button"
                      onClick={() => setQuickRunError(null)}
                      className="shrink-0 rounded-md border border-rose-500/40 px-2 py-0.5 text-[11px] hover:bg-rose-500/15"
                    >
                      关闭
                    </button>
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
                        <span className="font-semibold text-amber-700 dark:text-amber-400">
                          ⚡ {quickRunResult.display_name} 原地直出答案
                        </span>
                        <span className="font-mono opacity-75">
                          TTFT {quickRunResult.metrics.ttft_ms}ms ·{" "}
                          {quickRunResult.metrics.tps.toFixed(1)} tok/s
                        </span>
                      </div>
                      <pre className="whitespace-pre-wrap font-sans text-xs leading-relaxed">
                        {quickRunResult.text}
                      </pre>
                    </div>
                  ) : renderError ? (
                    <div
                      data-testid="spotlight-preview"
                      className="rounded-xl border p-4 text-xs opacity-60"
                      style={{
                        borderColor: "var(--ink-border)",
                        backgroundColor: "var(--ink-editor-bg)",
                      }}
                    >
                      请点击「工作台」修复模板语法后重试。
                    </div>
                  ) : (
                    <pre
                      data-testid="spotlight-preview"
                      className="whitespace-pre-wrap rounded-xl border p-3.5 font-mono text-xs leading-relaxed opacity-90"
                      style={{
                        borderColor: "var(--ink-border)",
                        backgroundColor: "var(--ink-editor-bg)",
                      }}
                    >
                      {renderRes ? renderRes.rendered : "正在渲染实时预览..."}
                    </pre>
                  )}
                </div>

                {/* Bottom Action & Token Radar Bar */}
                <div
                  className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t pt-3 text-xs"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="flex flex-wrap items-center gap-3 opacity-80">
                    <span className="flex items-center gap-1">
                      <Command className="h-3.5 w-3.5" />
                      Alt+Space
                    </span>
                    <span className="font-mono" data-testid="token-radar">
                      ≈ {renderRes?.exact_tokens ?? 0} tokens
                    </span>
                    {models.length > 0 && (
                      <select
                        aria-label="原地直出模型"
                        value={quickModelId}
                        onChange={(e) => {
                          userPickedModelRef.current = true;
                          setQuickModelId(e.target.value);
                        }}
                        className="rounded-md border bg-transparent px-1.5 py-0.5 text-[11px] outline-none"
                        style={{ borderColor: "var(--ink-border)" }}
                      >
                        {models.map((m) => (
                          <option key={m.profile.id} value={m.profile.id}>
                            {m.profile.display_name}
                            {m.has_api_key ? "" : " (未配Key)"}
                          </option>
                        ))}
                      </select>
                    )}
                    {toast && (
                      <span
                        className={`flex items-center gap-1 font-medium ${
                          toast.tone === "error"
                            ? "text-rose-600 dark:text-rose-400"
                            : "text-emerald-700 dark:text-emerald-400"
                        }`}
                      >
                        <Check className="h-3.5 w-3.5" />
                        {toast.text}
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      data-testid="quick-run-btn"
                      disabled={quickRunning || Boolean(renderError)}
                      onClick={() => void triggerQuickRun()}
                      className="flex items-center gap-1.5 rounded-xl border px-3 py-1.5 font-medium transition hover:border-amber-500 hover:text-amber-700 disabled:opacity-50 dark:hover:text-amber-400"
                      style={{ borderColor: "var(--ink-border)" }}
                    >
                      <Zap className="h-3.5 w-3.5 text-amber-700 dark:text-amber-400" />
                      {quickRunning ? "生成中..." : "Ctrl+Enter 原地出答案"}
                    </button>
                    <button
                      type="button"
                      data-testid="paste-now-btn"
                      disabled={Boolean(renderError) && !quickRunResult}
                      onClick={() => void pasteRendered(quickRunResult?.text)}
                      className="flex items-center gap-1.5 rounded-xl bg-amber-500 px-3.5 py-1.5 font-semibold text-black transition hover:bg-amber-400 disabled:opacity-50"
                    >
                      <Copy className="h-3.5 w-3.5" />
                      {quickRunResult ? "贴回 AI 成品" : "Enter 无损上屏"}
                    </button>
                  </div>
                </div>
              </>
            ) : (
              <div className="m-auto text-center text-xs opacity-60">
                <p>没有选中的提示词卡片</p>
                <p className="mt-1 opacity-75">按 Esc 清空搜索词，或点击右上角「工作台」新建卡片</p>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
