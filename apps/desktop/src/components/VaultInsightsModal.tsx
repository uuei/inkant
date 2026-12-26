import { useCallback, useEffect, useState } from "react";
import {
  Archive,
  BarChart3,
  Download,
  RotateCcw,
  ShieldCheck,
  Star,
  Upload,
  X,
} from "lucide-react";
import { ModalShell } from "./ModalShell";
import { inkantApi, utf8ToBase64 } from "../lib/bridge";
import type { BackupConflictPolicy, BackupRestoreReport, VaultStats } from "../types";

interface VaultInsightsModalProps {
  open: boolean;
  onClose: () => void;
  onAssetsMutated: () => Promise<void>;
  onJumpToAsset?: (id: string) => void;
}

export function VaultInsightsModal({
  open,
  onClose,
  onAssetsMutated,
  onJumpToAsset,
}: VaultInsightsModalProps) {
  const [tab, setTab] = useState<"stats" | "backup">("stats");
  const [stats, setStats] = useState<VaultStats | null>(null);
  const [loading, setLoading] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const [backupJson, setBackupJson] = useState("");
  const [conflictPolicy, setConflictPolicy] = useState<BackupConflictPolicy>("skip");
  const [busy, setBusy] = useState(false);
  const [banner, setBanner] = useState<{ kind: "ok" | "error"; text: string } | null>(null);

  const loadStats = useCallback(async () => {
    setLoading(true);
    try {
      const data = await inkantApi.getVaultStats();
      setStats(data);
    } catch (err) {
      setBanner({ kind: "error", text: `读取本地统计失败：${String(err)}` });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    setBanner(null);
    setConfirmReset(false);
    void loadStats();
  }, [open, loadStats]);

  const handleResetStats = async () => {
    if (busy) return;
    setBusy(true);
    setBanner(null);
    try {
      await inkantApi.resetVaultStats();
      setConfirmReset(false);
      await loadStats();
      setBanner({ kind: "ok", text: "已清零本地用量计数与 14 天活跃记录" });
    } catch (err) {
      setBanner({ kind: "error", text: `重置统计失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const handleExportBackup = async () => {
    if (busy) return;
    setBusy(true);
    setBanner(null);
    try {
      const json = await inkantApi.exportVaultBackup();
      setBackupJson(json);
      const stamp = new Date().toISOString().slice(0, 10);
      const saved = await inkantApi.saveBinaryFile(
        `inkant-vault-backup-${stamp}.json`,
        utf8ToBase64(json),
        "application/json;charset=utf-8",
      );
      setBanner({ kind: "ok", text: `已导出完整单文件 JSON 备份：${saved}` });
    } catch (err) {
      setBanner({ kind: "error", text: `导出备份失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const handleFilePicked = (file: File | null) => {
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        setBackupJson(reader.result);
        setBanner({ kind: "ok", text: `已载入备份文件 ${file.name}，请选择冲突策略并执行恢复` });
      }
    };
    reader.onerror = () => {
      setBanner({ kind: "error", text: "读取本地 JSON 文件失败" });
    };
    reader.readAsText(file, "utf-8");
  };

  const handleRestoreBackup = async () => {
    if (busy) return;
    const trimmed = backupJson.trim();
    if (!trimmed) {
      setBanner({ kind: "error", text: "请先选择备份文件、粘贴 JSON，或先导出生成一份备份" });
      return;
    }
    setBusy(true);
    setBanner(null);
    try {
      const report: BackupRestoreReport = await inkantApi.importVaultBackup(trimmed, conflictPolicy);
      await onAssetsMutated();
      await loadStats();
      const created = report.created ?? report.imported ?? 0;
      const renamed = report.renamed ?? 0;
      const overwritten = report.overwritten ?? 0;
      const skipped = report.skipped ?? 0;
      setBanner({
        kind: "ok",
        text: `恢复完成：新增 ${created} · 改名 ${renamed} · 覆盖 ${overwritten} · 跳过 ${skipped}`,
      });
    } catch (err) {
      setBanner({ kind: "error", text: `备份恢复失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const peakDailyUses = Math.max(
    0,
    ...(stats?.daily_series_14d ?? []).map((pt) => pt.uses),
  );
  const chartScaleMax = Math.max(1, peakDailyUses);

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      testId="vault-insights-modal"
      ariaLabel="本地用量统计与离线备份"
      panelClassName="flex max-h-[86vh] w-full max-w-3xl flex-col overflow-hidden rounded-[12px]"
    >
      <div
        className="flex items-center justify-between border-b px-4 py-3"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <div className="flex items-center gap-2">
          <BarChart3 className="h-4 w-4" style={{ color: "var(--ink-accent-fg)" }} />
          <h2 className="text-sm font-semibold">Vault 统计 & 单文件离线备份</h2>
          <span
            className="rounded-[4px] border px-1.5 py-0.5 font-mono text-[10px]"
            style={{ borderColor: "var(--ink-border)", color: "var(--ink-ok-fg)" }}
          >
            100% 本地零外传
          </span>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="ink-btn p-1"
          aria-label="关闭统计与备份"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <div
        className="flex gap-1 border-b px-4 py-2 text-xs"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <button
          type="button"
          data-testid="insights-tab-stats"
          onClick={() => {
            setTab("stats");
            setBanner(null);
          }}
          className="flex items-center gap-1.5 rounded-[6px] px-3 py-1.5 font-medium transition"
          style={{
            backgroundColor: tab === "stats" ? "var(--ink-accent-soft)" : "transparent",
            color: tab === "stats" ? "var(--ink-accent-fg)" : "var(--ink-fg-muted)",
          }}
        >
          <BarChart3 className="h-3.5 w-3.5" />
          本地用量统计
        </button>
        <button
          type="button"
          data-testid="insights-tab-backup"
          onClick={() => {
            setTab("backup");
            setBanner(null);
          }}
          className="flex items-center gap-1.5 rounded-[6px] px-3 py-1.5 font-medium transition"
          style={{
            backgroundColor: tab === "backup" ? "var(--ink-accent-soft)" : "transparent",
            color: tab === "backup" ? "var(--ink-accent-fg)" : "var(--ink-fg-muted)",
          }}
        >
          <Archive className="h-3.5 w-3.5" />
          JSON 备份与恢复
        </button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-4">
        {banner && (
          <div
            data-testid="insights-banner"
            className="mb-3 rounded-[6px] border px-3 py-2 text-xs"
            style={{
              borderColor: banner.kind === "error" ? "var(--ink-danger)" : "var(--ink-ok)",
              backgroundColor: banner.kind === "error" ? "var(--ink-danger-soft)" : "var(--ink-ok-soft)",
              color: banner.kind === "error" ? "var(--ink-danger-fg)" : "var(--ink-ok-fg)",
            }}
          >
            {banner.text}
          </div>
        )}

        {tab === "stats" && (
          <div className="space-y-4">
            {loading && !stats ? (
              <div className="py-10 text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
                正在聚合 SQLite 本地统计...
              </div>
            ) : stats ? (
              <>
                {/* 4 KPI Cards */}
                <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
                  {[
                    {
                      label: "资产总数",
                      value: `${stats.total_assets}`,
                      sub: `置顶 ${stats.pinned_count} 张`,
                    },
                    {
                      label: "累计调用",
                      value: `${stats.total_uses}`,
                      sub: "Spotlight + MCP",
                    },
                    {
                      label: "省下击键字符",
                      value: stats.total_chars_saved.toLocaleString(),
                      sub: "已自动免手打",
                    },
                    {
                      label: "估计节省时间",
                      value: `${stats.estimated_minutes_saved.toFixed(1)}m`,
                      sub: "按 250 字/分钟",
                    },
                  ].map((kpi) => (
                    <div
                      key={kpi.label}
                      className="ink-panel rounded-[8px] p-3"
                      style={{ backgroundColor: "var(--ink-surface-1)" }}
                    >
                      <div className="text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                        {kpi.label}
                      </div>
                      <div className="ink-num mt-1 font-mono text-xl font-bold" style={{ color: "var(--ink-fg)" }}>
                        {kpi.value}
                      </div>
                      <div className="mt-0.5 text-[10.5px]" style={{ color: "var(--ink-fg-faint)" }}>
                        {kpi.sub}
                      </div>
                    </div>
                  ))}
                </div>

                {/* Pure CSS 14-day Activity Sparkline */}
                <div
                  className="ink-panel rounded-[8px] p-3.5"
                  style={{ backgroundColor: "var(--ink-surface-1)" }}
                >
                  <div className="mb-3 flex items-center justify-between text-xs">
                    <span className="font-semibold">最近 14 天调用活跃度</span>
                    <span className="ink-num font-mono text-[10.5px]" style={{ color: "var(--ink-fg-muted)" }}>
                      峰值 {peakDailyUses} 次/日
                    </span>
                  </div>
                  <div className="flex h-24 items-end gap-1.5">
                    {stats.daily_series_14d.map((pt) => {
                      const heightPct = pt.uses === 0 ? 4 : Math.max(12, Math.round((pt.uses / chartScaleMax) * 100));
                      return (
                        <div
                          key={pt.day}
                          className="group flex flex-1 flex-col items-center gap-1"
                          title={`${pt.day}: ${pt.uses} 次调用 · 省下 ${pt.chars_saved} 字符`}
                        >
                          <div className="flex h-20 w-full items-end">
                            <div
                              className="w-full rounded-t-[3px] transition-all"
                              style={{
                                height: `${heightPct}%`,
                                backgroundColor:
                                  pt.uses > 0 ? "var(--ink-accent)" : "var(--ink-border)",
                                opacity: pt.uses > 0 ? 0.9 : 0.45,
                              }}
                            />
                          </div>
                          <span className="ink-num font-mono text-[9px]" style={{ color: "var(--ink-fg-faint)" }}>
                            {pt.day.slice(8)}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                </div>

                {/* Top Assets & Top Tags */}
                <div className="grid gap-3 md:grid-cols-2">
                  <div
                    className="ink-panel rounded-[8px] p-3"
                    style={{ backgroundColor: "var(--ink-surface-1)" }}
                  >
                    <div className="mb-2 text-xs font-semibold">高频使用 Top 榜</div>
                    {stats.top_assets.length === 0 ? (
                      <div className="py-4 text-center text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                        暂无使用记录，在 Spotlight 上屏一次即可点亮统计
                      </div>
                    ) : (
                      <div className="space-y-1.5">
                        {stats.top_assets.map((item, idx) => (
                          <button
                            key={item.id}
                            type="button"
                            onClick={() => {
                              onJumpToAsset?.(item.id);
                              onClose();
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-[6px] px-2 py-1.5 text-left text-xs transition hover:bg-[var(--ink-hover-bg)]"
                          >
                            <div className="flex min-w-0 items-center gap-2">
                              <span className="ink-num w-4 font-mono text-[10.5px]" style={{ color: "var(--ink-fg-faint)" }}>
                                {idx + 1}.
                              </span>
                              {item.pinned && (
                                <Star
                                  className="h-3 w-3 shrink-0 fill-current"
                                  style={{ color: "var(--ink-accent-fg)" }}
                                />
                              )}
                              <span className="truncate font-medium">{item.title}</span>
                            </div>
                            <span className="ink-num shrink-0 font-mono text-[11px]" style={{ color: "var(--ink-accent-fg)" }}>
                              {item.use_count} 次
                            </span>
                          </button>
                        ))}
                      </div>
                    )}
                  </div>

                  <div
                    className="ink-panel rounded-[8px] p-3"
                    style={{ backgroundColor: "var(--ink-surface-1)" }}
                  >
                    <div className="mb-2 text-xs font-semibold">热门标签分布</div>
                    <div className="flex flex-wrap gap-1.5">
                      {stats.top_tags.map((t) => (
                        <span
                          key={t.tag}
                          className="ink-num inline-flex items-center gap-1 rounded-[4px] border px-2 py-0.5 text-[11px]"
                          style={{
                            borderColor: "var(--ink-border)",
                            backgroundColor: "var(--ink-surface-2)",
                            color: "var(--ink-fg-secondary)",
                          }}
                        >
                          <span>#{t.tag}</span>
                          <span className="font-mono text-[10px]" style={{ color: "var(--ink-fg-faint)" }}>
                            {t.count}
                          </span>
                        </span>
                      ))}
                    </div>

                    <div className="mt-4 flex items-center justify-between border-t pt-3" style={{ borderColor: "var(--ink-border-subtle)" }}>
                      <span className="text-[11px]" style={{ color: "var(--ink-fg-muted)" }}>
                        仅清除统计计数，不影响任何 Markdown 文件
                      </span>
                      {confirmReset ? (
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            data-testid="confirm-reset-stats-btn"
                            disabled={busy}
                            onClick={() => void handleResetStats()}
                            className="rounded-[6px] px-2.5 py-1 text-[11px] font-semibold text-white"
                            style={{ backgroundColor: "var(--ink-danger)" }}
                          >
                            确认清零
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmReset(false)}
                            className="ink-btn px-2 py-1 text-[11px]"
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          data-testid="reset-stats-btn"
                          onClick={() => setConfirmReset(true)}
                          className="ink-btn px-2.5 py-1 text-[11px]"
                        >
                          <RotateCcw className="h-3 w-3" />
                          重置统计
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              </>
            ) : null}
          </div>
        )}

        {tab === "backup" && (
          <div className="space-y-4">
            <div
              className="flex items-start justify-between gap-3 rounded-[8px] border p-3 text-xs"
              style={{
                borderColor: "var(--ink-ok)",
                backgroundColor: "var(--ink-ok-soft)",
              }}
            >
              <div className="flex items-start gap-2">
                <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0" style={{ color: "var(--ink-ok-fg)" }} />
                <div>
                  <div className="font-semibold" style={{ color: "var(--ink-ok-fg)" }}>
                    单文件 JSON 完整冷备份（含全部 Markdown Frontmatter + 变量 + 统计）
                  </div>
                  <div className="mt-0.5 text-[11px]" style={{ color: "var(--ink-fg-secondary)" }}>
                    恢复前自动执行整批路径穿越与 Schema 预校验；选择「覆盖」前自动留存时光机快照。
                  </div>
                </div>
              </div>
              <button
                type="button"
                data-testid="export-vault-backup-btn"
                disabled={busy}
                onClick={() => void handleExportBackup()}
                className="ink-btn-primary shrink-0 px-3 py-1.5 text-xs"
              >
                <Download className="h-3.5 w-3.5" />
                导出 JSON 备份
              </button>
            </div>

            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="font-semibold">导入并恢复备份</span>
                <label className="ink-btn cursor-pointer px-2.5 py-1 text-[11px]">
                  <Upload className="h-3 w-3" />
                  选择本地 .json 文件
                  <input
                    type="file"
                    accept=".json,application/json"
                    className="hidden"
                    onChange={(e) => {
                      handleFilePicked(e.target.files?.[0] ?? null);
                      e.currentTarget.value = "";
                    }}
                  />
                </label>
              </div>

              <textarea
                rows={7}
                data-testid="backup-json-textarea"
                value={backupJson}
                onChange={(e) => setBackupJson(e.target.value)}
                placeholder='在此粘贴 inkant-vault-backup-*.json 内容，或先点击上方「导出 JSON 备份」...'
                className="ink-input w-full p-2.5 font-mono text-[11px] leading-relaxed"
              />

              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5 text-xs">
                  <span style={{ color: "var(--ink-fg-muted)" }}>同 ID 冲突策略：</span>
                  {(
                    [
                      { id: "skip", label: "跳过已有" },
                      { id: "rename", label: "自动改名" },
                      { id: "overwrite", label: "覆盖并留快照" },
                    ] as const
                  ).map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      data-testid={`conflict-policy-${opt.id}`}
                      onClick={() => setConflictPolicy(opt.id)}
                      className="rounded-[6px] border px-2.5 py-1 text-[11px] font-medium transition"
                      style={{
                        borderColor:
                          conflictPolicy === opt.id ? "var(--ink-accent)" : "var(--ink-border)",
                        backgroundColor:
                          conflictPolicy === opt.id ? "var(--ink-accent-soft)" : "transparent",
                        color:
                          conflictPolicy === opt.id
                            ? "var(--ink-accent-fg)"
                            : "var(--ink-fg-secondary)",
                      }}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>

                <button
                  type="button"
                  data-testid="restore-vault-backup-btn"
                  disabled={busy}
                  onClick={() => void handleRestoreBackup()}
                  className="ink-btn-primary px-4 py-1.5 text-xs"
                >
                  <Upload className="h-3.5 w-3.5" />
                  {busy ? "恢复中..." : "执行备份恢复"}
                </button>
              </div>
            </div>
          </div>
        )}
      </div>
    </ModalShell>
  );
}
