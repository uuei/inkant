import { useMemo, useState } from "react";
import {
  Activity,
  Check,
  Copy,
  DollarSign,
  Eye,
  ShieldCheck,
  Wrench,
  X,
} from "lucide-react";
import {
  normalizeModelCost,
  parseLintQuickFix,
  type NormalizedQuickFix,
} from "../lib/bridge";
import type { PromptHealthReport, RenderResponse, VariableSpec } from "../types";

export type InspectorTab = "preview" | "cost" | "lint";

interface StudioInspectorDrawerProps {
  open: boolean;
  onClose: () => void;
  tab: InspectorTab;
  onChangeTab: (tab: InspectorTab) => void;
  variables: VariableSpec[];
  previewVarValues: Record<string, string>;
  onChangePreviewVar: (name: string, val: string) => void;
  renderRes: RenderResponse | null;
  renderError: string | null;
  healthReport: PromptHealthReport | null;
  onApplyQuickFix: (fix: NormalizedQuickFix) => void;
}

export function StudioInspectorDrawer({
  open,
  onClose,
  tab,
  onChangeTab,
  variables,
  previewVarValues,
  onChangePreviewVar,
  renderRes,
  renderError,
  healthReport,
  onApplyQuickFix,
}: StudioInspectorDrawerProps) {
  const [copied, setCopied] = useState(false);

  const normalizedCosts = useMemo(
    () => (healthReport?.cost_estimates ?? []).map(normalizeModelCost),
    [healthReport],
  );
  const maxPer1k = useMemo(
    () => Math.max(0.0001, ...normalizedCosts.map((c) => c.per1kUsd)),
    [normalizedCosts],
  );

  if (!open) return null;

  const copyPreview = async () => {
    if (!renderRes?.rendered) return;
    try {
      await navigator.clipboard?.writeText(renderRes.rendered);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    } catch {
      // ignore clipboard errors
    }
  };

  const score = healthReport?.score ?? 100;
  const grade = healthReport?.grade ?? "A";
  const scoreTone =
    score >= 85
      ? { color: "var(--ink-ok-fg)", bg: "var(--ink-ok-soft)", led: "ink-led-ok" }
      : score >= 65
        ? { color: "var(--ink-accent-fg)", bg: "var(--ink-accent-soft)", led: "ink-led-accent" }
        : { color: "var(--ink-danger-fg)", bg: "var(--ink-danger-soft)", led: "ink-led-danger" };

  return (
    <>
      <div
        aria-hidden="true"
        onClick={onClose}
        className="fixed inset-x-0 bottom-7 top-0 z-30 bg-black/45 backdrop-blur-[1px] xl:hidden"
      />
      <aside
        data-testid="studio-inspector-drawer"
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
            <span className={`ink-led ${scoreTone.led}`} />
            <h2 className="text-xs font-semibold">实时预览 · 成本 · 体检</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="ink-btn p-1"
            aria-label="关闭检查器"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>

        {/* Tab Strip */}
        <div
          className="flex gap-1 border-b px-3 py-1.5 text-[11.5px]"
          style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
        >
          {(
            [
              { id: "preview", label: "实时试填", icon: Eye },
              { id: "cost", label: "成本雷达", icon: DollarSign },
              { id: "lint", label: `健康体检 ${score}`, icon: Activity },
            ] as const
          ).map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                data-testid={`inspector-tab-${item.id}`}
                onClick={() => onChangeTab(item.id)}
                className="flex items-center gap-1.5 rounded-[6px] px-2.5 py-1 font-medium transition"
                style={{
                  backgroundColor: active ? "var(--ink-accent-soft)" : "transparent",
                  color: active ? "var(--ink-accent-fg)" : "var(--ink-fg-muted)",
                }}
              >
                <Icon className="h-3.5 w-3.5" />
                <span className="ink-num">{item.label}</span>
              </button>
            );
          })}
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-3.5">
          {/* Tab 1: Live Interactive Preview */}
          {tab === "preview" && (
            <div className="space-y-3">
              <div className="text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                在此填写的变量值实时渲染下方成品，并同步喂给「AI 实验室」多模型赛马。
              </div>

              {variables.length > 0 && (
                <div
                  className="ink-panel space-y-2 rounded-[8px] p-2.5"
                  style={{ backgroundColor: "var(--ink-surface-1)" }}
                >
                  {variables.map((v) => (
                    <div key={v.name} className="space-y-1">
                      <div className="flex items-center justify-between text-[11px]">
                        <span className="font-medium" style={{ color: "var(--ink-accent-fg)" }}>
                          {v.label || v.name}
                        </span>
                        <span className="font-mono text-[10px]" style={{ color: "var(--ink-fg-faint)" }}>
                          {`{{${v.name}}}`}
                        </span>
                      </div>
                      {v.type === "select" && v.options.length > 0 ? (
                        <div className="flex flex-wrap gap-1">
                          {v.options.map((opt) => {
                            const selected = (previewVarValues[v.name] ?? v.default ?? "") === opt;
                            return (
                              <button
                                key={opt}
                                type="button"
                                onClick={() => onChangePreviewVar(v.name, opt)}
                                className="rounded-[4px] border px-2 py-0.5 text-[11px] transition"
                                style={{
                                  borderColor: selected ? "var(--ink-accent)" : "var(--ink-border)",
                                  backgroundColor: selected ? "var(--ink-accent)" : "var(--ink-surface-2)",
                                  color: selected ? "var(--ink-accent-on)" : "var(--ink-fg-secondary)",
                                  fontWeight: selected ? 600 : 400,
                                }}
                              >
                                {opt}
                              </button>
                            );
                          })}
                        </div>
                      ) : v.type === "textarea" ? (
                        <textarea
                          rows={2}
                          data-testid={`inspector-var-${v.name}`}
                          value={previewVarValues[v.name] ?? ""}
                          onChange={(e) => onChangePreviewVar(v.name, e.target.value)}
                          placeholder={`输入 ${v.label || v.name} 测试数据...`}
                          className="ink-input w-full px-2 py-1.5 font-mono text-[11.5px]"
                        />
                      ) : (
                        <input
                          data-testid={`inspector-var-${v.name}`}
                          value={previewVarValues[v.name] ?? ""}
                          onChange={(e) => onChangePreviewVar(v.name, e.target.value)}
                          placeholder={`输入 ${v.label || v.name}...`}
                          className="ink-input w-full px-2 py-1 text-[11.5px]"
                        />
                      )}
                    </div>
                  ))}
                </div>
              )}

              {renderRes && renderRes.resolved_includes.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 text-[10.5px]">
                  <span style={{ color: "var(--ink-fg-muted)" }}>已展开 @include：</span>
                  {renderRes.resolved_includes.map((slug) => (
                    <span
                      key={slug}
                      className="rounded-[4px] border px-1.5 py-0.5 font-mono"
                      style={{
                        borderColor: "var(--ink-include-border)",
                        backgroundColor: "var(--ink-include-bg)",
                        color: "var(--ink-include-fg)",
                      }}
                    >
                      {slug}
                    </span>
                  ))}
                </div>
              )}

              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="ink-num font-mono" style={{ color: "var(--ink-fg-muted)" }}>
                    渲染成品 · ≈ {renderRes?.fast_tokens ?? 0} tok
                  </span>
                  <button
                    type="button"
                    data-testid="inspector-copy-rendered-btn"
                    disabled={!renderRes?.rendered}
                    onClick={() => void copyPreview()}
                    className="ink-btn px-2 py-0.5 text-[11px]"
                  >
                    {copied ? <Check className="h-3 w-3 text-[var(--ink-ok-fg)]" /> : <Copy className="h-3 w-3" />}
                    {copied ? "已复制" : "复制成品"}
                  </button>
                </div>
                {renderError ? (
                  <div
                    className="rounded-[6px] border p-2.5 font-mono text-[11px]"
                    style={{
                      borderColor: "var(--ink-danger)",
                      backgroundColor: "var(--ink-danger-soft)",
                      color: "var(--ink-danger-fg)",
                    }}
                  >
                    渲染错误：{renderError}
                  </div>
                ) : (
                  <pre
                    data-testid="inspector-rendered-output"
                    className="ink-panel max-h-[300px] overflow-auto whitespace-pre-wrap break-words rounded-[8px] p-3 font-mono text-[11.5px] leading-relaxed"
                    style={{
                      backgroundColor: "var(--ink-surface-0)",
                      color: "var(--ink-fg-secondary)",
                    }}
                  >
                    {renderRes ? renderRes.rendered : "正在计算实时渲染..."}
                  </pre>
                )}
              </div>
            </div>
          )}

          {/* Tab 2: 5-Model Cost Radar */}
          {tab === "cost" && (
            <div data-testid="inspector-cost-radar" className="space-y-3">
              <div className="flex items-center justify-between text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                <span>基于当前模板 Input Token 估算五款主流模型费用</span>
                <span className="ink-num font-mono font-semibold" style={{ color: "var(--ink-fg)" }}>
                  {healthReport?.fast_tokens ?? renderRes?.fast_tokens ?? 0} tok
                </span>
              </div>

              <div className="space-y-2">
                {normalizedCosts.map((item) => {
                  const barPct = item.per1kUsd === 0 ? 4 : Math.max(8, Math.round((item.per1kUsd / maxPer1k) * 100));
                  const rawCtxPct = item.contextRatio * 100;
                  const ctxLabel =
                    rawCtxPct <= 0
                      ? "0%"
                      : rawCtxPct < 0.1
                        ? "<0.1%"
                        : `${rawCtxPct.toFixed(2)}%`;
                  return (
                    <div
                      key={item.modelId}
                      className="ink-panel rounded-[8px] p-2.5"
                      style={{ backgroundColor: "var(--ink-surface-1)" }}
                    >
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className="font-semibold" style={{ color: "var(--ink-fg)" }}>
                          {item.displayName}
                        </span>
                        <span className="ink-num font-mono text-[11px]" style={{ color: "var(--ink-accent-fg)" }}>
                          {item.singleUsd === 0
                            ? "本地免费 ($0)"
                            : `$${item.singleUsd.toFixed(6)} / 次`}
                        </span>
                      </div>
                      <div
                        className="mt-2 h-1.5 w-full overflow-hidden rounded-full"
                        style={{ backgroundColor: "var(--ink-surface-0)" }}
                      >
                        <div
                          className="h-full rounded-full transition-all"
                          style={{
                            width: `${barPct}%`,
                            backgroundColor:
                              item.singleUsd === 0 ? "var(--ink-ok)" : "var(--ink-accent)",
                          }}
                        />
                      </div>
                      <div
                        className="ink-num mt-1.5 flex items-center justify-between font-mono text-[10.5px]"
                        style={{ color: "var(--ink-fg-muted)" }}
                      >
                        <span>千次调用: ${item.per1kUsd.toFixed(4)}</span>
                        <span>
                          窗口占用: {ctxLabel} ({Math.round(item.contextWindow / 1000)}K)
                        </span>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* Tab 3: Real-Time Prompt Health Linter */}
          {tab === "lint" && (
            <div data-testid="inspector-lint-panel" className="space-y-3">
              <div
                className="ink-panel flex items-center justify-between rounded-[8px] p-3"
                style={{ backgroundColor: "var(--ink-surface-1)" }}
              >
                <div>
                  <div className="text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                    Prompt Health 实时综合评分
                  </div>
                  <div className="mt-1 flex items-baseline gap-2">
                    <span
                      data-testid="lint-score-value"
                      className="ink-num font-mono text-2xl font-bold"
                      style={{ color: scoreTone.color }}
                    >
                      {score}
                    </span>
                    <span className="font-mono text-xs" style={{ color: "var(--ink-fg-faint)" }}>
                      / 100
                    </span>
                  </div>
                </div>
                <div
                  className="flex h-11 w-11 items-center justify-center rounded-[8px] font-mono text-xl font-bold"
                  style={{
                    backgroundColor: scoreTone.bg,
                    color: scoreTone.color,
                    border: `1px solid ${scoreTone.color}`,
                  }}
                >
                  {grade}
                </div>
              </div>

              {(healthReport?.diagnostics ?? []).length === 0 ? (
                <div
                  className="flex items-center gap-2 rounded-[8px] border p-3 text-xs"
                  style={{
                    borderColor: "var(--ink-ok)",
                    backgroundColor: "var(--ink-ok-soft)",
                    color: "var(--ink-ok-fg)",
                  }}
                >
                  <ShieldCheck className="h-4 w-4 shrink-0" />
                  <span>结构、变量、引用链路与隐私安全均处于最佳状态。</span>
                </div>
              ) : (
                <div className="space-y-2">
                  {(healthReport?.diagnostics ?? []).map((diag, idx) => {
                    const quickFix = parseLintQuickFix(diag.quick_fix);
                    const isErr = diag.severity === "error";
                    const isWarn = diag.severity === "warning";
                    return (
                      <div
                        key={`${diag.code}-${idx}`}
                        data-testid={`lint-diag-${diag.code}`}
                        className="ink-panel rounded-[8px] p-2.5 text-xs"
                        style={{
                          backgroundColor: "var(--ink-surface-1)",
                          borderLeftWidth: "2px",
                          borderLeftColor: isErr
                            ? "var(--ink-danger)"
                            : isWarn
                              ? "var(--ink-accent)"
                              : "var(--ink-include-fg)",
                        }}
                      >
                        <div className="flex items-start justify-between gap-2">
                          <span
                            className="font-medium leading-snug"
                            style={{
                              color: isErr
                                ? "var(--ink-danger-fg)"
                                : isWarn
                                  ? "var(--ink-accent-fg)"
                                  : "var(--ink-fg)",
                            }}
                          >
                            {diag.message}
                          </span>
                          <span
                            className="shrink-0 font-mono text-[9.5px] uppercase"
                            style={{ color: "var(--ink-fg-faint)" }}
                          >
                            {diag.severity}
                          </span>
                        </div>
                        <div className="mt-1 text-[11px] leading-relaxed" style={{ color: "var(--ink-fg-muted)" }}>
                          {diag.suggestion}
                        </div>
                        {quickFix && (
                          <button
                            type="button"
                            data-testid={`lint-quickfix-${diag.code}`}
                            onClick={() => onApplyQuickFix(quickFix)}
                            className="ink-btn-primary mt-2 px-2.5 py-1 text-[11px]"
                          >
                            <Wrench className="h-3 w-3" />
                            {quickFix.kind === "add_undeclared_var"
                              ? `一键收录变量 {{ ${quickFix.varName} }}`
                              : quickFix.kind === "remove_unused_var"
                                ? `一键清理未使用变量 ${quickFix.varName}`
                                : quickFix.kind === "redact_sensitive"
                                  ? "一键脱敏敏感信息"
                                  : "一键追加输出约束"}
                          </button>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </div>
      </aside>
    </>
  );
}
