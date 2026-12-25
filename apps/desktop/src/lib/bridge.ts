import { invoke } from "@tauri-apps/api/core";
import type {
  ArenaEntryResult,
  AssetKind,
  AssetSummary,
  CompletionResult,
  DiffLine,
  GitRepoPreview,
  ImportFormat,
  McpClientTarget,
  ModelProfileStatus,
  PinnedGitProject,
  PolishSuggestion,
  PromptDoc,
  ProviderKind,
  RenderResponse,
  SearchHit,
  SensitiveFinding,
  SensitiveKind,
  SnapshotRecord,
  Utf16Span,
  VariableSpec,
} from "../types";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);
}

export const DEFAULT_PINNED_GIT_PROJECTS: PinnedGitProject[] = [
  {
    name: "inkant (当前仓库)",
    path: "C:\\Users\\dev\\projects\\inkant",
    branch: "main",
    sampleDiff: `diff --git a/crates/inkant-search/src/lib.rs b/crates/inkant-search/src/lib.rs
@@ -188,6 +188,10 @@ impl SearchEngine {
+    /// Hot-path search (<2ms P95 on 2,000+ docs) with pre-encoded UTF-32 titles
+    pub fn search_hot_path(&self, query: &str, limit: usize) -> Vec<SearchHit> {`,
  },
  {
    name: "agent-workbench",
    path: "C:\\Users\\dev\\projects\\agent-workbench",
    branch: "feat/mcp-bridge",
    sampleDiff: `diff --git a/src/mcp.ts b/src/mcp.ts
@@ -12,3 +12,6 @@ export async function connectLocalMcp() {
+  const token = await loadKeyringToken("inkant-mcp");
+  return createStreamableClient("http://127.0.0.1:38421/mcp", token);`,
  },
];

const PINYIN_HINTS = new Map<string, string>();

// 12 curated bilingual starter cards mirroring `crates/inkant-core/src/presets.rs`
const INITIAL_STARTER_ASSETS: AssetSummary[] = [
  makeSummary({
    id: "code-review",
    title: "深度代码审查（安全与性能）",
    alias: "cr",
    kind: "prompt",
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
    pinyinHint: "changwenwangyezhengwensudu cw wy tldr td",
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
      },
      body: spec.body,
      path: spec.kind === "skill" ? `skills/${spec.id}/SKILL.md` : `${spec.id}.md`,
      content_hash: `hash-${spec.id}`,
    },
    resolved_variables: spec.variables,
  };
}

let browserAssets: AssetSummary[] = INITIAL_STARTER_ASSETS.map((a) => structuredClone(a));
let browserSnapshots: Record<string, SnapshotRecord[]> = {
  "code-review": [
    {
      id: 1,
      asset_id: "code-review",
      content_hash: "h-v1",
      body: "请帮我检查这段 {{ language }} 代码有没有问题：\n\n{{ code }}",
      label: "v1 初始草稿",
      starred: false,
      created_at: Math.floor(Date.now() / 1000) - 86400 * 2,
    },
    {
      id: 2,
      asset_id: "code-review",
      content_hash: "h-v2",
      body: INITIAL_STARTER_ASSETS[0].doc.body,
      label: "v2 强化并发与性能维度",
      starred: true,
      created_at: Math.floor(Date.now() / 1000) - 3600,
    },
  ],
};
let nextSnapshotId = 10;
const browserStoredKeys = new Set<string>(["provider:ollama"]);
const browserUsageCounts = new Map<string, number>();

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

export function estimateTokensFast(text: string): number {
  let cjk = 0;
  let other = 0;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (code >= 0x4e00 && code <= 0x9fff) cjk += 1;
    else other += 1;
  }
  return Math.ceil((cjk * 2) / 3) + Math.ceil(other / 4);
}

const ASCII_ALNUM_RE = /^[A-Za-z0-9]$/;
const ASCII_WORD_RE = /^[A-Za-z0-9_]$/;
const TOKEN_CHAR_RE = /^[A-Za-z0-9_-]$/;
const IP_BOUNDARY_RE = /^[0-9A-Za-z.]$/;
const IPV4_OCTET = "(?:25[0-5]|2[0-4]\\d|1\\d\\d|[1-9]?\\d)";

const UTF8_ENCODER = new TextEncoder();

function formatRedactedKind(kind: SensitiveKind): string {
  switch (kind) {
    case "api_key":
      return "ApiKey";
    case "aws_access_key":
      return "AwsAccessKey";
    case "jwt_token":
      return "JwtToken";
    case "private_key":
    case "pem_private_key":
      return "PrivateKey";
    case "database_url":
    case "database_uri":
      return "DatabaseUrl";
    case "chinese_mobile":
      return "ChineseMobile";
    case "chinese_id_card":
      return "ChineseIdCard";
    case "private_ipv4":
      return "PrivateIpv4";
    default:
      return String(kind);
  }
}

function maskSensitivePreview(kind: SensitiveKind, raw: string): string {
  if (kind === "private_key" || kind === "pem_private_key") {
    return "-----BEGIN PRIVATE KEY-----…";
  }
  if (kind === "database_url" || kind === "database_uri") {
    const masked = raw.replace(/:\/\/[^@]*@/, "://***@");
    return masked.length <= 28 ? masked : `${masked.slice(0, 24)}…`;
  }
  if (kind === "chinese_mobile" && raw.length === 11) {
    return `${raw.slice(0, 3)}****${raw.slice(-2)}`;
  }
  if (kind === "chinese_id_card" && raw.length === 18) {
    return `${raw.slice(0, 4)}**********${raw.slice(-4)}`;
  }
  if (raw.length <= 8) return "***";
  return `${raw.slice(0, 4)}…${raw.slice(-4)}`;
}

export function scanSensitiveLocal(text: string): SensitiveFinding[] {
  if (!text) return [];
  const rules: Array<{
    kind: SensitiveKind;
    re: RegExp;
    prevBoundary?: RegExp;
    nextBoundary?: RegExp;
  }> = [
    {
      kind: "private_key",
      re: /-----BEGIN (?:(?:RSA|EC|DSA|OPENSSH|PGP|ENCRYPTED) )?PRIVATE KEY-----(?:[\s\S]*?-----END (?:(?:RSA|EC|DSA|OPENSSH|PGP|ENCRYPTED) )?PRIVATE KEY-----|(?:[ \t]*\r?\n[A-Za-z0-9+/=]{16,})+)?/g,
    },
    {
      kind: "database_url",
      re: /(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|rediss?|amqps?):\/\/[^\s:@/"'<>]{0,128}:[^\s@/"'<>]{1,128}@[A-Za-z0-9._~:/?#[\]@!$&()*+,;=%-]+/g,
      prevBoundary: ASCII_WORD_RE,
    },
    {
      kind: "api_key",
      re: /(?:sk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AIza[0-9A-Za-z_-]{30,}|xox[baprs]-[0-9A-Za-z-]{10,}|LTAI[A-Za-z0-9]{16,})/g,
      prevBoundary: TOKEN_CHAR_RE,
      nextBoundary: TOKEN_CHAR_RE,
    },
    {
      kind: "aws_access_key",
      re: /(?:AKIA|ASIA)[0-9A-Z]{16}/g,
      prevBoundary: ASCII_WORD_RE,
      nextBoundary: ASCII_WORD_RE,
    },
    {
      kind: "jwt_token",
      re: /eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/g,
      prevBoundary: TOKEN_CHAR_RE,
      nextBoundary: TOKEN_CHAR_RE,
    },
    {
      kind: "chinese_id_card",
      re: /[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]/g,
      prevBoundary: ASCII_ALNUM_RE,
      nextBoundary: ASCII_ALNUM_RE,
    },
    {
      kind: "chinese_mobile",
      re: /1[3-9]\d{9}/g,
      prevBoundary: ASCII_ALNUM_RE,
      nextBoundary: ASCII_ALNUM_RE,
    },
    {
      kind: "private_ipv4",
      re: new RegExp(
        `(?:10\\.${IPV4_OCTET}\\.${IPV4_OCTET}\\.${IPV4_OCTET}|192\\.168\\.${IPV4_OCTET}\\.${IPV4_OCTET}|172\\.(?:1[6-9]|2\\d|3[01])\\.${IPV4_OCTET}\\.${IPV4_OCTET})`,
        "g",
      ),
      prevBoundary: IP_BOUNDARY_RE,
      nextBoundary: IP_BOUNDARY_RE,
    },
  ];

  const rawHits: Array<SensitiveFinding & { utf16_start: number; utf16_end: number }> = [];
  for (const { kind, re, prevBoundary, nextBoundary } of rules) {
    re.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) !== null) {
      const raw = m[0];
      const start = m.index;
      const end = start + raw.length;
      if (prevBoundary) {
        const prev = start > 0 ? text[start - 1] : "";
        if (prev && prevBoundary.test(prev)) continue;
      }
      if (nextBoundary) {
        const next = end < text.length ? text[end] : "";
        if (next && nextBoundary.test(next)) continue;
      }
      const byteStart = UTF8_ENCODER.encode(text.slice(0, start)).length;
      const byteEnd = byteStart + UTF8_ENCODER.encode(raw).length;
      rawHits.push({
        kind,
        preview: maskSensitivePreview(kind, raw),
        byte_start: byteStart,
        byte_end: byteEnd,
        utf16_start: start,
        utf16_end: end,
      });
    }
  }

  // Sort by earliest UTF-16 start, longest span first, then filter nested/overlapping matches
  rawHits.sort((a, b) => a.utf16_start - b.utf16_start || b.utf16_end - a.utf16_end);
  const merged: SensitiveFinding[] = [];
  let cursor = 0;
  for (const hit of rawHits) {
    if (hit.utf16_start < cursor) continue;
    merged.push(hit);
    cursor = hit.utf16_end;
  }
  return merged;
}

export function redactSensitiveLocal(text: string): string {
  const findings = scanSensitiveLocal(text);
  if (findings.length === 0) return text;
  let out = "";
  let cursor = 0;
  for (const f of findings) {
    const start = f.utf16_start ?? f.byte_start;
    const end = f.utf16_end ?? f.byte_end;
    if (start < cursor) continue;
    out += text.slice(cursor, start);
    out += `[REDACTED:${formatRedactedKind(f.kind)}]`;
    cursor = end;
  }
  out += text.slice(cursor);
  return out;
}

export function extractTemplateVariablesLocal(body: string, existing: VariableSpec[]): VariableSpec[] {
  const specs = [...existing];
  const seen = new Set(specs.map((v) => v.name));
  // Strip {% raw %}...{% endraw %} blocks so literal examples are never treated as variables
  const withoutRaw = body.replace(/\{%-?\s*raw\s*-?%\}[\s\S]*?\{%-?\s*endraw\s*-?%\}/g, "");
  const re = /\{\{\s*([\p{L}_][\p{L}\p{N}_]*)\s*(?:\|[^}\n]+)?\}\}/gu;
  let m: RegExpExecArray | null;
  while ((m = re.exec(withoutRaw)) !== null) {
    const name = m[1];
    if (!seen.has(name) && !["clipboard", "git", "url"].includes(name)) {
      seen.add(name);
      specs.push({ name, label: name, type: "text", options: [], default: null, source: null });
    }
  }
  return specs;
}

function computeLineDiffLocal(oldText: string, newText: string): DiffLine[] {
  const oldLines = oldText.length === 0 ? [] : oldText.split("\n");
  const newLines = newText.length === 0 ? [] : newText.split("\n");
  const m = oldLines.length;
  const n = newLines.length;

  // Guard DP memory for huge inputs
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

export const inkantApi = {
  async listAssets(): Promise<AssetSummary[]> {
    if (isTauriRuntime()) {
      return invoke<AssetSummary[]>("list_assets");
    }
    return browserAssets.map((a) => structuredClone(a));
  },

  async searchAssets(query: string): Promise<SearchHit[]> {
    if (isTauriRuntime()) {
      return invoke<SearchHit[]>("search_assets", { query });
    }
    const q = query.trim().toLowerCase();
    const hits: SearchHit[] = [];
    for (const item of browserAssets) {
      const fm = item.doc.frontmatter;
      const freqBoost = (browserUsageCounts.get(fm.id) ?? 0) * 50;
      if (!q) {
        hits.push({
          id: fm.id,
          title: fm.title,
          alias: fm.alias,
          kind: fm.kind,
          tags: fm.tags,
          score: 1 + freqBoost,
          title_highlights: [],
          matched_fulltext: false,
        });
        continue;
      }
      let score = 0;
      const highlights: Utf16Span[] = [];
      let matchedFulltext = false;
      if (fm.alias?.toLowerCase() === q) score = 10000;
      else if (fm.alias?.toLowerCase().startsWith(q)) score = 6000;
      const py = PINYIN_HINTS.get(fm.id) ?? "";
      if (score < 5000 && py.includes(q)) {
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
          score: score + freqBoost,
          title_highlights: highlights,
          matched_fulltext: matchedFulltext,
        });
      }
    }
    return hits.sort((a, b) => b.score - a.score);
  },

  async saveAsset(payload: {
    id: string;
    title: string;
    alias?: string | null;
    kind: AssetKind;
    tags: string[];
    description?: string | null;
    variables: VariableSpec[];
    body: string;
    snapshot_label?: string | null;
  }): Promise<PromptDoc> {
    if (isTauriRuntime()) {
      return invoke<PromptDoc>("save_asset", { payload });
    }
    const doc: PromptDoc = {
      frontmatter: {
        id: payload.id,
        title: payload.title,
        alias: payload.alias ?? null,
        kind: payload.kind,
        tags: payload.tags,
        description: payload.description ?? null,
        variables: payload.variables,
      },
      body: payload.body,
      path: payload.kind === "skill" ? `skills/${payload.id}/SKILL.md` : `${payload.id}.md`,
      content_hash: `hash-${Date.now()}`,
    };
    const resolved = extractTemplateVariablesLocal(doc.body, doc.frontmatter.variables);
    const idx = browserAssets.findIndex((a) => a.doc.frontmatter.id === payload.id);
    if (idx >= 0) {
      browserAssets[idx] = { doc, resolved_variables: resolved };
    } else {
      browserAssets.unshift({ doc, resolved_variables: resolved });
    }
    const list = browserSnapshots[payload.id] ?? [];
    if (list[0]?.body !== payload.body) {
      list.unshift({
        id: nextSnapshotId++,
        asset_id: payload.id,
        content_hash: doc.content_hash,
        body: payload.body,
        label: payload.snapshot_label ?? `保存于 ${new Date().toLocaleTimeString("zh-CN")}`,
        starred: false,
        created_at: Math.floor(Date.now() / 1000),
      });
      browserSnapshots[payload.id] = list;
    }
    return doc;
  },

  async deleteAsset(id: string): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("delete_asset", { id });
      return;
    }
    browserAssets = browserAssets.filter((a) => a.doc.frontmatter.id !== id);
    delete browserSnapshots[id];
  },

  async pasteAndHide(
    text: string,
    assetId?: string | null,
  ): Promise<{ mode: "tauri" | "browser" }> {
    if (isTauriRuntime()) {
      await invoke("paste_and_hide", { text, assetId: assetId ?? null });
      return { mode: "tauri" };
    }
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
      }
    } catch {
      // Headless browser fallback
    }
    if (assetId) {
      browserUsageCounts.set(assetId, (browserUsageCounts.get(assetId) ?? 0) + 1);
    }
    return { mode: "browser" };
  },

  async readClipboardText(): Promise<string | null> {
    if (isTauriRuntime()) {
      return invoke<string | null>("read_clipboard_text");
    }
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.readText) {
        const text = await navigator.clipboard.readText();
        return text || null;
      }
    } catch {
      // Headless browser / permission denied fallback
    }
    return null;
  },

  async openStudioWindow(assetId?: string): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("open_studio_window", { assetId: assetId ?? null });
    }
  },

  async closeStudioAndFocusSpotlight(): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("close_studio_and_focus_spotlight");
    }
  },

  async hideSpotlightWindow(): Promise<void> {
    if (!isTauriRuntime()) return;
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      await getCurrentWindow().hide();
    } catch {
      // Ignore if window hide is unavailable
    }
  },

  async redactSensitive(text: string): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("redact_sensitive_cmd", { text });
    }
    return redactSensitiveLocal(text);
  },

  async readGitRepoInfo(repoPath: string): Promise<GitRepoPreview> {
    const trimmed = repoPath.trim();
    if (!trimmed) {
      throw new Error("请输入有效的本地 Git 仓库路径");
    }
    if (isTauriRuntime()) {
      return invoke<GitRepoPreview>("read_git_repo_info", { repoPath: trimmed });
    }
    const preset = DEFAULT_PINNED_GIT_PROJECTS.find((p) => p.path === trimmed);
    const diffPreview =
      preset?.sampleDiff ??
      `diff --git a/README.md b/README.md\n@@ -1,2 +1,4 @@\n+# Local Preview (${trimmed})\n+// 浏览器预览模式：桌面端将直接安全读取该目录的真实 git diff`;
    return {
      repo_path: trimmed,
      branch: preset?.branch ?? "main",
      diff_bytes: new TextEncoder().encode(diffPreview).length,
      diff_preview: diffPreview,
    };
  },

  async fetchReadableUrl(url: string): Promise<string> {
    const trimmed = url.trim();
    if (!/^https?:\/\/\S+$/i.test(trimmed)) {
      throw new Error("请输入以 http:// 或 https:// 开头的有效网页地址");
    }
    if (isTauriRuntime()) {
      return invoke<string>("fetch_readable_url_cmd", { url: trimmed });
    }
    await new Promise((r) => setTimeout(r, 120));
    return `【浏览器预览抓取正文】来源：${trimmed}\n\n摘要：桌面端将通过内置反 SSRF 校验的安全抓取器提取网页干净正文并自动注入 {{ url.readable }}。`;
  },

  async renderPrompt(params: {
    id: string;
    body: string;
    variables: Record<string, string>;
    clipboard?: string;
    pinnedGitProject?: PinnedGitProject;
    readableUrlText?: string;
  }): Promise<RenderResponse> {
    if (isTauriRuntime()) {
      return invoke<RenderResponse>("render_prompt", {
        id: params.id,
        body: params.body,
        variables: params.variables,
        clipboard: params.clipboard ?? null,
        pinnedGitRepo: params.pinnedGitProject?.path ?? null,
        readableUrlText: params.readableUrlText ?? null,
      });
    }

    // 1. Protect {% raw %}...{% endraw %} blocks from template variable expansion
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

    // 2. Expand @include(slug) with cycle protection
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

    // 3. Single-pass substitution of {{ ... }} tokens to prevent secondary template injection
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

    // 4. Restore {% raw %} blocks literally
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
    if (isTauriRuntime()) {
      return invoke<SnapshotRecord[]>("list_asset_snapshots", { assetId });
    }
    return structuredClone(browserSnapshots[assetId] ?? []);
  },

  async diffTexts(oldText: string, newText: string): Promise<DiffLine[]> {
    if (isTauriRuntime()) {
      return invoke<DiffLine[]>("diff_texts", { old: oldText, new: newText });
    }
    return computeLineDiffLocal(oldText, newText);
  },

  async toggleSnapshotStar(snapshotId: number, starred: boolean): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("toggle_snapshot_star", { snapshotId, starred });
      return;
    }
    for (const list of Object.values(browserSnapshots)) {
      const found = list.find((s) => s.id === snapshotId);
      if (found) found.starred = starred;
    }
  },

  async polishPrompt(rough: string): Promise<PolishSuggestion> {
    if (isTauriRuntime()) {
      return invoke<PolishSuggestion>("polish_prompt_cmd", { rough });
    }
    const diagnostics = [];
    if (rough.trim().length < 25) {
      diagnostics.push({
        severity: "warning",
        code: "TOO_BRIEF",
        message: "提示词过短，模型容易自由发挥导致输出不稳定",
        suggestion: "补充明确角色定位、核心目标与边界约束",
      });
    }
    if (!rough.includes("{{")) {
      diagnostics.push({
        severity: "info",
        code: "NO_VARIABLES",
        message: "未包含 {{ 变量 }} 填空位，复用性较低",
        suggestion: "把每次变化的内容抽成 {{ input }} 占位符",
      });
    }
    if (!["格式", "JSON", "列表", "输出", "步骤"].some((k) => rough.includes(k))) {
      diagnostics.push({
        severity: "warning",
        code: "MISSING_OUTPUT_CONTRACT",
        message: "缺少明确的输出格式约束",
        suggestion: "指定分点列表、代码块或 JSON 结构",
      });
    }
    const polished =
      rough.includes("{{") && rough.split("\n").length >= 4
        ? `${rough.trim()}\n\n## 输出约束\n- 直接给出可执行结论，禁止空洞客套；\n- 若上下文不足，先提出不超过 2 个关键澄清问题。`
        : `你是一位经验丰富的领域专家。请围绕以下目标给出高质量输出：\n\n## 核心任务\n${rough.trim()}\n\n## 输入内容\n{{ input }}\n\n## 输出要求\n1. 先给核心结论或可直接使用的成品；\n2. 列出 2~3 条关键依据或注意事项；\n3. 保持语言自然克制，禁止空泛套话。`;
    return {
      original: rough.trim(),
      polished,
      diff: computeLineDiffLocal(rough.trim(), polished),
      diagnostics,
    };
  },

  async listModelProfiles(): Promise<ModelProfileStatus[]> {
    if (isTauriRuntime()) {
      return invoke<ModelProfileStatus[]>("list_model_profiles_cmd");
    }
    return DEFAULT_MODEL_PROFILES.map((m) => ({
      ...m,
      has_api_key:
        m.profile.provider === "ollama" || browserStoredKeys.has(`provider:${m.profile.provider}`),
    }));
  },

  async saveProviderKey(provider: ProviderKind, secret: string): Promise<void> {
    const normalized = provider.toLowerCase() as ProviderKind;
    if (isTauriRuntime()) {
      await invoke("save_provider_key", { provider: normalized, secret });
      return;
    }
    const key = `provider:${normalized}`;
    if (secret.trim()) {
      browserStoredKeys.add(key);
    } else {
      browserStoredKeys.delete(key);
    }
  },

  async runQuickCompletion(modelId: string, userPrompt: string): Promise<CompletionResult> {
    if (isTauriRuntime()) {
      return invoke<CompletionResult>("run_quick_completion_cmd", {
        modelId,
        userPrompt,
        systemPrompt: null,
      });
    }
    await new Promise((r) => setTimeout(r, 220));
    const profile =
      DEFAULT_MODEL_PROFILES.find((m) => m.profile.id === modelId)?.profile ??
      DEFAULT_MODEL_PROFILES[0].profile;
    const text = `【${profile.display_name} 原地直出示例（预览模式 · 配置真实 Key 后直连官方 SSE）】\n\n已按你的提示词完成精炼处理：\n1. 核心结论：结构清晰、无废话，可直接按 Enter 贴回原窗口；\n2. 关键改进：保留原意并消除翻译腔与 AI 套话。`;
    const inTok = estimateTokensFast(userPrompt);
    const outTok = estimateTokensFast(text);
    return {
      run_id: `run-${Date.now()}`,
      model_id: profile.id,
      display_name: profile.display_name,
      text,
      metrics: {
        ttft_ms: 145,
        total_ms: 420,
        tps: Math.round((outTok / 0.42) * 10) / 10,
        input_tokens: inTok,
        output_tokens: outTok,
        estimated_cost_usd:
          (inTok / 1e6) * profile.input_usd_per_million +
          (outTok / 1e6) * profile.output_usd_per_million,
      },
    };
  },

  async runModelArena(modelIds: string[], userPrompt: string): Promise<ArenaEntryResult[]> {
    if (isTauriRuntime()) {
      return invoke<ArenaEntryResult[]>("run_model_arena_cmd", {
        modelIds,
        userPrompt,
        systemPrompt: null,
      });
    }
    await new Promise((r) => setTimeout(r, 260));
    const styles: Record<string, { ttft: number; total: number; body: string }> = {
      "deepseek-chat": {
        ttft: 162,
        total: 610,
        body: "【DeepSeek Chat 并发对比】\n1. **Blocker 排查**：锁定边界条件与锁持有跨度；\n2. **零额外分配**：复用预分配缓冲区可降低 40% GC/堆开销；\n3. **最小改动**：直接用 `saturating_add` 防止整数溢出。",
      },
      "claude-sonnet-4-5": {
        ttft: 218,
        total: 740,
        body: "【Claude Sonnet 4.5 并发对比】\n- **架构判断**：核心路径保持纯函数与确定性状态机，把平台 FFI 严格隔离在 `#[cfg(target_os)]` 内；\n- **最简修复**：检查 `changeCount` 避免竞态覆盖用户最新剪贴板。",
      },
      "gemini-2.5-flash": {
        ttft: 112,
        total: 390,
        body: "【Gemini 2.5 Flash 并发对比】\n极速响应结论：\n1. 热路径采用预编码 UTF-32 + 拼音索引，P95 稳居 1ms 级；\n2. WAL 模式配 5s `busy_timeout` 彻底消除并发写锁冲突。",
      },
      "gpt-4.1-mini": {
        ttft: 148,
        total: 510,
        body: "【GPT-4.1 mini 并发对比】\n- 重点关注输入法组合态与剪贴板恢复延迟；\n- 建议对 Electron 宿主使用 480ms 自适应延迟并校验体积上限。",
      },
      "qwen2.5:7b": {
        ttft: 88,
        total: 460,
        body: "【Ollama Local 离线对比】\n完全零费用离线运行，中文语境自然流畅，适合隐私敏感草稿的即时润色与分类。",
      },
    };
    const inTok = estimateTokensFast(userPrompt);
    return modelIds.map((id) => {
      const m =
        DEFAULT_MODEL_PROFILES.find((p) => p.profile.id === id)?.profile ??
        DEFAULT_MODEL_PROFILES[0].profile;
      const sample = styles[id] ?? styles["deepseek-chat"];
      const outTok = estimateTokensFast(sample.body);
      return {
        model_id: m.id,
        display_name: m.display_name,
        ok: {
          run_id: `arena-${id}`,
          model_id: m.id,
          display_name: m.display_name,
          text: sample.body,
          metrics: {
            ttft_ms: sample.ttft,
            total_ms: sample.total,
            tps: Math.round((outTok / (sample.total / 1000)) * 10) / 10,
            input_tokens: inTok,
            output_tokens: outTok,
            estimated_cost_usd:
              (inTok / 1e6) * m.input_usd_per_million +
              (outTok / 1e6) * m.output_usd_per_million,
          },
        },
        error: null,
      };
    });
  },

  async appendFewShot(body: string, sampleInput: string, sampleOutput: string): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("append_few_shot_cmd", { body, sampleInput, sampleOutput });
    }
    return `${body.trimEnd()}\n\n<example>\n<input>\n${sampleInput.trim()}\n</input>\n<output>\n${sampleOutput.trim()}\n</output>\n</example>\n`;
  },

  async generateMcpConfig(client: McpClientTarget): Promise<Record<string, unknown>> {
    if (isTauriRuntime()) {
      return invoke<Record<string, unknown>>("generate_mcp_config_cmd", { client });
    }
    return {
      mcpServers: {
        inkant: {
          command: "inkant",
          args: ["mcp", "--stdio", "--vault", "C:\\Users\\you\\InkantVault"],
        },
      },
    };
  },

  async exportSkill(id: string, targetDir: string): Promise<string> {
    const cleanDir = targetDir.trim();
    if (!cleanDir) {
      throw new Error("请填写 Skill 目标目录（例如 ~/.claude/skills）");
    }
    if (isTauriRuntime()) {
      return invoke<string>("export_skill_cmd", { id, targetDir: cleanDir });
    }
    const found = browserAssets.find((a) => a.doc.frontmatter.id === id);
    if (!found) {
      throw new Error(`未找到技能卡片 ${id}`);
    }
    return `${cleanDir.replace(/[/\\]+$/, "")}/${id}/SKILL.md`;
  },

  async exportRules(ids: string[], destFile: string): Promise<string> {
    const cleanFile = destFile.trim();
    if (ids.length === 0) {
      throw new Error("请至少选择一条 Rule 卡片进行导出");
    }
    if (!cleanFile || cleanFile.endsWith("/") || cleanFile.endsWith("\\")) {
      throw new Error("请填写具体规则文件路径（例如 AGENTS.md 或 .cursorrules），不能传目录");
    }
    if (isTauriRuntime()) {
      return invoke<string>("export_rules_cmd", { ids, destFile: cleanFile });
    }
    return cleanFile;
  },

  async importAssets(format: ImportFormat, rawText: string): Promise<number> {
    const trimmed = rawText.trim();
    if (!trimmed) {
      throw new Error(
        format === "obsidian" ? "请输入本地 Obsidian Markdown 目录路径" : "请先粘贴待导入内容",
      );
    }
    if (isTauriRuntime()) {
      return invoke<number>("import_assets_cmd", { format, payload: trimmed });
    }
    let count = 0;
    if (format === "obsidian") {
      const folderName = trimmed.split(/[/\\]/).filter(Boolean).pop() ?? "obsidian-vault";
      await this.saveAsset({
        id: `obsidian-${Date.now().toString(36)}`,
        title: `Obsidian 导入示例 · ${folderName}`,
        alias: null,
        kind: "prompt",
        tags: ["imported", "obsidian"],
        description: `从本地 Obsidian 目录 ${trimmed} 同步导入（桌面端将自动扫描目录下全部 Markdown）`,
        variables: [{ name: "topic", label: "主题", type: "text", options: [], default: "" }],
        body: `围绕「{{ topic }}」结合笔记库内容输出结构化总结。`,
        snapshot_label: "Obsidian 导入",
      });
      return 1;
    }
    if (format === "csv") {
      for (const line of trimmed.split("\n").filter((l) => l.trim() && !l.startsWith("title,"))) {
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
    const parsed = JSON.parse(trimmed) as unknown;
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
    if (isTauriRuntime()) {
      return invoke<number>("install_github_pack_cmd", { repoSlug });
    }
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
};
