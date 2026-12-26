import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  ArenaEntryResult,
  AssetSummary,
  BackupConflictPolicy,
  BackupRestoreReport,
  BootstrapInfo,
  CompletionResult,
  DiffLine,
  GitRepoPreview,
  ImportFormat,
  LintQuickFix,
  LlmStreamEvent,
  McpClientTarget,
  ModelCostEstimate,
  ModelProfileStatus,
  PasteAndHideResponse,
  PinnedGitProject,
  PolishSuggestion,
  PromptDoc,
  PromptHealthReport,
  ProviderKind,
  RenderResponse,
  SaveAssetPayload,
  SearchFilter,
  SearchHit,
  SensitiveFinding,
  SensitiveKind,
  SnapshotRecord,
  VariableSpec,
  VaultStats,
} from "../types";
import { parsePortableMarkdown } from "./markdownPortable";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);
}

/** Browser-preview only sample Git repositories (never pre-populated in Tauri desktop runtime). */
export const DEFAULT_PINNED_GIT_PROJECTS: PinnedGitProject[] = [
  {
    name: "inkant",
    path: "C:\\Users\\dev\\projects\\inkant",
    branch: "main",
    sampleDiff: `diff --git a/crates/inkant-search/src/lib.rs b/crates/inkant-search/src/lib.rs
@@ -188,6 +188,10 @@ impl SearchEngine {
+    /// Hot-path search (<1ms P95 on 2,000+ docs) with pre-encoded UTF-32 titles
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

export const BENCHMARK_COST_MODELS: Array<{
  id: string;
  shortName: string;
  inputUsdPerMillion: number;
}> = [
  { id: "deepseek-chat", shortName: "DeepSeek", inputUsdPerMillion: 0.27 },
  { id: "claude-sonnet-4-5", shortName: "Sonnet 4.5", inputUsdPerMillion: 3.0 },
  { id: "gpt-4.1-mini", shortName: "GPT-4.1m", inputUsdPerMillion: 0.4 },
  { id: "gemini-2.5-flash", shortName: "Gemini 2.5", inputUsdPerMillion: 0.15 },
  { id: "qwen2.5:7b", shortName: "Ollama", inputUsdPerMillion: 0.0 },
];

export function createRunId(prefix = "run"): string {
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
}

let mockModulePromise: Promise<typeof import("./bridgeMock")> | null = null;
function loadMock() {
  if (!mockModulePromise) {
    mockModulePromise = import("./bridgeMock");
  }
  return mockModulePromise;
}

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
const IPV4_OCTET = "(?:25[0-5]|2[0-4]\\d|1\\d\\d|[1-9]?\\d)";
const UTF8_ENCODER = new TextEncoder();

/** Matches Rust `inkant_security::is_valid_numeric_boundary`: permits sentence-ending dots (`192.168.1.42.`) while rejecting decimals/versions (`10.0.0.1.99`, `v1.10.2.3.4`, `0.13800138000`). */
function isValidNumericBoundary(text: string, start: number, end: number): boolean {
  if (start > 0) {
    const prev = text[start - 1];
    if (ASCII_ALNUM_RE.test(prev)) return false;
    if (prev === "." && start > 1 && ASCII_ALNUM_RE.test(text[start - 2])) return false;
  }
  if (end < text.length) {
    const next = text[end];
    if (ASCII_ALNUM_RE.test(next)) return false;
    if (next === "." && end + 1 < text.length && ASCII_ALNUM_RE.test(text[end + 1])) return false;
  }
  return true;
}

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
    numericBoundary?: boolean;
  }> = [
    {
      kind: "private_key",
      re: /-----BEGIN (?:(?:RSA|EC|DSA|OPENSSH|PGP|ENCRYPTED) )?PRIVATE KEY-----(?:[\s\S]*?-----END (?:(?:RSA|EC|DSA|OPENSSH|PGP|ENCRYPTED) )?PRIVATE KEY-----|(?:[ \t]*\r?\n[A-Za-z0-9+/=]{2,})+)?/g,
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
      numericBoundary: true,
    },
    {
      kind: "private_ipv4",
      re: new RegExp(
        `(?:10\\.${IPV4_OCTET}\\.${IPV4_OCTET}\\.${IPV4_OCTET}|192\\.168\\.${IPV4_OCTET}\\.${IPV4_OCTET}|172\\.(?:1[6-9]|2\\d|3[01])\\.${IPV4_OCTET}\\.${IPV4_OCTET})`,
        "g",
      ),
      numericBoundary: true,
    },
  ];

  const rawHits: Array<SensitiveFinding & { utf16_start: number; utf16_end: number }> = [];
  for (const { kind, re, prevBoundary, nextBoundary, numericBoundary } of rules) {
    re.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) !== null) {
      const raw = m[0];
      const start = m.index;
      const end = start + raw.length;
      if (numericBoundary && !isValidNumericBoundary(text, start, end)) {
        continue;
      }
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

export type NormalizedQuickFix =
  | { kind: "add_undeclared_var"; varName: string }
  | { kind: "remove_unused_var"; varName: string }
  | { kind: "redact_sensitive" }
  | { kind: "append_output_contract" };

export function parseLintQuickFix(qf?: LintQuickFix | null): NormalizedQuickFix | null {
  if (!qf) return null;
  if (typeof qf === "string") {
    const lower = qf.toLowerCase();
    if (lower === "redactsensitive" || lower === "redact_sensitive") {
      return { kind: "redact_sensitive" };
    }
    if (lower === "appendoutputcontract" || lower === "append_output_contract") {
      return { kind: "append_output_contract" };
    }
    return null;
  }
  const obj = qf as Record<string, unknown>;
  if (typeof obj.AddUndeclaredVar === "string") {
    return { kind: "add_undeclared_var", varName: obj.AddUndeclaredVar };
  }
  if (typeof obj.add_undeclared_var === "string") {
    return { kind: "add_undeclared_var", varName: obj.add_undeclared_var };
  }
  if (typeof obj.RemoveUnusedVar === "string") {
    return { kind: "remove_unused_var", varName: obj.RemoveUnusedVar };
  }
  if (typeof obj.remove_unused_var === "string") {
    return { kind: "remove_unused_var", varName: obj.remove_unused_var };
  }
  const tag = String(obj.kind ?? obj.type ?? "").toLowerCase();
  const varName = String(obj.var_name ?? obj.name ?? obj.value ?? "");
  if ((tag === "addundeclaredvar" || tag === "add_undeclared_var") && varName) {
    return { kind: "add_undeclared_var", varName };
  }
  if ((tag === "removeunusedvar" || tag === "remove_unused_var") && varName) {
    return { kind: "remove_unused_var", varName };
  }
  if (tag === "redactsensitive" || tag === "redact_sensitive") {
    return { kind: "redact_sensitive" };
  }
  if (tag === "appendoutputcontract" || tag === "append_output_contract") {
    return { kind: "append_output_contract" };
  }
  return null;
}

export function normalizeModelCost(est: ModelCostEstimate): {
  modelId: string;
  displayName: string;
  singleUsd: number;
  per1kUsd: number;
  contextWindow: number;
  contextRatio: number;
} {
  const single =
    est.single_call_usd ?? est.per_call_usd ?? est.cost_per_call_usd ?? 0;
  const per1k =
    est.per_1k_calls_usd ?? est.per_thousand_usd ?? est.cost_per_1k_usd ?? single * 1000;
  const contextWindow = est.context_window ?? 128_000;
  const contextRatio =
    est.context_ratio ??
    (est.input_tokens !== undefined ? Math.min(1, est.input_tokens / contextWindow) : 0);
  return {
    modelId: est.model_id,
    displayName: est.display_name,
    singleUsd: single,
    per1kUsd: per1k,
    contextWindow,
    contextRatio,
  };
}

function base64ToBlob(base64Data: string, mime: string): Blob {
  const binary = atob(base64Data);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: mime });
}

export function utf8ToBase64(text: string): string {
  const bytes = UTF8_ENCODER.encode(text);
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

export async function blobToBase64(blob: Blob): Promise<string> {
  const buf = await blob.arrayBuffer();
  const bytes = new Uint8Array(buf);
  let binary = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    binary += String.fromCharCode(...bytes.subarray(i, i + step));
  }
  return btoa(binary);
}

export const inkantApi = {
  async getBootstrapInfo(): Promise<BootstrapInfo> {
    if (isTauriRuntime()) {
      return invoke<BootstrapInfo>("get_bootstrap_info");
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.getBootstrapInfo();
  },

  async listAssets(): Promise<AssetSummary[]> {
    if (isTauriRuntime()) {
      return invoke<AssetSummary[]>("list_assets");
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.listAssets();
  },

  async searchAssets(query: string, filter?: SearchFilter, limit = 50): Promise<SearchHit[]> {
    if (isTauriRuntime()) {
      const hasFilter =
        filter &&
        Boolean(filter.kind || filter.tag || filter.pinned_only || filter.frequent_only);
      return invoke<SearchHit[]>("search_assets", {
        query,
        limit,
        filter: hasFilter ? filter : null,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.searchAssets(query, filter, limit);
  },

  async saveAsset(payload: SaveAssetPayload): Promise<PromptDoc> {
    if (isTauriRuntime()) {
      return invoke<PromptDoc>("save_asset", { payload });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.saveAsset(payload);
  },

  async toggleAssetPin(id: string, pinned: boolean): Promise<PromptDoc> {
    if (isTauriRuntime()) {
      return invoke<PromptDoc>("toggle_asset_pin_cmd", { id, pinned });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.toggleAssetPin(id, pinned);
  },

  async deleteAsset(id: string): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("delete_asset", { id });
      return;
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.deleteAsset(id);
  },

  async pasteAndHide(
    text: string,
    assetId?: string | null,
  ): Promise<PasteAndHideResponse> {
    if (isTauriRuntime()) {
      const raw = await invoke<
        { pasted?: boolean; restore_outcome?: string } | undefined | null
      >("paste_and_hide", { text, assetId: assetId ?? null });
      return {
        mode: "tauri",
        pasted: raw?.pasted ?? true,
        restore_outcome: raw?.restore_outcome ?? "Restored",
      };
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.pasteAndHide(text, assetId);
  },

  async copyTextOnly(text: string): Promise<void> {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return;
    }
    throw new Error("当前运行环境不支持剪贴板写入 API");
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
    const { browserMockApi } = await loadMock();
    return browserMockApi.readGitRepoInfo(trimmed);
  },

  async fetchReadableUrl(url: string): Promise<string> {
    const trimmed = url.trim();
    if (!/^https?:\/\/\S+$/i.test(trimmed)) {
      throw new Error("请输入以 http:// 或 https:// 开头的有效网页地址");
    }
    if (isTauriRuntime()) {
      return invoke<string>("fetch_readable_url_cmd", { url: trimmed });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.fetchReadableUrl(trimmed);
  },

  async renderPrompt(params: {
    id: string;
    body: string;
    variables: Record<string, string>;
    clipboard?: string;
    pinnedGitProject?: PinnedGitProject | null;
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
    const { browserMockApi } = await loadMock();
    return browserMockApi.renderPrompt(params);
  },

  async listSnapshots(assetId: string): Promise<SnapshotRecord[]> {
    if (isTauriRuntime()) {
      return invoke<SnapshotRecord[]>("list_asset_snapshots", { assetId });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.listSnapshots(assetId);
  },

  async diffTexts(oldText: string, newText: string): Promise<DiffLine[]> {
    if (isTauriRuntime()) {
      return invoke<DiffLine[]>("diff_texts", { old: oldText, new: newText });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.diffTexts(oldText, newText);
  },

  async toggleSnapshotStar(snapshotId: number, starred: boolean): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("toggle_snapshot_star", { snapshotId, starred });
      return;
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.toggleSnapshotStar(snapshotId, starred);
  },

  async lintPromptHealth(params: {
    id: string;
    body: string;
    variables: VariableSpec[];
  }): Promise<PromptHealthReport> {
    if (isTauriRuntime()) {
      return invoke<PromptHealthReport>("lint_prompt_health_cmd", {
        id: params.id,
        body: params.body,
        variables: params.variables,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.lintPromptHealth(params);
  },

  async polishPrompt(rough: string): Promise<PolishSuggestion> {
    if (isTauriRuntime()) {
      return invoke<PolishSuggestion>("polish_prompt_cmd", { rough });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.polishPrompt(rough);
  },

  async listModelProfiles(): Promise<ModelProfileStatus[]> {
    if (isTauriRuntime()) {
      return invoke<ModelProfileStatus[]>("list_model_profiles_cmd");
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.listModelProfiles();
  },

  async saveProviderKey(provider: ProviderKind, secret: string): Promise<void> {
    const normalized = provider.toLowerCase() as ProviderKind;
    if (isTauriRuntime()) {
      await invoke("save_provider_key", { provider: normalized, secret });
      return;
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.saveProviderKey(normalized, secret);
  },

  async streamQuickCompletion(
    params: {
      runId: string;
      modelId: string;
      userPrompt: string;
      systemPrompt?: string | null;
    },
    onEvent: (event: LlmStreamEvent) => void,
  ): Promise<CompletionResult> {
    if (isTauriRuntime()) {
      const channel = new Channel<LlmStreamEvent>();
      channel.onmessage = onEvent;
      return invoke<CompletionResult>("stream_quick_completion_cmd", {
        runId: params.runId,
        modelId: params.modelId,
        userPrompt: params.userPrompt,
        systemPrompt: params.systemPrompt ?? null,
        onEvent: channel,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.streamQuickCompletion(params, onEvent);
  },

  async streamModelArena(
    params: {
      runId: string;
      modelIds: string[];
      userPrompt: string;
      systemPrompt?: string | null;
    },
    onEvent: (event: LlmStreamEvent) => void,
  ): Promise<ArenaEntryResult[]> {
    if (isTauriRuntime()) {
      const channel = new Channel<LlmStreamEvent>();
      channel.onmessage = onEvent;
      return invoke<ArenaEntryResult[]>("stream_model_arena_cmd", {
        runId: params.runId,
        modelIds: params.modelIds,
        userPrompt: params.userPrompt,
        systemPrompt: params.systemPrompt ?? null,
        onEvent: channel,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.streamModelArena(params, onEvent);
  },

  async cancelLlmRun(runId: string): Promise<boolean> {
    if (isTauriRuntime()) {
      return invoke<boolean>("cancel_llm_run_cmd", { runId });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.cancelLlmRun(runId);
  },

  async runQuickCompletion(modelId: string, userPrompt: string): Promise<CompletionResult> {
    if (isTauriRuntime()) {
      return invoke<CompletionResult>("run_quick_completion_cmd", {
        modelId,
        userPrompt,
        systemPrompt: null,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.runQuickCompletion(modelId, userPrompt);
  },

  async runModelArena(modelIds: string[], userPrompt: string): Promise<ArenaEntryResult[]> {
    if (isTauriRuntime()) {
      return invoke<ArenaEntryResult[]>("run_model_arena_cmd", {
        modelIds,
        userPrompt,
        systemPrompt: null,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.runModelArena(modelIds, userPrompt);
  },

  async appendFewShot(body: string, sampleInput: string, sampleOutput: string): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("append_few_shot_cmd", { body, sampleInput, sampleOutput });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.appendFewShot(body, sampleInput, sampleOutput);
  },

  async generateMcpConfig(client: McpClientTarget): Promise<Record<string, unknown>> {
    if (isTauriRuntime()) {
      return invoke<Record<string, unknown>>("generate_mcp_config_cmd", { client });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.generateMcpConfig(client);
  },

  async exportSkill(id: string, targetDir: string): Promise<string> {
    const cleanDir = targetDir.trim();
    if (!cleanDir) {
      throw new Error("请填写 Skill 目标目录（例如 ~/.claude/skills）");
    }
    if (isTauriRuntime()) {
      return invoke<string>("export_skill_cmd", { id, targetDir: cleanDir });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.exportSkill(id, cleanDir);
  },

  async exportRules(ids: string[], destFile: string): Promise<string> {
    const cleanFile = destFile.trim();
    if (ids.length === 0) {
      throw new Error("请至少选择一条 Rule 卡片进行导出");
    }
    if (!cleanFile || cleanFile.endsWith("/") || cleanFile.endsWith("\\")) {
      throw new Error("请填写具体规则文件路径（例如 ~/project/AGENTS.md），不能传目录");
    }
    if (isTauriRuntime()) {
      return invoke<string>("export_rules_cmd", { ids, destFile: cleanFile });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.exportRules(ids, cleanFile);
  },

  async importAssets(format: ImportFormat, rawText: string): Promise<number> {
    const trimmed = rawText.trim();
    if (!trimmed) {
      throw new Error(
        format === "obsidian" ? "请输入本地 Obsidian Markdown 目录路径" : "请先粘贴待导入内容",
      );
    }
    // Single-card portable Inkant Markdown uses save_asset directly across Tauri & browser
    if (format === "inkant-md") {
      const payload = parsePortableMarkdown(trimmed);
      await this.saveAsset(payload);
      return 1;
    }
    if (isTauriRuntime()) {
      return invoke<number>("import_assets_cmd", { format, payload: trimmed });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.importAssets(format, trimmed);
  },

  async installGithubPack(repoSlug: string): Promise<number> {
    if (isTauriRuntime()) {
      return invoke<number>("install_github_pack_cmd", { repoSlug });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.installGithubPack(repoSlug);
  },

  async getVaultStats(): Promise<VaultStats> {
    if (isTauriRuntime()) {
      return invoke<VaultStats>("get_vault_stats_cmd");
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.getVaultStats();
  },

  async resetVaultStats(): Promise<void> {
    if (isTauriRuntime()) {
      await invoke("reset_vault_stats_cmd");
      return;
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.resetVaultStats();
  },

  async exportVaultBackup(): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("export_vault_backup_cmd");
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.exportVaultBackup();
  },

  async importVaultBackup(
    jsonPayload: string,
    conflict: BackupConflictPolicy,
  ): Promise<BackupRestoreReport> {
    if (isTauriRuntime()) {
      return invoke<BackupRestoreReport>("import_vault_backup_cmd", {
        jsonPayload,
        conflict,
      });
    }
    const { browserMockApi } = await loadMock();
    return browserMockApi.importVaultBackup(jsonPayload, conflict);
  },

  async saveBinaryFile(
    suggestedName: string,
    base64Data: string,
    mime: string,
  ): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("save_binary_file_cmd", {
        suggestedName,
        base64Data,
        mime,
      });
    }
    const blob = base64ToBlob(base64Data, mime);
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = suggestedName;
    a.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    return suggestedName;
  },
};
