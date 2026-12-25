import { useEffect, useRef, useState } from "react";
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
      panelClassName="flex h-[78vh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
    >
      <div
        className="flex items-center justify-between border-b px-5 py-3.5"
        style={{ borderColor: "var(--ink-border)" }}
      >
        <div className="flex items-center gap-2">
          <History className="h-4 w-4 text-amber-700 dark:text-amber-400" />
          <h2 className="text-sm font-semibold">历史时光机（零门槛 SQLite 增量快照）</h2>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="rounded-lg p-1 opacity-70 hover:opacity-100"
          aria-label="关闭历史时光机"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      {errorMsg && (
        <div className="mx-4 mt-3 rounded-xl border border-rose-500/40 bg-rose-500/12 px-3 py-2 text-xs text-rose-700 dark:text-rose-300">
          {errorMsg}
        </div>
      )}

      <div className="grid min-h-0 flex-1 grid-cols-12">
        <div
          className="col-span-4 overflow-y-auto border-r p-3"
          style={{ borderColor: "var(--ink-border)" }}
        >
          {snapshots.length === 0 ? (
            <div className="p-4 text-center text-xs opacity-60">保存改动后自动生成历史快照</div>
          ) : (
            snapshots.map((snap) => {
              const selected = activeSnap?.id === snap.id;
              return (
                <div
                  key={snap.id}
                  className={`mb-1.5 flex items-start justify-between gap-1.5 rounded-xl border p-2.5 transition ${
                    selected
                      ? "border-amber-500/60 bg-amber-500/12"
                      : "border-transparent hover:bg-black/5 dark:hover:bg-white/5"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => setSelectedId(snap.id)}
                    className="min-w-0 flex-1 text-left outline-none focus-visible:underline"
                  >
                    <div className="truncate text-xs font-medium">
                      {snap.label || `快照 #${snap.id}`}
                    </div>
                    <div className="mt-1 font-mono text-[10.5px] opacity-60">
                      {new Date(snap.created_at * 1000).toLocaleString("zh-CN")}
                    </div>
                  </button>
                  <button
                    type="button"
                    disabled={starringId === snap.id}
                    onClick={() => void toggleStar(snap)}
                    className="shrink-0 rounded-md p-1 transition hover:bg-black/10 disabled:opacity-40 dark:hover:bg-white/10"
                    aria-label={snap.starred ? "取消星标快照" : "星标快照"}
                  >
                    <Star
                      className={`h-3.5 w-3.5 ${
                        snap.starred ? "fill-amber-400 text-amber-500" : "opacity-45"
                      }`}
                    />
                  </button>
                </div>
              );
            })
          )}
        </div>

        <div className="col-span-8 flex min-h-0 flex-col p-4">
          {activeSnap ? (
            <>
              <div className="mb-3 flex items-center justify-between gap-2">
                <div className="text-xs opacity-75">对比所选快照与当前编辑内容的红绿 Diff</div>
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
                  className="flex shrink-0 items-center gap-1.5 rounded-lg bg-amber-500 px-3 py-1.5 text-xs font-semibold text-black hover:bg-amber-400"
                >
                  <RotateCcw className="h-3.5 w-3.5" />
                  一键回滚到此版本
                </button>
              </div>

              <div
                className="min-h-0 flex-1 overflow-y-auto rounded-xl border font-mono text-xs"
                style={{
                  borderColor: "var(--ink-border)",
                  backgroundColor: "var(--ink-editor-bg)",
                }}
              >
                {diffLines.map((line, idx) => (
                  <div
                    key={idx}
                    className={`px-3 py-1 ${
                      line.tag === "insert"
                        ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                        : line.tag === "delete"
                          ? "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                          : "opacity-75"
                    }`}
                  >
                    <span className="mr-2 select-none opacity-60">
                      {line.tag === "insert" ? "+" : line.tag === "delete" ? "−" : " "}
                    </span>
                    {line.text}
                  </div>
                ))}
              </div>
            </>
          ) : (
            <div className="m-auto text-xs opacity-55">选择左侧任意历史版本以对比差异</div>
          )}
        </div>
      </div>
    </ModalShell>
  );
}
