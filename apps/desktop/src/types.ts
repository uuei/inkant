export type AssetKind = "prompt" | "persona" | "skill" | "rule";

export interface VariableSpec {
  name: string;
  label?: string | null;
  type: string;
  options: string[];
  default?: string | null;
  source?: string | null;
  remember?: boolean | null;
}

export interface AssetFrontmatter {
  id: string;
  title: string;
  alias?: string | null;
  kind: AssetKind;
  tags: string[];
  description?: string | null;
  variables: VariableSpec[];
  pinned?: boolean;
}

export interface PromptDoc {
  frontmatter: AssetFrontmatter;
  body: string;
  path: string;
  content_hash: string;
}

export interface AssetSummary {
  doc: PromptDoc;
  resolved_variables: VariableSpec[];
}

export interface SaveAssetPayload {
  id: string;
  title: string;
  alias?: string | null;
  kind: AssetKind;
  tags: string[];
  description?: string | null;
  variables: VariableSpec[];
  body: string;
  pinned?: boolean;
  snapshot_label?: string | null;
  star_snapshot?: boolean;
}

export interface Utf16Span {
  start: number;
  end: number;
}

export interface SearchFilter {
  kind?: AssetKind | null;
  tag?: string | null;
  pinned_only?: boolean;
  frequent_only?: boolean;
}

export interface SearchHit {
  id: string;
  title: string;
  alias?: string | null;
  kind: AssetKind;
  tags: string[];
  score: number;
  title_highlights: Utf16Span[];
  matched_fulltext: boolean;
  pinned?: boolean;
  use_count?: number;
}

export type SensitiveKind =
  | "api_key"
  | "aws_access_key"
  | "jwt_token"
  | "private_key"
  | "database_url"
  | "chinese_mobile"
  | "chinese_id_card"
  | "private_ipv4"
  | (string & {});

export interface SensitiveFinding {
  kind: SensitiveKind;
  preview: string;
  byte_start: number;
  byte_end: number;
  utf16_start?: number;
  utf16_end?: number;
}

export interface RenderResponse {
  rendered: string;
  exact_tokens: number;
  fast_tokens: number;
  resolved_includes: string[];
  sensitive_findings: SensitiveFinding[];
}

export interface SnapshotRecord {
  id: number;
  asset_id: string;
  content_hash: string;
  body: string;
  label?: string | null;
  starred: boolean;
  created_at: number;
}

export interface DiffLine {
  tag: "equal" | "insert" | "delete";
  text: string;
}

export type LintQuickFix =
  | "RedactSensitive"
  | "AppendOutputContract"
  | "redact_sensitive"
  | "append_output_contract"
  | { AddUndeclaredVar: string }
  | { RemoveUnusedVar: string }
  | { add_undeclared_var: string }
  | { remove_unused_var: string }
  | { kind: "add_undeclared_var"; var_name: string }
  | { kind: "remove_unused_var"; var_name: string }
  | { kind: "redact_sensitive" }
  | { kind: "append_output_contract" }
  | { type: string; value?: string; var_name?: string; name?: string };

export interface LintDiagnostic {
  severity: "error" | "warning" | "info" | string;
  code: string;
  message: string;
  suggestion: string;
  quick_fix?: LintQuickFix | null;
}

export interface ModelCostEstimate {
  model_id: string;
  display_name: string;
  input_tokens?: number;
  single_call_usd?: number;
  per_1k_calls_usd?: number;
  per_call_usd?: number;
  per_thousand_usd?: number;
  cost_per_call_usd?: number;
  cost_per_1k_usd?: number;
  context_window?: number;
  context_ratio?: number;
}

export interface PromptHealthReport {
  score: number;
  grade: string;
  diagnostics: LintDiagnostic[];
  cost_estimates: ModelCostEstimate[];
  fast_tokens?: number;
  dangling_includes?: string[];
  cyclic_includes?: string[];
  undeclared_vars?: string[];
  unused_vars?: string[];
  syntax_error?: string | null;
  resolved_includes?: string[];
}

export interface PolishSuggestion {
  original: string;
  polished: string;
  diff: DiffLine[];
  diagnostics: LintDiagnostic[];
}

export type ProviderKind =
  | "openai"
  | "anthropic"
  | "gemini"
  | "deepseek"
  | "openrouter"
  | "ollama";

export interface ModelProfile {
  id: string;
  display_name: string;
  provider: ProviderKind;
  base_url: string;
  input_usd_per_million: number;
  output_usd_per_million: number;
}

export interface ModelProfileStatus {
  profile: ModelProfile;
  has_api_key: boolean;
}

export interface StreamMetrics {
  ttft_ms: number;
  total_ms: number;
  tps: number;
  input_tokens: number;
  output_tokens: number;
  estimated_cost_usd: number;
}

export interface CompletionResult {
  run_id: string;
  model_id: string;
  display_name: string;
  text: string;
  metrics: StreamMetrics;
  cancelled?: boolean;
}

export type LlmStreamEvent =
  | {
      event: "started";
      data: {
        run_id: string;
        model_id: string;
        display_name: string;
      };
    }
  | {
      event: "delta";
      data: {
        run_id: string;
        model_id: string;
        delta: string;
        ttft_ms: number;
        elapsed_ms: number;
        output_tokens: number;
        tps: number;
        estimated_cost_usd: number;
      };
    }
  | {
      event: "finished";
      data: {
        run_id: string;
        model_id: string;
        result: CompletionResult;
      };
    }
  | {
      event: "error";
      data: {
        run_id: string;
        model_id: string;
        message: string;
      };
    };

export interface ArenaEntryResult {
  model_id: string;
  display_name: string;
  ok?: CompletionResult | null;
  error?: string | null;
}

export type McpClientTarget =
  | "claude-desktop"
  | "claude-code"
  | "cursor"
  | "antigravity"
  | "cherry-studio";

export type ImportFormat = "raycast" | "cherry" | "csv" | "obsidian" | "inkant-md";

export interface GitRepoPreview {
  repo_path: string;
  branch: string;
  diff_bytes: number;
  diff_preview: string;
  diff?: string;
}

export interface PinnedGitProject {
  name: string;
  path: string;
  branch: string;
  sampleDiff: string;
}

export interface BootstrapInfo {
  version: string;
  os: string;
  default_hotkey: string;
  vault_path: string;
  hotkey_registered?: boolean;
  hotkey_error?: string | null;
}

export interface PasteAndHideResponse {
  mode: "tauri" | "browser";
  pasted: boolean;
  restore_outcome: string;
}

export interface TopAssetStat {
  id: string;
  title: string;
  alias?: string | null;
  kind?: AssetKind;
  use_count: number;
  chars_saved: number;
  pinned?: boolean;
}

export interface TagCount {
  tag: string;
  count: number;
}

export interface DailyUsagePoint {
  day: string;
  uses: number;
  chars_saved: number;
}

export interface VaultStats {
  total_assets: number;
  prompt_count?: number;
  persona_count?: number;
  skill_count?: number;
  rule_count?: number;
  by_kind?: Record<string, number>;
  pinned_count: number;
  total_uses: number;
  total_chars_saved: number;
  estimated_minutes_saved: number;
  top_assets: TopAssetStat[];
  top_tags: TagCount[];
  daily_series_14d: DailyUsagePoint[];
}

export type BackupConflictPolicy = "skip" | "rename" | "overwrite";

export interface BackupRestoreReport {
  imported?: number;
  created?: number;
  renamed?: number;
  overwritten?: number;
  skipped?: number;
  total?: number;
  errors?: string[];
}
