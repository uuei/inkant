import { useEffect, useRef, useState } from "react";
import {
  BookmarkPlus,
  Check,
  Cpu,
  KeyRound,
  Play,
  Sparkles,
  Trash2,
  Wand2,
  X,
  Zap,
} from "lucide-react";
import { useTimedToast } from "../hooks/useTimedToast";
import { inkantApi } from "../lib/bridge";
import type {
  ArenaEntryResult,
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
  onApplyPolished: (targetAssetId: string, nextBody: string) => void;
  onCaptureFewShot: (targetAssetId: string, sampleInput: string, sampleOutput: string) => void;
}

const POLISH_DEBOUNCE_MS = 300;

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
  const [models, setModels] = useState<ModelProfileStatus[]>([]);
  const [chosenModels, setChosenModels] = useState<string[]>([
    "deepseek-chat",
    "claude-sonnet-4-5",
    "gemini-2.5-flash",
  ]);
  const [arenaResults, setArenaResults] = useState<ArenaEntryResult[]>([]);
  const [arenaError, setArenaError] = useState<string | null>(null);
  const [runningArena, setRunningArena] = useState(false);
  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const [savingProvider, setSavingProvider] = useState<string | null>(null);

  const { toast, showToast } = useTimedToast(2000);
  const arenaReqIdRef = useRef(0);

  // Effect 1: Fetch model profiles / keyring status ONLY once when drawer opens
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

  // Effect 2: Debounce prompt polish (300ms) with cancellation guard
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

  // Effect 3: Clear Arena & Polish state and cancel in-flight runs when switching active card
  useEffect(() => {
    arenaReqIdRef.current += 1;
    setArenaResults([]);
    setArenaError(null);
    setRunningArena(false);
    setPolishResult(null);
    setSelectedLines({});
  }, [assetId]);

  if (!open) return null;

  const toggleModel = (id: string) => {
    setChosenModels((prev) => {
      if (prev.includes(id)) {
        return prev.length > 1 ? prev.filter((x) => x !== id) : prev;
      }
      return prev.length >= 3 ? [...prev.slice(1), id] : [...prev, id];
    });
  };

  const runArena = async () => {
    if (runningArena) return;
    const reqId = ++arenaReqIdRef.current;
    setRunningArena(true);
    setArenaError(null);
    try {
      const res = await inkantApi.runModelArena(chosenModels, renderedPrompt || promptBody);
      if (reqId !== arenaReqIdRef.current) return;
      setArenaResults(res);
    } catch (err) {
      if (reqId !== arenaReqIdRef.current) return;
      setArenaError(String(err));
    } finally {
      if (reqId === arenaReqIdRef.current) {
        setRunningArena(false);
      }
    }
  };

  const applySelectiveDiff = () => {
    if (!polishResult) return;
    const diff = polishResult.diff;
    const hasInserts = diff.some((line) => line.tag === "insert");
    const anyInsertSelected = diff.some(
      (line, idx) => line.tag === "insert" && Boolean(selectedLines[idx]),
    );

    // If user rejected all proposed insertions, keep original text and NEVER fall back to polished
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
        while (i < diff.length && diff[i].tag === "delete") {
          i += 1;
        }
        const deleteEnd = i;
        const insertStart = i;
        while (i < diff.length && diff[i].tag === "insert") {
          i += 1;
        }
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
          // User rejected the replacement lines in this hunk -> preserve original deleted lines
          for (let k = deleteStart; k < deleteEnd; k++) {
            merged.push(diff[k].text.replace(/\r?\n$/, ""));
          }
        }
        continue;
      }

      // Standalone insert block (not preceded by delete)
      if (selectedLines[i]) {
        merged.push(current.text.replace(/\r?\n$/, ""));
      }
      i += 1;
    }

    const finalBody = merged.length > 0 ? merged.join("\n") : polishResult.original;
    onApplyPolished(assetId, finalBody);
    showToast("已按勾选采纳升级内容", "ok");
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
      {/* Narrow-viewport backdrop so floating drawer never crushes the editor */}
      <div
        aria-hidden="true"
        onClick={onClose}
        className="fixed inset-0 z-30 bg-black/45 backdrop-blur-[1px] xl:hidden"
      />
      <aside
        data-testid="ai-lab-drawer"
        className="fixed inset-y-0 right-0 z-40 flex h-full w-[min(420px,92vw)] shrink-0 flex-col border-l shadow-2xl xl:static xl:z-auto xl:w-[420px] xl:shadow-none"
        style={{
          borderColor: "var(--ink-border)",
          backgroundColor: "var(--ink-surface-elevated)",
        }}
      >
        <div
          className="flex items-center justify-between border-b px-4 py-3"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <div className="flex items-center gap-2">
            <Sparkles className="h-4 w-4 text-amber-700 dark:text-amber-400" />
            <h2 className="text-sm font-semibold">AI 实验室（炼丹 & 比武）</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1 opacity-65 hover:bg-black/10 hover:opacity-100 dark:hover:bg-white/10"
            aria-label="关闭 AI 实验室"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div
          className="flex gap-1 border-b px-3 py-2 text-xs"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <button
            type="button"
            data-testid="lab-tab-polish"
            onClick={() => setTab("polish")}
            className={`flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-medium transition ${
              tab === "polish"
                ? "bg-amber-500/20 text-amber-700 dark:text-amber-400"
                : "opacity-75 hover:opacity-100"
            }`}
          >
            <Wand2 className="h-3.5 w-3.5" />
            一键炼丹 Diff
          </button>
          <button
            type="button"
            data-testid="lab-tab-arena"
            onClick={() => setTab("arena")}
            className={`flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-medium transition ${
              tab === "arena"
                ? "bg-amber-500/20 text-amber-700 dark:text-amber-400"
                : "opacity-75 hover:opacity-100"
            }`}
          >
            <Cpu className="h-3.5 w-3.5" />
            多模型比武
          </button>
          <button
            type="button"
            data-testid="lab-tab-keys"
            onClick={() => setTab("keys")}
            className={`flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-medium transition ${
              tab === "keys"
                ? "bg-amber-500/20 text-amber-700 dark:text-amber-400"
                : "opacity-75 hover:opacity-100"
            }`}
          >
            <KeyRound className="h-3.5 w-3.5" />
            钥匙串 BYOK
          </button>
        </div>

        {toast && (
          <div
            className={`mx-3 mt-2 rounded-lg px-3 py-1.5 text-xs ${
              toast.tone === "error"
                ? "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                : "bg-emerald-500/15 text-emerald-700 dark:text-emerald-400"
            }`}
          >
            {toast.text}
          </div>
        )}

        <div className="min-h-0 flex-1 overflow-y-auto p-3.5">
          {tab === "polish" && polishResult && (
            <div className="space-y-3">
              <div className="space-y-1.5">
                <div className="text-xs font-medium opacity-70">本地结构体检</div>
                {polishResult.diagnostics.length === 0 ? (
                  <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 p-2.5 text-xs text-emerald-700 dark:text-emerald-400">
                    结构健康：变量、约束与格式均已完备。
                  </div>
                ) : (
                  polishResult.diagnostics.map((d) => (
                    <div
                      key={d.code}
                      className="rounded-xl border p-2.5 text-xs"
                      style={{ borderColor: "var(--ink-border)" }}
                    >
                      <div className="font-medium text-amber-700 dark:text-amber-400">{d.message}</div>
                      <div className="mt-0.5 opacity-75">{d.suggestion}</div>
                    </div>
                  ))
                )}
              </div>

              <div>
                <div className="mb-1.5 flex items-center justify-between text-xs">
                  <span className="font-medium opacity-70">红绿 Diff 逐条勾选采纳</span>
                  <button
                    type="button"
                    data-testid="apply-polish-btn"
                    onClick={applySelectiveDiff}
                    className="flex items-center gap-1 rounded-lg bg-amber-500 px-2.5 py-1 font-medium text-black hover:bg-amber-400"
                  >
                    <Check className="h-3 w-3" />
                    采纳选中升级
                  </button>
                </div>
                <div
                  className="overflow-hidden rounded-xl border font-mono text-[11.5px]"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  {polishResult.diff.map((line, idx) => (
                    <div
                      key={idx}
                      className={`flex items-start gap-2 px-2.5 py-1 ${
                        line.tag === "insert"
                          ? "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                          : line.tag === "delete"
                            ? "bg-rose-500/12 text-rose-700 line-through dark:text-rose-300"
                            : "opacity-75"
                      }`}
                    >
                      {line.tag === "insert" ? (
                        <input
                          type="checkbox"
                          checked={Boolean(selectedLines[idx])}
                          onChange={(e) =>
                            setSelectedLines((prev) => ({ ...prev, [idx]: e.target.checked }))
                          }
                          className="mt-0.5 accent-amber-500"
                        />
                      ) : (
                        <span className="w-3 shrink-0 select-none text-center">
                          {line.tag === "delete" ? "−" : " "}
                        </span>
                      )}
                      <span className="break-words">{line.text}</span>
                    </div>
                  ))}
                </div>
              </div>
            </div>
          )}

          {tab === "arena" && (
            <div className="space-y-3">
              <div>
                <div className="mb-1.5 text-xs font-medium opacity-70">选择 2~3 个模型并发飙车</div>
                <div className="flex flex-wrap gap-1.5">
                  {models.map((m) => {
                    const active = chosenModels.includes(m.profile.id);
                    return (
                      <button
                        key={m.profile.id}
                        type="button"
                        onClick={() => toggleModel(m.profile.id)}
                        className={`rounded-lg border px-2.5 py-1 text-xs transition ${
                          active
                            ? "border-amber-500 bg-amber-500/15 font-medium text-amber-700 dark:text-amber-300"
                            : "opacity-75 hover:opacity-100"
                        }`}
                        style={!active ? { borderColor: "var(--ink-border)" } : undefined}
                      >
                        {m.profile.display_name}
                      </button>
                    );
                  })}
                </div>
              </div>

              <button
                type="button"
                data-testid="run-arena-btn"
                disabled={runningArena}
                onClick={() => void runArena()}
                className="flex w-full items-center justify-center gap-2 rounded-xl bg-amber-500 py-2 text-xs font-semibold text-black transition hover:bg-amber-400 disabled:opacity-50"
              >
                <Play className="h-3.5 w-3.5" />
                {runningArena ? "并发流式飙车中..." : `同台并发试跑 (${chosenModels.length} 模型)`}
              </button>

              {arenaError && (
                <div className="rounded-xl border border-rose-500/40 bg-rose-500/12 p-2.5 text-xs text-rose-700 dark:text-rose-300">
                  比武请求异常：{arenaError}
                </div>
              )}

              <div className="space-y-2.5">
                {arenaResults.map((entry) => (
                  <div
                    key={entry.model_id}
                    data-testid={`arena-card-${entry.model_id}`}
                    className="rounded-xl border p-3"
                    style={{
                      borderColor: "var(--ink-border)",
                      backgroundColor: "var(--ink-surface)",
                    }}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold">{entry.display_name}</span>
                      {entry.ok && (
                        <div className="flex items-center gap-2 font-mono text-[10.5px] opacity-80">
                          <span className="flex items-center gap-0.5 text-amber-700 dark:text-amber-400">
                            <Zap className="h-3 w-3" />
                            {entry.ok.metrics.ttft_ms}ms
                          </span>
                          <span>{entry.ok.metrics.tps.toFixed(1)} tok/s</span>
                          <span>${entry.ok.metrics.estimated_cost_usd.toFixed(5)}</span>
                        </div>
                      )}
                    </div>
                    {entry.ok ? (
                      <>
                        <pre className="mt-2 whitespace-pre-wrap font-sans text-xs leading-relaxed opacity-90">
                          {entry.ok.text}
                        </pre>
                        <button
                          type="button"
                          data-testid={`fewshot-btn-${entry.model_id}`}
                          onClick={() => {
                            onCaptureFewShot(assetId, renderedPrompt.slice(0, 140), entry.ok!.text);
                            showToast(`已将 ${entry.display_name} 神回复收为 Few-Shot 范例`, "ok");
                          }}
                          className="mt-2.5 flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium opacity-85 hover:border-amber-500/60 hover:text-amber-700 dark:hover:text-amber-400"
                          style={{ borderColor: "var(--ink-border)" }}
                        >
                          <BookmarkPlus className="h-3 w-3" />
                          收为 Few-Shot 范例
                        </button>
                      </>
                    ) : (
                      <div className="mt-2 text-xs text-rose-600 dark:text-rose-400">{entry.error}</div>
                    )}
                  </div>
                ))}
              </div>
            </div>
          )}

          {tab === "keys" && (
            <div className="space-y-2.5 text-xs">
              <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 p-2.5 opacity-95">
                所有 API Key 强制写入{" "}
                <strong>Windows 凭据管理器 / macOS Keychain / Secret Service</strong>
                ，严禁明文写入本地配置文件或数据库。
              </div>
              {models.map((m) => (
                <div
                  key={m.profile.id}
                  className="rounded-xl border p-3"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-medium">{m.profile.display_name}</span>
                    <div className="flex items-center gap-1.5">
                      <span
                        className={`rounded-full px-2 py-0.5 text-[10px] ${
                          m.has_api_key
                            ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-400"
                            : "bg-zinc-500/15 opacity-75"
                        }`}
                      >
                        {m.profile.provider === "ollama"
                          ? "本地免密钥"
                          : m.has_api_key
                            ? "钥匙串已就绪"
                            : "未配置"}
                      </span>
                      {m.profile.provider !== "ollama" && m.has_api_key && (
                        <button
                          type="button"
                          disabled={savingProvider === m.profile.provider}
                          onClick={() => void clearKey(m.profile.provider)}
                          className="rounded-md p-1 text-rose-600 opacity-75 transition hover:bg-rose-500/10 hover:opacity-100 disabled:opacity-40 dark:text-rose-400"
                          title={`清除 ${m.profile.provider} 密钥`}
                          aria-label={`清除 ${m.profile.provider} 密钥`}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                    </div>
                  </div>
                  {m.profile.provider !== "ollama" && (
                    <div className="mt-2 flex gap-1.5">
                      <input
                        type="password"
                        value={keyDrafts[m.profile.provider] ?? ""}
                        onChange={(e) =>
                          setKeyDrafts((prev) => ({ ...prev, [m.profile.provider]: e.target.value }))
                        }
                        placeholder={`输入 ${m.profile.provider} API Key...`}
                        className="w-full rounded-lg border bg-transparent px-2.5 py-1.5 text-xs outline-none focus:border-amber-500"
                        style={{ borderColor: "var(--ink-border)" }}
                      />
                      <button
                        type="button"
                        disabled={savingProvider === m.profile.provider}
                        onClick={() => void saveKey(m.profile.provider)}
                        className="shrink-0 rounded-lg bg-amber-500 px-3 py-1.5 font-medium text-black hover:bg-amber-400 disabled:opacity-50"
                      >
                        存入
                      </button>
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      </aside>
    </>
  );
}
