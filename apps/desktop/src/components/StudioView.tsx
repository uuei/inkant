import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  BarChart3,
  BookOpen,
  Code2,
  CopyPlus,
  Cpu,
  Eye,
  History,
  Layers,
  Moon,
  Plug,
  Plus,
  Save,
  Search,
  Share2,
  Sparkles,
  Star,
  Sun,
  Terminal,
  Trash2,
  Wand2,
} from "lucide-react";
import { AiLabDrawer } from "./AiLabDrawer";
import { AgentHubModal } from "./AgentHubModal";
import { CommandPaletteModal, type PaletteCommand } from "./CommandPaletteModal";
import { OnboardingPlayground } from "./OnboardingPlayground";
import {
  PromptCodeEditor,
  type CursorPosition,
  type PromptCodeEditorHandle,
} from "./PromptCodeEditor";
import { ShareCardModal } from "./ShareCardModal";
import { ShortcutCheatsheetModal } from "./ShortcutCheatsheetModal";
import { StudioInspectorDrawer, type InspectorTab } from "./StudioInspectorDrawer";
import { TelemetryHudBar } from "./TelemetryHudBar";
import { TimeMachineModal } from "./TimeMachineModal";
import { VariableMetaBar, isValidVarName } from "./VariableMetaBar";
import { VaultInsightsModal } from "./VaultInsightsModal";
import { useTimedToast } from "../hooks/useTimedToast";
import {
  estimateTokensFast,
  extractTemplateVariablesLocal,
  inkantApi,
  scanSensitiveLocal,
  type NormalizedQuickFix,
} from "../lib/bridge";
import { modKeyLabel, serializePromptDocToMarkdown } from "../lib/markdownPortable";
import type {
  AssetKind,
  AssetSummary,
  PromptHealthReport,
  RenderResponse,
  VariableSpec,
} from "../types";

const EMPTY_STRINGS: string[] = [];

type KindFilter = "all" | "pinned" | AssetKind | "playground";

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
  kind: AssetKind;
  pinned: boolean;
  description: string;
  tags: string;
  variablesJson: string;
  body: string;
}

type PendingNavigation =
  | { type: "select-card"; id: string; clearFilters?: boolean }
  | { type: "back-spotlight" }
  | { type: "create-new" }
  | { type: "duplicate-active" }
  | { type: "set-kind"; kind: KindFilter }
  | { type: "set-tag"; tag: string | null }
  | { type: "set-search"; query: string };

function starterTemplateForKind(kind: AssetKind): {
  title: string;
  tags: string[];
  description: string;
  variables: VariableSpec[];
  body: string;
} {
  switch (kind) {
    case "persona":
      return {
        title: "新建专家角色 Persona",
        tags: ["Persona"],
        description: "可作为 System Prompt 或通过 @include(...) 复用的角色底座",
        variables: [],
        body: "你是一位经验丰富的领域专家：\n- 优先给出可验证的事实与权衡取舍；\n- 直接指出关键风险与最小落地路径。",
      };
    case "skill":
      return {
        title: "新建 Agent 技能包 SKILL.md",
        tags: ["Agent", "Skill"],
        description: "面向 Claude Code / Cursor 的标准 SKILL.md 执行流程",
        variables: [],
        body: "# Custom Agent Skill\n\n1. 先通读上下文并列出边界约束；\n2. 保持最小精确改动，完成后执行验证命令。",
      };
    case "rule":
      return {
        title: "新建工程规范 Rule",
        tags: ["Rule", "规范"],
        description: "可导出至 AGENTS.md / .cursorrules 或被 @include(...) 复用",
        variables: [],
        body: "## Engineering Rules\n- 先给结论或代码，再给必要解释；\n- 严禁编造未经核实的 API 或数据。",
      };
    default:
      return {
        title: "新建提示词卡片",
        tags: ["新建"],
        description: "点击右侧「AI 实验室」把大白话一键升级为专业模板",
        variables: [
          { name: "input", label: "输入内容", type: "textarea", options: [], source: "clipboard" },
        ],
        body: "请帮我完成以下任务：\n\n{{ input }}",
      };
  }
}

export function StudioView({
  assets,
  initialAssetTarget,
  dark,
  onToggleDark,
  onBackToSpotlight,
  onReloadAssets,
}: StudioViewProps) {
  const [kindFilter, setKindFilter] = useState<"all" | "pinned" | AssetKind | "playground">("all");
  const [tagFilter, setTagFilter] = useState<string | null>(null);
  const [devMode, setDevMode] = useState(false);
  const [rawSourceMode, setRawSourceMode] = useState(false);
  const [search, setSearch] = useState("");
  const [selectedId, setSelectedId] = useState<string>(
    initialAssetTarget?.id ?? assets[0]?.doc.frontmatter.id ?? "code-review",
  );

  // Full editable card drafts (fixing #39 P0-3 & #41 High#6)
  const [draftsForId, setDraftsForId] = useState<string | null>(null);
  const [titleDraft, setTitleDraft] = useState("");
  const [aliasDraft, setAliasDraft] = useState("");
  const [kindDraft, setKindDraft] = useState<AssetKind>("prompt");
  const [pinnedDraft, setPinnedDraft] = useState(false);
  const [descriptionDraft, setDescriptionDraft] = useState("");
  const [tagsDraft, setTagsDraft] = useState("");
  const [variablesDraft, setVariablesDraft] = useState<VariableSpec[]>([]);
  const [bodyDraft, setBodyDraft] = useState("");
  const [savedBaseline, setSavedBaseline] = useState<DraftBaseline>({
    title: "",
    alias: "",
    kind: "prompt",
    pinned: false,
    description: "",
    tags: "",
    variablesJson: "[]",
    body: "",
  });

  const [saving, setSaving] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [pendingNav, setPendingNav] = useState<PendingNavigation | null>(null);
  const [milestoneOpen, setMilestoneOpen] = useState(false);
  const [milestoneLabel, setMilestoneLabel] = useState("");
  const [includePickerOpen, setIncludePickerOpen] = useState(false);

  // Right mutually-exclusive drawer slot: AI Lab vs Studio Inspector
  const [aiLabOpen, setAiLabOpen] = useState(false);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("preview");

  // Modals
  const [timeMachineOpen, setTimeMachineOpen] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const [agentHubOpen, setAgentHubOpen] = useState(false);
  const [insightsOpen, setInsightsOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);

  // Live telemetry, inspector preview & linter state
  const [cursorPos, setCursorPos] = useState<CursorPosition>({ line: 1, col: 1 });
  const [healthReport, setHealthReport] = useState<PromptHealthReport | null>(null);
  const [previewVarValues, setPreviewVarValues] = useState<Record<string, string>>({});
  const [previewRender, setPreviewRender] = useState<RenderResponse | null>(null);
  const [previewRenderError, setPreviewRenderError] = useState<string | null>(null);

  const { toast: saveToast, showToast } = useTimedToast(2400);
  const editorRef = useRef<PromptCodeEditorHandle | null>(null);

  useEffect(() => {
    if (initialAssetTarget?.id) {
      setSelectedId(initialAssetTarget.id);
      setKindFilter((prev) => (prev === "playground" ? "all" : prev));
    }
  }, [initialAssetTarget]);

  const topTags = useMemo(() => {
    const counts = new Map<string, number>();
    for (const a of assets) {
      for (const t of a.doc.frontmatter.tags) {
        counts.set(t, (counts.get(t) ?? 0) + 1);
      }
    }
    return [...counts.entries()]
      .sort((a, b) => b[1] - a[1])
      .slice(0, 6)
      .map(([tag, count]) => ({ tag, count }));
  }, [assets]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return assets
      .filter((a) => {
        const fm = a.doc.frontmatter;
        if (kindFilter === "pinned" && !fm.pinned) return false;
        if (
          kindFilter !== "all" &&
          kindFilter !== "pinned" &&
          kindFilter !== "playground" &&
          fm.kind !== kindFilter
        ) {
          return false;
        }
        if (tagFilter && !fm.tags.some((t) => t.toLowerCase() === tagFilter.toLowerCase())) {
          return false;
        }
        if (!q) return true;
        return (
          fm.title.toLowerCase().includes(q) ||
          (fm.alias ?? "").toLowerCase().includes(q) ||
          fm.tags.some((t) => t.toLowerCase().includes(q)) ||
          (fm.description ?? "").toLowerCase().includes(q) ||
          a.doc.body.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => Number(Boolean(b.doc.frontmatter.pinned)) - Number(Boolean(a.doc.frontmatter.pinned)));
  }, [assets, kindFilter, tagFilter, search]);

  const hasActiveFilter =
    search.trim().length > 0 ||
    tagFilter !== null ||
    (kindFilter !== "all" && kindFilter !== "playground");

  // Do NOT silently display a non-matching card when filter yields 0 hits (#41 Med#2)
  const active = useMemo(() => {
    if (hasActiveFilter && filtered.length === 0) return null;
    const exactInFiltered = filtered.find((a) => a.doc.frontmatter.id === selectedId);
    if (exactInFiltered) return exactInFiltered;
    if (filtered.length > 0) return filtered[0];
    return assets.find((a) => a.doc.frontmatter.id === selectedId) ?? assets[0] ?? null;
  }, [assets, filtered, hasActiveFilter, selectedId]);

  const activeId = active?.doc.frontmatter.id ?? null;
  const activeRef = useRef(active);
  activeRef.current = active;
  const activeIdRef = useRef(activeId);
  activeIdRef.current = activeId;

  // Reset drafts cleanly when switching card ID
  useEffect(() => {
    const current = activeRef.current;
    setConfirmDeleteId(null);
    setIncludePickerOpen(false);
    setMilestoneOpen(false);
    setCursorPos({ line: 1, col: 1 });
    if (!current) {
      setDraftsForId(null);
      setTitleDraft("");
      setAliasDraft("");
      setKindDraft("prompt");
      setPinnedDraft(false);
      setDescriptionDraft("");
      setTagsDraft("");
      setVariablesDraft([]);
      setBodyDraft("");
      setPreviewVarValues({});
      setSavedBaseline({
        title: "",
        alias: "",
        kind: "prompt",
        pinned: false,
        description: "",
        tags: "",
        variablesJson: "[]",
        body: "",
      });
      return;
    }
    const fm = current.doc.frontmatter;
    const nextVars = structuredClone(fm.variables ?? []);
    const nextBaseline: DraftBaseline = {
      title: fm.title,
      alias: fm.alias ?? "",
      kind: fm.kind,
      pinned: Boolean(fm.pinned),
      description: fm.description ?? "",
      tags: fm.tags.join(", "),
      variablesJson: JSON.stringify(nextVars),
      body: current.doc.body,
    };
    setDraftsForId(fm.id);
    setTitleDraft(nextBaseline.title);
    setAliasDraft(nextBaseline.alias);
    setKindDraft(nextBaseline.kind);
    setPinnedDraft(nextBaseline.pinned);
    setDescriptionDraft(nextBaseline.description);
    setTagsDraft(nextBaseline.tags);
    setVariablesDraft(nextVars);
    setBodyDraft(nextBaseline.body);
    setSavedBaseline(nextBaseline);

    // Seed preview variables from defaults
    previewEditedKeysRef.current.clear();
    const initPreview: Record<string, string> = {};
    for (const v of extractTemplateVariablesLocal(current.doc.body, nextVars)) {
      initPreview[v.name] = v.default ?? "";
    }
    setPreviewVarValues(initPreview);
  }, [activeId]);

  // Avoid flashing previous card's body during the render frame before useEffect runs (#41 Med#3)
  const effectiveBody =
    active && draftsForId === active.doc.frontmatter.id ? bodyDraft : (active?.doc.body ?? "");

  const isDirty = useMemo(() => {
    if (!active || draftsForId !== active.doc.frontmatter.id) return false;
    return (
      titleDraft !== savedBaseline.title ||
      aliasDraft !== savedBaseline.alias ||
      kindDraft !== savedBaseline.kind ||
      pinnedDraft !== savedBaseline.pinned ||
      descriptionDraft !== savedBaseline.description ||
      tagsDraft !== savedBaseline.tags ||
      JSON.stringify(variablesDraft) !== savedBaseline.variablesJson ||
      bodyDraft !== savedBaseline.body
    );
  }, [
    active,
    draftsForId,
    titleDraft,
    aliasDraft,
    kindDraft,
    pinnedDraft,
    descriptionDraft,
    tagsDraft,
    variablesDraft,
    bodyDraft,
    savedBaseline,
  ]);

  // Duplicate alias live conflict check (#41 Med#2)
  const aliasConflictCard = useMemo(() => {
    const clean = aliasDraft.trim().toLowerCase();
    if (!clean || !active) return null;
    return (
      assets.find(
        (a) =>
          a.doc.frontmatter.id !== active.doc.frontmatter.id &&
          (a.doc.frontmatter.alias ?? "").trim().toLowerCase() === clean,
      ) ?? null
    );
  }, [aliasDraft, active, assets]);

  const resolvedVarsForDraft = useMemo(
    () => extractTemplateVariablesLocal(effectiveBody, variablesDraft),
    [effectiveBody, variablesDraft],
  );
  const previewEditedKeysRef = useRef<Set<string>>(new Set());

  // Sync VariableMetaBar defaults / newly added variables into Inspector preview (#54 P2-1)
  useEffect(() => {
    setPreviewVarValues((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const v of resolvedVarsForDraft) {
        const def = v.default ?? "";
        if (!previewEditedKeysRef.current.has(v.name) && next[v.name] !== def) {
          next[v.name] = def;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [resolvedVarsForDraft]);

  const tokens = useMemo(() => estimateTokensFast(effectiveBody), [effectiveBody]);
  const findings = useMemo(() => scanSensitiveLocal(effectiveBody), [effectiveBody]);

  // Live Prompt Health Linter (150ms debounce)
  useEffect(() => {
    if (!active) {
      setHealthReport(null);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void inkantApi
        .lintPromptHealth({
          id: active.doc.frontmatter.id,
          body: effectiveBody,
          variables: variablesDraft,
        })
        .then((report) => {
          if (!cancelled) setHealthReport(report);
        })
        .catch(() => {
          // ignore transient lint error
        });
    }, 150);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [active, effectiveBody, variablesDraft]);

  // Live Rendered Prompt (with real @include expansion & preview vars — feeds BOTH Inspector & AI Lab!)
  useEffect(() => {
    if (!active) {
      setPreviewRender(null);
      setPreviewRenderError(null);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void inkantApi
        .renderPrompt({
          id: active.doc.frontmatter.id,
          body: effectiveBody,
          variables: previewVarValues,
          clipboard: previewVarValues.code ?? previewVarValues.draft ?? previewVarValues.input ?? "",
        })
        .then((res) => {
          if (!cancelled) {
            setPreviewRender(res);
            setPreviewRenderError(null);
          }
        })
        .catch((err) => {
          if (!cancelled) {
            setPreviewRender(null);
            setPreviewRenderError(String(err));
          }
        });
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [active, effectiveBody, previewVarValues]);

  const parsedTagsDraft = useMemo(
    () =>
      tagsDraft
        .split(/[,，]/)
        .map((s) => s.trim())
        .filter(Boolean),
    [tagsDraft],
  );

  const handleSave = useCallback(
    async (
      bodyOverride?: string,
      snapshotLabel?: string,
      expectedAssetId?: string,
      starSnapshot?: boolean,
    ): Promise<boolean> => {
      const current = activeRef.current;
      if (!current) return false;
      const targetId = current.doc.frontmatter.id;
      if (expectedAssetId && expectedAssetId !== targetId) {
        return false;
      }

      // Validate variable identifiers & duplicates before persisting (#54 P1-1)
      const seenVarNames = new Set<string>();
      const nextVars: VariableSpec[] = [];
      for (const v of variablesDraft) {
        const trimmed = v.name.trim();
        if (!trimmed) {
          showToast("存在未命名的变量胶囊，请填写合法变量名或删除该行", "error", 3200);
          return false;
        }
        if (!isValidVarName(trimmed)) {
          showToast(
            `变量名「${trimmed}」非法：仅支持字母/汉字/下划线开头且不含连字符或符号`,
            "error",
            3400,
          );
          return false;
        }
        if (seenVarNames.has(trimmed)) {
          showToast(`存在重复变量名「${trimmed}」，请保持每个变量胶囊唯一`, "error", 3200);
          return false;
        }
        seenVarNames.add(trimmed);
        nextVars.push({ ...v, name: trimmed });
      }

      const nextTitle = titleDraft.trim() || current.doc.frontmatter.title;
      const nextAlias = aliasDraft.trim() || null;
      const nextTags = tagsDraft
        .split(/[,，]/)
        .map((s) => s.trim())
        .filter(Boolean);
      const nextTagsStr = nextTags.join(", ");
      const nextDesc = descriptionDraft.trim() || null;
      const nextBody = bodyOverride ?? bodyDraft;
      const nextVarsJson = JSON.stringify(nextVars);

      setSaving(true);
      try {
        await inkantApi.saveAsset({
          id: targetId,
          title: nextTitle,
          alias: nextAlias,
          kind: kindDraft,
          pinned: pinnedDraft,
          tags: nextTags,
          description: nextDesc,
          variables: nextVars,
          body: nextBody,
          snapshot_label: snapshotLabel ?? null,
          star_snapshot: starSnapshot ? true : undefined,
        });

        // Sync normalized draft values back to match savedBaseline — squashes #41 High#6 forever!
        if (activeIdRef.current === targetId) {
          setTitleDraft(nextTitle);
          setAliasDraft(nextAlias ?? "");
          setTagsDraft(nextTagsStr);
          setDescriptionDraft(nextDesc ?? "");
          setVariablesDraft(nextVars);
          if (bodyOverride !== undefined) setBodyDraft(bodyOverride);
          setSavedBaseline({
            title: nextTitle,
            alias: nextAlias ?? "",
            kind: kindDraft,
            pinned: pinnedDraft,
            description: nextDesc ?? "",
            tags: nextTagsStr,
            variablesJson: nextVarsJson,
            body: nextBody,
          });
        }
        await onReloadAssets();
        showToast(
          starSnapshot
            ? "已保存命名里程碑快照并自动星标"
            : "已原子写入本地 Markdown 并留存时光机快照",
          "ok",
        );
        return true;
      } catch (err) {
        showToast(`保存失败：${String(err)}`, "error", 3200);
        return false;
      } finally {
        setSaving(false);
      }
    },
    [
      titleDraft,
      aliasDraft,
      kindDraft,
      pinnedDraft,
      descriptionDraft,
      tagsDraft,
      variablesDraft,
      bodyDraft,
      onReloadAssets,
      showToast,
    ],
  );

  const performCreateNew = useCallback(async () => {
    const targetKind: AssetKind =
      kindFilter === "skill" || kindFilter === "rule" || kindFilter === "persona"
        ? kindFilter
        : "prompt";
    const tmpl = starterTemplateForKind(targetKind);
    const id = `${targetKind}-${Date.now().toString(36)}`;
    try {
      await inkantApi.saveAsset({
        id,
        title: tmpl.title,
        alias: null,
        kind: targetKind,
        pinned: false,
        tags: tmpl.tags,
        description: tmpl.description,
        variables: tmpl.variables,
        body: tmpl.body,
        snapshot_label: "创建卡片",
      });
      await onReloadAssets();
      // Clear active search/tag filters so the new card is never hidden (#41 Med#2)
      setSearch("");
      setTagFilter(null);
      if (kindFilter === "playground" || kindFilter === "pinned") {
        setKindFilter("all");
      }
      setSelectedId(id);
      showToast("已新建卡片并自动聚焦", "ok");
    } catch (err) {
      showToast(`新建卡片失败：${String(err)}`, "error", 3200);
    }
  }, [kindFilter, onReloadAssets, showToast]);

  const performDuplicateActive = useCallback(async () => {
    const current = activeRef.current;
    if (!current) return;
    let suffix = "copy";
    let candidate = `${current.doc.frontmatter.id}-${suffix}`;
    let n = 2;
    while (assets.some((a) => a.doc.frontmatter.id === candidate)) {
      candidate = `${current.doc.frontmatter.id}-copy-${n}`;
      n += 1;
    }
    try {
      await inkantApi.saveAsset({
        id: candidate,
        title: `${titleDraft.trim() || current.doc.frontmatter.title} (副本)`,
        alias: null,
        kind: kindDraft,
        pinned: false,
        tags: parsedTagsDraft,
        description: descriptionDraft.trim() || null,
        variables: structuredClone(variablesDraft),
        body: bodyDraft,
        snapshot_label: `复制自 ${current.doc.frontmatter.id}`,
      });
      await onReloadAssets();
      setSearch("");
      setTagFilter(null);
      setSelectedId(candidate);
      showToast(`已克隆新卡片 ${candidate}`, "ok");
    } catch (err) {
      showToast(`复制卡片失败：${String(err)}`, "error", 3200);
    }
  }, [
    assets,
    bodyDraft,
    descriptionDraft,
    kindDraft,
    onReloadAssets,
    parsedTagsDraft,
    showToast,
    titleDraft,
    variablesDraft,
  ]);

  const executePendingNav = useCallback(
    (nav: PendingNavigation) => {
      setPendingNav(null);
      if (nav.type === "select-card") {
        if (nav.clearFilters) {
          setKindFilter("all");
          setTagFilter(null);
          setSearch("");
        }
        setSelectedId(nav.id);
      } else if (nav.type === "back-spotlight") onBackToSpotlight();
      else if (nav.type === "create-new") void performCreateNew();
      else if (nav.type === "duplicate-active") void performDuplicateActive();
      else if (nav.type === "set-kind") setKindFilter(nav.kind);
      else if (nav.type === "set-tag") {
        setTagFilter(nav.tag);
        if (kindFilter === "playground") setKindFilter("all");
      } else if (nav.type === "set-search") setSearch(nav.query);
    },
    [kindFilter, onBackToSpotlight, performCreateNew, performDuplicateActive],
  );

  const requestNavigate = useCallback(
    (nav: PendingNavigation) => {
      if (isDirty) {
        setPendingNav(nav);
        return;
      }
      executePendingNav(nav);
    },
    [executePendingNav, isDirty],
  );

  const handleCreateNew = useCallback(() => {
    requestNavigate({ type: "create-new" });
  }, [requestNavigate]);

  const handleDuplicateActive = useCallback(() => {
    requestNavigate({ type: "duplicate-active" });
  }, [requestNavigate]);

  const handleSearchChange = useCallback(
    (nextQuery: string) => {
      const current = activeRef.current;
      if (isDirty && current) {
        const q = nextQuery.trim().toLowerCase();
        const fm = current.doc.frontmatter;
        const stillMatches =
          !q ||
          fm.title.toLowerCase().includes(q) ||
          (fm.alias ?? "").toLowerCase().includes(q) ||
          fm.tags.some((t) => t.toLowerCase().includes(q)) ||
          (fm.description ?? "").toLowerCase().includes(q) ||
          current.doc.body.toLowerCase().includes(q);
        if (!stillMatches) {
          setPendingNav({ type: "set-search", query: nextQuery });
          return;
        }
      }
      setSearch(nextQuery);
    },
    [isDirty],
  );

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

  const toggleAiLab = useCallback(() => {
    setAiLabOpen((prev) => {
      const next = !prev;
      if (next) setInspectorOpen(false);
      return next;
    });
  }, []);

  const toggleInspector = useCallback((forcedTab?: InspectorTab) => {
    if (forcedTab) {
      setInspectorTab(forcedTab);
      setInspectorOpen(true);
      setAiLabOpen(false);
      return;
    }
    setInspectorOpen((prev) => {
      const next = !prev;
      if (next) setAiLabOpen(false);
      return next;
    });
  }, []);

  const bodyDraftRef = useRef(bodyDraft);
  bodyDraftRef.current = bodyDraft;

  const handleApplyQuickFix = useCallback(
    (fix: NormalizedQuickFix) => {
      if (fix.kind === "add_undeclared_var") {
        setVariablesDraft((prev) =>
          prev.some((v) => v.name === fix.varName)
            ? prev
            : [
                ...prev,
                {
                  name: fix.varName,
                  label: fix.varName,
                  type: "text",
                  options: [],
                  default: "",
                  source: null,
                  remember: true,
                },
              ],
        );
        showToast(`已一键收录变量 {{ ${fix.varName} }}，按 Ctrl+S 保存`, "ok");
      } else if (fix.kind === "remove_unused_var") {
        setVariablesDraft((prev) => prev.filter((v) => v.name !== fix.varName));
        showToast(`已清理未使用变量 ${fix.varName}`, "ok");
      } else if (fix.kind === "redact_sensitive") {
        // Always delegate redaction to backend inkant-security in Tauri (#54 P1-4)
        const targetId = activeIdRef.current;
        const snapshotBody = bodyDraftRef.current;
        if (!targetId) return;
        void inkantApi
          .redactSensitive(snapshotBody)
          .then((redacted) => {
            if (activeIdRef.current !== targetId) return;
            if (redacted === snapshotBody) {
              showToast("未发现可脱敏的敏感内容", "ok");
              return;
            }
            setBodyDraft(redacted);
            showToast("已将正文敏感信息替换为 [REDACTED:*]", "ok");
          })
          .catch((err) => {
            if (activeIdRef.current === targetId) {
              showToast(`脱敏失败：${String(err)}`, "error", 3000);
            }
          });
      } else if (fix.kind === "append_output_contract") {
        setBodyDraft((prev) =>
          prev.includes("## 输出约束")
            ? prev
            : `${prev.trimEnd()}\n\n## 输出约束\n- 先给核心结论或可直接使用的成品；\n- 保持精炼克制，禁止空洞客套。`,
        );
        showToast("已追加标准输出约束模块", "ok");
      }
    },
    [showToast],
  );

  // Full Studio keyboard workflow (#39 P0-2, #54 P1-5)
  useEffect(() => {
    const closeNonPaletteModals = () => {
      setTimeMachineOpen(false);
      setShareOpen(false);
      setAgentHubOpen(false);
      setInsightsOpen(false);
    };

    const isEditableTarget = (target: EventTarget | null): boolean => {
      if (!(target instanceof HTMLElement)) return false;
      const tag = target.tagName;
      return (
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        target.isContentEditable ||
        Boolean(target.closest(".cm-editor"))
      );
    };

    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;
      const mod = e.ctrlKey || e.metaKey;
      if (!mod) return;
      const key = e.key.toLowerCase();

      if (key === "k" && !e.shiftKey) {
        e.preventDefault();
        closeNonPaletteModals();
        setShortcutsOpen(false);
        setPaletteOpen((v) => !v);
        return;
      }
      if (e.key === "/") {
        e.preventDefault();
        closeNonPaletteModals();
        setPaletteOpen(false);
        setShortcutsOpen((v) => !v);
        return;
      }

      if (
        timeMachineOpen ||
        shareOpen ||
        agentHubOpen ||
        insightsOpen ||
        paletteOpen ||
        shortcutsOpen ||
        kindFilter === "playground"
      ) {
        return;
      }

      const editingText = isEditableTarget(e.target);

      if (key === "s" && e.shiftKey) {
        e.preventDefault();
        if (activeRef.current) {
          setMilestoneLabel(`里程碑 ${new Date().toLocaleDateString("zh-CN")}`);
          setMilestoneOpen(true);
        }
      } else if (key === "s") {
        e.preventDefault();
        void handleSave();
      } else if (key === "n" && !e.shiftKey) {
        e.preventDefault();
        handleCreateNew();
      } else if (key === "d" && e.shiftKey) {
        // Upgraded from Ctrl+D to Ctrl+Shift+D so editor Ctrl+D word-select/delete is never hijacked (#54 P1-5a)
        e.preventDefault();
        handleDuplicateActive();
      } else if (key === "p" && !e.shiftKey) {
        e.preventDefault();
        toggleInspector();
      } else if (key === "l" && !e.shiftKey) {
        e.preventDefault();
        toggleAiLab();
      } else if (key === "h" && !e.shiftKey && !editingText) {
        e.preventDefault();
        if (activeRef.current) setTimeMachineOpen(true);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    agentHubOpen,
    handleCreateNew,
    handleDuplicateActive,
    handleSave,
    insightsOpen,
    kindFilter,
    paletteOpen,
    shareOpen,
    shortcutsOpen,
    timeMachineOpen,
    toggleAiLab,
    toggleInspector,
  ]);

  const insertChip = (snippet: string) => {
    if (!rawSourceMode && editorRef.current) {
      editorRef.current.insertAtCursor(snippet);
      return;
    }
    setBodyDraft(
      (prev) => `${prev}${prev.endsWith("\n") || prev.length === 0 ? "" : "\n"}${snippet}`,
    );
  };

  // Complete YAML raw Markdown preview (#39 P0-3)
  const rawMarkdownPreview = useMemo(() => {
    if (!active) return "";
    return serializePromptDocToMarkdown({
      id: active.doc.frontmatter.id,
      title: titleDraft || active.doc.frontmatter.title,
      alias: aliasDraft.trim() || null,
      kind: kindDraft,
      tags: parsedTagsDraft,
      description: descriptionDraft.trim() || null,
      pinned: pinnedDraft,
      variables: variablesDraft,
      body: effectiveBody,
    });
  }, [
    active,
    aliasDraft,
    descriptionDraft,
    effectiveBody,
    kindDraft,
    parsedTagsDraft,
    pinnedDraft,
    titleDraft,
    variablesDraft,
  ]);

  const includeCandidates = useMemo(
    () => assets.filter((a) => a.doc.frontmatter.id !== activeId),
    [assets, activeId],
  );

  const mod = modKeyLabel();
  const rightDrawerOpen = aiLabOpen || inspectorOpen;

  const paletteCommands = useMemo<PaletteCommand[]>(
    () => [
      {
        id: "new-card",
        label: "新建提示词卡片",
        group: "新建",
        shortcut: `${mod}+N`,
        keywords: "new create 新建",
        action: () => void handleCreateNew(),
      },
      {
        id: "dup-card",
        label: "克隆复制当前卡片",
        group: "卡片",
        shortcut: `${mod}+⇧+D`,
        keywords: "duplicate clone 复制",
        action: () => handleDuplicateActive(),
      },
      {
        id: "toggle-pin",
        label: pinnedDraft ? "取消置顶当前卡片" : "置顶当前卡片",
        group: "卡片",
        keywords: "pin star 置顶",
        action: () => setPinnedDraft((p) => !p),
      },
      {
        id: "toggle-inspector",
        label: "开关实时试填预览 / 成本 / 体检抽屉",
        group: "面板",
        shortcut: `${mod}+P`,
        keywords: "preview lint cost 预览 体检",
        action: () => toggleInspector(),
      },
      {
        id: "toggle-ai-lab",
        label: "开关 AI 实验室（炼丹 & 并发赛马）",
        group: "面板",
        shortcut: `${mod}+L`,
        keywords: "ai lab arena polish 炼丹 比武",
        action: () => toggleAiLab(),
      },
      {
        id: "open-time-machine",
        label: "打开历史时光机（红绿 Diff）",
        group: "工具",
        shortcut: `${mod}+H`,
        keywords: "history snapshot 时光机",
        action: () => active && setTimeMachineOpen(true),
      },
      {
        id: "open-share",
        label: "打开工艺分享卡片（5 皮肤导出）",
        group: "工具",
        keywords: "share card svg png 分享",
        action: () => active && setShareOpen(true),
      },
      {
        id: "open-agent-hub",
        label: "打开连接 AI 助手 & 生态中心",
        group: "生态",
        keywords: "mcp agent hub import pack",
        action: () => setAgentHubOpen(true),
      },
      {
        id: "open-insights",
        label: "打开 Vault 本地统计 & JSON 备份恢复",
        group: "数据",
        keywords: "stats backup restore 统计 备份",
        action: () => setInsightsOpen(true),
      },
      {
        id: "toggle-theme",
        label: dark ? "切换为暖宣纸（浅色）主题" : "切换为午夜石墨黑曜（暗色）主题",
        group: "外观",
        keywords: "theme dark light 主题",
        action: onToggleDark,
      },
      {
        id: "back-spotlight",
        label: "返回 Spotlight 瞬发悬浮窗",
        group: "导航",
        keywords: "spotlight 悬浮窗",
        action: () => requestNavigate({ type: "back-spotlight" }),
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
      active,
      dark,
      handleCreateNew,
      handleDuplicateActive,
      mod,
      onToggleDark,
      pinnedDraft,
      requestNavigate,
      toggleAiLab,
      toggleInspector,
    ],
  );

  return (
    <div
      data-testid="studio-view"
      className="relative flex h-full w-full flex-col overflow-hidden"
      style={{ backgroundColor: "var(--ink-surface-0)" }}
    >
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left Navigation Rail (184px compact / 220px widescreen) */}
        <aside
          className="flex w-[184px] shrink-0 flex-col border-r p-2.5 lg:w-[220px]"
          style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
        >
          {/* Matte Engraved Brand Seal */}
          <div className="mb-3 flex items-center justify-between px-1">
            <div className="flex items-center gap-2">
              <div
                className="flex h-7 w-7 items-center justify-center rounded-[6px] border text-sm font-extrabold"
                style={{
                  backgroundColor: "var(--ink-accent)",
                  borderColor: "var(--ink-accent-hover)",
                  color: "var(--ink-accent-on)",
                  boxShadow: "inset 0 1px 0 rgba(255,255,255,0.28)",
                }}
              >
                墨
              </div>
              <div>
                <div className="text-[13px] font-bold leading-tight tracking-tight">Inkant</div>
                <div className="font-mono text-[9.5px]" style={{ color: "var(--ink-fg-faint)" }}>
                  LOCAL · RUST
                </div>
              </div>
            </div>
            <button
              type="button"
              onClick={onToggleDark}
              className="ink-btn p-1.5"
              aria-label="切换主题"
              title="切换暗/浅主题"
            >
              {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
            </button>
          </div>

          <button
            type="button"
            data-testid="back-to-spotlight-btn"
            onClick={() => requestNavigate({ type: "back-spotlight" })}
            className="ink-btn mb-2.5 justify-between px-2 py-1.5 text-xs font-medium"
            style={{ backgroundColor: "var(--ink-surface-2)" }}
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <Search className="h-3.5 w-3.5 shrink-0" style={{ color: "var(--ink-accent-fg)" }} />
              <span className="whitespace-nowrap lg:hidden">瞬发窗</span>
              <span className="hidden whitespace-nowrap lg:inline">瞬发悬浮窗</span>
            </span>
            <kbd className="ink-kbd shrink-0 text-[9.5px]">Alt+Space</kbd>
          </button>

          <nav className="space-y-0.5 text-xs">
            {[
              { id: "all", label: "全部卡片", icon: Layers, count: assets.length },
              {
                id: "pinned",
                label: "已置顶",
                icon: Star,
                count: assets.filter((a) => Boolean(a.doc.frontmatter.pinned)).length,
              },
              {
                id: "prompt",
                label: "提示词 Prompts",
                icon: Sparkles,
                count: assets.filter((a) => a.doc.frontmatter.kind === "prompt").length,
              },
              {
                id: "persona",
                label: "角色 Personas",
                icon: BookOpen,
                count: assets.filter((a) => a.doc.frontmatter.kind === "persona").length,
              },
              {
                id: "skill",
                label: "技能 SKILL.md",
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
                  onClick={() => requestNavigate({ type: "set-kind", kind: nav.id as KindFilter })}
                  className="flex w-full items-center justify-between rounded-[6px] px-2 py-1.5 transition"
                  style={{
                    backgroundColor: current ? "var(--ink-accent-soft)" : "transparent",
                    color: current ? "var(--ink-accent-fg)" : "var(--ink-fg-secondary)",
                    fontWeight: current ? 600 : 400,
                  }}
                >
                  <span className="flex min-w-0 items-center gap-2 truncate">
                    <Icon className="h-3.5 w-3.5 shrink-0" />
                    <span className="truncate">{nav.label}</span>
                  </span>
                  <span
                    className="ink-num shrink-0 font-mono text-[10.5px]"
                    style={{ color: current ? "var(--ink-accent-fg)" : "var(--ink-fg-faint)" }}
                  >
                    {nav.count}
                  </span>
                </button>
              );
            })}
          </nav>

          {/* Quick Tag Filters */}
          {topTags.length > 0 && (
            <div className="mt-2.5 border-t pt-2.5" style={{ borderColor: "var(--ink-border-subtle)" }}>
              <div
                className="mb-1.5 px-1 font-mono text-[10px] uppercase"
                style={{ color: "var(--ink-fg-faint)" }}
              >
                标签快筛
              </div>
              <div className="flex flex-wrap gap-1 px-0.5">
                {topTags.map((t) => {
                  const activeTag = tagFilter === t.tag;
                  return (
                    <button
                      key={t.tag}
                      type="button"
                      onClick={() =>
                        requestNavigate({
                          type: "set-tag",
                          tag: activeTag ? null : t.tag,
                        })
                      }
                      className="rounded-[4px] border px-1.5 py-0.5 text-[10.5px] transition"
                      style={{
                        borderColor: activeTag ? "var(--ink-include-border)" : "var(--ink-border-subtle)",
                        backgroundColor: activeTag ? "var(--ink-include-bg)" : "var(--ink-surface-2)",
                        color: activeTag ? "var(--ink-include-fg)" : "var(--ink-fg-muted)",
                      }}
                    >
                      #{t.tag}
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          <div className="my-2.5 border-t" style={{ borderColor: "var(--ink-border-subtle)" }} />

          <div className="space-y-0.5 text-xs">
            <button
              type="button"
              data-testid="nav-playground"
              onClick={() => requestNavigate({ type: "set-kind", kind: "playground" })}
              className="flex w-full items-center gap-2 rounded-[6px] px-2 py-1.5 transition"
              style={{
                backgroundColor: kindFilter === "playground" ? "var(--ink-accent-soft)" : "transparent",
                color: kindFilter === "playground" ? "var(--ink-accent-fg)" : "var(--ink-fg-secondary)",
                fontWeight: kindFilter === "playground" ? 600 : 400,
              }}
            >
              <Wand2 className="h-3.5 w-3.5 shrink-0" style={{ color: "var(--ink-accent-fg)" }} />
              <span className="truncate">10 秒试射靶场</span>
            </button>

            <button
              type="button"
              data-testid="open-agent-hub-btn"
              onClick={() => setAgentHubOpen(true)}
              className="flex w-full items-center gap-2 rounded-[6px] px-2 py-1.5 transition hover:bg-[var(--ink-hover-bg)]"
              style={{ color: "var(--ink-fg-secondary)" }}
            >
              <Plug className="h-3.5 w-3.5 shrink-0" style={{ color: "var(--ink-include-fg)" }} />
              <span className="truncate">AI 助手 & 生态中心</span>
            </button>

            <button
              type="button"
              data-testid="open-vault-insights-btn"
              onClick={() => setInsightsOpen(true)}
              className="flex w-full items-center gap-2 rounded-[6px] px-2 py-1.5 transition hover:bg-[var(--ink-hover-bg)]"
              style={{ color: "var(--ink-fg-secondary)" }}
            >
              <BarChart3 className="h-3.5 w-3.5 shrink-0" style={{ color: "var(--ink-ok-fg)" }} />
              <span className="truncate">本地统计 & 备份</span>
            </button>
          </div>

          {/* Bottom Hardware Detent Switch for Developer Mode */}
          <div className="mt-auto pt-2.5">
            <div
              className="flex items-center justify-between rounded-[6px] border px-2.5 py-1.5 text-[11px]"
              style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-2)" }}
            >
              <span className="truncate" style={{ color: "var(--ink-fg-secondary)" }}>
                开发者 / 源码
              </span>
              <button
                type="button"
                role="switch"
                aria-checked={devMode}
                aria-label="开发者 / 源码视图"
                data-testid="dev-mode-toggle"
                data-checked={devMode ? "true" : "false"}
                onClick={() => {
                  setDevMode((prev) => {
                    const next = !prev;
                    if (!next) setRawSourceMode(false);
                    return next;
                  });
                }}
                className="ink-switch"
              >
                <span className="ink-switch-thumb" />
              </button>
            </div>
          </div>
        </aside>

        {/* Main Content Area */}
        {kindFilter === "playground" ? (
          <main
            className="flex min-w-0 flex-1 overflow-y-auto p-6"
            style={{ backgroundColor: "var(--ink-surface-0)" }}
          >
            <OnboardingPlayground onComplete={() => setKindFilter("all")} />
          </main>
        ) : (
          <div className="flex min-w-0 flex-1 overflow-hidden">
            {/* Middle Column: Card List */}
            <section
              className={`flex shrink-0 flex-col border-r transition-all ${
                rightDrawerOpen ? "w-[212px]" : "w-[212px] lg:w-[240px]"
              }`}
              style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
            >
              <div
                className="flex h-11 shrink-0 items-center gap-1.5 border-b px-2.5"
                style={{ borderColor: "var(--ink-border)" }}
              >
                <div className="relative flex min-w-0 flex-1 items-center">
                  <Search
                    className="pointer-events-none absolute left-2 h-3.5 w-3.5"
                    style={{ color: "var(--ink-fg-faint)" }}
                  />
                  <input
                    value={search}
                    onChange={(e) => handleSearchChange(e.target.value)}
                    placeholder="筛选卡片..."
                    className="ink-input w-full py-1 pl-7 pr-2 text-xs"
                  />
                </div>
                <button
                  type="button"
                  data-testid="new-card-btn"
                  onClick={() => handleCreateNew()}
                  className="ink-btn-primary shrink-0 p-1.5"
                  title={`新建卡片 (${mod}+N)`}
                  aria-label="新建提示词"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>

              <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
                {filtered.length === 0 ? (
                  <div className="px-3 py-8 text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
                    <p>当前筛选下暂无匹配卡片</p>
                    {hasActiveFilter && (
                      <button
                        type="button"
                        onClick={() => {
                          setSearch("");
                          setTagFilter(null);
                          setKindFilter("all");
                        }}
                        className="ink-btn mt-2.5 px-2.5 py-1 text-[11px]"
                      >
                        清空筛选条件
                      </button>
                    )}
                  </div>
                ) : (
                  filtered.map((item) => {
                    const fm = item.doc.frontmatter;
                    const isSelected = active?.doc.frontmatter.id === fm.id;
                    return (
                      <button
                        key={fm.id}
                        type="button"
                        data-testid={`studio-card-${fm.id}`}
                        onClick={() => {
                          if (fm.id !== active?.doc.frontmatter.id) {
                            requestNavigate({ type: "select-card", id: fm.id });
                          }
                        }}
                        className="mb-1 w-full rounded-[6px] border px-2.5 py-2 text-left transition"
                        style={{
                          borderColor: isSelected ? "var(--ink-accent-border)" : "transparent",
                          backgroundColor: isSelected ? "var(--ink-surface-3)" : "transparent",
                          boxShadow: isSelected ? "inset 0 1px 0 var(--ink-specular)" : "none",
                        }}
                      >
                        <div className="flex items-center justify-between gap-1.5">
                          <span className="flex min-w-0 items-center gap-1.5 text-xs font-semibold">
                            {isSelected && isDirty && (
                              <span
                                data-testid="unsaved-dot"
                                title="有未保存改动（Ctrl+S 保存）"
                                className="ink-led ink-led-accent"
                              />
                            )}
                            {fm.pinned && (
                              <Star
                                className="h-3 w-3 shrink-0 fill-current"
                                style={{ color: "var(--ink-accent-fg)" }}
                              />
                            )}
                            <span className="truncate" style={{ color: "var(--ink-fg)" }}>
                              {fm.title}
                            </span>
                          </span>
                          {fm.alias && <kbd className="ink-kbd-accent shrink-0">{fm.alias}</kbd>}
                        </div>
                        <div
                          className="mt-1 line-clamp-2 text-[11px] leading-snug"
                          style={{ color: "var(--ink-fg-muted)" }}
                        >
                          {fm.description || item.doc.body.slice(0, 68)}
                        </div>
                      </button>
                    );
                  })
                )}
              </div>
            </section>

            {/* Right Main Zed-Style Borderless Editor Column */}
            <main
              className="relative flex min-w-0 flex-1 flex-col"
              style={{ backgroundColor: "var(--ink-surface-2)" }}
            >
              {active ? (
                <>
                  {/* Compact 44px Editor Header */}
                  <header
                    className="flex h-11 shrink-0 items-center justify-between gap-2 border-b px-3.5"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    <div className="flex min-w-[175px] flex-1 items-center gap-1.5">
                      <input
                        data-testid="editor-title-input"
                        value={titleDraft}
                        onChange={(e) => setTitleDraft(e.target.value)}
                        className="min-w-0 flex-1 bg-transparent text-[13.5px] font-bold outline-none"
                        style={{ color: "var(--ink-fg)" }}
                      />
                      <div className="relative flex shrink-0 items-center">
                        <input
                          data-testid="editor-alias-input"
                          value={aliasDraft}
                          onChange={(e) => setAliasDraft(e.target.value)}
                          placeholder="别名"
                          title={
                            aliasConflictCard
                              ? `别名冲突：已被「${aliasConflictCard.doc.frontmatter.title}」使用`
                              : "2 字母快捷别名（如 cr / rs）"
                          }
                          className="ink-input w-11 px-1 py-0.5 text-center font-mono text-[11px]"
                          style={
                            aliasConflictCard
                              ? {
                                  borderColor: "var(--ink-danger)",
                                  color: "var(--ink-danger-fg)",
                                }
                              : undefined
                          }
                        />
                      </div>
                    </div>

                    {/* Concise Action Toolbar */}
                    <div className="flex shrink-0 items-center gap-1 text-[11.5px]">
                      {devMode && (
                        <button
                          type="button"
                          data-testid="toggle-raw-md-btn"
                          onClick={() => setRawSourceMode((s) => !s)}
                          className="ink-btn px-1.5 py-1"
                          style={
                            rawSourceMode
                              ? {
                                  borderColor: "var(--ink-accent)",
                                  backgroundColor: "var(--ink-accent-soft)",
                                  color: "var(--ink-accent-fg)",
                                }
                              : undefined
                          }
                          title="切换完整 YAML Markdown 源码"
                        >
                          <Code2 className="h-3.5 w-3.5" />
                          <span className={rightDrawerOpen ? "hidden 2xl:inline" : "hidden xl:inline"}>MD</span>
                        </button>
                      )}
                      <button
                        type="button"
                        data-testid="open-inspector-btn"
                        onClick={() => toggleInspector()}
                        className="ink-btn px-1.5 py-1 font-medium"
                        style={
                          inspectorOpen
                            ? {
                                borderColor: "var(--ink-accent)",
                                backgroundColor: "var(--ink-accent-soft)",
                                color: "var(--ink-accent-fg)",
                              }
                            : undefined
                        }
                        title={`实时试填预览 / 成本 / 体检 (${mod}+P)`}
                      >
                        <Eye className="h-3.5 w-3.5" />
                        <span className={rightDrawerOpen ? "hidden 2xl:inline" : "hidden xl:inline"}>预览</span>
                      </button>
                      <button
                        type="button"
                        data-testid="open-time-machine-btn"
                        onClick={() => setTimeMachineOpen(true)}
                        className="ink-btn px-1.5 py-1"
                        title={`历史时光机 (${mod}+H)`}
                      >
                        <History className="h-3.5 w-3.5" />
                        <span className={rightDrawerOpen ? "hidden 2xl:inline" : "hidden xl:inline"}>时光机</span>
                      </button>
                      <button
                        type="button"
                        data-testid="open-share-card-btn"
                        onClick={() => setShareOpen(true)}
                        className="ink-btn px-1.5 py-1"
                        title="导出分享卡片"
                      >
                        <Share2 className="h-3.5 w-3.5" />
                        <span className={rightDrawerOpen ? "hidden 2xl:inline" : "hidden xl:inline"}>分享</span>
                      </button>
                      <button
                        type="button"
                        data-testid="open-ai-lab-btn"
                        onClick={toggleAiLab}
                        className="ink-btn px-2 py-1 font-medium"
                        style={
                          aiLabOpen
                            ? {
                                borderColor: "var(--ink-accent)",
                                backgroundColor: "var(--ink-accent-soft)",
                                color: "var(--ink-accent-fg)",
                              }
                            : undefined
                        }
                        title={`AI 实验室：炼丹 & 多模型赛马 (${mod}+L)`}
                      >
                        <Wand2 className="h-3.5 w-3.5" />
                        <span className={rightDrawerOpen ? "hidden 2xl:inline" : "hidden xl:inline"}>
                          AI 实验室
                        </span>
                        <span className={rightDrawerOpen ? "inline 2xl:hidden" : "inline xl:hidden"}>
                          AI
                        </span>
                      </button>

                      <button
                        type="button"
                        data-testid="duplicate-card-btn"
                        onClick={() => handleDuplicateActive()}
                        className="ink-btn p-1.5"
                        title={`克隆复制当前卡片 (${mod}+⇧+D)`}
                        aria-label="复制当前卡片"
                      >
                        <CopyPlus className="h-3.5 w-3.5" />
                      </button>

                      {confirmDeleteId === active.doc.frontmatter.id ? (
                        <div className="flex items-center gap-1">
                          <button
                            type="button"
                            data-testid="confirm-delete-card-btn"
                            disabled={deleting}
                            onClick={() => void handleDeleteActive()}
                            className="rounded-[6px] px-2 py-1 text-[11px] font-semibold text-white"
                            style={{ backgroundColor: "var(--ink-danger)" }}
                          >
                            {deleting ? "删除中..." : "确认删除"}
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteId(null)}
                            className="ink-btn px-2 py-1 text-[11px]"
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          data-testid="delete-card-btn"
                          onClick={() => setConfirmDeleteId(active.doc.frontmatter.id)}
                          className="ink-btn p-1.5 hover:text-[var(--ink-danger-fg)]"
                          title="删除当前卡片"
                          aria-label="删除当前卡片"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}

                      {/* Stateful Save Button: Clean calm ghost vs Dirty primary with ⌘S keycap */}
                      <button
                        type="button"
                        data-testid="save-card-btn"
                        disabled={saving}
                        onClick={() => void handleSave()}
                        className={isDirty ? "ink-btn-primary px-2.5 py-1" : "ink-btn px-2 py-1"}
                        title={`保存改动 (${mod}+S)`}
                      >
                        {isDirty ? (
                          <>
                            <Save className="h-3.5 w-3.5" />
                            <span>{saving ? "保存中..." : "保存"}</span>
                            <kbd className="ink-kbd-on-accent hidden xl:inline-flex">{mod}S</kbd>
                          </>
                        ) : (
                          <>
                            <span className="ink-led ink-led-ok" />
                            <span>已保存</span>
                          </>
                        )}
                      </button>
                    </div>
                  </header>

                  {/* Duplicate Alias Inline Warning (#41 Med#2) */}
                  {aliasConflictCard && (
                    <div
                      data-testid="alias-conflict-banner"
                      className="flex items-center gap-2 border-b px-4 py-1 text-[11px]"
                      style={{
                        borderColor: "var(--ink-danger)",
                        backgroundColor: "var(--ink-danger-soft)",
                        color: "var(--ink-danger-fg)",
                      }}
                    >
                      <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                      <span>
                        短别名 <code className="font-mono font-bold">{aliasDraft.trim()}</code> 与卡片「
                        {aliasConflictCard.doc.frontmatter.title}」重复，Spotlight 搜索可能冲突。
                      </span>
                    </div>
                  )}

                  {/* Unsaved Changes Navigation Guard Banner (#41 Med#2) */}
                  {pendingNav && (
                    <div
                      data-testid="unsaved-guard-banner"
                      className="flex flex-wrap items-center justify-between gap-2 border-b px-4 py-1.5 text-xs"
                      style={{
                        borderColor: "var(--ink-accent)",
                        backgroundColor: "var(--ink-accent-soft)",
                        color: "var(--ink-accent-fg)",
                      }}
                    >
                      <span>当前卡片有尚未保存的改动，是否先保存再离开？</span>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={async () => {
                            const ok = await handleSave();
                            if (ok) executePendingNav(pendingNav);
                          }}
                          className="ink-btn-primary px-2.5 py-0.5 text-[11px]"
                        >
                          保存并继续
                        </button>
                        <button
                          type="button"
                          onClick={() => executePendingNav(pendingNav)}
                          className="ink-btn px-2.5 py-0.5 text-[11px]"
                        >
                          放弃改动
                        </button>
                        <button
                          type="button"
                          onClick={() => setPendingNav(null)}
                          className="ink-btn px-2 py-0.5 text-[11px]"
                        >
                          取消
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Named Milestone Snapshot Prompt (Ctrl+Shift+S) */}
                  {milestoneOpen && (
                    <div
                      data-testid="milestone-snapshot-bar"
                      className="flex items-center gap-2 border-b px-4 py-1.5 text-xs"
                      style={{
                        borderColor: "var(--ink-border)",
                        backgroundColor: "var(--ink-surface-1)",
                      }}
                    >
                      <span className="shrink-0 font-medium" style={{ color: "var(--ink-accent-fg)" }}>
                        命名里程碑快照：
                      </span>
                      <input
                        autoFocus
                        value={milestoneLabel}
                        onChange={(e) => setMilestoneLabel(e.target.value)}
                        onKeyDown={(e) => {
                          const native = e.nativeEvent as globalThis.KeyboardEvent & {
                            keyCode?: number;
                          };
                          if (native.isComposing || native.keyCode === 229) return;
                          if (e.key === "Enter") {
                            e.preventDefault();
                            void handleSave(
                              undefined,
                              milestoneLabel.trim() || "里程碑快照",
                              undefined,
                              true,
                            );
                            setMilestoneOpen(false);
                          } else if (e.key === "Escape") {
                            setMilestoneOpen(false);
                          }
                        }}
                        placeholder="如：v3 压测通过版..."
                        className="ink-input min-w-0 flex-1 px-2 py-0.5 text-xs"
                      />
                      <button
                        type="button"
                        onClick={() => {
                          void handleSave(
                            undefined,
                            milestoneLabel.trim() || "里程碑快照",
                            undefined,
                            true,
                          );
                          setMilestoneOpen(false);
                        }}
                        className="ink-btn-primary px-2.5 py-0.5 text-[11px]"
                      >
                        保存快照
                      </button>
                      <button
                        type="button"
                        onClick={() => setMilestoneOpen(false)}
                        className="ink-btn px-2 py-0.5 text-[11px]"
                      >
                        取消
                      </button>
                    </div>
                  )}

                  {/* Metadata & Visual Variable Capsule Bar */}
                  <VariableMetaBar
                    key={active.doc.frontmatter.id}
                    kind={kindDraft}
                    onChangeKind={setKindDraft}
                    pinned={pinnedDraft}
                    onTogglePin={() => setPinnedDraft((p) => !p)}
                    description={descriptionDraft}
                    onChangeDescription={setDescriptionDraft}
                    tags={tagsDraft}
                    onChangeTags={setTagsDraft}
                    variables={variablesDraft}
                    onChangeVariables={setVariablesDraft}
                    undeclaredVars={healthReport?.undeclared_vars ?? EMPTY_STRINGS}
                    unusedVars={healthReport?.unused_vars ?? EMPTY_STRINGS}
                    onInsertVarInBody={(varName) => insertChip(`{{ ${varName} }}`)}
                  />

                  {/* Single-Line 32px Quick Chip Insertion Strip (never wraps to 3 rows!) */}
                  <div
                    className="relative flex h-8 shrink-0 items-center justify-between gap-2 border-b px-4 text-[11px]"
                    style={{ borderColor: "var(--ink-border-subtle)", backgroundColor: "var(--ink-surface-2)" }}
                  >
                    <div className="flex min-w-0 flex-nowrap items-center gap-1.5 overflow-x-auto">
                      {[
                        { label: "{{ var }}", snippet: "{{ topic }}" },
                        { label: "{{ clipboard }}", snippet: "{{ clipboard }}" },
                        { label: "{{ git.diff }}", snippet: "```diff\n{{ git.diff }}\n```" },
                        { label: "{{ url }}", snippet: "{{ url.readable }}" },
                      ].map((chip) => (
                        <button
                          key={chip.label}
                          type="button"
                          onClick={() => insertChip(chip.snippet)}
                          className="ink-btn shrink-0 px-2 py-0.5 font-mono text-[10.5px]"
                        >
                          + {chip.label}
                        </button>
                      ))}

                      {/* Dynamic @include selector backed by real Vault assets */}
                      <button
                        type="button"
                        data-testid="insert-include-picker-btn"
                        onClick={() => setIncludePickerOpen((o) => !o)}
                        className="ink-btn shrink-0 px-2 py-0.5 font-mono text-[10.5px]"
                        style={{
                          borderColor: includePickerOpen ? "var(--ink-include-border)" : undefined,
                          color: "var(--ink-include-fg)",
                        }}
                      >
                        + @include ▾
                      </button>
                    </div>

                    {/* Real Vault @include Picker Popover */}
                    {includePickerOpen && (
                      <div
                        data-testid="include-picker-popover"
                        className="ink-modal absolute left-4 top-8 z-30 max-h-56 w-72 overflow-y-auto rounded-[8px] p-1.5"
                        style={{ backgroundColor: "var(--ink-surface-3)" }}
                      >
                        <div
                          className="px-2 py-1 font-mono text-[10px]"
                          style={{ color: "var(--ink-fg-faint)" }}
                        >
                          选择 Vault 资产插入 @include(slug)
                        </div>
                        {includeCandidates.map((cand) => (
                          <button
                            key={cand.doc.frontmatter.id}
                            type="button"
                            onClick={() => {
                              insertChip(`@include(${cand.doc.frontmatter.id})`);
                              setIncludePickerOpen(false);
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-[5px] px-2 py-1.5 text-left text-xs transition hover:bg-[var(--ink-hover-bg)]"
                          >
                            <span className="truncate font-medium" style={{ color: "var(--ink-fg)" }}>
                              {cand.doc.frontmatter.title}
                            </span>
                            <span
                              className="shrink-0 font-mono text-[10px]"
                              style={{ color: "var(--ink-include-fg)" }}
                            >
                              {cand.doc.frontmatter.id}
                            </span>
                          </button>
                        ))}
                      </div>
                    )}
                  </div>

                  {/* Zed-Style Borderless Full-Height Editor Canvas (ZERO p-5 moat!) */}
                  <div className="min-h-0 flex-1 overflow-hidden">
                    {rawSourceMode ? (
                      <pre
                        data-testid="raw-md-source"
                        className="h-full overflow-auto p-4 font-mono text-xs leading-relaxed"
                        style={{
                          backgroundColor: "var(--ink-surface-0)",
                          color: "var(--ink-fg-secondary)",
                        }}
                      >
                        {rawMarkdownPreview}
                      </pre>
                    ) : (
                      <PromptCodeEditor
                        key={active.doc.frontmatter.id}
                        ref={editorRef}
                        dark={dark}
                        value={effectiveBody}
                        onChange={setBodyDraft}
                        danglingIncludes={healthReport?.dangling_includes ?? EMPTY_STRINGS}
                        onCursorChange={setCursorPos}
                      />
                    )}
                  </div>

                  {/* Floating non-overlapping save toast pill */}
                  {saveToast && (
                    <div
                      className="pointer-events-none absolute bottom-3 right-4 z-20 rounded-[6px] border px-3 py-1.5 text-[11.5px] font-medium shadow-lg"
                      style={{
                        borderColor:
                          saveToast.tone === "error" ? "var(--ink-danger)" : "var(--ink-ok)",
                        backgroundColor: "var(--ink-surface-3)",
                        color:
                          saveToast.tone === "error"
                            ? "var(--ink-danger-fg)"
                            : "var(--ink-ok-fg)",
                      }}
                    >
                      {saveToast.text}
                    </div>
                  )}
                </>
              ) : (
                <div className="m-auto text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
                  <p>{hasActiveFilter ? "当前筛选条件下没有卡片" : "暂无卡片，点击左侧「+」创建第一张提示词"}</p>
                  {hasActiveFilter && (
                    <button
                      type="button"
                      onClick={() => {
                        setSearch("");
                        setTagFilter(null);
                        setKindFilter("all");
                      }}
                      className="ink-btn mt-2.5 px-3 py-1 text-xs"
                    >
                      清空筛选条件
                    </button>
                  )}
                </div>
              )}
            </main>

            {/* Right Mutually-Exclusive Drawer Slot: Studio Inspector OR AI Lab */}
            {active && (
              <>
                <StudioInspectorDrawer
                  open={inspectorOpen}
                  onClose={() => setInspectorOpen(false)}
                  tab={inspectorTab}
                  onChangeTab={setInspectorTab}
                  variables={resolvedVarsForDraft}
                  previewVarValues={previewVarValues}
                  onChangePreviewVar={(name, val) => {
                    previewEditedKeysRef.current.add(name);
                    setPreviewVarValues((prev) => ({ ...prev, [name]: val }));
                  }}
                  renderRes={previewRender}
                  renderError={previewRenderError}
                  healthReport={healthReport}
                  onApplyQuickFix={handleApplyQuickFix}
                />
                <AiLabDrawer
                  open={aiLabOpen}
                  onClose={() => setAiLabOpen(false)}
                  assetId={active.doc.frontmatter.id}
                  promptBody={effectiveBody}
                  renderedPrompt={previewRender?.rendered || effectiveBody}
                  onApplyPolished={(targetId, next) => handleSave(next, "AI 炼丹升级", targetId)}
                  onCaptureFewShot={async (targetId, sampleInput, sampleOutput) => {
                    const bodyAtClick = effectiveBody;
                    try {
                      const updated = await inkantApi.appendFewShot(
                        bodyAtClick,
                        sampleInput,
                        sampleOutput,
                      );
                      if (activeIdRef.current !== targetId) return false;
                      return await handleSave(updated, "收为 Few-Shot 范例", targetId);
                    } catch (err) {
                      showToast(`追加 Few-Shot 失败：${String(err)}`, "error", 3000);
                      return false;
                    }
                  }}
                />
              </>
            )}
          </div>
        )}
      </div>

      {/* Full-Width 28px Studio Bottom Telemetry HUD */}
      <TelemetryHudBar
        filePath={active?.doc.path ?? null}
        cursor={cursorPos}
        lintScore={healthReport?.score ?? null}
        lintGrade={healthReport?.grade ?? null}
        lintCount={healthReport?.diagnostics.length ?? 0}
        sensitiveCount={findings.length}
        tokens={tokens}
        onOpenLint={() => toggleInspector("lint")}
        onOpenShortcuts={() => setShortcutsOpen(true)}
        onCopyPath={() => showToast("已复制文件相对路径", "ok", 1400)}
      />

      {active && (
        <>
          <TimeMachineModal
            open={timeMachineOpen}
            onClose={() => setTimeMachineOpen(false)}
            assetId={active.doc.frontmatter.id}
            currentBody={effectiveBody}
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
                alias: aliasDraft.trim() || null,
                kind: kindDraft,
                pinned: pinnedDraft,
                tags: parsedTagsDraft,
                description: descriptionDraft.trim() || null,
                variables: variablesDraft,
              },
              body: effectiveBody,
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

      <VaultInsightsModal
        open={insightsOpen}
        onClose={() => setInsightsOpen(false)}
        onAssetsMutated={onReloadAssets}
        onJumpToAsset={(id) => requestNavigate({ type: "select-card", id, clearFilters: true })}
      />

      <CommandPaletteModal
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        commands={paletteCommands}
        assets={assets}
        onSelectAsset={(id) => requestNavigate({ type: "select-card", id, clearFilters: true })}
      />

      <ShortcutCheatsheetModal open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
    </div>
  );
}
