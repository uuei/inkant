import { useState } from "react";
import { CheckCircle2, Play, Sparkles } from "lucide-react";

interface OnboardingPlaygroundProps {
  onComplete: () => void;
}

export function OnboardingPlayground({ onComplete }: OnboardingPlaygroundProps) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [query, setQuery] = useState("");
  const [tone, setTone] = useState("直接高效");
  const [targetBox, setTargetBox] = useState("");

  const handleSearchInput = (val: string) => {
    setQuery(val);
    if (val.trim().toLowerCase() === "rs" || val.trim().toLowerCase() === "cr" || val.includes("润色")) {
      setStep(2);
    }
  };

  const handleFire = () => {
    setTargetBox(
      `请把下面这段草稿改写得自然、得体、零 AI 味，语气保持「${tone}」：\n- 保留全部关键事实；\n- 输出微信精简版 + 正式邮件版。\n\n[✓ 已无损恢复原剪贴板内容，零历史污染]`,
    );
    setStep(3);
  };

  return (
    <div
      data-testid="onboarding-playground"
      className="mx-auto my-auto max-w-2xl rounded-2xl border p-6 shadow-xl"
      style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
    >
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <Sparkles className="h-5 w-5 text-amber-700 dark:text-amber-400" />
          <h2 className="text-base font-bold">10 秒试射靶场 · 零黑话体验 Inkant</h2>
        </div>
        <span className="rounded-full bg-amber-500/15 px-2.5 py-0.5 font-mono text-xs font-semibold text-amber-700 dark:text-amber-400">
          步骤 {step} / 3
        </span>
      </div>

      <p className="mt-2 text-xs opacity-75">
        不需要学任何配置语法。亲手试一次「拼音/短码秒搜 → 选胶囊 → 回车无损上屏」：
      </p>

      <div className="mt-5 space-y-4">
        <div
          className={`rounded-xl border p-4 transition ${
            step === 1 ? "border-amber-500/70 bg-amber-500/5" : "opacity-80"
          }`}
          style={step !== 1 ? { borderColor: "var(--ink-border)" } : undefined}
        >
          <div className="text-xs font-semibold">
            ① 敲短别名{" "}
            <kbd className="rounded bg-amber-500/20 px-1.5 py-0.5 font-mono text-amber-700 dark:text-amber-400">
              rs
            </kbd>
            （或点快速填入）秒中「地道职场沟通润色」
          </div>
          <div className="mt-2 flex gap-2">
            <input
              data-testid="playground-search-input"
              value={query}
              onChange={(e) => handleSearchInput(e.target.value)}
              placeholder="输入 rs..."
              className="w-full rounded-lg border bg-transparent px-3 py-1.5 font-mono text-xs outline-none focus:border-amber-500"
              style={{ borderColor: "var(--ink-border)" }}
            />
            <button
              type="button"
              data-testid="playground-autofill-btn"
              onClick={() => handleSearchInput("rs")}
              className="shrink-0 rounded-lg border px-3 py-1.5 text-xs hover:border-amber-500"
              style={{ borderColor: "var(--ink-border)" }}
            >
              填入 rs
            </button>
          </div>
        </div>

        <div
          className={`rounded-xl border p-4 transition ${
            step === 2 ? "border-amber-500/70 bg-amber-500/5" : "opacity-75"
          }`}
          style={step !== 2 ? { borderColor: "var(--ink-border)" } : undefined}
        >
          <div className="text-xs font-semibold">② 点选彩色填空胶囊并一键试射</div>
          <div className="mt-2 flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap gap-1.5">
              {["直接高效", "礼貌克制", "向上汇报", "委婉拒绝"].map((t) => (
                <button
                  key={t}
                  type="button"
                  onClick={() => setTone(t)}
                  className={`rounded-full px-3 py-1 text-xs transition ${
                    tone === t ? "bg-amber-500 font-semibold text-black" : "bg-black/10 dark:bg-white/10"
                  }`}
                >
                  {t}
                </button>
              ))}
            </div>
            <button
              type="button"
              data-testid="playground-fire-btn"
              onClick={handleFire}
              className="flex items-center gap-1.5 rounded-lg bg-amber-500 px-3.5 py-1.5 text-xs font-semibold text-black hover:bg-amber-400"
            >
              <Play className="h-3.5 w-3.5" />
              模拟回车上屏
            </button>
          </div>
        </div>

        <div
          className="rounded-xl border p-4"
          style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-editor-bg)" }}
        >
          <div className="mb-1.5 flex items-center justify-between text-[11px] opacity-70">
            <span>模拟目标软件输入框（微信 / Cursor / 浏览器）</span>
            {step === 3 && (
              <span className="flex items-center gap-1 font-medium text-emerald-700 dark:text-emerald-400">
                <CheckCircle2 className="h-3.5 w-3.5" />
                18ms 无损回填成功
              </span>
            )}
          </div>
          <pre
            data-testid="playground-output"
            className="min-h-[72px] whitespace-pre-wrap font-mono text-xs leading-relaxed opacity-90"
          >
            {targetBox || "等待你点「模拟回车上屏」..."}
          </pre>
        </div>
      </div>

      <div className="mt-5 flex justify-end">
        <button
          type="button"
          data-testid="playground-enter-studio"
          onClick={onComplete}
          className="rounded-xl bg-amber-500 px-5 py-2 text-xs font-semibold text-black hover:bg-amber-400"
        >
          {step === 3 ? "太丝滑了，进入工作台 →" : "跳过靶场，直接进入"}
        </button>
      </div>
    </div>
  );
}
