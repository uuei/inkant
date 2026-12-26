import { useEffect, useMemo, useRef, useState } from "react";
import {
  BookmarkPlus,
  Check,
  Cpu,
  Eye,
  EyeOff,
  KeyRound,
  Play,
  Square,
  Trash2,
  Wand2,
  X,
  Zap,
} from "lucide-react";
import { useTimedToast } from "../hooks/useTimedToast";
import { createRunId, inkantApi } from "../lib/bridge";
import { safeSliceCodePoints } from "../lib/markdownPortable";
import type {
  CompletionResult,
  LlmStreamEvent,
  ModelProfileStatus,
  PolishSuggestion,
  ProviderKind,
} from "../types";

interface AiLabDrawerProps {
  open: boolean;
  onClose: () => void;
  assetId: string;
  promptBody: string;
  renderedPrompt: string;
  onApplyPolished: (targetAssetId: string, nextBody: string) => Promise<boolean>;
  onCaptureFewShot: (
    targetAssetId: string,
    sampleInput: string,
    sampleOutput: string,
  ) => Promise<boolean>;
}

interface StreamingArenaCard {
  model_id: string;
  display_name: string;
  status: "pending" | "streaming" | "done" | "error";
  text: string;
  ttft_ms: number;
  elapsed_ms: number;
  output_tokens: number;
  tps: number;
  estimated_cost_usd: number;
  cancelled?: boolean;
  result?: CompletionResult;
  error?: string | null;
}

const POLISH_DEBOUNCE_MS = 280;

export function AiLabDrawer({
  open,
  onClose,
  assetId,
  promptBody,
  renderedPrompt,
  onApplyPolished,
  onCaptureFewShot,
}: AiLabDrawerProps) {
  const [tab, setTab] = useState<"polish" | "arena" | "keys">("polish");
  const [polishResult, setPolishResult] = useState<PolishSuggestion | null>(null);
  const [selectedLines, setSelectedLines] = useState<Record<number, boolean>>({});
  const [deepPolishing, setDeepPolishing] = useState(false);
  const [models, setModels] = useState<ModelProfileStatus[]>([]);
  const [chosenModels, setChosenModels] = useState<string[]>([
    "deepseek-chat",
    "claude-sonnet-4-5",
    "gemini-2.5-flash",
  ]);
  const [arenaCards, setArenaCards] = useState<StreamingArenaCard[]>([]);
  const [arenaError, setArenaError] = useState<string | null>(null);
  const [runningArena, setRunningArena] = useState(false);
  const [applyingPolish, setApplyingPolish] = useState(false);
  const [capturingModelId, setCapturingModelId] = useState<string | null>(null);
  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const [showKeyMap, setShowKeyMap] = useState<Record<string, boolean>>({});
  const [savingProvider, setSavingProvider] = useState<string | null>(null);

  const { toast, showToast } = useTimedToast(2200);
  const arenaReqIdRef = useRef(0);
  const activeRunIdRef = useRef<string | null>(null);
  const deepPolishRunIdRef = useRef<string | null>(null);
  const promptBodyRef = useRef(promptBody);
  promptBodyRef.current = promptBody;

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    void inkantApi
      .listModelProfiles()
      .then((list) => {
        if (!cancelled) setModels(list);
      })
      .catch((err) => {
        if (!cancelled) showToast(`加载模型列表失败：${String(err)}`, "error");
      });
    return () => {
      cancelled = true;
    };
  }, [open, showToast]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void inkantApi
        .polishPrompt(promptBody)
        .then((res) => {
          if (cancelled) return;
          setPolishResult(res);
          const init: Record<number, boolean> = {};
          res.diff.forEach((line, idx) => {
            if (line.tag === "insert") init[idx] = true;
          });
          setSelectedLines(init);
        })
        .catch(() => {
          // ignore transient polish errors
        });
    }, POLISH_DEBOUNCE_MS);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, promptBody]);

  // Cancel any in-flight Arena / Deep Polish stream when drawer closes (#54 P1-3)
  useEffect(() => {
    if (open) return;
    if (activeRunIdRef.current) {
      void inkantApi.cancelLlmRun(activeRunIdRef.current);
      activeRunIdRef.current = null;
    }
    if (deepPolishRunIdRef.current) {
      void inkantApi.cancelLlmRun(deepPolishRunIdRef.current);
      deepPolishRunIdRef.current = null;
    }
    arenaReqIdRef.current += 1;
    setRunningArena(false);
    setDeepPolishing(false);
  }, [open]);

  // Cancel any in-flight stream when switching card or unmounting
  useEffect(() => {
    if (activeRunIdRef.current) {
      void inkantApi.cancelLlmRun(activeRunIdRef.current);
      activeRunIdRef.current = null;
    }
    if (deepPolishRunIdRef.current) {
      void inkantApi.cancelLlmRun(deepPolishRunIdRef.current);
      deepPolishRunIdRef.current = null;
    }
    arenaReqIdRef.current += 1;
    setArenaCards([]);
    setArenaError(null);
    setRunningArena(false);
    setDeepPolishing(false);
    setPolishResult(null);
    setSelectedLines({});
  }, [assetId]);

  useEffect(() => {
    return () => {
      if (activeRunIdRef.current) {
        void inkantApi.cancelLlmRun(activeRunIdRef.current);
      }
      if (deepPolishRunIdRef.current) {
        void inkantApi.cancelLlmRun(deepPolishRunIdRef.current);
      }
    };
  }, []);

  // Winner telemetry badges computed once >=2 models finish cleanly (never awarding cancelled stubs)
  const winners = useMemo(() => {
    const done = arenaCards.filter(
      (c) => c.status === "done" && !c.cancelled && c.text.trim().length > 0,
    );
    if (done.length < 2) {
      return { fastestTtftId: null, fastestTpsId: null, lowestCostId: null };
    }
    const fastestTtft = done.reduce((a, b) => (a.ttft_ms <= b.ttft_ms ? a : b));
    const fastestTps = done.reduce((a, b) => (a.tps >= b.tps ? a : b));
    const lowestCost = done.reduce((a, b) => (a.estimated_cost_usd <= b.estimated_cost_usd ? a : b));
    return {
      fastestTtftId: fastestTtft.model_id,
      fastestTpsId: fastestTps.model_id,
      lowestCostId: lowestCost.model_id,
    };
  }, [arenaCards]);

  if (!open) return null;

  const readyCloudModel = models.find((m) => m.has_api_key && m.profile.provider !== "ollama");

  const toggleModel = (id: string) => {
    setChosenModels((prev) => {
      if (prev.includes(id)) {
        return prev.length > 1 ? prev.filter((x) => x !== id) : prev;
      }
      return prev.length >= 3 ? [...prev.slice(1), id] : [...prev, id];
    });
  };

  const stopArena = () => {
    if (activeRunIdRef.current) {
      void inkantApi.cancelLlmRun(activeRunIdRef.current);
    }
  };

  const runArena = async () => {
    if (runningArena) return;
    const reqId = ++arenaReqIdRef.current;
    const runId = createRunId("arena");
    activeRunIdRef.current = runId;
    setRunningArena(true);
    setArenaError(null);

    // Immediately render N live streaming cards
    const initialCards: StreamingArenaCard[] = chosenModels.map((id) => {
      const profile = models.find((m) => m.profile.id === id)?.profile;
      return {
        model_id: id,
        display_name: profile?.display_name ?? id,
        status: "pending",
        text: "",
        ttft_ms: 0,
        elapsed_ms: 0,
        output_tokens: 0,
        tps: 0,
        estimated_cost_usd: 0,
        error: null,
      };
    });
    setArenaCards(initialCards);

    const handleStreamEvent = (ev: LlmStreamEvent) => {
      if (reqId !== arenaReqIdRef.current) return;
      if (ev.event === "started") {
        setArenaCards((prev) =>
          prev.map((c) =>
            c.model_id === ev.data.model_id
              ? { ...c, display_name: ev.data.display_name, status: "streaming" }
              : c,
          ),
        );
      } else if (ev.event === "delta") {
        setArenaCards((prev) =>
          prev.map((c) =>
            c.model_id === ev.data.model_id
              ? {
                  ...c,
                  status: "streaming",
                  text: c.text + ev.data.delta,
                  ttft_ms: ev.data.ttft_ms,
                  elapsed_ms: ev.data.elapsed_ms,
                  output_tokens: ev.data.output_tokens,
                  tps: ev.data.tps,
                  estimated_cost_usd: ev.data.estimated_cost_usd,
                }
              : c,
          ),
        );
      } else if (ev.event === "finished") {
        const res = ev.data.result;
        setArenaCards((prev) =>
          prev.map((c) =>
            c.model_id === ev.data.model_id
              ? {
                  ...c,
                  display_name: res.display_name || c.display_name,
                  status: "done",
                  text: res.text || c.text,
                  ttft_ms: res.metrics.ttft_ms,
                  elapsed_ms: res.metrics.total_ms,
                  output_tokens: res.metrics.output_tokens,
                  tps: res.metrics.tps,
                  estimated_cost_usd: res.metrics.estimated_cost_usd,
                  cancelled: res.cancelled,
                  result: res,
                  error: null,
                }
              : c,
          ),
        );
      } else if (ev.event === "error") {
        setArenaCards((prev) =>
          prev.map((c) =>
            c.model_id === ev.data.model_id
              ? { ...c, status: "error", error: ev.data.message }
              : c,
          ),
        );
      }
    };

    try {
      const results = await inkantApi.streamModelArena(
        {
          runId,
          modelIds: chosenModels,
          userPrompt: renderedPrompt || promptBody,
          systemPrompt: null,
        },
        handleStreamEvent,
      );
      if (reqId !== arenaReqIdRef.current) return;
      // Reconcile final settled entries
      setArenaCards((prev) =>
        results.map((entry) => {
          const prevCard = prev.find((c) => c.model_id === entry.model_id);
          if (entry.ok) {
            return {
              model_id: entry.model_id,
              display_name: entry.display_name,
              status: "done",
              text: entry.ok.text,
              ttft_ms: entry.ok.metrics.ttft_ms,
              elapsed_ms: entry.ok.metrics.total_ms,
              output_tokens: entry.ok.metrics.output_tokens,
              tps: entry.ok.metrics.tps,
              estimated_cost_usd: entry.ok.metrics.estimated_cost_usd,
              cancelled: entry.ok.cancelled,
              result: entry.ok,
              error: null,
            };
          }
          return {
            model_id: entry.model_id,
            display_name: entry.display_name,
            status: "error",
            text: prevCard?.text ?? "",
            ttft_ms: prevCard?.ttft_ms ?? 0,
            elapsed_ms: prevCard?.elapsed_ms ?? 0,
            output_tokens: prevCard?.output_tokens ?? 0,
            tps: prevCard?.tps ?? 0,
            estimated_cost_usd: prevCard?.estimated_cost_usd ?? 0,
            error: entry.error ?? "模型调用失败",
          };
        }),
      );
    } catch (err) {
      if (reqId !== arenaReqIdRef.current) return;
      setArenaError(String(err));
    } finally {
      if (activeRunIdRef.current === runId) {
        activeRunIdRef.current = null;
      }
      if (reqId === arenaReqIdRef.current) {
        setRunningArena(false);
      }
    }
  };

  const runDeepLlmPolish = async () => {
    if (deepPolishing || !readyCloudModel) return;
    setDeepPolishing(true);
    const runId = createRunId("polish");
    deepPolishRunIdRef.current = runId;
    try {
      const snapshotInput = promptBodyRef.current;
      const metaPrompt = `请将下面这条提示词模板重构为高信噪比、结构清晰的专业版本，保留原有 {{ 变量 }} 与 @include(...) 占位符，直接输出改进后的完整提示词，不要附加解释：\n\n${snapshotInput}`;
      const res = await inkantApi.streamQuickCompletion(
        { runId, modelId: readyCloudModel.profile.id, userPrompt: metaPrompt },
        () => {},
      );
      if (deepPolishRunIdRef.current !== runId) return;
      const cleaned = res.text.trim();
      if (cleaned) {
        const latestBody = promptBodyRef.current.trim();
        const diff = await inkantApi.diffTexts(latestBody, cleaned);
        if (deepPolishRunIdRef.current !== runId) return;
        setPolishResult((prev) => ({
          original: latestBody,
          polished: cleaned,
          diff,
          diagnostics: prev?.diagnostics ?? [],
        }));
        const init: Record<number, boolean> = {};
        diff.forEach((line, idx) => {
          if (line.tag === "insert") init[idx] = true;
        });
        setSelectedLines(init);
        showToast(`已由 ${readyCloudModel.profile.display_name} 生成深度炼丹 Diff`, "ok");
      }
    } catch (err) {
      if (deepPolishRunIdRef.current !== runId) return;
      showToast(`AI 深度炼丹失败：${String(err)}`, "error", 3000);
    } finally {
      if (deepPolishRunIdRef.current === runId) {
        deepPolishRunIdRef.current = null;
        setDeepPolishing(false);
      }
    }
  };

  const applySelectiveDiff = async () => {
    if (!polishResult || applyingPolish) return;
    const diff = polishResult.diff;
    const hasInserts = diff.some((line) => line.tag === "insert");
    const anyInsertSelected = diff.some(
      (line, idx) => line.tag === "insert" && Boolean(selectedLines[idx]),
    );

    if (hasInserts && !anyInsertSelected) {
      showToast("未勾选任何新增改动，已保留原文", "ok");
      return;
    }

    const merged: string[] = [];
    let i = 0;
    while (i < diff.length) {
      const current = diff[i];
      if (current.tag === "equal") {
        merged.push(current.text.replace(/\r?\n$/, ""));
        i += 1;
        continue;
      }

      if (current.tag === "delete") {
        const deleteStart = i;
        while (i < diff.length && diff[i].tag === "delete") i += 1;
        const deleteEnd = i;
        const insertStart = i;
        while (i < diff.length && diff[i].tag === "insert") i += 1;
        const insertEnd = i;

        const chosenInserts: string[] = [];
        for (let k = insertStart; k < insertEnd; k++) {
          if (selectedLines[k]) {
            chosenInserts.push(diff[k].text.replace(/\r?\n$/, ""));
          }
        }
        if (chosenInserts.length > 0) {
          merged.push(...chosenInserts);
        } else {
          for (let k = deleteStart; k < deleteEnd; k++) {
            merged.push(diff[k].text.replace(/\r?\n$/, ""));
          }
        }
        continue;
      }

      if (selectedLines[i]) {
        merged.push(current.text.replace(/\r?\n$/, ""));
      }
      i += 1;
    }

    const finalBody = merged.length > 0 ? merged.join("\n") : polishResult.original;
    setApplyingPolish(true);
    try {
      const saved = await onApplyPolished(assetId, finalBody);
      if (saved) {
        showToast("已按勾选采纳升级并写入时光机快照", "ok");
      }
    } finally {
      setApplyingPolish(false);
    }
  };

  const handleCaptureFewShot = async (card: StreamingArenaCard) => {
    if (capturingModelId || !card.text.trim()) return;
    setCapturingModelId(card.model_id);
    try {
      const sampleIn = safeSliceCodePoints(renderedPrompt || promptBody, 140);
      const saved = await onCaptureFewShot(assetId, sampleIn, card.text);
      if (saved) {
        showToast(`已将 ${card.display_name} 回答收为 Few-Shot 范例`, "ok");
      }
    } finally {
      setCapturingModelId(null);
    }
  };

  const saveKey = async (provider: ProviderKind) => {
    const secret = keyDrafts[provider]?.trim();
    if (!secret || savingProvider) return;
    setSavingProvider(provider);
    try {
      await inkantApi.saveProviderKey(provider, secret);
      setKeyDrafts((prev) => ({ ...prev, [provider]: "" }));
      setModels(await inkantApi.listModelProfiles());
      showToast(`已加密存入系统钥匙串 (${provider})`, "ok");
    } catch (err) {
      showToast(`写入钥匙串失败：${String(err)}`, "error", 3200);
    } finally {
      setSavingProvider(null);
    }
  };

  const clearKey = async (provider: ProviderKind) => {
    if (savingProvider) return;
    setSavingProvider(provider);
    try {
      await inkantApi.saveProviderKey(provider, "");
      setModels(await inkantApi.listModelProfiles());
      showToast(`已从系统钥匙串移除 ${provider} 密钥`, "ok");
    } catch (err) {
      showToast(`移除密钥失败：${String(err)}`, "error", 3200);
    } finally {
      setSavingProvider(null);
    }
  };

  return (
    <>
      <div
        aria-hidden="true"
        onClick={onClose}
        className="fixed inset-x-0 bottom-7 top-0 z-30 bg-black/45 backdrop-blur-[1px] xl:hidden"
      />
      <aside
        data-testid="ai-lab-drawer"
        className="fixed bottom-7 right-0 top-0 z-40 flex w-[min(396px,92vw)] shrink-0 flex-col border-l shadow-2xl xl:static xl:z-auto xl:w-[388px] xl:shadow-none 2xl:w-[420px]"
        style={{
          borderColor: "var(--ink-border)",
          backgroundColor: "var(--ink-surface-3)",
        }}
      >
        {/* Header */}
        <div
          className="flex h-11 shrink-0 items-center justify-between border-b px-3.5"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <div className="flex items-center gap-2">
            <span className={`ink-led ${runningArena ? "ink-led-accent" : "ink-led-ok"}`} />
            <h2 className="text-xs font-semibold">AI 实验室 · 炼丹 & 并发赛马</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="ink-btn p-1"
            aria-label="关闭 AI 实验室"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>

        {/* Tabs */}
        <div
          className="flex gap-1 border-b px-3 py-1.5 text-[11.5px]"
          style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
        >
          {(
            [
              { id: "polish", label: "炼丹 Diff", icon: Wand2 },
              { id: "arena", label: "多模型赛马", icon: Cpu },
              { id: "keys", label: "钥匙串 BYOK", icon: KeyRound },
            ] as const
          ).map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                data-testid={`lab-tab-${item.id}`}
                onClick={() => setTab(item.id)}
                className="flex items-center gap-1.5 rounded-[6px] px-2.5 py-1 font-medium transition"
                style={{
                  backgroundColor: active ? "var(--ink-accent-soft)" : "transparent",
                  color: active ? "var(--ink-accent-fg)" : "var(--ink-fg-muted)",
                }}
              >
                <Icon className="h-3.5 w-3.5" />
                {item.label}
              </button>
            );
          })}
        </div>

        {toast && (
          <div
            className="mx-3 mt-2 rounded-[6px] border px-2.5 py-1.5 text-[11.5px]"
            style={{
              borderColor: toast.tone === "error" ? "var(--ink-danger)" : "var(--ink-ok)",
              backgroundColor: toast.tone === "error" ? "var(--ink-danger-soft)" : "var(--ink-ok-soft)",
              color: toast.tone === "error" ? "var(--ink-danger-fg)" : "var(--ink-ok-fg)",
            }}
          >
            {toast.text}
          </div>
        )}

        <div className="min-h-0 flex-1 overflow-y-auto p-3.5">
          {/* Tab 1: Polish Diff */}
          {tab === "polish" && polishResult && (
            <div className="space-y-3">
              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="font-medium" style={{ color: "var(--ink-fg-muted)" }}>
                    本地 0ms 结构体检
                  </span>
                  {readyCloudModel && (
                    <button
                      type="button"
                      data-testid="deep-llm-polish-btn"
                      disabled={deepPolishing}
                      onClick={() => void runDeepLlmPolish()}
                      className="ink-btn px-2 py-0.5 text-[10.5px]"
                    >
                      <Zap className="h-3 w-3" style={{ color: "var(--ink-accent-fg)" }} />
                      {deepPolishing ? "AI 深度炼丹中..." : "AI 深度炼丹"}
                    </button>
                  )}
                </div>

                {polishResult.diagnostics.length === 0 ? (
                  <div
                    className="rounded-[6px] border p-2.5 text-xs"
                    style={{
                      borderColor: "var(--ink-ok)",
                      backgroundColor: "var(--ink-ok-soft)",
                      color: "var(--ink-ok-fg)",
                    }}
                  >
                    结构健康：变量、约束与格式均已完备。
                  </div>
                ) : (
                  polishResult.diagnostics.map((d) => (
                    <div
                      key={d.code}
                      className="ink-panel rounded-[6px] p-2.5 text-xs"
                      style={{ backgroundColor: "var(--ink-surface-1)" }}
                    >
                      <div className="font-medium" style={{ color: "var(--ink-accent-fg)" }}>
                        {d.message}
                      </div>
                      <div className="mt-0.5 text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                        {d.suggestion}
                      </div>
                    </div>
                  ))
                )}
              </div>

              <div>
                <div className="mb-1.5 flex items-center justify-between text-xs">
                  <span className="font-medium" style={{ color: "var(--ink-fg-muted)" }}>
                    红绿 Diff 逐条勾选采纳
                  </span>
                  <button
                    type="button"
                    data-testid="apply-polish-btn"
                    disabled={applyingPolish}
                    onClick={() => void applySelectiveDiff()}
                    className="ink-btn-primary px-2.5 py-1 text-[11px]"
                  >
                    <Check className="h-3 w-3" />
                    {applyingPolish ? "写入中..." : "采纳选中升级"}
                  </button>
                </div>

                <div
                  className="ink-panel overflow-hidden rounded-[8px] font-mono text-[11.5px]"
                  style={{ backgroundColor: "var(--ink-surface-0)" }}
                >
                  {polishResult.diff.map((line, idx) => {
                    const isIns = line.tag === "insert";
                    const isDel = line.tag === "delete";
                    return (
                      <div
                        key={idx}
                        className="flex items-start gap-2 border-l-2 px-2.5 py-1 leading-[1.6]"
                        style={{
                          borderLeftColor: isIns
                            ? "var(--ink-ok)"
                            : isDel
                              ? "var(--ink-danger)"
                              : "transparent",
                          backgroundColor: isIns
                            ? "var(--ink-ok-soft)"
                            : isDel
                              ? "var(--ink-danger-soft)"
                              : "transparent",
                          color: isIns
                            ? "var(--ink-ok-fg)"
                            : isDel
                              ? "var(--ink-danger-fg)"
                              : "var(--ink-fg-secondary)",
                          textDecoration: isDel ? "line-through" : "none",
                        }}
                      >
                        {isIns ? (
                          <input
                            type="checkbox"
                            checked={Boolean(selectedLines[idx])}
                            onChange={(e) =>
                              setSelectedLines((prev) => ({ ...prev, [idx]: e.target.checked }))
                            }
                            className="ink-checkbox mt-0.5"
                          />
                        ) : (
                          <span className="w-3.5 shrink-0 select-none text-center opacity-65">
                            {isDel ? "−" : " "}
                          </span>
                        )}
                        <span className="min-w-0 flex-1 whitespace-pre-wrap break-words">
                          {line.text.replace(/\r?\n$/, "") || " "}
                        </span>
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>
          )}

          {/* Tab 2: Multi-Model Live Streaming Arena */}
          {tab === "arena" && (
            <div className="space-y-3">
              <div>
                <div className="mb-1.5 text-[11px] font-medium" style={{ color: "var(--ink-fg-muted)" }}>
                  选择 1~3 个模型实时流式赛马
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {models.map((m) => {
                    const active = chosenModels.includes(m.profile.id);
                    return (
                      <button
                        key={m.profile.id}
                        type="button"
                        onClick={() => toggleModel(m.profile.id)}
                        className="flex items-center gap-1.5 rounded-[6px] border px-2.5 py-1 text-[11.5px] font-medium transition"
                        style={{
                          borderColor: active ? "var(--ink-border-strong)" : "var(--ink-border)",
                          backgroundColor: active ? "var(--ink-surface-2)" : "transparent",
                          color: active ? "var(--ink-fg)" : "var(--ink-fg-muted)",
                        }}
                      >
                        <span
                          className={`ink-led ${
                            active
                              ? m.has_api_key
                                ? "ink-led-ok"
                                : "ink-led-accent"
                              : "ink-led-muted"
                          }`}
                        />
                        <span>{m.profile.display_name}</span>
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="flex gap-1.5">
                <button
                  type="button"
                  data-testid="run-arena-btn"
                  disabled={runningArena}
                  onClick={() => void runArena()}
                  className="ink-btn-primary flex-1 py-2 text-xs"
                >
                  <Play className="h-3.5 w-3.5" />
                  {runningArena
                    ? "多模型实时流式赛马中..."
                    : `同台流式赛马 (${chosenModels.length} 模型)`}
                </button>
                {runningArena && (
                  <button
                    type="button"
                    data-testid="stop-arena-btn"
                    onClick={stopArena}
                    className="flex shrink-0 items-center gap-1 rounded-[6px] border px-3 py-2 text-xs font-semibold transition"
                    style={{
                      borderColor: "var(--ink-danger)",
                      backgroundColor: "var(--ink-danger-soft)",
                      color: "var(--ink-danger-fg)",
                    }}
                  >
                    <Square className="h-3 w-3 fill-current" />
                    停止全部
                  </button>
                )}
              </div>

              {arenaError && (
                <div
                  className="rounded-[6px] border p-2.5 text-xs"
                  style={{
                    borderColor: "var(--ink-danger)",
                    backgroundColor: "var(--ink-danger-soft)",
                    color: "var(--ink-danger-fg)",
                  }}
                >
                  赛马请求异常：{arenaError}
                </div>
              )}

              <div className="space-y-2.5">
                {arenaCards.map((card) => {
                  const isFastestTtft = winners.fastestTtftId === card.model_id;
                  const isFastestTps = winners.fastestTpsId === card.model_id;
                  const isLowestCost = winners.lowestCostId === card.model_id;

                  return (
                    <div
                      key={card.model_id}
                      data-testid={`arena-card-${card.model_id}`}
                      className="ink-panel rounded-[8px] p-3"
                      style={{ backgroundColor: "var(--ink-surface-2)" }}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span
                            className={`ink-led ${
                              card.status === "error"
                                ? "ink-led-danger"
                                : card.status === "streaming" || card.status === "pending"
                                  ? "ink-led-accent"
                                  : "ink-led-ok"
                            }`}
                          />
                          <span className="truncate text-xs font-semibold">{card.display_name}</span>
                          {card.cancelled && (
                            <span
                              className="rounded-[3px] px-1 text-[9.5px] font-mono"
                              style={{
                                backgroundColor: "var(--ink-surface-0)",
                                color: "var(--ink-fg-muted)",
                              }}
                            >
                              已中止
                            </span>
                          )}
                        </div>
                        {(card.status === "streaming" || card.status === "done") && (
                          <div
                            className="ink-num flex shrink-0 items-center gap-2 font-mono text-[10.5px]"
                            style={{ color: "var(--ink-fg-muted)" }}
                          >
                            <span
                              className="flex items-center gap-1"
                              style={{
                                color: isFastestTtft ? "var(--ink-ok-fg)" : "var(--ink-fg-secondary)",
                              }}
                            >
                              {card.ttft_ms}ms
                            </span>
                            <span>{card.tps.toFixed(1)} t/s</span>
                            <span>${card.estimated_cost_usd.toFixed(5)}</span>
                          </div>
                        )}
                      </div>

                      {/* Winner Badges after completion */}
                      {card.status === "done" && (isFastestTtft || isFastestTps || isLowestCost) && (
                        <div className="mt-1.5 flex flex-wrap gap-1 font-mono text-[10px]">
                          {isFastestTtft && (
                            <span
                              className="rounded-[4px] px-1.5 py-0.5"
                              style={{ backgroundColor: "var(--ink-ok-soft)", color: "var(--ink-ok-fg)" }}
                            >
                              最快首字
                            </span>
                          )}
                          {isFastestTps && (
                            <span
                              className="rounded-[4px] px-1.5 py-0.5"
                              style={{
                                backgroundColor: "var(--ink-include-bg)",
                                color: "var(--ink-include-fg)",
                              }}
                            >
                              最高速
                            </span>
                          )}
                          {isLowestCost && (
                            <span
                              className="rounded-[4px] px-1.5 py-0.5"
                              style={{
                                backgroundColor: "var(--ink-accent-soft)",
                                color: "var(--ink-accent-fg)",
                              }}
                            >
                              最低成本
                            </span>
                          )}
                        </div>
                      )}

                      {card.status === "error" ? (
                        <div className="mt-2 text-xs" style={{ color: "var(--ink-danger-fg)" }}>
                          {card.error}
                        </div>
                      ) : (
                        <>
                          <pre
                            className="mt-2 whitespace-pre-wrap break-words font-sans text-xs leading-relaxed"
                            style={{ color: "var(--ink-fg-secondary)" }}
                          >
                            {card.text || (card.status === "pending" ? "连接模型首字中..." : "")}
                            {(card.status === "streaming" || card.status === "pending") && (
                              <span className="ink-stream-cursor" />
                            )}
                          </pre>
                          {card.status === "done" && card.text.trim().length > 0 && (
                            <button
                              type="button"
                              data-testid={`fewshot-btn-${card.model_id}`}
                              disabled={capturingModelId === card.model_id}
                              onClick={() => void handleCaptureFewShot(card)}
                              className="ink-btn mt-2.5 px-2 py-1 text-[11px] font-medium"
                            >
                              <BookmarkPlus className="h-3 w-3" />
                              {capturingModelId === card.model_id ? "写入中..." : "收为 Few-Shot 范例"}
                            </button>
                          )}
                        </>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* Tab 3: BYOK System Keyring */}
          {tab === "keys" && (
            <div className="space-y-2.5 text-xs">
              <div
                className="rounded-[8px] border p-2.5 text-[11.5px] leading-relaxed"
                style={{
                  borderColor: "var(--ink-ok)",
                  backgroundColor: "var(--ink-ok-soft)",
                  color: "var(--ink-ok-fg)",
                }}
              >
                所有 API Key 强制写入{" "}
                <strong>Windows 凭据管理器 / macOS Keychain / Secret Service</strong>
                ，严禁明文写入本地配置文件或数据库。
              </div>
              {models.map((m) => {
                const prov = m.profile.provider;
                const revealed = Boolean(showKeyMap[prov]);
                return (
                  <div
                    key={m.profile.id}
                    className="ink-panel rounded-[8px] p-3"
                    style={{ backgroundColor: "var(--ink-surface-2)" }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <span
                          className={`ink-led ${m.has_api_key ? "ink-led-ok" : "ink-led-muted"}`}
                        />
                        <span className="font-semibold">{m.profile.display_name}</span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <span
                          className="rounded-[4px] px-1.5 py-0.5 font-mono text-[10px]"
                          style={{
                            backgroundColor: m.has_api_key
                              ? "var(--ink-ok-soft)"
                              : "var(--ink-surface-0)",
                            color: m.has_api_key ? "var(--ink-ok-fg)" : "var(--ink-fg-muted)",
                          }}
                        >
                          {prov === "ollama"
                            ? "本地免密钥"
                            : m.has_api_key
                              ? "钥匙串就绪"
                              : "未配置"}
                        </span>
                        {prov !== "ollama" && m.has_api_key && (
                          <button
                            type="button"
                            disabled={savingProvider === prov}
                            onClick={() => void clearKey(prov)}
                            className="ink-btn p-1 hover:text-[var(--ink-danger-fg)]"
                            title={`清除 ${prov} 密钥`}
                            aria-label={`清除 ${prov} 密钥`}
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        )}
                      </div>
                    </div>
                    {prov !== "ollama" && (
                      <div className="mt-2 flex gap-1.5">
                        <div className="relative flex-1">
                          <input
                            type={revealed ? "text" : "password"}
                            value={keyDrafts[prov] ?? ""}
                            onChange={(e) =>
                              setKeyDrafts((prev) => ({ ...prev, [prov]: e.target.value }))
                            }
                            placeholder={`输入 ${prov} API Key...`}
                            className="ink-input w-full py-1.5 pl-2.5 pr-8 font-mono text-xs"
                          />
                          <button
                            type="button"
                            onClick={() =>
                              setShowKeyMap((prev) => ({ ...prev, [prov]: !prev[prov] }))
                            }
                            className="absolute right-2 top-1/2 -translate-y-1/2 opacity-65 hover:opacity-100"
                            aria-label={revealed ? "隐藏密钥" : "显示密钥"}
                          >
                            {revealed ? (
                              <EyeOff className="h-3.5 w-3.5" />
                            ) : (
                              <Eye className="h-3.5 w-3.5" />
                            )}
                          </button>
                        </div>
                        <button
                          type="button"
                          disabled={savingProvider === prov}
                          onClick={() => void saveKey(prov)}
                          className="ink-btn-primary shrink-0 px-3 py-1.5 text-xs"
                        >
                          存入
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </aside>
    </>
  );
}
