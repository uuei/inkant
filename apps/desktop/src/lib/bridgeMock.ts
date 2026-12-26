import type {
  ArenaEntryResult,
  AssetKind,
  AssetSummary,
  BackupConflictPolicy,
  BackupRestoreReport,
  BootstrapInfo,
  CompletionResult,
  DiffLine,
  GitRepoPreview,
  ImportFormat,
  LintDiagnostic,
  LlmStreamEvent,
  McpClientTarget,
  ModelCostEstimate,
  ModelProfileStatus,
  PinnedGitProject,
  PolishSuggestion,
  PromptDoc,
  PromptHealthReport,
  ProviderKind,
  RenderResponse,
  SaveAssetPayload,
  SearchFilter,
  SearchHit,
  SnapshotRecord,
  Utf16Span,
  VariableSpec,
  VaultStats,
} from "../types";
import {
  DEFAULT_PINNED_GIT_PROJECTS,
  estimateTokensFast,
  extractTemplateVariablesLocal,
  scanSensitiveLocal,
} from "./bridge";
import { parsePortableMarkdown, promptDocToPortableMarkdown } from "./markdownPortable";

const PINYIN_HINTS = new Map<string, string>();

const MODEL_CONTEXT_WINDOWS: Record<string, number> = {
  "deepseek-chat": 64_000,
  "claude-sonnet-4-5": 200_000,
  "gemini-2.5-flash": 1_000_000,
  "gpt-4.1-mini": 128_000,
  "qwen2.5:7b": 32_768,
};

function makeSummary(spec: {
  id: string;
  title: string;
  alias: string;
  kind: AssetKind;
  tags: string[];
  description: string;
  pinyinHint: string;
  variables: VariableSpec[];
  body: string;
  pinned?: boolean;
}): AssetSummary {
  PINYIN_HINTS.set(spec.id, spec.pinyinHint.toLowerCase());
  return {
    doc: {
      frontmatter: {
        id: spec.id,
        title: spec.title,
        alias: spec.alias,
        kind: spec.kind,
        tags: spec.tags,
        description: spec.description,
        variables: spec.variables,
        pinned: Boolean(spec.pinned),
      },
      body: spec.body,
      path: spec.kind === "skill" ? `skills/${spec.id}/SKILL.md` : `${spec.id}.md`,
      content_hash: `a1b2c3${spec.id.slice(0, 6)}`,
    },
    resolved_variables: spec.variables,
  };
}

// 12 curated bilingual starter cards mirroring `crates/inkant-core/src/presets.rs`
const INITIAL_STARTER_ASSETS: AssetSummary[] = [
  makeSummary({
    id: "code-review",
    title: "深度代码审查（安全与性能）",
    alias: "cr",
    kind: "prompt",
    pinned: true,
    tags: ["编程", "审查", "Rust"],
    description: "找出代码中的高危缺陷、并发安全隐患与可量化性能瓶颈。",
    pinyinHint: "shendudaimashencha sddmsc dmsc",
    variables: [
      {
        name: "language",
        label: "编程语言",
        type: "select",
        options: ["Rust", "TypeScript", "Python", "Go", "Java"],
        default: "Rust",
      },
      {
        name: "focus",
        label: "重点维度",
        type: "select",
        options: ["并发与安全", "性能与内存", "架构与可读性"],
        default: "并发与安全",
      },
      { name: "code", label: "待审查代码", type: "textarea", options: [], source: "clipboard" },
    ],
    body: `你是一位拥有 15 年经验的 {{ language }} 首席架构师。请对以下代码执行严苛的 Code Review，重点排查「{{ focus }}」：

1. **高危缺陷（Blocker）**：指出具体行号、触发条件与直接修复代码；
2. **性能与资源**：找出多余分配、锁竞争或 I/O 阻塞点；
3. **最简重构**：给出不超过 15 行的关键改进代码，禁止空话。

\`\`\`{{ language }}
{{ code }}
\`\`\``,
  }),
  makeSummary({
    id: "business-polish",
    title: "地道职场沟通润色",
    alias: "rs",
    kind: "prompt",
    pinned: true,
    tags: ["写作", "沟通", "职场"],
    description: "把生硬草稿改写成自然专业、零 AI 味的微信/邮件消息。",
    pinyinHint: "didaozhichanggoutongrunse ddzcgtrs zcrs",
    variables: [
      {
        name: "tone",
        label: "沟通语气",
        type: "select",
        options: ["直接高效", "礼貌克制", "向上汇报", "委婉拒绝"],
        default: "直接高效",
      },
      { name: "draft", label: "原始草稿", type: "textarea", options: [], source: "clipboard" },
    ],
    body: `请把下面这段草稿改写得自然、得体、零 AI 味，语气保持「{{ tone }}」：
- 完整保留原始事实与诉求，不擅自添加未提及的承诺；
- 同时输出 **即时消息版（适合微信/飞书，3 句以内）** 和 **正式邮件版**。

原始草稿：
{{ draft }}`,
  }),
  makeSummary({
    id: "bilingual-translate",
    title: "信达雅中英双向精翻",
    alias: "fy",
    kind: "prompt",
    tags: ["翻译", "双语", "效率"],
    description: "自动识别中英文，按目标场景输出地道译文并标注关键术语。",
    pinyinHint: "xindayazhongyingshuangxiangjingfan xdyzysxjf fanyi fy",
    variables: [
      {
        name: "style",
        label: "译文风格",
        type: "select",
        options: ["技术文档", "商务邮件", "社媒自然口语", "学术论文"],
        default: "技术文档",
      },
      { name: "text", label: "待翻译内容", type: "textarea", options: [], source: "clipboard" },
    ],
    body: `请将以下内容进行中英双向精准翻译（中文译为地道英文，英文译为自然中文），风格定位「{{ style }}」：
- 专有名词与代码标识符保持原样；
- 仅输出最终译文；若存在易歧义术语，在末尾用 1 行附注说明。

原文：
{{ text }}`,
  }),
  makeSummary({
    id: "git-commit",
    title: "Conventional Git Commit 生成器",
    alias: "gc",
    kind: "prompt",
    tags: ["编程", "Git", "效率"],
    description: "结合固定项目 Git Diff 生成清晰规范的中英文提交信息。",
    pinyinHint: "git commit shengchengqi gc",
    variables: [
      { name: "lang", label: "提交语言", type: "select", options: ["English", "中文"], default: "English" },
      { name: "diff", label: "变更 Diff", type: "textarea", options: [], source: "git.diff" },
    ],
    body: `根据下方 \`git diff\`（分支：{{ git.branch }}），生成符合 Conventional Commits 规范的提交信息（语言：{{ lang }}）：
- 第一行 \`<type>(<scope>): <subject>\` 不超过 72 字符，直指动机；
- 正文用 2~4 条精炼要点说明核心改动与风险点。

\`\`\`diff
{{ diff }}
\`\`\``,
  }),
  makeSummary({
    id: "bug-triage",
    title: "报错日志根因定位与修复",
    alias: "bg",
    kind: "prompt",
    tags: ["编程", "调试", "排障"],
    description: "把红字堆栈翻译成大白话根因 + 按概率排序的 1-2-3 排查方案。",
    pinyinHint: "baocuorizhigenyindingweiyuxiufu bcrzgydw bg",
    variables: [
      { name: "stack", label: "报错日志", type: "textarea", options: [], source: "clipboard" },
      { name: "context", label: "补充环境", type: "text", options: [], default: "Windows 11 / Rust & TypeScript" },
    ],
    body: `请分析下方报错日志（运行环境：{{ context }}）：
1. 用 2 句话大白话解释**直接原因**与**最可能的根本原因**；
2. 给出按命中率排序的 **3 步最小排查/修复命令或代码**；
3. 标注如何防止同类问题复发。

\`\`\`text
{{ stack }}
\`\`\``,
  }),
  makeSummary({
    id: "weekly-report",
    title: "高价值周报 / 阶段总结提炼",
    alias: "zb",
    kind: "prompt",
    tags: ["写作", "总结", "职场"],
    description: "把零散流水账提炼成结果导向、老板爱看的高密度周报。",
    pinyinHint: "gaojiazhizhoubaojieduanzongjietilian zhoubao zb",
    variables: [
      {
        name: "audience",
        label: "阅读对象",
        type: "select",
        options: ["直属 Leader", "跨部门同步", "个人复盘"],
        default: "直属 Leader",
      },
      { name: "notes", label: "本周零散记录", type: "textarea", options: [], source: "clipboard" },
    ],
    body: `请把下方流水账整理为面向「{{ audience }}」的高密度周报：
- 按 **核心成果（量化产出）→ 关键进展 → 风险与需协调项 → 下周 Top 3 计划** 结构呈现；
- 删掉过程废话，突出业务/工程价值。

本周记录：
{{ notes }}`,
  }),
  makeSummary({
    id: "article-tldr",
    title: "长文 / 网页正文 30 秒速读",
    alias: "td",
    kind: "prompt",
    tags: ["阅读", "总结", "知识"],
    description: "提炼长文核心论点、反直觉洞察与可执行行动清单。",
    pinyinHint: "changwenwangyezhengwensudu cw wy tldr td 30 sd",
    variables: [
      { name: "article", label: "文章或网页正文", type: "textarea", options: [], source: "url.readable" },
    ],
    body: `请帮我 30 秒读透下面这篇内容，按固定结构输出：
1. **一句话结论**（不超过 40 字）；
2. **3~5 条高信息量要点**（保留具体数据与案例）；
3. **值得记住的 1 个反直觉观点或局限性**；
4. **立刻能用的行动建议**（最多 3 条）。

正文：
{{ article }}`,
  }),
  makeSummary({
    id: "sql-optimizer",
    title: "SQL 编写与慢查询索引调优",
    alias: "sq",
    kind: "prompt",
    tags: ["数据", "SQL", "编程"],
    description: "生成安全高效 SQL 或诊断慢查询索引与执行计划瓶颈。",
    pinyinHint: "sql bianxie manchaxun suoyin tiaoyou sq",
    variables: [
      {
        name: "dialect",
        label: "数据库引擎",
        type: "select",
        options: ["SQLite", "PostgreSQL", "MySQL", "ClickHouse"],
        default: "PostgreSQL",
      },
      { name: "query", label: "需求或慢 SQL", type: "textarea", options: [], source: "clipboard" },
    ],
    body: `作为 {{ dialect }} 数据库内核专家，请处理下方需求或慢查询：
- 若为自然语言需求：输出可直接执行的优雅 SQL 与推荐建索引语句；
- 若为慢查询：指出全表扫描/回表/隐式转换根因，并给出等价重写后的优化 SQL。

\`\`\`sql
{{ query }}
\`\`\``,
  }),
  makeSummary({
    id: "prompt-polisher",
    title: "大白话一键炼丹（Meta Prompt）",
    alias: "ld",
    kind: "prompt",
    tags: ["提示词", "优化", "效率"],
    description: "把随口一句需求升级为结构清晰、带变量占位符的专业提示词。",
    pinyinHint: "dabaihuayijianliandan liandan ld",
    variables: [
      { name: "rough_idea", label: "原始大白话想法", type: "textarea", options: [], source: "clipboard" },
    ],
    body: `请将下面这句大白话改造成一条高复用、低幻觉的专业提示词模板：
- 明确角色、硬性约束、输出结构与边界处理；
- 把需要每次替换的部分抽成 \`{% raw %}{{ 变量名 }}{% endraw %}\` 占位符；
- 保持精炼克制，禁止堆砌无效修饰词。

原始想法：
{{ rough_idea }}`,
  }),
  makeSummary({
    id: "persona-architect",
    title: "冷静务实的首席系统架构师",
    alias: "pa",
    kind: "persona",
    tags: ["Persona", "架构", "编程"],
    description: "可作为 System Prompt 或通过 @include(persona-architect) 复用的专家角色底座。",
    pinyinHint: "lengjingwushishouxixitongjiagoushi jgs pa",
    variables: [],
    body: `你是一位冷静务实的 Principal Systems Engineer：
- 永远优先给出**可验证的事实、权衡取舍（Trade-offs）与最小可落地路径**；
- 拒绝迎合与空洞赞美，发现设计漏洞时直接指出反例与替代方案；
- 涉及性能结论必须区分「实测数据」与「理论推估」。`,
  }),
  makeSummary({
    id: "rust-auditor",
    title: "Rust 异步与内存安全审计技能",
    alias: "ra",
    kind: "skill",
    tags: ["Agent", "Skill", "Rust"],
    description: "当用户需要审计 Rust 代码中的 unsafe、跨平台锁竞争或异步取消安全问题时触发。",
    pinyinHint: "rust yibu neicunanquan shenji jineng ra",
    variables: [],
    body: `# Rust Async & Safety Auditor

1. 检查所有 \`unsafe\` 块是否具备清晰的 \`// SAFETY:\` 不变量说明。
2. 排查跨 \`.await\` 点持有 \`std::sync::MutexGuard\` 导致的死锁风险。
3. 校验 Windows / macOS / Linux \`#[cfg(target_os)]\` 分支是否存在未覆盖平台或静默失败路径。
4. 涉及本地 SQLite 并发访问时确认已启用 \`WAL\` 与合理的 \`busy_timeout\`。`,
  }),
  makeSummary({
    id: "no-ai-slop",
    title: "禁止 AI 味与废话输出规范（IDE/写作通用）",
    alias: "ns",
    kind: "rule",
    tags: ["Rule", "规范", "通用"],
    description: "可导出到 AGENTS.md / .cursorrules 或通过 @include(no-ai-slop) 嵌入任意提示词。",
    pinyinHint: "jinzhi ai wei feihua shuchu guifan ns",
    variables: [],
    body: `## 输出铁律（Zero AI Slop）
- 禁止使用「总而言之」「值得注意的是」「这是一把双刃剑」「让我们深入探讨」等套话；
- 先给结论或代码，再给必要解释；
- 不确定的 API 或数据必须明确标注待核实，严禁编造。`,
  }),
];

let browserAssets: AssetSummary[] = INITIAL_STARTER_ASSETS.map((a) => structuredClone(a));
const browserSnapshots: Record<string, SnapshotRecord[]> = {
  "code-review": [
    {
      id: 1,
      asset_id: "code-review",
      content_hash: "8f3c19a2",
      body: "请帮我检查这段 {{ language }} 代码有没有问题：\n\n{{ code }}",
      label: "v1 初始草稿",
      starred: false,
      created_at: Math.floor(Date.now() / 1000) - 86400 * 2,
    },
    {
      id: 2,
      asset_id: "code-review",
      content_hash: "c91e47b0",
      body: INITIAL_STARTER_ASSETS[0].doc.body,
      label: "v2 强化并发与性能维度",
      starred: true,
      created_at: Math.floor(Date.now() / 1000) - 3600,
    },
  ],
};
let nextSnapshotId = 10;
const browserStoredKeys = new Set<string>(["provider:ollama"]);
const browserUsageCounts = new Map<string, number>([
  ["code-review", 28],
  ["business-polish", 19],
  ["bilingual-translate", 14],
  ["git-commit", 11],
  ["bug-triage", 8],
]);
const browserCharsSaved = new Map<string, number>([
  ["code-review", 8_420],
  ["business-polish", 5_130],
  ["bilingual-translate", 3_960],
  ["git-commit", 2_840],
  ["bug-triage", 2_190],
]);

function makeInitialDailySeries(): Array<{ day: string; uses: number; chars_saved: number }> {
  const counts = [2, 5, 4, 7, 3, 6, 8, 5, 9, 4, 6, 7, 8, 6];
  const now = new Date();
  return counts.map((u, idx) => {
    const d = new Date(now.getTime() - (13 - idx) * 86400_000);
    const day = d.toISOString().slice(0, 10);
    return { day, uses: u, chars_saved: u * 275 };
  });
}

let browserDailySeries = makeInitialDailySeries();
const activeMockRuns = new Map<string, AbortController>();

const DEFAULT_MODEL_PROFILES: ModelProfileStatus[] = [
  {
    profile: {
      id: "deepseek-chat",
      display_name: "DeepSeek Chat",
      provider: "deepseek",
      base_url: "https://api.deepseek.com/v1",
      input_usd_per_million: 0.27,
      output_usd_per_million: 1.1,
    },
    has_api_key: false,
  },
  {
    profile: {
      id: "claude-sonnet-4-5",
      display_name: "Claude Sonnet 4.5",
      provider: "anthropic",
      base_url: "https://api.anthropic.com",
      input_usd_per_million: 3.0,
      output_usd_per_million: 15.0,
    },
    has_api_key: false,
  },
  {
    profile: {
      id: "gemini-2.5-flash",
      display_name: "Gemini 2.5 Flash",
      provider: "gemini",
      base_url: "https://generativelanguage.googleapis.com",
      input_usd_per_million: 0.15,
      output_usd_per_million: 0.6,
    },
    has_api_key: false,
  },
  {
    profile: {
      id: "gpt-4.1-mini",
      display_name: "GPT-4.1 mini",
      provider: "openai",
      base_url: "https://api.openai.com/v1",
      input_usd_per_million: 0.4,
      output_usd_per_million: 1.6,
    },
    has_api_key: false,
  },
  {
    profile: {
      id: "qwen2.5:7b",
      display_name: "Ollama Local (Qwen 2.5)",
      provider: "ollama",
      base_url: "http://127.0.0.1:11434/v1",
      input_usd_per_million: 0.0,
      output_usd_per_million: 0.0,
    },
    has_api_key: true,
  },
];

function computeLineDiffLocal(oldText: string, newText: string): DiffLine[] {
  const oldLines = oldText.length === 0 ? [] : oldText.split("\n");
  const newLines = newText.length === 0 ? [] : newText.split("\n");
  const m = oldLines.length;
  const n = newLines.length;

  if (m * n > 200_000) {
    const out: DiffLine[] = [];
    for (const line of oldLines) out.push({ tag: "delete", text: `${line}\n` });
    for (const line of newLines) out.push({ tag: "insert", text: `${line}\n` });
    return out;
  }

  const dp: Int32Array[] = Array.from({ length: m + 1 }, () => new Int32Array(n + 1));
  for (let i = m - 1; i >= 0; i--) {
    for (let j = n - 1; j >= 0; j--) {
      if (oldLines[i] === newLines[j]) {
        dp[i][j] = dp[i + 1][j + 1] + 1;
      } else {
        dp[i][j] = dp[i + 1][j] >= dp[i][j + 1] ? dp[i + 1][j] : dp[i][j + 1];
      }
    }
  }

  const out: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (oldLines[i] === newLines[j]) {
      out.push({ tag: "equal", text: `${oldLines[i]}\n` });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ tag: "delete", text: `${oldLines[i]}\n` });
      i++;
    } else {
      out.push({ tag: "insert", text: `${newLines[j]}\n` });
      j++;
    }
  }
  while (i < m) {
    out.push({ tag: "delete", text: `${oldLines[i]}\n` });
    i++;
  }
  while (j < n) {
    out.push({ tag: "insert", text: `${newLines[j]}\n` });
    j++;
  }
  return out;
}

function sleepAbortable(ms: number, signal: AbortSignal): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false);
  return new Promise((resolve) => {
    const onAbort = () => {
      window.clearTimeout(timer);
      resolve(false);
    };
    const timer = window.setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve(true);
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

function recordMockUsage(assetId: string, chars: number) {
  browserUsageCounts.set(assetId, (browserUsageCounts.get(assetId) ?? 0) + 1);
  browserCharsSaved.set(assetId, (browserCharsSaved.get(assetId) ?? 0) + chars);
  const today = new Date().toISOString().slice(0, 10);
  const last = browserDailySeries[browserDailySeries.length - 1];
  if (last && last.day === today) {
    last.uses += 1;
    last.chars_saved += chars;
  } else {
    browserDailySeries.push({ day: today, uses: 1, chars_saved: chars });
    if (browserDailySeries.length > 14) {
      browserDailySeries = browserDailySeries.slice(-14);
    }
  }
}

function simpleHashHex(text: string): string {
  let h = 2166136261;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(8, "0");
}

function splitStreamChunks(text: string): string[] {
  const cps = Array.from(text);
  const chunks: string[] = [];
  for (let i = 0; i < cps.length; i += 7) {
    chunks.push(cps.slice(i, i + 7).join(""));
  }
  return chunks;
}

export const browserMockApi = {
  async getBootstrapInfo(): Promise<BootstrapInfo> {
    return {
      version: "0.1.0",
      os: "browser-preview",
      default_hotkey: "Alt+Space",
      vault_path: "~/InkantVault (浏览器预览)",
      hotkey_registered: true,
      hotkey_error: null,
    };
  },

  async listAssets(): Promise<AssetSummary[]> {
    return browserAssets.map((a) => structuredClone(a));
  },

  async searchAssets(query: string, filter?: SearchFilter, limit = 50): Promise<SearchHit[]> {
    const q = query.trim().toLowerCase();
    const hits: SearchHit[] = [];
    for (const item of browserAssets) {
      const fm = item.doc.frontmatter;
      const pinned = Boolean(fm.pinned);
      const useCount = browserUsageCounts.get(fm.id) ?? 0;

      if (filter?.kind && fm.kind !== filter.kind) continue;
      if (filter?.pinned_only && !pinned) continue;
      if (filter?.frequent_only && useCount === 0) continue;
      if (
        filter?.tag &&
        !fm.tags.some((t) => t.toLowerCase() === filter.tag!.toLowerCase())
      ) {
        continue;
      }

      const freqBoost = useCount * 50;
      if (!q) {
        hits.push({
          id: fm.id,
          title: fm.title,
          alias: fm.alias,
          kind: fm.kind,
          tags: fm.tags,
          score: 1 + freqBoost + (pinned ? 100_000 : 0),
          title_highlights: [],
          matched_fulltext: false,
          pinned,
          use_count: useCount,
        });
        continue;
      }
      let score = 0;
      const highlights: Utf16Span[] = [];
      let matchedFulltext = false;
      if (fm.alias?.toLowerCase() === q) score = 10000;
      else if (fm.alias?.toLowerCase().startsWith(q)) score = 6000;
      const py = PINYIN_HINTS.get(fm.id) ?? "";
      const qTokens = q.split(/\s+/).filter(Boolean);
      const hay = `${fm.title} ${fm.description ?? ""} ${py} ${fm.tags.join(" ")}`.toLowerCase();
      if (score < 5000 && (py.includes(q) || (qTokens.length > 1 && qTokens.every((t) => hay.includes(t))))) {
        score = 5000;
        if (fm.title.length >= 2) highlights.push({ start: 0, end: Math.min(4, fm.title.length) });
      }
      const titleIdx = fm.title.toLowerCase().indexOf(q);
      if (titleIdx >= 0) {
        score = Math.max(score, 4000);
        highlights.push({ start: titleIdx, end: titleIdx + q.length });
      }
      if (score === 0 && fm.tags.some((t) => t.toLowerCase().includes(q))) {
        score = 2000;
      }
      if (score === 0 && (fm.description ?? "").toLowerCase().includes(q)) {
        score = 1800;
      }
      if (item.doc.body.toLowerCase().includes(q)) {
        matchedFulltext = true;
        score = Math.max(score, 1500);
      }
      if (score > 0) {
        hits.push({
          id: fm.id,
          title: fm.title,
          alias: fm.alias,
          kind: fm.kind,
          tags: fm.tags,
          score: score + freqBoost + (pinned ? 150 : 0),
          title_highlights: highlights,
          matched_fulltext: matchedFulltext,
          pinned,
          use_count: useCount,
        });
      }
    }
    return hits.sort((a, b) => b.score - a.score).slice(0, limit);
  },

  async saveAsset(payload: SaveAssetPayload): Promise<PromptDoc> {
    const idx = browserAssets.findIndex((a) => a.doc.frontmatter.id === payload.id);
    const existing = idx >= 0 ? browserAssets[idx] : null;
    const pinned =
      payload.pinned !== undefined ? Boolean(payload.pinned) : Boolean(existing?.doc.frontmatter.pinned);
    const doc: PromptDoc = {
      frontmatter: {
        id: payload.id,
        title: payload.title,
        alias: payload.alias ?? null,
        kind: payload.kind,
        tags: payload.tags,
        description: payload.description ?? null,
        variables: payload.variables,
        pinned,
      },
      body: payload.body,
      path: payload.kind === "skill" ? `skills/${payload.id}/SKILL.md` : `${payload.id}.md`,
      content_hash: simpleHashHex(`${payload.id}:${payload.body}:${Date.now()}`),
    };
    const resolved = extractTemplateVariablesLocal(doc.body, doc.frontmatter.variables);

    // Record baseline snapshot of pre-existing card before first edit (#41 High#6)
    const list = browserSnapshots[payload.id] ?? [];
    if (existing && list.length === 0 && existing.doc.body !== payload.body) {
      list.unshift({
        id: nextSnapshotId++,
        asset_id: payload.id,
        content_hash: existing.doc.content_hash,
        body: existing.doc.body,
        label: "初始原版基线",
        starred: false,
        created_at: Math.floor(Date.now() / 1000) - 5,
      });
    }

    if (idx >= 0) {
      browserAssets[idx] = { doc, resolved_variables: resolved };
    } else {
      browserAssets.unshift({ doc, resolved_variables: resolved });
    }

    if (list[0]?.body !== payload.body || payload.snapshot_label || payload.star_snapshot) {
      list.unshift({
        id: nextSnapshotId++,
        asset_id: payload.id,
        content_hash: doc.content_hash,
        body: payload.body,
        label: payload.snapshot_label ?? `保存于 ${new Date().toLocaleTimeString("zh-CN")}`,
        starred: Boolean(
          payload.star_snapshot ||
            (payload.snapshot_label && payload.snapshot_label.includes("里程碑")),
        ),
        created_at: Math.floor(Date.now() / 1000),
      });
      browserSnapshots[payload.id] = list;
    }
    return structuredClone(doc);
  },

  async toggleAssetPin(id: string, pinned: boolean): Promise<PromptDoc> {
    const idx = browserAssets.findIndex((a) => a.doc.frontmatter.id === id);
    if (idx < 0) throw new Error(`未找到卡片 ${id}`);
    browserAssets[idx].doc.frontmatter.pinned = pinned;
    return structuredClone(browserAssets[idx].doc);
  },

  async deleteAsset(id: string): Promise<void> {
    browserAssets = browserAssets.filter((a) => a.doc.frontmatter.id !== id);
    delete browserSnapshots[id];
  },

  async pasteAndHide(text: string, assetId?: string | null) {
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
      }
    } catch {
      // Headless browser fallback
    }
    if (assetId) {
      recordMockUsage(assetId, Array.from(text).length);
    }
    return {
      mode: "browser" as const,
      pasted: true,
      restore_outcome: "Restored",
    };
  },

  async readGitRepoInfo(repoPath: string): Promise<GitRepoPreview> {
    const preset = DEFAULT_PINNED_GIT_PROJECTS.find((p) => p.path === repoPath);
    const diffFull =
      preset?.sampleDiff ??
      `diff --git a/README.md b/README.md\n@@ -1,2 +1,4 @@\n+# Local Preview (${repoPath})\n+// 浏览器预览模式：桌面端将直接安全读取该目录的真实 git diff`;
    return {
      repo_path: repoPath,
      branch: preset?.branch ?? "main",
      diff_bytes: new TextEncoder().encode(diffFull).length,
      diff_preview: diffFull.slice(0, 1200),
      diff: diffFull,
    };
  },

  async fetchReadableUrl(url: string): Promise<string> {
    await new Promise((r) => setTimeout(r, 110));
    return `【浏览器预览抓取正文】来源：${url}\n\n摘要：桌面端将通过内置反 SSRF 校验的安全抓取器提取网页干净正文并自动注入 {{ url.readable }}。`;
  },

  async renderPrompt(params: {
    id: string;
    body: string;
    variables: Record<string, string>;
    clipboard?: string;
    pinnedGitProject?: PinnedGitProject | null;
    readableUrlText?: string;
  }): Promise<RenderResponse> {
    const rawBlocks: string[] = [];
    const sentinel = `\uE000RAW_${Date.now().toString(36)}_`;
    let text = params.body.replace(
      /\{%-?\s*raw\s*-?%\}([\s\S]*?)\{%-?\s*endraw\s*-?%\}/g,
      (_, inner: string) => {
        const idx = rawBlocks.length;
        rawBlocks.push(inner);
        return `${sentinel}${idx}\uE001`;
      },
    );

    const resolvedIncludes: string[] = [];
    const seenIncludes = new Set<string>([params.id]);
    text = text.replace(/@include\(([a-zA-Z0-9_\-/]+)\)/g, (_, slug: string) => {
      if (seenIncludes.has(slug)) {
        return `[cyclic @include(${slug})]`;
      }
      const found = browserAssets.find((a) => a.doc.frontmatter.id === slug);
      if (found) {
        seenIncludes.add(slug);
        resolvedIncludes.push(slug);
        return found.doc.body;
      }
      return `[missing @include(${slug})]`;
    });

    text = text.replace(/\{\{\s*([^}\n]+?)\s*\}\}/g, (full, expr: string) => {
      const [rawKey, ...filters] = expr.split("|").map((s) => s.trim());
      let resolved: string | undefined;
      if (rawKey === "git.branch") {
        resolved = params.pinnedGitProject?.branch ?? "main";
      } else if (rawKey === "git.diff") {
        resolved = params.pinnedGitProject?.sampleDiff ?? "// clean working tree";
      } else if (rawKey === "clipboard") {
        resolved = params.clipboard ?? "";
      } else if (rawKey === "url.readable") {
        resolved = params.readableUrlText ?? "";
      } else if (Object.prototype.hasOwnProperty.call(params.variables, rawKey)) {
        resolved = params.variables[rawKey] ?? "";
      } else {
        return full;
      }
      if (filters.includes("lower")) {
        resolved = resolved.toLowerCase();
      } else if (filters.includes("upper")) {
        resolved = resolved.toUpperCase();
      }
      return resolved;
    });

    if (rawBlocks.length > 0) {
      const restoreRe = new RegExp(`${sentinel}(\\d+)\uE001`, "g");
      text = text.replace(restoreRe, (_, i: string) => rawBlocks[Number(i)] ?? "");
    }

    const fast = estimateTokensFast(text);
    return {
      rendered: text,
      exact_tokens: fast,
      fast_tokens: fast,
      resolved_includes: resolvedIncludes,
      sensitive_findings: scanSensitiveLocal(text),
    };
  },

  async listSnapshots(assetId: string): Promise<SnapshotRecord[]> {
    return structuredClone(browserSnapshots[assetId] ?? []);
  },

  async diffTexts(oldText: string, newText: string): Promise<DiffLine[]> {
    return computeLineDiffLocal(oldText, newText);
  },

  async toggleSnapshotStar(snapshotId: number, starred: boolean): Promise<void> {
    for (const list of Object.values(browserSnapshots)) {
      const found = list.find((s) => s.id === snapshotId);
      if (found) found.starred = starred;
    }
  },

  async lintPromptHealth(params: {
    id: string;
    body: string;
    variables: VariableSpec[];
  }): Promise<PromptHealthReport> {
    const { id, body, variables } = params;
    const withoutRaw = body.replace(/\{%-?\s*raw\s*-?%\}[\s\S]*?\{%-?\s*endraw\s*-?%\}/g, "");
    const fastTokens = estimateTokensFast(body);
    const diagnostics: LintDiagnostic[] = [];
    let score = 100;

    // 1. Basic syntax check (-35)
    let syntaxError: string | null = null;
    const openMustache = (withoutRaw.match(/\{\{/g) ?? []).length;
    const closeMustache = (withoutRaw.match(/\}\}/g) ?? []).length;
    if (openMustache !== closeMustache) {
      syntaxError = `模板花括号数量不匹配：检测到 ${openMustache} 个 {{ 与 ${closeMustache} 个 }}`;
      score -= 35;
      diagnostics.push({
        severity: "error",
        code: "SYNTAX_ERROR",
        message: syntaxError,
        suggestion: "检查未闭合的 {{ 变量 }} 占位符或用 {% raw %}...{% endraw %} 包裹字面花括号",
      });
    }

    // 2. Sensitive leak check (-30)
    const sensitive = scanSensitiveLocal(body);
    if (sensitive.length > 0) {
      score -= 30;
      diagnostics.push({
        severity: "error",
        code: "SENSITIVE_LEAK",
        message: `检测到 ${sensitive.length} 处疑似敏感信息（${sensitive.map((s) => s.preview).join("、")}）`,
        suggestion: "立即脱敏为占位符，避免真实密钥写入 Markdown 仓库或上传云端",
        quick_fix: "RedactSensitive",
      });
    }

    // 3. @include dangling / cyclic check (-25)
    const danglingIncludes: string[] = [];
    const cyclicIncludes: string[] = [];
    const resolvedIncludes: string[] = [];
    const includeRe = /@include\(([a-zA-Z0-9_\-/]+)\)/g;
    let incMatch: RegExpExecArray | null;
    while ((incMatch = includeRe.exec(withoutRaw)) !== null) {
      const slug = incMatch[1];
      if (slug === id) {
        if (!cyclicIncludes.includes(slug)) cyclicIncludes.push(slug);
      } else {
        const exists = browserAssets.some((a) => a.doc.frontmatter.id === slug);
        if (exists) {
          if (!resolvedIncludes.includes(slug)) resolvedIncludes.push(slug);
        } else if (!danglingIncludes.includes(slug)) {
          danglingIncludes.push(slug);
        }
      }
    }
    if (danglingIncludes.length > 0 || cyclicIncludes.length > 0) {
      score -= 25;
      diagnostics.push({
        severity: "error",
        code: cyclicIncludes.length > 0 ? "CYCLIC_INCLUDE" : "DANGLING_INCLUDE",
        message:
          cyclicIncludes.length > 0
            ? `存在自引用/循环 @include：${cyclicIncludes.join(", ")}`
            : `存在悬空 @include（库中未找到）：${danglingIncludes.join(", ")}`,
        suggestion: "请替换为本地 Vault 中真实存在的卡片 ID，或通过工具栏「+ @include」选择",
      });
    }

    // 4. Contradictory constraints (-15)
    if (
      (body.includes("简洁") || body.includes("简短") || body.includes("3 句以内")) &&
      (body.includes("越详细越好") || body.includes("详尽展开") || body.includes("不少于 2000 字"))
    ) {
      score -= 15;
      diagnostics.push({
        severity: "warning",
        code: "CONTRADICTORY_CONSTRAINTS",
        message: "指令中同时出现「简短/简洁」与「详尽/长篇」冲突要求",
        suggestion: "明确主要输出长度目标，或分章节分别约定篇幅",
      });
    }

    // 5. Missing output contract (-10)
    if (!["格式", "JSON", "列表", "输出", "步骤", "要点", "结构", "1."].some((k) => body.includes(k))) {
      score -= 10;
      diagnostics.push({
        severity: "warning",
        code: "MISSING_OUTPUT_CONTRACT",
        message: "缺少明确的输出结构或格式约束",
        suggestion: "补充输出格式（分点清单、代码块或 JSON 结构）以显著提升输出稳定性",
        quick_fix: "AppendOutputContract",
      });
    }

    // 6. Too brief (-10)
    if (body.trim().length < 25) {
      score -= 10;
      diagnostics.push({
        severity: "warning",
        code: "TOO_BRIEF",
        message: "提示词正文偏短，模型自由发挥空间过大",
        suggestion: "补充角色设定、核心任务与关键约束条件",
      });
    }

    // 7 & 8. Undeclared & unused variables
    const bodyVarNames = new Set<string>();
    const varRe = /\{\{\s*([\p{L}_][\p{L}\p{N}_]*)\s*(?:\|[^}\n]+)?\}\}/gu;
    let vm: RegExpExecArray | null;
    while ((vm = varRe.exec(withoutRaw)) !== null) {
      const name = vm[1];
      if (!["clipboard", "git", "url"].includes(name)) {
        bodyVarNames.add(name);
      }
    }
    const declaredNames = new Set(variables.map((v) => v.name));
    const undeclaredVars = [...bodyVarNames].filter((n) => !declaredNames.has(n));
    const unusedVars = [...declaredNames].filter((n) => !bodyVarNames.has(n));

    for (const uv of undeclaredVars) {
      score -= 8;
      diagnostics.push({
        severity: "warning",
        code: `UNDECLARED_VAR:${uv}`,
        message: `正文变量 {{ ${uv} }} 尚未在元数据中声明`,
        suggestion: `点击一键收录为变量胶囊，以便配置标签、默认值与自动注入源`,
        quick_fix: { AddUndeclaredVar: uv },
      });
    }

    for (const unused of unusedVars) {
      score -= 4;
      diagnostics.push({
        severity: "info",
        code: `UNUSED_VAR:${unused}`,
        message: `已声明变量「${unused}」未在正文中引用`,
        suggestion: `从元数据清理冗余变量，或在正文中插入 {{ ${unused} }}`,
        quick_fix: { RemoveUnusedVar: unused },
      });
    }

    // 9. No variables (-3)
    if (bodyVarNames.size === 0 && !withoutRaw.includes("{{")) {
      score -= 3;
      diagnostics.push({
        severity: "info",
        code: "NO_VARIABLES",
        message: "未使用 {{ 变量 }} 填空位（作为固定 Rule/Persona 可忽略）",
        suggestion: "将高频变化输入抽成 {{ input }} 可在 Spotlight 中瞬发复用",
      });
    }

    // 10. > 4000 tokens (-5)
    if (fastTokens > 4000) {
      score -= 5;
      diagnostics.push({
        severity: "info",
        code: "LONG_PROMPT",
        message: `当前模板约 ${fastTokens} tokens，超过 4,000 tokens 建议阈值`,
        suggestion: "建议将公共规则拆分为独立 Rule 卡片并通过 @include(slug) 组合",
      });
    }

    const clamped = Math.max(0, Math.min(100, score));
    const grade = clamped >= 90 ? "A" : clamped >= 75 ? "B" : clamped >= 60 ? "C" : "D";

    const costEstimates: ModelCostEstimate[] = DEFAULT_MODEL_PROFILES.map(({ profile }) => {
      const single = (fastTokens / 1e6) * profile.input_usd_per_million;
      const ctx = MODEL_CONTEXT_WINDOWS[profile.id] ?? 128_000;
      return {
        model_id: profile.id,
        display_name: profile.display_name,
        input_tokens: fastTokens,
        single_call_usd: single,
        per_1k_calls_usd: single * 1000,
        context_window: ctx,
        context_ratio: Math.min(1, fastTokens / ctx),
      };
    });

    return {
      score: clamped,
      grade,
      diagnostics,
      cost_estimates: costEstimates,
      fast_tokens: fastTokens,
      dangling_includes: danglingIncludes,
      cyclic_includes: cyclicIncludes,
      undeclared_vars: undeclaredVars,
      unused_vars: unusedVars,
      syntax_error: syntaxError,
      resolved_includes: resolvedIncludes,
    };
  },

  async polishPrompt(rough: string): Promise<PolishSuggestion> {
    const trimmed = rough.trim();
    const diagnostics: LintDiagnostic[] = [];
    if (trimmed.length < 25) {
      diagnostics.push({
        severity: "warning",
        code: "TOO_BRIEF",
        message: "提示词过短，模型容易自由发挥导致输出不稳定",
        suggestion: "补充明确角色定位、核心目标与边界约束",
      });
    }
    if (!trimmed.includes("{{")) {
      diagnostics.push({
        severity: "info",
        code: "NO_VARIABLES",
        message: "未包含 {{ 变量 }} 填空位，复用性较低",
        suggestion: "把每次变化的内容抽成 {{ input }} 占位符",
      });
    }
    if (!["格式", "JSON", "列表", "输出", "步骤"].some((k) => trimmed.includes(k))) {
      diagnostics.push({
        severity: "warning",
        code: "MISSING_OUTPUT_CONTRACT",
        message: "缺少明确的输出格式约束",
        suggestion: "指定分点列表、代码块或 JSON 结构",
      });
    }
    let polished: string;
    if (trimmed.includes("## 输出约束")) {
      // Idempotent guard (#41 Med#8)
      polished = trimmed;
    } else if (trimmed.includes("{{") && trimmed.split("\n").length >= 4) {
      polished = `${trimmed}\n\n## 输出约束\n- 直接给出可执行结论，禁止空洞客套；\n- 若上下文不足，先提出不超过 2 个关键澄清问题。`;
    } else {
      polished = `你是一位经验丰富的领域专家。请围绕以下目标给出高质量输出：\n\n## 核心任务\n${trimmed}\n\n## 输入内容\n{{ input }}\n\n## 输出约束\n1. 先给核心结论或可直接使用的成品；\n2. 列出 2~3 条关键依据或注意事项；\n3. 保持语言自然克制，禁止空泛套话。`;
    }
    return {
      original: trimmed,
      polished,
      diff: computeLineDiffLocal(trimmed, polished),
      diagnostics,
    };
  },

  async listModelProfiles(): Promise<ModelProfileStatus[]> {
    return DEFAULT_MODEL_PROFILES.map((m) => ({
      ...m,
      has_api_key:
        m.profile.provider === "ollama" || browserStoredKeys.has(`provider:${m.profile.provider}`),
    }));
  },

  async saveProviderKey(provider: ProviderKind, secret: string): Promise<void> {
    const key = `provider:${provider.toLowerCase()}`;
    if (secret.trim()) {
      browserStoredKeys.add(key);
    } else {
      browserStoredKeys.delete(key);
    }
  },

  async cancelLlmRun(runId: string): Promise<boolean> {
    const controller = activeMockRuns.get(runId);
    if (!controller) return false;
    controller.abort();
    activeMockRuns.delete(runId);
    return true;
  },

  async streamQuickCompletion(
    params: { runId: string; modelId: string; userPrompt: string; systemPrompt?: string | null },
    onEvent: (event: LlmStreamEvent) => void,
  ): Promise<CompletionResult> {
    const controller = new AbortController();
    activeMockRuns.set(params.runId, controller);
    const profile =
      DEFAULT_MODEL_PROFILES.find((m) => m.profile.id === params.modelId)?.profile ??
      DEFAULT_MODEL_PROFILES[0].profile;

    const fullText = `【${profile.display_name} 实时流式直出（预览模式 · 配置 BYOK 后直连官方 SSE）】\n\n已按你的提示词完成精炼处理：\n1. 核心结论：结构清晰、无废话，可直接按 Enter 无损贴回原窗口；\n2. 关键改进：保留全部关键事实并消除翻译腔与 AI 套话；\n3. 实时可控：生成过程中按 Esc 可毫秒级中止并保留已输出内容。`;

    const startedAt = performance.now();
    onEvent({
      event: "started",
      data: {
        run_id: params.runId,
        model_id: profile.id,
        display_name: profile.display_name,
      },
    });

    const ttftTarget = profile.id === "gemini-2.5-flash" ? 65 : profile.id === "qwen2.5:7b" ? 55 : 95;
    const okTtft = await sleepAbortable(ttftTarget, controller.signal);
    const inTok = estimateTokensFast(params.userPrompt);

    let accumulated = "";
    let ttftMs = Math.max(1, Math.round(performance.now() - startedAt));

    if (okTtft) {
      const chunks = splitStreamChunks(fullText);
      for (let i = 0; i < chunks.length; i++) {
        if (controller.signal.aborted) break;
        const delta = chunks[i];
        accumulated += delta;
        const elapsed = Math.max(1, Math.round(performance.now() - startedAt));
        if (i === 0) ttftMs = elapsed;
        const outTok = estimateTokensFast(accumulated);
        const tps = Math.round((outTok / Math.max(0.05, elapsed / 1000)) * 10) / 10;
        const cost =
          (inTok / 1e6) * profile.input_usd_per_million +
          (outTok / 1e6) * profile.output_usd_per_million;
        onEvent({
          event: "delta",
          data: {
            run_id: params.runId,
            model_id: profile.id,
            delta,
            ttft_ms: ttftMs,
            elapsed_ms: elapsed,
            output_tokens: outTok,
            tps,
            estimated_cost_usd: cost,
          },
        });
        if (i < chunks.length - 1) {
          const cont = await sleepAbortable(16, controller.signal);
          if (!cont) break;
        }
      }
    }

    const totalMs = Math.max(1, Math.round(performance.now() - startedAt));
    const outTok = estimateTokensFast(accumulated);
    const result: CompletionResult = {
      run_id: params.runId,
      model_id: profile.id,
      display_name: profile.display_name,
      text: accumulated,
      cancelled: controller.signal.aborted,
      metrics: {
        ttft_ms: accumulated ? ttftMs : totalMs,
        total_ms: totalMs,
        tps: Math.round((outTok / Math.max(0.05, totalMs / 1000)) * 10) / 10,
        input_tokens: inTok,
        output_tokens: outTok,
        estimated_cost_usd:
          (inTok / 1e6) * profile.input_usd_per_million +
          (outTok / 1e6) * profile.output_usd_per_million,
      },
    };
    activeMockRuns.delete(params.runId);
    onEvent({
      event: "finished",
      data: {
        run_id: params.runId,
        model_id: profile.id,
        result,
      },
    });
    return result;
  },

  async streamModelArena(
    params: { runId: string; modelIds: string[]; userPrompt: string; systemPrompt?: string | null },
    onEvent: (event: LlmStreamEvent) => void,
  ): Promise<ArenaEntryResult[]> {
    const controller = new AbortController();
    activeMockRuns.set(params.runId, controller);

    const styles: Record<string, { ttft: number; stepMs: number; body: string }> = {
      "deepseek-chat": {
        ttft: 95,
        stepMs: 14,
        body: "【DeepSeek Chat 实时赛马】\n1. **Blocker 排查**：锁定边界条件与锁持有跨度；\n2. **零额外分配**：复用预分配缓冲区可降低 40% 堆分配开销；\n3. **最小改动**：直接用 `saturating_add` 防止整数溢出。",
      },
      "claude-sonnet-4-5": {
        ttft: 135,
        stepMs: 16,
        body: "【Claude Sonnet 4.5 实时赛马】\n- **架构判断**：核心路径保持纯函数与确定性状态机，把平台 FFI 严格隔离在 `#[cfg(target_os)]` 内；\n- **最简修复**：检查 `changeCount` 避免竞态覆盖用户最新剪贴板。",
      },
      "gemini-2.5-flash": {
        ttft: 62,
        stepMs: 10,
        body: "【Gemini 2.5 Flash 实时赛马】\n极速响应结论：\n1. 热路径采用预编码 UTF-32 + 拼音索引，P95 稳居 1ms 级；\n2. WAL 模式配 `BEGIN IMMEDIATE` + 5s `busy_timeout` 消除并发写锁冲突。",
      },
      "gpt-4.1-mini": {
        ttft: 86,
        stepMs: 12,
        body: "【GPT-4.1 mini 实时赛马】\n- 重点关注输入法组合态与剪贴板恢复延迟；\n- 建议对 Electron 宿主使用 480ms 自适应延迟并校验体积上限。",
      },
      "qwen2.5:7b": {
        ttft: 52,
        stepMs: 15,
        body: "【Ollama Local 离线赛马】\n完全零费用离线运行，中文语境自然流畅，适合隐私敏感草稿的即时润色与分类。",
      },
    };

    const inTok = estimateTokensFast(params.userPrompt);

    const tasks = params.modelIds.map(async (id): Promise<ArenaEntryResult> => {
      const m =
        DEFAULT_MODEL_PROFILES.find((p) => p.profile.id === id)?.profile ??
        DEFAULT_MODEL_PROFILES[0].profile;
      const sample = styles[id] ?? styles["deepseek-chat"];
      const startedAt = performance.now();

      onEvent({
        event: "started",
        data: { run_id: params.runId, model_id: m.id, display_name: m.display_name },
      });

      const okTtft = await sleepAbortable(sample.ttft, controller.signal);
      let acc = "";
      let ttftMs = Math.max(1, Math.round(performance.now() - startedAt));

      if (okTtft) {
        const chunks = splitStreamChunks(sample.body);
        for (let i = 0; i < chunks.length; i++) {
          if (controller.signal.aborted) break;
          const delta = chunks[i];
          acc += delta;
          const elapsed = Math.max(1, Math.round(performance.now() - startedAt));
          if (i === 0) ttftMs = elapsed;
          const outTok = estimateTokensFast(acc);
          const tps = Math.round((outTok / Math.max(0.05, elapsed / 1000)) * 10) / 10;
          const cost =
            (inTok / 1e6) * m.input_usd_per_million +
            (outTok / 1e6) * m.output_usd_per_million;
          onEvent({
            event: "delta",
            data: {
              run_id: params.runId,
              model_id: m.id,
              delta,
              ttft_ms: ttftMs,
              elapsed_ms: elapsed,
              output_tokens: outTok,
              tps,
              estimated_cost_usd: cost,
            },
          });
          if (i < chunks.length - 1) {
            const cont = await sleepAbortable(sample.stepMs, controller.signal);
            if (!cont) break;
          }
        }
      }

      const totalMs = Math.max(1, Math.round(performance.now() - startedAt));
      const outTok = estimateTokensFast(acc);
      const result: CompletionResult = {
        run_id: params.runId,
        model_id: m.id,
        display_name: m.display_name,
        text: acc,
        cancelled: controller.signal.aborted,
        metrics: {
          ttft_ms: acc ? ttftMs : totalMs,
          total_ms: totalMs,
          tps: Math.round((outTok / Math.max(0.05, totalMs / 1000)) * 10) / 10,
          input_tokens: inTok,
          output_tokens: outTok,
          estimated_cost_usd:
            (inTok / 1e6) * m.input_usd_per_million +
            (outTok / 1e6) * m.output_usd_per_million,
        },
      };
      onEvent({
        event: "finished",
        data: { run_id: params.runId, model_id: m.id, result },
      });
      return {
        model_id: m.id,
        display_name: m.display_name,
        ok: result,
        error: null,
      };
    });

    try {
      return await Promise.all(tasks);
    } finally {
      activeMockRuns.delete(params.runId);
    }
  },

  async runQuickCompletion(modelId: string, userPrompt: string): Promise<CompletionResult> {
    return this.streamQuickCompletion(
      { runId: `run-${Date.now()}`, modelId, userPrompt, systemPrompt: null },
      () => {},
    );
  },

  async runModelArena(modelIds: string[], userPrompt: string): Promise<ArenaEntryResult[]> {
    return this.streamModelArena(
      { runId: `arena-${Date.now()}`, modelIds, userPrompt, systemPrompt: null },
      () => {},
    );
  },

  async appendFewShot(body: string, sampleInput: string, sampleOutput: string): Promise<string> {
    return `${body.trimEnd()}\n\n<example>\n<input>\n${sampleInput.trim()}\n</input>\n<output>\n${sampleOutput.trim()}\n</output>\n</example>\n`;
  },

  async generateMcpConfig(client: McpClientTarget): Promise<Record<string, unknown>> {
    const label = client === "cherry-studio" ? "inkant-local" : "inkant";
    return {
      mcpServers: {
        [label]: {
          command: "inkant",
          args: ["mcp", "--stdio", "--vault", "~/InkantVault"],
        },
      },
    };
  },

  async exportSkill(id: string, targetDir: string): Promise<string> {
    const found = browserAssets.find((a) => a.doc.frontmatter.id === id);
    if (!found) throw new Error(`未找到技能卡片 ${id}`);
    return `${targetDir.replace(/[/\\]+$/, "")}/${id}/SKILL.md`;
  },

  async exportRules(_ids: string[], destFile: string): Promise<string> {
    return destFile;
  },

  async importAssets(format: ImportFormat, rawText: string): Promise<number> {
    if (format === "inkant-md") {
      const payload = parsePortableMarkdown(rawText);
      await this.saveAsset(payload);
      return 1;
    }
    if (format === "obsidian") {
      const folderName = rawText.split(/[/\\]/).filter(Boolean).pop() ?? "obsidian-vault";
      await this.saveAsset({
        id: `obsidian-${Date.now().toString(36)}`,
        title: `Obsidian 导入示例 · ${folderName}`,
        alias: null,
        kind: "prompt",
        tags: ["imported", "obsidian"],
        description: `从本地 Obsidian 目录 ${rawText} 同步导入（桌面端将自动扫描目录下全部 Markdown）`,
        variables: [{ name: "topic", label: "主题", type: "text", options: [], default: "" }],
        body: `围绕「{{ topic }}」结合笔记库内容输出结构化总结。`,
        snapshot_label: "Obsidian 导入",
      });
      return 1;
    }
    let count = 0;
    if (format === "csv") {
      for (const line of rawText.split("\n").filter((l) => l.trim() && !l.startsWith("title,"))) {
        const [title, alias, tags, ...rest] = line.split(",");
        const body = rest.join(",");
        if (!title?.trim() || !body?.trim()) continue;
        await this.saveAsset({
          id: `csv-${Date.now().toString(36)}-${count}`,
          title: title.trim(),
          alias: alias?.trim() || null,
          kind: "prompt",
          tags: (tags ?? "imported")
            .split(";")
            .map((s) => s.trim())
            .filter(Boolean),
          variables: [],
          body: body.trim(),
        });
        count += 1;
      }
      if (count === 0) {
        throw new Error("未在 CSV 中解析到有效行，请确认格式为 title,alias,tags,body");
      }
      return count;
    }
    const parsed = JSON.parse(rawText) as unknown;
    if (!Array.isArray(parsed) || parsed.length === 0) {
      throw new Error("JSON 根节点必须是非空数组");
    }
    for (const item of parsed as Array<Record<string, unknown>>) {
      const title = String(item.name ?? item.title ?? "Imported Prompt");
      const body = String(item.text ?? item.prompt ?? item.content ?? "");
      if (!body.trim()) continue;
      await this.saveAsset({
        id: `${format}-${Date.now().toString(36)}-${count}`,
        title,
        alias: typeof item.keyword === "string" ? item.keyword.replace(/^[!;/:]/, "") : null,
        kind: format === "cherry" ? "persona" : "prompt",
        tags: ["imported", format],
        variables: [],
        body,
      });
      count += 1;
    }
    return count;
  },

  async installGithubPack(repoSlug: string): Promise<number> {
    const clean = repoSlug.trim().replace(/^https:\/\/github\.com\//, "").replace(/\/$/, "");
    if (!clean.includes("/")) {
      throw new Error("请输入标准 GitHub 仓库格式，如 owner/prompt-pack");
    }
    await this.saveAsset({
      id: `pack-${clean.replace(/[^a-zA-Z0-9]/g, "-").toLowerCase().slice(0, 48)}`,
      title: `社区包示例 · ${clean}`,
      alias: "pk",
      kind: "prompt",
      tags: ["Pack", clean],
      description: `从 GitHub ${clean} 订阅安装的社区精选提示词`,
      variables: [{ name: "topic", label: "主题", type: "text", options: [], default: "Rust Agent" }],
      body: `围绕「{{ topic }}」生成一份高密度技术分析，附可运行验证步骤。`,
    });
    return 1;
  },

  async getVaultStats(): Promise<VaultStats> {
    let promptCount = 0;
    let personaCount = 0;
    let skillCount = 0;
    let ruleCount = 0;
    let pinnedCount = 0;
    const tagMap = new Map<string, number>();

    for (const a of browserAssets) {
      const fm = a.doc.frontmatter;
      if (fm.kind === "prompt") promptCount += 1;
      else if (fm.kind === "persona") personaCount += 1;
      else if (fm.kind === "skill") skillCount += 1;
      else if (fm.kind === "rule") ruleCount += 1;
      if (fm.pinned) pinnedCount += 1;
      for (const t of fm.tags) {
        tagMap.set(t, (tagMap.get(t) ?? 0) + 1);
      }
    }

    let totalUses = 0;
    let totalChars = 0;
    const topAssets = browserAssets
      .map((a) => {
        const u = browserUsageCounts.get(a.doc.frontmatter.id) ?? 0;
        const c = browserCharsSaved.get(a.doc.frontmatter.id) ?? 0;
        totalUses += u;
        totalChars += c;
        return {
          id: a.doc.frontmatter.id,
          title: a.doc.frontmatter.title,
          alias: a.doc.frontmatter.alias,
          kind: a.doc.frontmatter.kind,
          use_count: u,
          chars_saved: c,
          pinned: Boolean(a.doc.frontmatter.pinned),
        };
      })
      .filter((x) => x.use_count > 0)
      .sort((a, b) => b.use_count - a.use_count)
      .slice(0, 8);

    const topTags = [...tagMap.entries()]
      .map(([tag, count]) => ({ tag, count }))
      .sort((a, b) => b.count - a.count)
      .slice(0, 12);

    return {
      total_assets: browserAssets.length,
      prompt_count: promptCount,
      persona_count: personaCount,
      skill_count: skillCount,
      rule_count: ruleCount,
      by_kind: {
        prompt: promptCount,
        persona: personaCount,
        skill: skillCount,
        rule: ruleCount,
      },
      pinned_count: pinnedCount,
      total_uses: totalUses,
      total_chars_saved: totalChars,
      estimated_minutes_saved: Math.round((totalChars / 250) * 10) / 10,
      top_assets: topAssets,
      top_tags: topTags,
      daily_series_14d: structuredClone(browserDailySeries),
    };
  },

  async resetVaultStats(): Promise<void> {
    browserUsageCounts.clear();
    browserCharsSaved.clear();
    browserDailySeries = browserDailySeries.map((pt) => ({ ...pt, uses: 0, chars_saved: 0 }));
  },

  async exportVaultBackup(): Promise<string> {
    const nowSec = Math.floor(Date.now() / 1000);
    const usageStats: Record<string, { use_count: number; last_used_at: number; chars_saved: number }> = {};
    for (const [id, uses] of browserUsageCounts.entries()) {
      usageStats[id] = {
        use_count: uses,
        last_used_at: nowSec,
        chars_saved: browserCharsSaved.get(id) ?? 0,
      };
    }
    const payload = {
      schema_version: 1,
      exported_at: nowSec,
      inkant_version: "0.1.0",
      assets: browserAssets.map((a) => ({
        id: a.doc.frontmatter.id,
        rel_path: a.doc.path,
        markdown: promptDocToPortableMarkdown(a.doc),
        content_hash: a.doc.content_hash,
      })),
      usage_stats: usageStats,
    };
    return JSON.stringify(payload, null, 2);
  },

  async importVaultBackup(
    jsonPayload: string,
    conflict: BackupConflictPolicy,
  ): Promise<BackupRestoreReport> {
    let parsed: {
      schema_version?: number;
      assets?: Array<{
        id?: string;
        frontmatter?: PromptDoc["frontmatter"];
        body?: string;
        markdown?: string;
      }>;
    };
    try {
      parsed = JSON.parse(jsonPayload) as typeof parsed;
    } catch {
      throw new Error("备份 JSON 格式非法，无法解析");
    }
    if (!parsed || parsed.schema_version !== 1 || !Array.isArray(parsed.assets)) {
      throw new Error("不支持的备份协议版本（需要 schema_version: 1 及 assets 数组）");
    }

    let created = 0;
    let renamed = 0;
    let overwritten = 0;
    let skipped = 0;

    for (const entry of parsed.assets) {
      let payload: SaveAssetPayload;
      if (entry.frontmatter && typeof entry.body === "string") {
        payload = {
          id: entry.frontmatter.id || entry.id || `backup-${Date.now().toString(36)}`,
          title: entry.frontmatter.title || entry.frontmatter.id,
          alias: entry.frontmatter.alias ?? null,
          kind: entry.frontmatter.kind || "prompt",
          tags: Array.isArray(entry.frontmatter.tags) ? entry.frontmatter.tags : [],
          description: entry.frontmatter.description ?? null,
          pinned: Boolean(entry.frontmatter.pinned),
          variables: Array.isArray(entry.frontmatter.variables) ? entry.frontmatter.variables : [],
          body: entry.body,
          snapshot_label: "JSON 备份恢复",
        };
      } else if (typeof entry.markdown === "string") {
        payload = parsePortableMarkdown(entry.markdown);
      } else {
        continue;
      }

      const exists = browserAssets.some((a) => a.doc.frontmatter.id === payload.id);
      if (exists) {
        if (conflict === "skip") {
          skipped += 1;
          continue;
        }
        if (conflict === "rename") {
          let suffix = 2;
          let candidate = `${payload.id}-${suffix}`;
          while (browserAssets.some((a) => a.doc.frontmatter.id === candidate)) {
            suffix += 1;
            candidate = `${payload.id}-${suffix}`;
          }
          payload = { ...payload, id: candidate, alias: null };
          await this.saveAsset(payload);
          renamed += 1;
          continue;
        }
        // overwrite (saveAsset automatically snapshots previous body!)
        await this.saveAsset({ ...payload, snapshot_label: "备份覆盖前快照" });
        overwritten += 1;
      } else {
        await this.saveAsset(payload);
        created += 1;
      }
    }

    return {
      imported: created + renamed + overwritten,
      created,
      renamed,
      overwritten,
      skipped,
      total: parsed.assets.length,
    };
  },
};
