import { useEffect, useState } from "react";
import {
  Check,
  Cpu,
  KeyRound,
  Play,
  Sparkles,
  Wand2,
  X,
  Zap,
  BookmarkPlus,
} from "lucide-react";
import { inkantApi } from "../lib/bridge";
import type { ArenaEntryResult, ModelProfileStatus, PolishSuggestion } from "../types";

interface AiLabDrawerProps {
  open: boolean;
  onClose: () => void;
  promptBody: string;
  renderedPrompt: string;
  onApplyPolished: (nextBody: string) => void;
  onCaptureFewShot: (sampleInput: string, sampleOutput: string) => void;
}

export function AiLabDrawer({
  open,
  onClose,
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
  const [runningArena, setRunningArena] = useState(false);
  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const [savedToast, setSavedToast] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    void inkantApi.listModelProfiles().then(setModels);
    void inkantApi.polishPrompt(promptBody).then((res) => {
      setPolishResult(res);
      const init: Record<number, boolean> = {};
      res.diff.forEach((line, idx) => {
        if (line.tag === "insert") init[idx] = true;
      });
      setSelectedLines(init);
    });
  }, [open, promptBody]);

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
    setRunningArena(true);
    try {
      const res = await inkantApi.runModelArena(chosenModels, renderedPrompt || promptBody);
      setArenaResults(res);
    } finally {
      setRunningArena(false);
    }
  };

  const applySelectiveDiff = () => {
    if (!polishResult) return;
    const merged: string[] = [];
    polishResult.diff.forEach((line, idx) => {
      if (line.tag === "equal") merged.push(line.text.replace(/\n$/, ""));
      else if (line.tag === "insert" && selectedLines[idx]) {
        merged.push(line.text.replace(/\n$/, ""));
      }
    });
    onApplyPolished(merged.length > 0 ? merged.join("\n") : polishResult.polished);
    setSavedToast("已按勾选采纳升级内容");
    setTimeout(() => setSavedToast(null), 1800);
  };

  const saveKey = async (provider: string) => {
    const secret = keyDrafts[provider]?.trim();
    if (!secret) return;
    await inkantApi.saveProviderKey(`provider:${provider}`, secret);
    setKeyDrafts((prev) => ({ ...prev, [provider]: "" }));
    setModels(await inkantApi.listModelProfiles());
    setSavedToast(`已加密存入系统钥匙串 (${provider})`);
    setTimeout(() => setSavedToast(null), 1800);
  };

  return (
    <aside
      data-testid="ai-lab-drawer"
      className="flex h-full w-[420px] shrink-0 flex-col border-l"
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
          <Sparkles className="h-4 w-4 text-amber-500" />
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
            tab === "polish" ? "bg-amber-500/20 text-amber-600 dark:text-amber-400" : "opacity-70 hover:opacity-100"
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
            tab === "arena" ? "bg-amber-500/20 text-amber-600 dark:text-amber-400" : "opacity-70 hover:opacity-100"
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
            tab === "keys" ? "bg-amber-500/20 text-amber-600 dark:text-amber-400" : "opacity-70 hover:opacity-100"
          }`}
        >
          <KeyRound className="h-3.5 w-3.5" />
          钥匙串 BYOK
        </button>
      </div>

      {savedToast && (
        <div className="mx-3 mt-2 rounded-lg bg-emerald-500/15 px-3 py-1.5 text-xs text-emerald-600 dark:text-emerald-400">
          {savedToast}
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto p-3.5">
        {tab === "polish" && polishResult && (
          <div className="space-y-3">
            <div className="space-y-1.5">
              <div className="text-xs font-medium opacity-70">本地结构体检</div>
              {polishResult.diagnostics.length === 0 ? (
                <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 p-2.5 text-xs text-emerald-600 dark:text-emerald-400">
                  结构健康：变量、约束与格式均已完备。
                </div>
              ) : (
                polishResult.diagnostics.map((d) => (
                  <div
                    key={d.code}
                    className="rounded-xl border p-2.5 text-xs"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    <div className="font-medium text-amber-600 dark:text-amber-400">{d.message}</div>
                    <div className="mt-0.5 opacity-70">{d.suggestion}</div>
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
                          : "opacity-70"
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
                          ? "border-amber-500 bg-amber-500/15 font-medium text-amber-600 dark:text-amber-300"
                          : "opacity-70 hover:opacity-100"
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

            <div className="space-y-2.5">
              {arenaResults.map((entry) => (
                <div
                  key={entry.model_id}
                  data-testid={`arena-card-${entry.model_id}`}
                  className="rounded-xl border p-3"
                  style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface)" }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold">{entry.display_name}</span>
                    {entry.ok && (
                      <div className="flex items-center gap-2 font-mono text-[10.5px] opacity-75">
                        <span className="flex items-center gap-0.5 text-amber-500">
                          <Zap className="h-3 w-3" />
                          {entry.ok.metrics.ttft_ms}ms
                        </span>
                        <span>{entry.ok.metrics.tps} tok/s</span>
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
                          onCaptureFewShot(renderedPrompt.slice(0, 140), entry.ok!.text);
                          setSavedToast(`已将 ${entry.display_name} 神回复收为 Few-Shot 范例`);
                          setTimeout(() => setSavedToast(null), 2000);
                        }}
                        className="mt-2.5 flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium opacity-80 hover:border-amber-500/60 hover:text-amber-500"
                        style={{ borderColor: "var(--ink-border)" }}
                      >
                        <BookmarkPlus className="h-3 w-3" />
                        收为 Few-Shot 范例
                      </button>
                    </>
                  ) : (
                    <div className="mt-2 text-xs text-rose-500">{entry.error}</div>
                  )}
                </div>
              ))}
            </div>
          </div>
        )}

        {tab === "keys" && (
          <div className="space-y-2.5 text-xs">
            <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 p-2.5 opacity-90">
              所有 API Key 强制写入 <strong>Windows 凭据管理器 / macOS Keychain / Secret Service</strong>，严禁明文写入本地配置文件或数据库。
            </div>
            {models.map((m) => (
              <div
                key={m.profile.id}
                className="rounded-xl border p-3"
                style={{ borderColor: "var(--ink-border)" }}
              >
                <div className="flex items-center justify-between">
                  <span className="font-medium">{m.profile.display_name}</span>
                  <span
                    className={`rounded-full px-2 py-0.5 text-[10px] ${
                      m.has_api_key
                        ? "bg-emerald-500/15 text-emerald-500"
                        : "bg-zinc-500/15 opacity-70"
                    }`}
                  >
                    {m.has_api_key ? "钥匙串已就绪" : "未配置"}
                  </span>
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
                      onClick={() => void saveKey(m.profile.provider)}
                      className="shrink-0 rounded-lg bg-amber-500 px-3 py-1.5 font-medium text-black hover:bg-amber-400"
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
  );
}
