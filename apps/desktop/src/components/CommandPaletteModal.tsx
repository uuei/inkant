import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import { Command, Search, Star } from "lucide-react";
import { ModalShell } from "./ModalShell";
import { useImeSafeHandlers } from "../hooks/useImeSafeKeydown";
import type { AssetSummary } from "../types";

export interface PaletteCommand {
  id: string;
  label: string;
  group: string;
  shortcut?: string;
  keywords?: string;
  action: () => void;
}

interface CommandPaletteModalProps {
  open: boolean;
  onClose: () => void;
  commands: PaletteCommand[];
  assets: AssetSummary[];
  onSelectAsset: (assetId: string) => void;
}

type PaletteEntry =
  | { kind: "command"; id: string; label: string; group: string; shortcut?: string; action: () => void }
  | {
      kind: "asset";
      id: string;
      assetId: string;
      label: string;
      alias?: string | null;
      assetKind: string;
      pinned: boolean;
    };

export function CommandPaletteModal({
  open,
  onClose,
  commands,
  assets,
  onSelectAsset,
}: CommandPaletteModalProps) {
  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    if (open) {
      setQuery("");
      setSelectedIndex(0);
      window.setTimeout(() => inputRef.current?.focus(), 10);
    }
  }, [open]);

  const entries = useMemo<PaletteEntry[]>(() => {
    const q = query.trim().toLowerCase();
    const cmdEntries: PaletteEntry[] = commands
      .filter((c) => {
        if (!q) return true;
        return (
          c.label.toLowerCase().includes(q) ||
          c.group.toLowerCase().includes(q) ||
          (c.keywords ?? "").toLowerCase().includes(q)
        );
      })
      .map((c) => ({
        kind: "command",
        id: `cmd:${c.id}`,
        label: c.label,
        group: c.group,
        shortcut: c.shortcut,
        action: c.action,
      }));

    const assetEntries: PaletteEntry[] = assets
      .filter((a) => {
        if (!q) return true;
        const fm = a.doc.frontmatter;
        return (
          fm.title.toLowerCase().includes(q) ||
          (fm.alias ?? "").toLowerCase().includes(q) ||
          fm.id.toLowerCase().includes(q) ||
          fm.tags.some((t) => t.toLowerCase().includes(q))
        );
      })
      .sort((a, b) => Number(Boolean(b.doc.frontmatter.pinned)) - Number(Boolean(a.doc.frontmatter.pinned)))
      .slice(0, 18)
      .map((a) => ({
        kind: "asset",
        id: `asset:${a.doc.frontmatter.id}`,
        assetId: a.doc.frontmatter.id,
        label: a.doc.frontmatter.title,
        alias: a.doc.frontmatter.alias,
        assetKind: a.doc.frontmatter.kind,
        pinned: Boolean(a.doc.frontmatter.pinned),
      }));

    return [...cmdEntries, ...assetEntries];
  }, [assets, commands, query]);

  useEffect(() => {
    setSelectedIndex((prev) => Math.min(prev, Math.max(0, entries.length - 1)));
  }, [entries.length]);

  useEffect(() => {
    itemRefs.current[selectedIndex]?.scrollIntoView({ block: "nearest" });
  }, [selectedIndex]);

  const executeEntry = useCallback(
    (entry: PaletteEntry | undefined) => {
      if (!entry) return;
      onClose();
      if (entry.kind === "command") {
        entry.action();
      } else {
        onSelectAsset(entry.assetId);
      }
    },
    [onClose, onSelectAsset],
  );

  const imeHandlers = useImeSafeHandlers(
    useCallback(
      (e: KeyboardEvent<HTMLElement>) => {
        if (e.key === "ArrowDown") {
          e.preventDefault();
          setSelectedIndex((i) => Math.min(i + 1, Math.max(entries.length - 1, 0)));
        } else if (e.key === "ArrowUp") {
          e.preventDefault();
          setSelectedIndex((i) => Math.max(i - 1, 0));
        } else if (e.key === "Enter") {
          e.preventDefault();
          executeEntry(entries[selectedIndex]);
        }
      },
      [entries, executeEntry, selectedIndex],
    ),
  );

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      testId="command-palette-modal"
      ariaLabel="全局命令面板"
      panelClassName="flex max-h-[72vh] w-full max-w-xl flex-col overflow-hidden rounded-[12px]"
    >
      <div
        className="flex items-center gap-2.5 border-b px-3.5 py-2.5"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <Search className="h-4 w-4 shrink-0" style={{ color: "var(--ink-accent-fg)" }} />
        <input
          ref={inputRef}
          data-testid="command-palette-input"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setSelectedIndex(0);
          }}
          {...imeHandlers}
          placeholder="输入动作名称、卡片标题或别名快速跳转..."
          className="min-w-0 flex-1 bg-transparent text-xs outline-none placeholder:text-[var(--ink-fg-faint)]"
          style={{ color: "var(--ink-fg)" }}
        />
        <kbd className="ink-kbd">Esc</kbd>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
        {entries.length === 0 ? (
          <div className="px-4 py-8 text-center text-xs" style={{ color: "var(--ink-fg-muted)" }}>
            没有匹配的命令或提示词卡片
          </div>
        ) : (
          entries.map((entry, idx) => {
            const active = idx === selectedIndex;
            return (
              <button
                key={entry.id}
                ref={(el) => {
                  itemRefs.current[idx] = el;
                }}
                type="button"
                data-testid={`palette-item-${entry.id}`}
                onMouseEnter={() => setSelectedIndex(idx)}
                onClick={() => executeEntry(entry)}
                className="flex w-full items-center justify-between gap-2 rounded-[6px] px-2.5 py-2 text-left text-xs transition"
                style={{
                  backgroundColor: active ? "var(--ink-accent-soft)" : "transparent",
                  color: active ? "var(--ink-fg)" : "var(--ink-fg-secondary)",
                }}
              >
                <div className="flex min-w-0 items-center gap-2">
                  {entry.kind === "command" ? (
                    <Command className="h-3.5 w-3.5 shrink-0" style={{ color: "var(--ink-accent-fg)" }} />
                  ) : entry.pinned ? (
                    <Star
                      className="h-3.5 w-3.5 shrink-0 fill-current"
                      style={{ color: "var(--ink-accent-fg)" }}
                    />
                  ) : (
                    <span
                      className="rounded-[4px] border px-1 py-0.5 font-mono text-[9.5px] uppercase"
                      style={{
                        borderColor: "var(--ink-border)",
                        color: "var(--ink-fg-muted)",
                      }}
                    >
                      {entry.assetKind}
                    </span>
                  )}
                  <span className="truncate font-medium">{entry.label}</span>
                  {entry.kind === "command" && (
                    <span className="shrink-0 text-[10.5px]" style={{ color: "var(--ink-fg-faint)" }}>
                      {entry.group}
                    </span>
                  )}
                </div>
                {entry.kind === "command" && entry.shortcut && (
                  <kbd className="ink-kbd shrink-0">{entry.shortcut}</kbd>
                )}
                {entry.kind === "asset" && entry.alias && (
                  <kbd className="ink-kbd-accent shrink-0">{entry.alias}</kbd>
                )}
              </button>
            );
          })
        )}
      </div>

      <div
        className="flex items-center justify-between border-t px-3.5 py-1.5 font-mono text-[10.5px]"
        style={{
          borderColor: "var(--ink-border)",
          backgroundColor: "var(--ink-surface-0)",
          color: "var(--ink-fg-muted)",
        }}
      >
        <span className="flex items-center gap-2">
          <kbd className="ink-kbd">↑↓</kbd> 选择
          <kbd className="ink-kbd">↵</kbd> 执行
        </span>
        <span className="ink-num">{entries.length} 项</span>
      </div>
    </ModalShell>
  );
}
