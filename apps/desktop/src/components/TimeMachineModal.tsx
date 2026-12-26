import { useEffect, useMemo, useRef, useState } from "react";
import { History, RotateCcw, Star, X } from "lucide-react";
import { ModalShell } from "./ModalShell";
import { inkantApi } from "../lib/bridge";
import type { DiffLine, SnapshotRecord } from "../types";

interface TimeMachineModalProps {
  open: boolean;
  onClose: () => void;
  assetId: string;
  currentBody: string;
  onRollback: (body: string, label: string) => void;
}

function sortSnapshots(list: SnapshotRecord[]): SnapshotRecord[] {
  return [...list].sort((a, b) => b.created_at - a.created_at || b.id - a.id);
}

export function TimeMachineModal({
  open,
  onClose,
  assetId,
  currentBody,
  onRollback,
}: TimeMachineModalProps) {
  const [snapshots, setSnapshots] = useState<SnapshotRecord[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [diffLines, setDiffLines] = useState<DiffLine[]>([]);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [starringId, setStarringId] = useState<number | null>(null);

  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setErrorMsg(null);
    void inkantApi
      .listSnapshots(assetId)
      .then((list) => {
        if (cancelled) return;
        const sorted = sortSnapshots(list);
        setSnapshots(sorted);
        const firstDiff = sorted.find((s) => s.body.trim() !== currentBody.trim());
        setSelectedId(firstDiff?.id ?? sorted[0]?.id ?? null);
      })
      .catch((err) => {
        if (cancelled) return;
        setSnapshots([]);
        setSelectedId(null);
        setErrorMsg(`加载快照历史失败：${String(err)}`);
      });

    return () => {
      cancelled = true;
    };
  }, [open, assetId, currentBody]);

  const activeSnap = snapshots.find((s) => s.id === selectedId) ?? snapshots[0] ?? null;

  useEffect(() => {
    if (!open || !activeSnap) {
      setDiffLines([]);
      return;
    }
    let cancelled = false;
    void inkantApi
      .diffTexts(activeSnap.body, currentBody)
      .then((lines) => {
        if (!cancelled) setDiffLines(lines);
      })
      .catch((err) => {
        if (!cancelled) {
          setDiffLines([]);
          setErrorMsg(`计算 Diff 失败：${String(err)}`);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [open, activeSnap, currentBody]);

  const numberedDiff = useMemo(() => {
    let oldNo = 0;
    let newNo = 0;
    let added = 0;
    let deleted = 0;
    const rows = diffLines.map((line) => {
      if (line.tag === "insert") {
        newNo += 1;
        added += 1;
        return { ...line, oldNum: "", newNum: String(newNo) };
      }
      if (line.tag === "delete") {
        oldNo += 1;
        deleted += 1;
        return { ...line, oldNum: String(oldNo), newNum: "" };
      }
      oldNo += 1;
      newNo += 1;
      return { ...line, oldNum: String(oldNo), newNum: String(newNo) };
    });
    return { rows, added, deleted };
  }, [diffLines]);

  const toggleStar = async (snap: SnapshotRecord) => {
    if (starringId !== null) return;
    setStarringId(snap.id);
    try {
      await inkantApi.toggleSnapshotStar(snap.id, !snap.starred);
      const refreshed = await inkantApi.listSnapshots(assetId);
      if (mountedRef.current) {
        setSnapshots(sortSnapshots(refreshed));
      }
    } catch (err) {
      if (mountedRef.current) {
        setErrorMsg(`星标切换失败：${String(err)}`);
      }
    } finally {
      if (mountedRef.current) {
        setStarringId(null);
      }
    }
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      testId="time-machine-modal"
      ariaLabel="历史时光机"
      panelClassName="flex h-[78vh] w-full max-w-4xl flex-col overflow-hidden rounded-[12px]"
    >
      <div
        className="flex items-center justify-between border-b px-4 py-3"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <div className="flex items-center gap-2">
          <History className="h-4 w-4" style={{ color: "var(--ink-accent-fg)" }} />
          <h2 className="text-sm font-semibold">历史时光机</h2>
          <span
            className="ink-num rounded-[4px] border px-1.5 py-0.5 font-mono text-[10.5px]"
            style={{ borderColor: "var(--ink-border)", color: "var(--ink-fg-muted)" }}
          >
            SQLite · {snapshots.length} snapshots
          </span>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="ink-btn p-1"
          aria-label="关闭历史时光机"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      {errorMsg && (
        <div
          className="mx-4 mt-3 rounded-[6px] border px-3 py-2 text-xs"
          style={{
            borderColor: "var(--ink-danger)",
            backgroundColor: "var(--ink-danger-soft)",
            color: "var(--ink-danger-fg)",
          }}
        >
          {errorMsg}
        </div>
      )}

      <div className="grid min-h-0 flex-1 grid-cols-12">
        {/* Left Timeline Rail */}
        <div
          className="col-span-4 overflow-y-auto border-r p-3"
          style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
        >
          {snapshots.length === 0 ? (
            <div className="p-4 text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
              保存改动后自动生成历史快照
            </div>
          ) : (
            <div className="relative pl-4">
              {/* 1px Vertical Timeline Track */}
              <div
                aria-hidden="true"
                className="absolute bottom-3 left-[6px] top-3 w-px"
                style={{ backgroundColor: "var(--ink-border-strong)" }}
              />
              {snapshots.map((snap) => {
                const selected = activeSnap?.id === snap.id;
                const shortHash = (snap.content_hash || "000000").replace(/^hash-/, "").slice(0, 6);
                return (
                  <div
                    key={snap.id}
                    className="relative mb-1.5 flex items-start justify-between gap-1.5 rounded-[6px] border p-2 transition"
                    style={{
                      borderColor: selected ? "var(--ink-accent-border)" : "transparent",
                      borderLeftWidth: selected ? "2px" : "1px",
                      borderLeftColor: selected ? "var(--ink-accent)" : "transparent",
                      backgroundColor: selected ? "var(--ink-surface-3)" : "transparent",
                    }}
                  >
                    <span
                      aria-hidden="true"
                      className="absolute -left-[13px] top-3.5 h-2 w-2 rounded-full border"
                      style={{
                        backgroundColor: selected
                          ? "var(--ink-accent)"
                          : snap.starred
                            ? "var(--ink-ok)"
                            : "var(--ink-surface-2)",
                        borderColor: selected ? "var(--ink-accent)" : "var(--ink-border-strong)",
                      }}
                    />
                    <button
                      type="button"
                      onClick={() => setSelectedId(snap.id)}
                      className="min-w-0 flex-1 rounded-[4px] text-left focus-visible:outline-2 focus-visible:outline-[var(--ink-accent)]"
                    >
                      <div className="truncate text-xs font-medium" style={{ color: "var(--ink-fg)" }}>
                        {snap.label || `快照 #${snap.id}`}
                      </div>
                      <div
                        className="ink-num mt-1 flex items-center gap-2 font-mono text-[10px]"
                        style={{ color: "var(--ink-fg-muted)" }}
                      >
                        <span
                          className="rounded-[3px] px-1 py-0.5"
                          style={{
                            backgroundColor: "var(--ink-surface-0)",
                            color: "var(--ink-fg-secondary)",
                          }}
                        >
                          {shortHash}
                        </span>
                        <span className="truncate">
                          {new Date(snap.created_at * 1000).toLocaleString("zh-CN", {
                            month: "2-digit",
                            day: "2-digit",
                            hour: "2-digit",
                            minute: "2-digit",
                          })}
                        </span>
                      </div>
                    </button>
                    <button
                      type="button"
                      disabled={starringId === snap.id}
                      onClick={() => void toggleStar(snap)}
                      className="shrink-0 rounded-[4px] p-1 transition hover:bg-[var(--ink-hover-bg)] disabled:opacity-40"
                      aria-label={snap.starred ? "取消星标快照" : "星标快照"}
                    >
                      <Star
                        className="h-3.5 w-3.5"
                        style={{
                          color: snap.starred ? "var(--ink-accent-fg)" : "var(--ink-fg-faint)",
                          fill: snap.starred ? "currentColor" : "none",
                        }}
                      />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        {/* Right Dual-Gutter Diff Pane */}
        <div className="col-span-8 flex min-h-0 flex-col p-4">
          {activeSnap ? (
            <>
              <div className="mb-3 flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-xs">
                  <span style={{ color: "var(--ink-fg-secondary)" }}>所选快照 vs 当前正文</span>
                  <span
                    className="ink-num rounded-[4px] px-1.5 py-0.5 font-mono text-[10.5px] font-semibold"
                    style={{ backgroundColor: "var(--ink-ok-soft)", color: "var(--ink-ok-fg)" }}
                  >
                    +{numberedDiff.added}
                  </span>
                  <span
                    className="ink-num rounded-[4px] px-1.5 py-0.5 font-mono text-[10.5px] font-semibold"
                    style={{ backgroundColor: "var(--ink-danger-soft)", color: "var(--ink-danger-fg)" }}
                  >
                    −{numberedDiff.deleted}
                  </span>
                </div>
                <button
                  type="button"
                  data-testid="rollback-snapshot-btn"
                  onClick={() => {
                    onRollback(
                      activeSnap.body,
                      `回滚至 ${activeSnap.label || `#${activeSnap.id}`}`,
                    );
                    onClose();
                  }}
                  className="ink-btn-primary shrink-0 px-3 py-1.5 text-xs"
                >
                  <RotateCcw className="h-3.5 w-3.5" />
                  一键回滚到此版本
                </button>
              </div>

              <div
                className="ink-panel min-h-0 flex-1 overflow-y-auto rounded-[8px] font-mono text-xs"
                style={{ backgroundColor: "var(--ink-surface-0)" }}
              >
                {numberedDiff.rows.map((line, idx) => {
                  const isIns = line.tag === "insert";
                  const isDel = line.tag === "delete";
                  return (
                    <div
                      key={idx}
                      className="flex items-stretch border-l-2 leading-[1.65]"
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
                      }}
                    >
                      <span
                        className="ink-num w-8 shrink-0 select-none border-r px-1.5 py-0.5 text-right text-[10.5px]"
                        style={{
                          borderColor: "var(--ink-border-subtle)",
                          color: "var(--ink-fg-faint)",
                        }}
                      >
                        {line.oldNum}
                      </span>
                      <span
                        className="ink-num w-8 shrink-0 select-none border-r px-1.5 py-0.5 text-right text-[10.5px]"
                        style={{
                          borderColor: "var(--ink-border-subtle)",
                          color: "var(--ink-fg-faint)",
                        }}
                      >
                        {line.newNum}
                      </span>
                      <span className="w-5 shrink-0 select-none py-0.5 text-center opacity-70">
                        {isIns ? "+" : isDel ? "−" : " "}
                      </span>
                      <span className="min-w-0 flex-1 whitespace-pre-wrap break-words py-0.5 pr-3">
                        {line.text.replace(/\r?\n$/, "") || " "}
                      </span>
                    </div>
                  );
                })}
              </div>
            </>
          ) : (
            <div className="m-auto text-xs" style={{ color: "var(--ink-fg-muted)" }}>
              选择左侧任意历史版本以对比差异
            </div>
          )}
        </div>
      </div>
    </ModalShell>
  );
}
