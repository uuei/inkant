import { useState } from "react";
import { Check, CheckCircle2, Play } from "lucide-react";

interface OnboardingPlaygroundProps {
  onComplete: () => void;
}

export function OnboardingPlayground({ onComplete }: OnboardingPlaygroundProps) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [query, setQuery] = useState("");
  const [tone, setTone] = useState("直接高效");
  const [targetBox, setTargetBox] = useState("");

  const isCodeReview = query.trim().toLowerCase() === "cr";

  const handleSearchInput = (val: string) => {
    setQuery(val);
    const q = val.trim().toLowerCase();
    if (q === "rs" || q === "cr" || val.includes("润色") || val.includes("审查")) {
      setStep((prev) => (prev < 2 ? 2 : prev));
    }
  };

  const handleFire = () => {
    if (isCodeReview) {
      setTargetBox(
        `你是一位拥有 15 年经验的 Rust 首席架构师。请对以下代码执行严苛的 Code Review，语气偏好「${tone}」：\n- 找出高危并发安全缺陷与多余堆分配；\n- 给出不超过 15 行的最简重构。\n\n[✓ 已无损恢复原剪贴板内容，零历史污染]`,
      );
    } else {
      setTargetBox(
        `请把下面这段草稿改写得自然、得体、零 AI 味，语气保持「${tone}」：\n- 保留全部关键事实；\n- 输出微信精简版 + 正式邮件版。\n\n[✓ 已无损恢复原剪贴板内容，零历史污染]`,
      );
    }
    setStep(3);
  };

  const stepNode = (num: 1 | 2 | 3) => {
    const done = step > num || (num === 3 && step === 3);
    const active = step === num;
    return (
      <div
        className="ink-num flex h-6 w-6 shrink-0 items-center justify-center rounded-full border font-mono text-[10.5px] font-bold transition"
        style={{
          borderColor: done
            ? "var(--ink-ok)"
            : active
              ? "var(--ink-accent)"
              : "var(--ink-border-strong)",
          backgroundColor: done
            ? "var(--ink-ok-soft)"
            : active
              ? "var(--ink-accent-soft)"
              : "var(--ink-surface-1)",
          color: done
            ? "var(--ink-ok-fg)"
            : active
              ? "var(--ink-accent-fg)"
              : "var(--ink-fg-muted)",
        }}
      >
        {done ? <Check className="h-3.5 w-3.5" /> : `0${num}`}
      </div>
    );
  };

  return (
    <div
      data-testid="onboarding-playground"
      className="ink-panel mx-auto my-auto w-full max-w-2xl overflow-hidden rounded-[12px]"
      style={{ backgroundColor: "var(--ink-surface-2)" }}
    >
      {/* Top Header */}
      <div
        className="flex items-center justify-between border-b px-5 py-3.5"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <div>
          <h2 className="text-sm font-bold" style={{ color: "var(--ink-fg)" }}>
            10 秒试射靶场 · 零黑话体验 Inkant
          </h2>
          <p className="mt-0.5 text-[11.5px]" style={{ color: "var(--ink-fg-muted)" }}>
            亲自体验「短码秒搜 → 选胶囊 → 回车无损上屏」完整工作流
          </p>
        </div>
        <span
          className="ink-num rounded-[4px] border px-2 py-0.5 font-mono text-[11px] font-semibold"
          style={{
            borderColor: "var(--ink-accent-border)",
            backgroundColor: "var(--ink-accent-soft)",
            color: "var(--ink-accent-fg)",
          }}
        >
          STEP 0{step} / 03
        </span>
      </div>

      {/* Single-canvas vertical step track (0 nested card frames) */}
      <div className="px-5">
        {/* Step 01 */}
        <div className="flex gap-3.5 py-4">
          <div className="flex flex-col items-center">
            {stepNode(1)}
            <div className="mt-1.5 w-px flex-1" style={{ backgroundColor: "var(--ink-border)" }} />
          </div>
          <div className="min-w-0 flex-1 space-y-2">
            <div className="flex flex-wrap items-center gap-1.5 text-xs font-semibold">
              <span>敲短别名</span>
              <kbd className="ink-kbd-accent">rs</kbd>
              <span>或</span>
              <kbd className="ink-kbd">cr</kbd>
              <span style={{ color: "var(--ink-fg-secondary)" }}>
                {isCodeReview ? "→ 命中「深度代码审查」" : "→ 命中「地道职场沟通润色」"}
              </span>
            </div>
            <div className="flex gap-2">
              <input
                data-testid="playground-search-input"
                value={query}
                onChange={(e) => handleSearchInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    if (!query.trim()) handleSearchInput("rs");
                    else handleFire();
                  }
                }}
                placeholder="输入 rs 或 cr，按回车直接试射..."
                className="ink-input min-w-0 flex-1 px-3 py-1.5 font-mono text-xs"
              />
              <button
                type="button"
                data-testid="playground-autofill-btn"
                onClick={() => handleSearchInput("rs")}
                className="ink-btn shrink-0 px-3 py-1.5 text-xs font-medium"
              >
                填入 rs
              </button>
            </div>
          </div>
        </div>

        {/* Step 02 */}
        <div
          className="flex gap-3.5 border-t py-4"
          style={{ borderColor: "var(--ink-border-subtle)" }}
        >
          <div className="flex flex-col items-center">
            {stepNode(2)}
            <div className="mt-1.5 w-px flex-1" style={{ backgroundColor: "var(--ink-border)" }} />
          </div>
          <div className="min-w-0 flex-1 space-y-2">
            <div className="text-xs font-semibold">点选变量胶囊并一键模拟上屏</div>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap gap-1.5">
                {["直接高效", "礼貌克制", "向上汇报", "委婉拒绝"].map((t) => {
                  const active = tone === t;
                  return (
                    <button
                      key={t}
                      type="button"
                      onClick={() => setTone(t)}
                      className="rounded-[6px] border px-2.5 py-1 text-xs font-medium transition"
                      style={{
                        borderColor: active ? "var(--ink-accent)" : "var(--ink-border)",
                        backgroundColor: active ? "var(--ink-accent)" : "var(--ink-surface-1)",
                        color: active ? "var(--ink-accent-on)" : "var(--ink-fg-secondary)",
                      }}
                    >
                      {t}
                    </button>
                  );
                })}
              </div>
              <button
                type="button"
                data-testid="playground-fire-btn"
                onClick={handleFire}
                className="ink-btn-primary px-3.5 py-1.5 text-xs"
              >
                <Play className="h-3.5 w-3.5" />
                模拟回车上屏
                <kbd className="ink-kbd-on-accent">↵</kbd>
              </button>
            </div>
          </div>
        </div>

        {/* Step 03 */}
        <div
          className="flex gap-3.5 border-t py-4"
          style={{ borderColor: "var(--ink-border-subtle)" }}
        >
          <div className="flex flex-col items-center">{stepNode(3)}</div>
          <div className="min-w-0 flex-1 space-y-2">
            <div className="flex items-center justify-between text-[11px]">
              <span style={{ color: "var(--ink-fg-muted)" }}>
                模拟目标软件输入框（微信 / Cursor / 浏览器）
              </span>
              {step === 3 && (
                <span
                  className="ink-num flex items-center gap-1 font-mono font-semibold"
                  style={{ color: "var(--ink-ok-fg)" }}
                >
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  18ms 无损回填成功
                </span>
              )}
            </div>
            <pre
              data-testid="playground-output"
              className="min-h-[78px] whitespace-pre-wrap rounded-[8px] border p-3 font-mono text-xs leading-relaxed"
              style={{
                borderColor: "var(--ink-border)",
                backgroundColor: "var(--ink-surface-0)",
                color: targetBox ? "var(--ink-fg)" : "var(--ink-fg-faint)",
              }}
            >
              {targetBox || "等待你点「模拟回车上屏」或在上方敲回车..."}
            </pre>
          </div>
        </div>
      </div>

      {/* Footer */}
      <div
        className="flex justify-end border-t px-5 py-3"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <button
          type="button"
          data-testid="playground-enter-studio"
          onClick={onComplete}
          className="ink-btn-primary px-4 py-1.5 text-xs"
        >
          {step === 3 ? "进入提示词工作台 →" : "跳过靶场，直接进入"}
        </button>
      </div>
    </div>
  );
}
