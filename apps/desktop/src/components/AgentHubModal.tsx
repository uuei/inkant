import { useEffect, useRef, useState } from "react";
import { Check, Copy, Download, Package, Plug, ShieldCheck, Upload, X } from "lucide-react";
import { ModalShell } from "./ModalShell";
import { inkantApi } from "../lib/bridge";
import type { AssetKind, AssetSummary, ImportFormat, McpClientTarget, VariableSpec } from "../types";

interface AgentHubModalProps {
  open: boolean;
  onClose: () => void;
  assets: AssetSummary[];
  onAssetsMutated: () => Promise<void>;
}

const CLIENTS: Array<{ id: McpClientTarget; label: string; configPath: string }> = [
  { id: "claude-code", label: "Claude Code", configPath: "~/.claude.json" },
  { id: "cursor", label: "Cursor", configPath: "~/.cursor/mcp.json" },
  { id: "antigravity", label: "Antigravity", configPath: "MCP Settings" },
  {
    id: "claude-desktop",
    label: "Claude Desktop",
    configPath: "%APPDATA%\\Claude\\claude_desktop_config.json",
  },
  { id: "cherry-studio", label: "Cherry Studio", configPath: "设置 → MCP 服务器" },
];

interface BuiltinPackCard {
  id: string;
  title: string;
  alias: string | null;
  kind: AssetKind;
  tags: string[];
  description: string;
  variables: VariableSpec[];
  body: string;
}

interface BuiltinPack {
  slug: string;
  title: string;
  subtitle: string;
  tags: string[];
  cards: BuiltinPackCard[];
}

const BUILTIN_CURATED_PACKS: BuiltinPack[] = [
  {
    slug: "builtin/zh-writing-pro",
    title: "中文高密度写作与汇报精选包（离线内置）",
    subtitle: "含高管一页纸汇报、RFC 技术方案评审 2 张即用卡片",
    tags: ["写作", "职场", "离线内置"],
    cards: [
      {
        id: "pack-exec-onepager",
        title: "高管一页纸项目汇报（SCQA）",
        alias: "hb",
        kind: "prompt",
        tags: ["Pack", "职场", "汇报"],
        description: "按背景-冲突-结论-资源诉求提炼 1 分钟可读完的高管摘要。",
        variables: [
          { name: "context", label: "项目现状与数据", type: "textarea", options: [], source: "clipboard" },
        ],
        body: `请按 SCQA 结构将以下素材压缩为一页纸高管汇报（总字数 ≤ 350 字）：
1. **核心结论先行**：一句话说明当前状态（绿/黄/红）与量化产出；
2. **关键瓶颈与备选方案**：列出 2 个方案及投入产出权衡；
3. **需要拍板的决策项**：明确负责人与截止日期。

素材：
{{ context }}`,
      },
      {
        id: "pack-rfc-reviewer",
        title: "技术方案 RFC 严苛评审",
        alias: "rf",
        kind: "prompt",
        tags: ["Pack", "架构", "评审"],
        description: "从故障域、灰度回滚与迁移成本三个维度挑出技术方案盲点。",
        variables: [
          { name: "rfc", label: "RFC 方案正文", type: "textarea", options: [], source: "clipboard" },
        ],
        body: `请以 Principal Engineer 视角评审以下技术方案，严禁客套，直接指出：
1. **隐性单点故障与边界条件**；
2. **数据迁移与一键回滚缺口**；
3. **最值得砍掉的过度设计**。

RFC 正文：
{{ rfc }}`,
      },
    ],
  },
  {
    slug: "builtin/rust-systems-skills",
    title: "Rust 系统工程 & Agent SKILL.md 精选包（离线内置）",
    subtitle: "含 Rust 性能 Profiling 技能与跨平台安全规范",
    tags: ["Rust", "Skill", "离线内置"],
    cards: [
      {
        id: "pack-rust-perf-skill",
        title: "Rust 热路径与零分配性能优化技能",
        alias: "rp",
        kind: "skill",
        tags: ["Pack", "Skill", "Rust"],
        description: "定位 Rust 热路径堆分配、锁争用与 SIMD/缓存局部性瓶颈。",
        variables: [],
        body: `# Rust Hot-Path Performance Profiler

1. 排查热循环内的隐式 \`String\` / \`Vec\` 堆分配，优先改用 \`&str\`、\`SmallVec\` 或预分配缓冲区。
2. 检查高频读写状态是否误用 \`Mutex\` 阻塞读路径，评估 \`RwLock\` 或原子无锁快照。
3. 所有性能主张必须附带 \`criterion\` 基准测试对比数据。`,
      },
    ],
  },
  {
    slug: "builtin/cursor-agents-rules",
    title: "AGENTS.md / .cursorrules 工程规范包（离线内置）",
    subtitle: "可直接单向导出为项目 AGENTS.md 与 .cursorrules",
    tags: ["Rule", "IDE", "离线内置"],
    cards: [
      {
        id: "pack-safe-diff-rule",
        title: "最小改动与零回归编码铁律",
        alias: "md",
        kind: "rule",
        tags: ["Pack", "Rule", "IDE"],
        description: "限制 AI Coding Agent 保持局部精确修改，禁止顺手破坏无关代码。",
        variables: [],
        body: `## Minimal-Diff Engineering Rules
- 仅修改与当前任务直接相关的文件与函数，严禁顺手重写无关模块或删除既有注释；
- 涉及外部输入、文件路径或网络请求时必须做边界校验与明确错误返回；
- 每次修改完成后必须运行类型检查与构建测试并验证通过。`,
      },
    ],
  },
];

const IMPORT_SAMPLES: Record<ImportFormat, string> = {
  raycast: `[{"name":"Raycast Quick Explain","text":"用大白话解释下面概念：{{topic}}","keyword":";ex"}]`,
  cherry: `[{"name":"前端架构顾问","prompt":"你是资深 React 19 架构师，帮我审查：{{code}}","group":["前端"]}]`,
  csv: "title,alias,tags,body\n周报极速提炼,zb2,职场;写作,帮我把下面记录提炼成 3 点核心产出：{{notes}}",
  obsidian: "~/Documents/ObsidianVault/Prompts",
};

interface StatusBanner {
  kind: "ok" | "error";
  text: string;
}

export function AgentHubModal({ open, onClose, assets, onAssetsMutated }: AgentHubModalProps) {
  const [tab, setTab] = useState<"mcp" | "sync" | "packs" | "import">("mcp");
  const [client, setClient] = useState<McpClientTarget>("cursor");
  const [mcpJson, setMcpJson] = useState("");
  const [skillTargetDir, setSkillTargetDir] = useState("~/.claude/skills");
  const [rulesDestFile, setRulesDestFile] = useState("AGENTS.md");
  const [packInput, setPackInput] = useState("");
  const [importFormat, setImportFormat] = useState<ImportFormat>("raycast");
  const [importPayload, setImportPayload] = useState(IMPORT_SAMPLES.raycast);
  const [status, setStatus] = useState<StatusBanner | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    void inkantApi
      .generateMcpConfig(client)
      .then((cfg) => {
        if (!cancelled) setMcpJson(JSON.stringify(cfg, null, 2));
      })
      .catch((err) => {
        if (!cancelled) setStatus({ kind: "error", text: `生成 MCP 配置失败：${String(err)}` });
      });
    return () => {
      cancelled = true;
    };
  }, [open, client]);

  const skillsAndRules = assets.filter(
    (a) => a.doc.frontmatter.kind === "skill" || a.doc.frontmatter.kind === "rule",
  );
  const ruleItems = assets.filter((a) => a.doc.frontmatter.kind === "rule");

  const copyConfig = async () => {
    try {
      await navigator.clipboard.writeText(mcpJson);
    } catch {
      // Headless fallback
    }
    setCopied(true);
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = window.setTimeout(() => {
      copyTimerRef.current = null;
      setCopied(false);
    }, 1600);
  };

  const handleExportItem = async (item: AssetSummary) => {
    if (busy) return;
    setBusy(true);
    setStatus(null);
    try {
      if (item.doc.frontmatter.kind === "skill") {
        const outPath = await inkantApi.exportSkill(item.doc.frontmatter.id, skillTargetDir);
        setStatus({ kind: "ok", text: `已单向导出 Skill 到：${outPath}` });
      } else {
        const outPath = await inkantApi.exportRules([item.doc.frontmatter.id], rulesDestFile);
        setStatus({ kind: "ok", text: `已单向导出 Rule 到文件：${outPath}` });
      }
    } catch (err) {
      setStatus({ kind: "error", text: `导出失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const handleExportAllRules = async () => {
    if (busy || ruleItems.length === 0) return;
    setBusy(true);
    setStatus(null);
    try {
      const ids = ruleItems.map((r) => r.doc.frontmatter.id);
      const outPath = await inkantApi.exportRules(ids, rulesDestFile);
      setStatus({ kind: "ok", text: `已合并导出 ${ids.length} 条 Rules 到：${outPath}` });
    } catch (err) {
      setStatus({ kind: "error", text: `合并导出 Rules 失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const handleInstallBuiltinPack = async (pack: BuiltinPack) => {
    if (busy) return;
    setBusy(true);
    setStatus(null);
    try {
      for (const card of pack.cards) {
        await inkantApi.saveAsset({
          ...card,
          snapshot_label: `安装内置包 ${pack.slug}`,
        });
      }
      await onAssetsMutated();
      setStatus({
        kind: "ok",
        text: `已离线安装「${pack.title}」共 ${pack.cards.length} 张精选卡片并完成索引`,
      });
    } catch (err) {
      setStatus({ kind: "error", text: `安装内置包失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const handleInstallGithubPack = async (repo: string) => {
    if (busy) return;
    const trimmed = repo.trim();
    if (!trimmed) {
      await handleInstallBuiltinPack(BUILTIN_CURATED_PACKS[0]);
      return;
    }
    setBusy(true);
    setStatus(null);
    try {
      const n = await inkantApi.installGithubPack(trimmed);
      await onAssetsMutated();
      setStatus({ kind: "ok", text: `已从 GitHub ${trimmed} 安装 ${n} 条精选资产并完成索引` });
    } catch (err) {
      setStatus({ kind: "error", text: `GitHub Pack 安装失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  const handleImport = async () => {
    if (busy) return;
    setBusy(true);
    setStatus(null);
    try {
      const n = await inkantApi.importAssets(importFormat, importPayload);
      await onAssetsMutated();
      setStatus({ kind: "ok", text: `成功导入 ${n} 条资产并写入本地 Markdown 仓库` });
    } catch (err) {
      setStatus({ kind: "error", text: `导入解析失败：${String(err)}` });
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      testId="agent-hub-modal"
      ariaLabel="连接我的 AI 助手与社区生态中心"
      panelClassName="flex max-h-[86vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
    >
      {/* Keep close button as the first button inside [data-testid="agent-hub-modal"] */}
      <div
        className="flex items-center justify-between border-b px-5 py-3.5"
        style={{ borderColor: "var(--ink-border)" }}
      >
        <div className="flex items-center gap-2">
          <Plug className="h-4 w-4 text-amber-700 dark:text-amber-400" />
          <h2 className="text-sm font-semibold">连接我的 AI 助手 & 社区生态中心</h2>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="rounded-lg p-1 opacity-70 hover:opacity-100"
          aria-label="关闭生态中心"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <div
        className="flex flex-wrap gap-1 border-b px-4 py-2 text-xs"
        style={{ borderColor: "var(--ink-border)" }}
      >
        {[
          { id: "mcp", label: "MCP 一键接入", icon: Plug },
          { id: "sync", label: "Skills / Rules 同步", icon: Download },
          { id: "packs", label: "社区 Pack 市场", icon: Package },
          { id: "import", label: "主流工具迁移导入", icon: Upload },
        ].map((item) => {
          const Icon = item.icon;
          return (
            <button
              key={item.id}
              type="button"
              data-testid={`hub-tab-${item.id}`}
              onClick={() => {
                setTab(item.id as typeof tab);
                setStatus(null);
              }}
              className={`flex items-center gap-1.5 rounded-lg px-3 py-1.5 font-medium transition ${
                tab === item.id
                  ? "bg-amber-500/20 text-amber-700 dark:text-amber-400"
                  : "opacity-75 hover:opacity-100"
              }`}
            >
              <Icon className="h-3.5 w-3.5" />
              {item.label}
            </button>
          );
        })}
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-5">
        {status && (
          <div
            data-testid="hub-status-banner"
            className={`mb-4 rounded-xl border px-3.5 py-2 text-xs ${
              status.kind === "error"
                ? "border-rose-500/40 bg-rose-500/12 text-rose-700 dark:text-rose-300"
                : "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400"
            }`}
          >
            {status.text}
          </div>
        )}

        {tab === "mcp" && (
          <div className="space-y-4">
            <div className="flex items-start gap-2.5 rounded-xl border border-emerald-500/25 bg-emerald-500/10 p-3 text-xs">
              <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
              <div>
                <div className="font-semibold text-emerald-700 dark:text-emerald-400">
                  内置官方 Rust{" "}
                  <code className="rounded bg-emerald-500/15 px-1 font-mono">rmcp</code> Server ·
                  默认零端口暴露
                </div>
                <div className="mt-0.5 opacity-85">
                  优先通过 stdio 管道直连；可选 HTTP 模式严格绑定 <code>127.0.0.1</code> 并强制随机
                  256-bit Bearer Token 鉴权。
                </div>
              </div>
            </div>

            <div className="flex flex-wrap gap-2">
              {CLIENTS.map((c) => (
                <button
                  key={c.id}
                  type="button"
                  onClick={() => setClient(c.id)}
                  className={`rounded-xl border px-3 py-1.5 text-xs transition ${
                    client === c.id
                      ? "border-amber-500 bg-amber-500/15 font-medium text-amber-700 dark:text-amber-400"
                      : "opacity-75 hover:opacity-100"
                  }`}
                  style={client !== c.id ? { borderColor: "var(--ink-border)" } : undefined}
                >
                  {c.label}
                </button>
              ))}
            </div>

            <div className="text-xs opacity-75">
              目标配置路径：<code>{CLIENTS.find((c) => c.id === client)?.configPath}</code>
            </div>

            <div className="relative">
              <pre
                className="overflow-x-auto rounded-xl border p-4 font-mono text-xs leading-relaxed"
                style={{ borderColor: "var(--ink-border)", backgroundColor: "var(--ink-editor-bg)" }}
              >
                {mcpJson}
              </pre>
              <button
                type="button"
                onClick={() => void copyConfig()}
                className="absolute right-3 top-3 flex items-center gap-1 rounded-lg bg-amber-500 px-2.5 py-1 text-xs font-medium text-black hover:bg-amber-400"
              >
                {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
                {copied ? "已复制配置" : "复制 JSON"}
              </button>
            </div>
          </div>
        )}

        {tab === "sync" && (
          <div className="space-y-3.5">
            <div className="text-xs opacity-80">
              单向安全导出：Skill 输出到目标目录下的 <code>&lt;id&gt;/SKILL.md</code>，Rule
              输出到指定的规则文件（如 <code>AGENTS.md</code> / <code>.cursorrules</code>）。
            </div>

            <div className="grid gap-2.5 sm:grid-cols-2">
              <label className="space-y-1 text-xs">
                <span className="font-medium opacity-75">Skill 导出目录（targetDir）</span>
                <input
                  data-testid="skill-target-dir-input"
                  value={skillTargetDir}
                  onChange={(e) => setSkillTargetDir(e.target.value)}
                  placeholder="~/.claude/skills"
                  className="w-full rounded-xl border bg-transparent px-3 py-1.5 font-mono text-xs outline-none focus:border-amber-500"
                  style={{ borderColor: "var(--ink-border)" }}
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="font-medium opacity-75">Rules 导出文件路径（destFile）</span>
                <input
                  data-testid="rules-dest-file-input"
                  value={rulesDestFile}
                  onChange={(e) => setRulesDestFile(e.target.value)}
                  placeholder="AGENTS.md"
                  className="w-full rounded-xl border bg-transparent px-3 py-1.5 font-mono text-xs outline-none focus:border-amber-500"
                  style={{ borderColor: "var(--ink-border)" }}
                />
              </label>
            </div>

            {ruleItems.length > 1 && (
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void handleExportAllRules()}
                  className="rounded-lg border px-3 py-1.5 text-xs font-medium hover:border-amber-500 hover:text-amber-700 disabled:opacity-50 dark:hover:text-amber-400"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  {busy ? "导出中..." : `一键合并导出全部 ${ruleItems.length} 条 Rules`}
                </button>
              </div>
            )}

            {skillsAndRules.length === 0 ? (
              <div className="rounded-xl border p-6 text-center text-xs opacity-60" style={{ borderColor: "var(--ink-border)" }}>
                当前暂无 Skill 或 Rule 卡片，可先在「社区 Pack 市场」安装内置规范包。
              </div>
            ) : (
              skillsAndRules.map((item) => (
                <div
                  key={item.doc.frontmatter.id}
                  className="flex items-center justify-between gap-3 rounded-xl border p-3.5"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <span className="rounded bg-teal-500/15 px-1.5 py-0.5 font-mono text-[10px] uppercase text-teal-700 dark:text-teal-400">
                        {item.doc.frontmatter.kind}
                      </span>
                      <span className="truncate">{item.doc.frontmatter.title}</span>
                    </div>
                    <div className="mt-1 font-mono text-[11px] opacity-65">
                      {item.doc.frontmatter.kind === "skill"
                        ? `${skillTargetDir.replace(/[/\\]+$/, "")}/${item.doc.frontmatter.id}/SKILL.md`
                        : rulesDestFile}
                    </div>
                  </div>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void handleExportItem(item)}
                    className="shrink-0 rounded-lg border px-3 py-1.5 text-xs font-medium transition hover:border-amber-500 hover:text-amber-700 disabled:opacity-50 dark:hover:text-amber-400"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    {busy ? "同步中..." : "单向同步"}
                  </button>
                </div>
              ))
            )}
          </div>
        )}

        {tab === "packs" && (
          <div className="space-y-4">
            <div className="flex gap-2">
              <input
                value={packInput}
                onChange={(e) => setPackInput(e.target.value)}
                placeholder="输入真实 GitHub 仓库（如 owner/prompt-pack），或留空一键安装内置精选包..."
                className="w-full rounded-xl border bg-transparent px-3.5 py-2 text-xs outline-none focus:border-amber-500"
                style={{ borderColor: "var(--ink-border)" }}
              />
              <button
                type="button"
                data-testid="install-pack-btn"
                disabled={busy}
                onClick={() => void handleInstallGithubPack(packInput)}
                className="shrink-0 rounded-xl bg-amber-500 px-4 py-2 text-xs font-semibold text-black hover:bg-amber-400 disabled:opacity-50"
              >
                {busy ? "安装中..." : "安装 Pack"}
              </button>
            </div>

            <div className="grid gap-2.5">
              {BUILTIN_CURATED_PACKS.map((p) => (
                <div
                  key={p.slug}
                  className="flex items-center justify-between gap-3 rounded-xl border p-3.5"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div className="min-w-0">
                    <div className="text-sm font-medium">{p.title}</div>
                    <div className="mt-0.5 text-[11px] opacity-70">{p.subtitle}</div>
                    <div className="mt-1 flex flex-wrap gap-1.5 font-mono text-[10.5px] opacity-65">
                      <span>{p.slug}</span>
                      <span>· {p.cards.length} 张卡片</span>
                    </div>
                  </div>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void handleInstallBuiltinPack(p)}
                    className="shrink-0 rounded-lg border px-3 py-1.5 text-xs font-medium transition hover:border-amber-500 hover:text-amber-700 disabled:opacity-50 dark:hover:text-amber-400"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    {busy ? "安装中..." : "一键安装"}
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        {tab === "import" && (
          <div className="space-y-3">
            <div className="flex flex-wrap gap-2 text-xs">
              {(["raycast", "cherry", "csv", "obsidian"] as const).map((fmt) => (
                <button
                  key={fmt}
                  type="button"
                  data-testid={`import-format-${fmt}`}
                  onClick={() => {
                    setImportFormat(fmt);
                    setImportPayload(IMPORT_SAMPLES[fmt]);
                    setStatus(null);
                  }}
                  className={`rounded-lg border px-3 py-1.5 uppercase transition ${
                    importFormat === fmt
                      ? "border-amber-500 bg-amber-500/15 font-semibold text-amber-700 dark:text-amber-400"
                      : "opacity-75 hover:opacity-100"
                  }`}
                  style={importFormat !== fmt ? { borderColor: "var(--ink-border)" } : undefined}
                >
                  {fmt}
                </button>
              ))}
            </div>
            {importFormat === "obsidian" ? (
              <div className="space-y-1.5">
                <div className="text-xs opacity-75">
                  输入本地 Obsidian Markdown 笔记目录路径，自动安全导入目录下的提示词笔记：
                </div>
                <input
                  value={importPayload}
                  onChange={(e) => setImportPayload(e.target.value)}
                  placeholder="~/Documents/ObsidianVault/Prompts"
                  className="w-full rounded-xl border bg-transparent px-3.5 py-2.5 font-mono text-xs outline-none focus:border-amber-500"
                  style={{ borderColor: "var(--ink-border)" }}
                />
              </div>
            ) : (
              <textarea
                rows={5}
                value={importPayload}
                onChange={(e) => setImportPayload(e.target.value)}
                className="w-full rounded-xl border bg-transparent p-3 font-mono text-xs outline-none focus:border-amber-500"
                style={{ borderColor: "var(--ink-border)" }}
              />
            )}
            <button
              type="button"
              data-testid="confirm-import-btn"
              disabled={busy}
              onClick={() => void handleImport()}
              className="rounded-xl bg-amber-500 px-4 py-2 text-xs font-semibold text-black hover:bg-amber-400 disabled:opacity-50"
            >
              {busy ? "正在导入..." : "一键导入到本地 Markdown 仓库"}
            </button>
          </div>
        )}
      </div>
    </ModalShell>
  );
}
