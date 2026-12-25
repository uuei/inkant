export type AssetKind = "prompt" | "persona" | "skill" | "rule";

export interface VariableSpec {
  name: string;
  label?: string | null;
  type: string;
  options: string[];
  default?: string | null;
  source?: string | null;
}

export interface AssetFrontmatter {
  id: string;
  title: string;
  alias?: string | null;
  kind: AssetKind;
  tags: string[];
  description?: string | null;
  variables: VariableSpec[];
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

export interface Utf16Span {
  start: number;
  end: number;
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

export interface LintDiagnostic {
  severity: "error" | "warning" | "info" | string;
  code: string;
  message: string;
  suggestion: string;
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
}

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

export type ImportFormat = "raycast" | "cherry" | "csv" | "obsidian";

export interface GitRepoPreview {
  repo_path: string;
  branch: string;
  diff_bytes: number;
  diff_preview: string;
}

export interface PinnedGitProject {
  name: string;
  path: string;
  branch: string;
  sampleDiff: string;
}
