import { useEffect, useMemo, useState } from "react";
import { Command, Copy, Moon, Search, Sparkles, Sun } from "lucide-react";
import { useImeSafeHandlers } from "./hooks/useImeSafeKeydown";

interface StarterCard {
  id: string;
  title: string;
  alias: string;
  kind: "prompt" | "skill";
  tags: string[];
  body: string;
}

const FALLBACK_CARDS: StarterCard[] = [
  {
    id: "code-review",
    title: "深度代码审查（安全与性能）",
    alias: "cr",
    kind: "prompt",
    tags: ["编程", "Rust", "审查"],
    body: "请针对以下代码做严苛的 Code Review，列出所有高危缺陷、性能瓶颈与最简重构方案：\n\n{{ code }}",
  },
  {
    id: "business-polish",
    title: "地道职场沟通润色",
    alias: "rs",
    kind: "prompt",
    tags: ["写作", "沟通", "职场"],
    body: "请把下面草稿改写得自然专业、零 AI 味，给出微信精简版与邮件正式版：\n\n{{ draft }}",
  },
  {
    id: "rust-auditor",
    title: "Rust 异步与内存安全审计技能",
    alias: "ra",
    kind: "skill",
    tags: ["Agent", "Skill", "Rust"],
    body: "检查 unsafe 不变量、跨 await 锁持有、跨平台 #[cfg(target_os)] 分支与 SQLite WAL 并发配置。",
  },
];

export function App() {
  const [dark, setDark] = useState(true);
  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
  }, [dark]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return FALLBACK_CARDS;
    return FALLBACK_CARDS.filter(
      (c) =>
        c.alias.toLowerCase().includes(q) ||
        c.title.toLowerCase().includes(q) ||
        c.tags.some((t) => t.toLowerCase().includes(q)),
    );
  }, [query]);

  const active = filtered[selectedIndex] ?? filtered[0] ?? null;

  const copyActive = async () => {
    if (!active) return;
    try {
      await navigator.clipboard.writeText(active.body);
      setCopiedId(active.id);
      window.setTimeout(() => setCopiedId(null), 1400);
    } catch {
      // Clipboard API may be unavailable in headless preview contexts.
    }
  };

  const imeHandlers = useImeSafeHandlers((e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIndex((i) => Math.min(i + 1, Math.max(filtered.length - 1, 0)));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIndex((i) => Math.max(i - 1, 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      void copyActive();
    }
  });

  return (
    <div className="flex h-full flex-col p-4">
      <div
        className="mx-auto flex h-full w-full max-w-4xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
        style={{
          backgroundColor: "var(--ink-surface)",
          borderColor: "var(--ink-border)",
        }}
      >
        <header
          className="flex items-center gap-3 border-b px-4 py-3"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <Search className="h-4 w-4 shrink-0 opacity-60" />
          <input
            autoFocus
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setSelectedIndex(0);
            }}
            {...imeHandlers}
            placeholder="搜提示词、短别名 (cr / rs) 或技能..."
            className="w-full bg-transparent text-sm outline-none placeholder:opacity-50"
          />
          <button
            type="button"
            onClick={() => setDark((d) => !d)}
            className="rounded-lg border px-2.5 py-1.5 text-xs opacity-80 transition hover:opacity-100"
            style={{ borderColor: "var(--ink-border)" }}
            title="切换暗黑 / 暖纸主题"
          >
            {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
          </button>
        </header>

        <main className="grid min-h-0 flex-1 grid-cols-12">
          <section
            className="col-span-5 overflow-y-auto border-r p-2"
            style={{ borderColor: "var(--ink-border)" }}
          >
            {filtered.map((card, idx) => {
              const isSelected = active?.id === card.id;
              return (
                <button
                  key={card.id}
                  type="button"
                  onClick={() => setSelectedIndex(idx)}
                  className={`mb-1 flex w-full items-center justify-between rounded-xl px-3 py-2.5 text-left transition ${
                    isSelected ? "bg-amber-500/15" : "hover:bg-black/5 dark:hover:bg-white/5"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="truncate text-sm font-medium">{card.title}</div>
                    <div className="mt-1 flex items-center gap-1.5 text-[11px] opacity-60">
                      <span className="uppercase">{card.kind}</span>
                      {card.tags.slice(0, 2).map((t) => (
                        <span key={t}>#{t}</span>
                      ))}
                    </div>
                  </div>
                  <kbd
                    className="ml-2 shrink-0 rounded border px-1.5 py-0.5 font-mono text-[11px] opacity-75"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    {card.alias}
                  </kbd>
                </button>
              );
            })}
          </section>

          <section className="col-span-7 flex flex-col justify-between p-5">
            {active ? (
              <>
                <div>
                  <div className="flex items-center gap-2">
                    <Sparkles className="h-4 w-4 text-amber-500" />
                    <h1 className="text-base font-semibold">{active.title}</h1>
                  </div>
                  <pre
                    className="mt-4 whitespace-pre-wrap rounded-xl border p-4 font-mono text-xs leading-relaxed opacity-90"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    {active.body}
                  </pre>
                </div>

                <div className="mt-4 flex items-center justify-between text-xs opacity-70">
                  <span className="flex items-center gap-1">
                    <Command className="h-3.5 w-3.5" />
                    Alt+Space 全局呼出 · Enter 复制上屏
                  </span>
                  <button
                    type="button"
                    onClick={() => void copyActive()}
                    className="flex items-center gap-1.5 rounded-lg bg-amber-500 px-3 py-1.5 font-medium text-black transition hover:bg-amber-400"
                  >
                    <Copy className="h-3.5 w-3.5" />
                    {copiedId === active.id ? "已复制" : "一键使用"}
                  </button>
                </div>
              </>
            ) : (
              <div className="m-auto text-sm opacity-50">未找到匹配的提示词卡片</div>
            )}
          </section>
        </main>
      </div>
    </div>
  );
}
