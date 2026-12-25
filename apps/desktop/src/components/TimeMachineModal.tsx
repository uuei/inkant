import { useEffect, useState } from "react";
import { History, RotateCcw, Star, X } from "lucide-react";
import { inkantApi } from "../lib/bridge";
import type { DiffLine, SnapshotRecord } from "../types";

interface TimeMachineModalProps {
  open: boolean;
  onClose: () => void;
  assetId: string;
  currentBody: string;
  onRollback: (body: string, label: string) => void;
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

  useEffect(() => {
    if (!open) return;
    void inkantApi.listSnapshots(assetId).then((list) => {
      const sorted = [...list].sort((a, b) => b.created_at - a.created_at || b.id - a.id);
      setSnapshots(sorted);
      const firstDiff = sorted.find((s) => s.body.trim() !== currentBody.trim());
      setSelectedId(firstDiff?.id ?? sorted[0]?.id ?? null);
    });
  }, [open, assetId, currentBody]);

  const activeSnap = snapshots.find((s) => s.id === selectedId) ?? snapshots[0] ?? null;

  useEffect(() => {
    if (!activeSnap) {
      setDiffLines([]);
      return;
    }
    void inkantApi.diffTexts(activeSnap.body, currentBody).then(setDiffLines);
  }, [activeSnap, currentBody]);

  if (!open) return null;

  const toggleStar = async (snap: SnapshotRecord) => {
    await inkantApi.toggleSnapshotStar(snap.id, !snap.starred);
    setSnapshots(await inkantApi.listSnapshots(assetId));
  };

  return (
    <div
      data-testid="time-machine-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-6 backdrop-blur-sm"
    >
      <div
        className="flex h-[78vh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
        style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
      >
        <div
          className="flex items-center justify-between border-b px-5 py-3.5"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <div className="flex items-center gap-2">
            <History className="h-4 w-4 text-amber-500" />
            <h2 className="text-sm font-semibold">历史时光机（零门槛 SQLite 增量快照）</h2>
          </div>
          <button type="button" onClick={onClose} className="rounded-lg p-1 opacity-70 hover:opacity-100">
            <X className="h-4 w-4" />
          </button>
        </div>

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
                    onClick={() => setSelectedId(snap.id)}
                    role="button"
                    tabIndex={0}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") setSelectedId(snap.id);
                    }}
                    className={`mb-1.5 cursor-pointer rounded-xl border p-3 transition ${
                      selected
                        ? "border-amber-500/60 bg-amber-500/12"
                        : "border-transparent hover:bg-black/5 dark:hover:bg-white/5"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate text-xs font-medium">
                        {snap.label || `快照 #${snap.id}`}
                      </span>
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          void toggleStar(snap);
                        }}
                        className="p-0.5"
                        aria-label="星标快照"
                      >
                        <Star
                          className={`h-3.5 w-3.5 ${
                            snap.starred ? "fill-amber-400 text-amber-400" : "opacity-40"
                          }`}
                        />
                      </button>
                    </div>
                    <div className="mt-1 font-mono text-[10.5px] opacity-55">
                      {new Date(snap.created_at * 1000).toLocaleString("zh-CN")}
                    </div>
                  </div>
                );
              })
            )}
          </div>

          <div className="col-span-8 flex min-h-0 flex-col p-4">
            {activeSnap ? (
              <>
                <div className="mb-3 flex items-center justify-between">
                  <div className="text-xs opacity-75">
                    对比所选快照与当前编辑内容的红绿 Diff
                  </div>
                  <button
                    type="button"
                    data-testid="rollback-snapshot-btn"
                    onClick={() => {
                      onRollback(activeSnap.body, `回滚至 ${activeSnap.label || `#${activeSnap.id}`}`);
                      onClose();
                    }}
                    className="flex items-center gap-1.5 rounded-lg bg-amber-500 px-3 py-1.5 text-xs font-semibold text-black hover:bg-amber-400"
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                    一键回滚到此版本
                  </button>
                </div>

                <div
                  className="min-h-0 flex-1 overflow-y-auto rounded-xl border font-mono text-xs"
                  style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-editor-bg)" }}
                >
                  {diffLines.map((line, idx) => (
                    <div
                      key={idx}
                      className={`px-3 py-1 ${
                        line.tag === "insert"
                          ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                          : line.tag === "delete"
                            ? "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                            : "opacity-70"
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
              <div className="m-auto text-xs opacity-50">选择左侧任意历史版本以对比差异</div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
