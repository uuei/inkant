import { Keyboard, X } from "lucide-react";
import { ModalShell } from "./ModalShell";
import { altKeyLabel, modKeyLabel } from "../lib/markdownPortable";

interface ShortcutCheatsheetModalProps {
  open: boolean;
  onClose: () => void;
}

interface ShortcutRow {
  keys: string[];
  desc: string;
}

export function ShortcutCheatsheetModal({ open, onClose }: ShortcutCheatsheetModalProps) {
  const mod = modKeyLabel();
  const alt = altKeyLabel();

  const columns: Array<{ title: string; subtitle: string; items: ShortcutRow[] }> = [
    {
      title: "Spotlight 瞬发悬浮窗",
      subtitle: "极速检索 · 零切屏",
      items: [
        { keys: ["Alt", "Space"], desc: "全局唤起 / 隐藏悬浮窗" },
        { keys: ["↑", "↓"], desc: "切换候选提示词卡片" },
        { keys: ["Tab"], desc: "跳入首个变量填空位" },
        { keys: ["↵"], desc: "渲染并无损上屏（贴回原窗口）" },
        { keys: [mod, "↵"], desc: "实时流式原地直出 AI 答案" },
        { keys: [alt, "1–9"], desc: "一键直贴列表第 1~9 张卡" },
        { keys: [mod, "⇧", "C"], desc: "仅复制渲染结果，不隐藏窗口" },
        { keys: [mod, "P"], desc: "置顶 / 取消置顶当前卡片" },
        { keys: [mod, "E"], desc: "跳入 Studio 编辑当前卡片" },
        { keys: ["Esc"], desc: "停止流式 → 退预览 → 清空 → 隐藏" },
      ],
    },
    {
      title: "Studio 提示词工作台",
      subtitle: "全键盘工程化闭环",
      items: [
        { keys: [mod, "S"], desc: "原子保存并留存时光机快照" },
        { keys: [mod, "⇧", "S"], desc: "保存命名里程碑快照（自动星标）" },
        { keys: [mod, "N"], desc: "新建卡片（自动适配当前分类）" },
        { keys: [mod, "⇧", "D"], desc: "克隆复制当前卡片（含变量/标签）" },
        { keys: [mod, "P"], desc: "开关实时试填预览 / 成本 / 体检抽屉" },
        { keys: [mod, "L"], desc: "开关 AI 实验室（炼丹 & 并发赛马）" },
        { keys: [mod, "H"], desc: "打开历史时光机红绿 Diff" },
      ],
    },
    {
      title: "编辑器与全局通配",
      subtitle: "CodeMirror 6 · 极客语法",
      items: [
        { keys: [mod, "K"], desc: "打开全局命令面板 / 卡片直跳" },
        { keys: [mod, "/"], desc: "打开 / 关闭本快捷键图鉴" },
        { keys: [mod, "Z"], desc: "撤销（支持撤销 AI 炼丹与回滚）" },
        { keys: [mod, "⇧", "Z"], desc: "重做编辑历史" },
        { keys: ["@pin"], desc: "Spotlight 搜索置顶卡片前缀" },
        { keys: ["#标签"], desc: "Spotlight 按标签精准过滤前缀" },
        { keys: ["kind:skill"], desc: "Spotlight 按类型过滤前缀" },
      ],
    },
  ];

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      testId="shortcut-cheatsheet-modal"
      ariaLabel="快捷键图鉴"
      panelClassName="flex max-h-[84vh] w-full max-w-4xl flex-col overflow-hidden rounded-[12px]"
    >
      <div
        className="flex items-center justify-between border-b px-4 py-3"
        style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-surface-1)" }}
      >
        <div className="flex items-center gap-2">
          <Keyboard className="h-4 w-4" style={{ color: "var(--ink-accent-fg)" }} />
          <h2 className="text-sm font-semibold">快捷键图鉴 · Keyboard Map</h2>
          <span
            className="rounded-[4px] border px-1.5 py-0.5 font-mono text-[10px]"
            style={{ borderColor: "var(--ink-border)", color: "var(--ink-fg-muted)" }}
          >
            {mod === "⌘" ? "macOS" : "Win / Linux"}
          </span>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="ink-btn p-1"
          aria-label="关闭快捷键图鉴"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <div className="grid min-h-0 flex-1 gap-4 overflow-y-auto p-4 md:grid-cols-3">
        {columns.map((col) => (
          <section
            key={col.title}
            className="ink-panel flex flex-col rounded-[8px] p-3"
            style={{ backgroundColor: "var(--ink-surface-1)" }}
          >
            <div className="mb-2.5 border-b pb-2" style={{ borderColor: "var(--ink-border-subtle)" }}>
              <div className="text-xs font-semibold" style={{ color: "var(--ink-fg)" }}>
                {col.title}
              </div>
              <div className="mt-0.5 text-[10.5px]" style={{ color: "var(--ink-fg-muted)" }}>
                {col.subtitle}
              </div>
            </div>
            <div className="space-y-2">
              {col.items.map((item) => (
                <div
                  key={`${col.title}-${item.desc}`}
                  className="flex items-center justify-between gap-2 text-[11.5px]"
                >
                  <span className="min-w-0 leading-snug" style={{ color: "var(--ink-fg-secondary)" }}>
                    {item.desc}
                  </span>
                  <div className="flex shrink-0 items-center gap-0.5">
                    {item.keys.map((k) => (
                      <kbd key={k} className="ink-kbd">
                        {k}
                      </kbd>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </section>
        ))}
      </div>
    </ModalShell>
  );
}
