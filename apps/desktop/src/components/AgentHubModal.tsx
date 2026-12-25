import { useEffect, useState } from "react";
import { Check, Copy, Download, Package, Plug, ShieldCheck, Upload, X } from "lucide-react";
import { inkantApi } from "../lib/bridge";
import type { AssetSummary, McpClientTarget } from "../types";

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
  { id: "claude-desktop", label: "Claude Desktop", configPath: "%APPDATA%\\Claude\\claude_desktop_config.json" },
  { id: "cherry-studio", label: "Cherry Studio", configPath: "设置 → MCP 服务器" },
];

const CURATED_PACKS = [
  { repo: "inkant-packs/zh-writing-pro", title: "中文高密度写作与汇报包", count: 18, tags: ["写作", "职场"] },
  { repo: "inkant-packs/rust-systems-skills", title: "Rust 系统工程 & Agent SKILL.md 包", count: 12, tags: ["Rust", "Skill"] },
  { repo: "inkant-packs/cursor-agents-rules", title: "AGENTS.md / .cursorrules 精选规范", count: 10, tags: ["Rule", "IDE"] },
];

export function AgentHubModal({ open, onClose, assets, onAssetsMutated }: AgentHubModalProps) {
  const [tab, setTab] = useState<"mcp" | "sync" | "packs" | "import">("mcp");
  const [client, setClient] = useState<McpClientTarget>("cursor");
  const [mcpJson, setMcpJson] = useState("");
  const [packInput, setPackInput] = useState("");
  const [importFormat, setImportFormat] = useState<"raycast" | "cherry" | "csv">("raycast");
  const [importPayload, setImportPayload] = useState(
    `[{"name":"Raycast Quick Explain","text":"用大白话解释下面概念：{{topic}}","keyword":";ex"}]`,
  );
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!open) return;
    void inkantApi
      .generateMcpConfig(client)
      .then((cfg) => setMcpJson(JSON.stringify(cfg, null, 2)));
  }, [open, client]);

  if (!open) return null;

  const skillsAndRules = assets.filter(
    (a) => a.doc.frontmatter.kind === "skill" || a.doc.frontmatter.kind === "rule",
  );

  const copyConfig = async () => {
    try {
      await navigator.clipboard.writeText(mcpJson);
    } catch {
      // Headless fallback
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1600);
  };

  const handleInstallPack = async (repo: string) => {
    try {
      const n = await inkantApi.installGithubPack(repo);
      await onAssetsMutated();
      setStatusMsg(`已从 ${repo} 安装 ${n} 条精选资产并完成索引`);
    } catch (err) {
      setStatusMsg(`安装失败：${String(err)}`);
    }
  };

  const handleImport = async () => {
    try {
      const n = await inkantApi.importAssets(importFormat, importPayload);
      await onAssetsMutated();
      setStatusMsg(`成功导入 ${n} 条提示词并写入本地 Markdown 仓库`);
    } catch (err) {
      setStatusMsg(`导入解析失败：${String(err)}`);
    }
  };

  return (
    <div
      data-testid="agent-hub-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-6 backdrop-blur-sm"
    >
      <div
        className="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border shadow-2xl"
        style={{ backgroundColor: "var(--ink-surface)", borderColor: "var(--ink-border)" }}
      >
        <div
          className="flex items-center justify-between border-b px-5 py-3.5"
          style={{ borderColor: "var(--ink-border)" }}
        >
          <div className="flex items-center gap-2">
            <Plug className="h-4 w-4 text-amber-500" />
            <h2 className="text-sm font-semibold">连接我的 AI 助手 & 社区生态中心</h2>
          </div>
          <button type="button" onClick={onClose} className="rounded-lg p-1 opacity-70 hover:opacity-100">
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex gap-1 border-b px-4 py-2 text-xs" style={{ borderColor: "var(--ink-border)" }}>
          {[
            { id: "mcp", label: "MCP 一键接入", icon: Plug },
            { id: "sync", label: "Skills / Rules 同步", icon: Download },
            { id: "packs", label: "GitHub 社区 Pack", icon: Package },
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
                  setStatusMsg(null);
                }}
                className={`flex items-center gap-1.5 rounded-lg px-3 py-1.5 font-medium transition ${
                  tab === item.id ? "bg-amber-500/20 text-amber-500" : "opacity-70 hover:opacity-100"
                }`}
              >
                <Icon className="h-3.5 w-3.5" />
                {item.label}
              </button>
            );
          })}
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-5">
          {statusMsg && (
            <div className="mb-4 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2 text-xs text-emerald-500">
              {statusMsg}
            </div>
          )}

          {tab === "mcp" && (
            <div className="space-y-4">
              <div className="flex items-start gap-2.5 rounded-xl border border-emerald-500/25 bg-emerald-500/10 p-3 text-xs">
                <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-500" />
                <div>
                  <div className="font-semibold text-emerald-600 dark:text-emerald-400">
                    内置官方 Rust <code className="rounded bg-emerald-500/15 px-1 font-mono">rmcp</code> Server · 默认零端口暴露
                  </div>
                  <div className="mt-0.5 opacity-80">
                    优先通过 stdio 管道直连；可选 HTTP 模式严格绑定 <code>127.0.0.1</code> 并强制随机 256-bit Bearer Token 鉴权。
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
                        ? "border-amber-500 bg-amber-500/15 font-medium text-amber-500"
                        : "opacity-75 hover:opacity-100"
                    }`}
                    style={client !== c.id ? { borderColor: "var(--ink-border)" } : undefined}
                  >
                    {c.label}
                  </button>
                ))}
              </div>

              <div className="text-xs opacity-70">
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
            <div className="space-y-3">
              <div className="text-xs opacity-75">
                单向安全同步（绝不破坏你仓库里的手动改动）：把本地 <code>SKILL.md</code> 与规范导出到 Claude Code、Cursor、Antigravity 标准目录。
              </div>
              {skillsAndRules.map((item) => (
                <div
                  key={item.doc.frontmatter.id}
                  className="flex items-center justify-between rounded-xl border p-3.5"
                  style={{ borderColor: "var(--ink-border)" }}
                >
                  <div>
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <span className="rounded bg-teal-500/15 px-1.5 py-0.5 font-mono text-[10px] uppercase text-teal-500">
                        {item.doc.frontmatter.kind}
                      </span>
                      {item.doc.frontmatter.title}
                    </div>
                    <div className="mt-1 font-mono text-[11px] opacity-60">{item.doc.path}</div>
                  </div>
                  <button
                    type="button"
                    onClick={() =>
                      setStatusMsg(
                        `已生成单向同步命令：inkant export-${item.doc.frontmatter.kind === "skill" ? "skill" : "rules"} ${item.doc.frontmatter.id} --to ~/.claude/skills`,
                      )
                    }
                    className="rounded-lg border px-3 py-1.5 text-xs font-medium hover:border-amber-500 hover:text-amber-500"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    单向同步
                  </button>
                </div>
              ))}
            </div>
          )}

          {tab === "packs" && (
            <div className="space-y-4">
              <div className="flex gap-2">
                <input
                  value={packInput}
                  onChange={(e) => setPackInput(e.target.value)}
                  placeholder="粘贴任意 GitHub 仓库（如 owner/prompt-pack）1 秒订阅安装..."
                  className="w-full rounded-xl border bg-transparent px-3.5 py-2 text-xs outline-none focus:border-amber-500"
                  style={{ borderColor: "var(--ink-border)" }}
                />
                <button
                  type="button"
                  data-testid="install-pack-btn"
                  onClick={() => void handleInstallPack(packInput || CURATED_PACKS[0].repo)}
                  className="shrink-0 rounded-xl bg-amber-500 px-4 py-2 text-xs font-semibold text-black hover:bg-amber-400"
                >
                  安装 Pack
                </button>
              </div>

              <div className="grid gap-2.5">
                {CURATED_PACKS.map((p) => (
                  <div
                    key={p.repo}
                    className="flex items-center justify-between rounded-xl border p-3.5"
                    style={{ borderColor: "var(--ink-border)" }}
                  >
                    <div>
                      <div className="text-sm font-medium">{p.title}</div>
                      <div className="mt-0.5 font-mono text-[11px] opacity-65">
                        github.com/{p.repo} · {p.count} 张卡片
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => void handleInstallPack(p.repo)}
                      className="rounded-lg border px-3 py-1.5 text-xs font-medium hover:border-amber-500 hover:text-amber-500"
                      style={{ borderColor: "var(--ink-border)" }}
                    >
                      一键订阅
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {tab === "import" && (
            <div className="space-y-3">
              <div className="flex gap-2 text-xs">
                {(["raycast", "cherry", "csv"] as const).map((fmt) => (
                  <button
                    key={fmt}
                    type="button"
                    onClick={() => {
                      setImportFormat(fmt);
                      if (fmt === "csv") {
                        setImportPayload("title,alias,tags,body\n周报极速提炼,zb2,职场;写作,帮我把下面记录提炼成 3 点核心产出：{{notes}}");
                      } else if (fmt === "cherry") {
                        setImportPayload(`[{"name":"前端架构顾问","prompt":"你是资深 React 19 架构师，帮我审查：{{code}}","group":["前端"]}]`);
                      } else {
                        setImportPayload(`[{"name":"Raycast Quick Explain","text":"用大白话解释下面概念：{{topic}}","keyword":";ex"}]`);
                      }
                    }}
                    className={`rounded-lg border px-3 py-1.5 uppercase ${
                      importFormat === fmt
                        ? "border-amber-500 bg-amber-500/15 font-semibold text-amber-500"
                        : "opacity-75"
                    }`}
                    style={importFormat !== fmt ? { borderColor: "var(--ink-border)" } : undefined}
                  >
                    {fmt}
                  </button>
                ))}
              </div>
              <textarea
                rows={5}
                value={importPayload}
                onChange={(e) => setImportPayload(e.target.value)}
                className="w-full rounded-xl border bg-transparent p-3 font-mono text-xs outline-none focus:border-amber-500"
                style={{ borderColor: "var(--ink-border)" }}
              />
              <button
                type="button"
                data-testid="confirm-import-btn"
                onClick={() => void handleImport()}
                className="rounded-xl bg-amber-500 px-4 py-2 text-xs font-semibold text-black hover:bg-amber-400"
              >
                一键导入到本地 Markdown 仓库
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
