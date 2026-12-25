//! Multi-provider async streaming LLM engine for Inkant:
//! - Unified SSE streaming client for OpenAI, Anthropic, Gemini, DeepSeek, OpenRouter, Ollama
//! - Globally shared `LazyLock<reqwest::Client>` with connection pooling & connect/read timeouts
//! - Canonical lowercase `ProviderKind::keyring_account()` identifiers
//! - Minimal borrowed-deserialization SSE delta parser + pre-allocated output buffer
//! - Concurrent Side-by-Side Arena (`tokio::task::JoinSet`) measuring TTFT, TPS, and USD cost
//! - Prompt Linter + Diff Polisher + Few-Shot `<example>` capture helper.

use std::borrow::Cow;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use inkant_core::{DiffLine, line_diff};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::task::JoinSet;

/// Shared HTTP client across all LLM completions & Arena runs: preserves TLS session cache,
/// HTTP/2 multiplexing, and connection pooling while guarding against connect/stream stalls.
static LLM_HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(8)
        .build()
        .expect("valid shared reqwest LLM client")
});

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("Provider not configured or missing API key: {0}")]
    UnconfiguredProvider(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Upstream returned HTTP {status}: {body}")]
    UpstreamStatus { status: u16, body: String },
    #[error("SSE stream parse error: {0}")]
    StreamParse(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    OpenAi,
    Anthropic,
    Gemini,
    DeepSeek,
    OpenRouter,
    Ollama,
}

impl ProviderKind {
    /// Returns the canonical lowercase OS keyring account name for this provider
    /// (e.g. `"provider:deepseek"`, `"provider:openai"`), matching frontend IPC conventions.
    pub fn keyring_account(&self) -> &'static str {
        match self {
            Self::OpenAi => "provider:openai",
            Self::Anthropic => "provider:anthropic",
            Self::Gemini => "provider:gemini",
            Self::DeepSeek => "provider:deepseek",
            Self::OpenRouter => "provider:openrouter",
            Self::Ollama => "provider:ollama",
        }
    }

    /// Returns `true` when this provider requires a BYOK API key stored in the OS keyring.
    pub fn requires_api_key(&self) -> bool {
        !matches!(self, Self::Ollama)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    pub display_name: String,
    pub provider: ProviderKind,
    pub base_url: String,
    pub input_usd_per_million: f64,
    pub output_usd_per_million: f64,
}

impl ModelProfile {
    /// Estimates total USD cost for a given input/output token count.
    pub fn estimate_cost(&self, input_tokens: usize, output_tokens: usize) -> f64 {
        (input_tokens as f64 / 1_000_000.0) * self.input_usd_per_million
            + (output_tokens as f64 / 1_000_000.0) * self.output_usd_per_million
    }
}

/// Curated 2026 default model profiles (BYOK + zero-cost local Ollama).
pub fn default_model_profiles() -> Vec<ModelProfile> {
    vec![
        ModelProfile {
            id: "deepseek-chat".into(),
            display_name: "DeepSeek Chat".into(),
            provider: ProviderKind::DeepSeek,
            base_url: "https://api.deepseek.com/v1".into(),
            input_usd_per_million: 0.27,
            output_usd_per_million: 1.10,
        },
        ModelProfile {
            id: "claude-sonnet-4-5".into(),
            display_name: "Claude Sonnet 4.5".into(),
            provider: ProviderKind::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            input_usd_per_million: 3.00,
            output_usd_per_million: 15.00,
        },
        ModelProfile {
            id: "gemini-2.5-flash".into(),
            display_name: "Gemini 2.5 Flash".into(),
            provider: ProviderKind::Gemini,
            base_url: "https://generativelanguage.googleapis.com".into(),
            input_usd_per_million: 0.15,
            output_usd_per_million: 0.60,
        },
        ModelProfile {
            id: "gpt-4.1-mini".into(),
            display_name: "GPT-4.1 mini".into(),
            provider: ProviderKind::OpenAi,
            base_url: "https://api.openai.com/v1".into(),
            input_usd_per_million: 0.40,
            output_usd_per_million: 1.60,
        },
        ModelProfile {
            id: "qwen2.5:7b".into(),
            display_name: "Ollama Local (Qwen 2.5)".into(),
            provider: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434/v1".into(),
            input_usd_per_million: 0.0,
            output_usd_per_million: 0.0,
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamMetrics {
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub tps: f64,
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: ModelProfile,
    pub api_key: Option<String>,
    pub system_prompt: Option<String>,
    pub user_prompt: String,
    pub temperature: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionResult {
    pub run_id: String,
    pub model_id: String,
    pub display_name: String,
    pub text: String,
    pub metrics: StreamMetrics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaEntryResult {
    pub model_id: String,
    pub display_name: String,
    pub ok: Option<CompletionResult>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamDeltaEvent {
    pub run_id: String,
    pub model_id: String,
    pub delta: String,
    pub done: bool,
}

/// Static diagnostic finding produced by Inkant's instant local Prompt Linter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintDiagnostic {
    pub severity: String,
    pub code: String,
    pub message: String,
    pub suggestion: String,
}

/// Result of polishing a rough prompt (either via LLM or instant local structural upgrade).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolishSuggestion {
    pub original: String,
    pub polished: String,
    pub diff: Vec<DiffLine>,
    pub diagnostics: Vec<LintDiagnostic>,
}

/// Streams a completion from any supported provider and computes live TTFT/TPS/cost metrics.
pub async fn stream_completion<F>(
    req: &CompletionRequest,
    mut on_delta: F,
) -> Result<CompletionResult, LlmError>
where
    F: FnMut(StreamDeltaEvent),
{
    let run_id = uuid::Uuid::new_v4().to_string();
    let client = &*LLM_HTTP_CLIENT;

    if req.model.provider.requires_api_key()
        && req.api_key.as_deref().unwrap_or("").trim().is_empty()
    {
        return Err(LlmError::UnconfiguredProvider(
            req.model.display_name.clone(),
        ));
    }

    let started = Instant::now();
    let response = match req.model.provider {
        ProviderKind::OpenAi
        | ProviderKind::DeepSeek
        | ProviderKind::OpenRouter
        | ProviderKind::Ollama => {
            let url = format!(
                "{}/chat/completions",
                req.model.base_url.trim_end_matches('/')
            );
            let mut messages = Vec::new();
            if let Some(sys) = &req.system_prompt
                && !sys.trim().is_empty()
            {
                messages.push(serde_json::json!({ "role": "system", "content": sys }));
            }
            messages.push(serde_json::json!({ "role": "user", "content": req.user_prompt }));

            let mut body = serde_json::json!({
                "model": req.model.id,
                "messages": messages,
                "stream": true
            });
            if let Some(temp) = req.temperature {
                body["temperature"] = serde_json::json!(temp);
            }

            let mut builder = client.post(&url).json(&body);
            if let Some(key) = &req.api_key
                && !key.is_empty()
            {
                builder = builder.bearer_auth(key);
            }
            builder.send().await?
        }
        ProviderKind::Anthropic => {
            let url = format!("{}/v1/messages", req.model.base_url.trim_end_matches('/'));
            let mut body = serde_json::json!({
                "model": req.model.id,
                "max_tokens": 2048,
                "stream": true,
                "messages": [{ "role": "user", "content": req.user_prompt }]
            });
            if let Some(sys) = &req.system_prompt
                && !sys.trim().is_empty()
            {
                body["system"] = serde_json::json!(sys);
            }
            client
                .post(&url)
                .header("x-api-key", req.api_key.as_deref().unwrap_or(""))
                .header("anthropic-version", "2023-06-01")
                .json(&body)
                .send()
                .await?
        }
        ProviderKind::Gemini => {
            let url = format!(
                "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
                req.model.base_url.trim_end_matches('/'),
                req.model.id
            );
            let mut body = serde_json::json!({
                "contents": [{ "role": "user", "parts": [{ "text": req.user_prompt }] }]
            });
            if let Some(sys) = &req.system_prompt
                && !sys.trim().is_empty()
            {
                body["systemInstruction"] = serde_json::json!({ "parts": [{ "text": sys }] });
            }
            client
                .post(&url)
                .header("x-goog-api-key", req.api_key.as_deref().unwrap_or(""))
                .json(&body)
                .send()
                .await?
        }
    };

    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        return Err(LlmError::UpstreamStatus { status, body });
    }

    let mut stream = response.bytes_stream().eventsource();
    let mut full_text = String::with_capacity(2048);
    let mut ttft_ms: Option<u64> = None;

    while let Some(event) = stream.next().await {
        let ev = event.map_err(|e| LlmError::StreamParse(e.to_string()))?;
        let data = ev.data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Some(piece) = extract_sse_delta(req.model.provider, data)
            && !piece.is_empty()
        {
            if ttft_ms.is_none() {
                ttft_ms = Some(started.elapsed().as_millis() as u64);
            }
            full_text.push_str(&piece);
            on_delta(StreamDeltaEvent {
                run_id: run_id.clone(),
                model_id: req.model.id.clone(),
                delta: piece.into_owned(),
                done: false,
            });
        }
    }

    on_delta(StreamDeltaEvent {
        run_id: run_id.clone(),
        model_id: req.model.id.clone(),
        delta: String::new(),
        done: true,
    });

    let total_ms = started.elapsed().as_millis().max(1) as u64;
    let input_tokens = estimate_tokens_heuristic(&req.user_prompt)
        + req
            .system_prompt
            .as_deref()
            .map(estimate_tokens_heuristic)
            .unwrap_or(0);
    let output_tokens = estimate_tokens_heuristic(&full_text);
    let tps = (output_tokens as f64) / (total_ms as f64 / 1000.0);
    let estimated_cost_usd = req.model.estimate_cost(input_tokens, output_tokens);

    Ok(CompletionResult {
        run_id,
        model_id: req.model.id.clone(),
        display_name: req.model.display_name.clone(),
        text: full_text,
        metrics: StreamMetrics {
            ttft_ms: ttft_ms.unwrap_or(total_ms),
            total_ms,
            tps,
            input_tokens,
            output_tokens,
            estimated_cost_usd,
        },
    })
}

#[derive(Deserialize)]
struct OpenAiChunk<'a> {
    #[serde(default, borrow)]
    choices: Vec<OpenAiChoice<'a>>,
}

#[derive(Deserialize)]
struct OpenAiChoice<'a> {
    #[serde(default, borrow)]
    delta: OpenAiDelta<'a>,
}

#[derive(Default, Deserialize)]
struct OpenAiDelta<'a> {
    #[serde(default, borrow)]
    content: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct AnthropicChunk<'a> {
    #[serde(rename = "type", default, borrow)]
    kind: Cow<'a, str>,
    #[serde(default, borrow)]
    delta: Option<AnthropicDelta<'a>>,
}

#[derive(Deserialize)]
struct AnthropicDelta<'a> {
    #[serde(default, borrow)]
    text: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct GeminiChunk<'a> {
    #[serde(default, borrow)]
    candidates: Vec<GeminiCandidate<'a>>,
}

#[derive(Deserialize)]
struct GeminiCandidate<'a> {
    #[serde(default, borrow)]
    content: Option<GeminiContent<'a>>,
}

#[derive(Deserialize)]
struct GeminiContent<'a> {
    #[serde(default, borrow)]
    parts: Vec<GeminiPart<'a>>,
}

#[derive(Deserialize)]
struct GeminiPart<'a> {
    #[serde(default, borrow)]
    text: Option<Cow<'a, str>>,
}

fn extract_sse_delta<'a>(provider: ProviderKind, json_str: &'a str) -> Option<Cow<'a, str>> {
    match provider {
        ProviderKind::OpenAi
        | ProviderKind::DeepSeek
        | ProviderKind::OpenRouter
        | ProviderKind::Ollama => {
            let chunk: OpenAiChunk<'a> = serde_json::from_str(json_str).ok()?;
            chunk.choices.into_iter().next()?.delta.content
        }
        ProviderKind::Anthropic => {
            let chunk: AnthropicChunk<'a> = serde_json::from_str(json_str).ok()?;
            if chunk.kind == "content_block_delta" {
                chunk.delta?.text
            } else {
                None
            }
        }
        ProviderKind::Gemini => {
            let chunk: GeminiChunk<'a> = serde_json::from_str(json_str).ok()?;
            chunk
                .candidates
                .into_iter()
                .next()?
                .content?
                .parts
                .into_iter()
                .next()?
                .text
        }
    }
}

/// Runs 2-4 models concurrently in a Side-by-Side Arena with per-model fault isolation.
pub async fn run_arena(requests: Vec<CompletionRequest>) -> Vec<ArenaEntryResult> {
    let mut set = JoinSet::new();
    for (idx, req) in requests.into_iter().enumerate() {
        set.spawn(async move {
            let model_id = req.model.id.clone();
            let display_name = req.model.display_name.clone();
            match stream_completion(&req, |_| {}).await {
                Ok(res) => (
                    idx,
                    ArenaEntryResult {
                        model_id,
                        display_name,
                        ok: Some(res),
                        error: None,
                    },
                ),
                Err(err) => (
                    idx,
                    ArenaEntryResult {
                        model_id,
                        display_name,
                        ok: None,
                        error: Some(err.to_string()),
                    },
                ),
            }
        });
    }

    let mut collected = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok(item) = joined {
            collected.push(item);
        }
    }
    collected.sort_by_key(|(idx, _)| *idx);
    collected.into_iter().map(|(_, r)| r).collect()
}

/// Zero-latency local Prompt Linter checking structural clarity, format constraints, and variables.
pub fn lint_prompt(text: &str) -> Vec<LintDiagnostic> {
    let mut diags = Vec::new();
    let trimmed = text.trim();
    if trimmed.chars().count() < 25 {
        diags.push(LintDiagnostic {
            severity: "warning".into(),
            code: "TOO_BRIEF".into(),
            message: "提示词过短，模型容易自由发挥导致输出不稳定".into(),
            suggestion: "补充明确角色定位、核心目标与边界约束".into(),
        });
    }
    if !trimmed.contains("{{") {
        diags.push(LintDiagnostic {
            severity: "info".into(),
            code: "NO_VARIABLES".into(),
            message: "未包含 {{ 变量 }} 填空位，复用性较低".into(),
            suggestion: "把每次会变化的内容抽成 {{ input }} 或下拉选项变量".into(),
        });
    }
    let has_format = [
        "格式", "JSON", "Markdown", "列表", "步骤", "输出", "format", "bullet",
    ]
    .iter()
    .any(|kw| trimmed.contains(kw));
    if !has_format {
        diags.push(LintDiagnostic {
            severity: "warning".into(),
            code: "MISSING_OUTPUT_CONTRACT".into(),
            message: "缺少明确的输出格式要求".into(),
            suggestion: "指定输出结构（如分点列表、代码 diff 或 JSON 字段）".into(),
        });
    }
    if trimmed.contains("简洁") && trimmed.contains("越详细越好") {
        diags.push(LintDiagnostic {
            severity: "error".into(),
            code: "CONFLICTING_CONSTRAINTS".into(),
            message: "检测到自相矛盾指令：「简洁」与「越详细越好」同时存在".into(),
            suggestion: "统一为单一清晰的篇幅与密度要求".into(),
        });
    }
    diags
}

/// Instant local structural polisher that turns a rough human idea into a structured
/// parameterized template with red/green Diff lines (works offline or before LLM call).
pub fn polish_prompt_local(rough: &str) -> PolishSuggestion {
    let diagnostics = lint_prompt(rough);
    let cleaned = rough.trim();
    let polished = if cleaned.contains("{{") && cleaned.lines().count() >= 4 {
        format!(
            "{cleaned}\n\n## 输出约束\n- 直接给出可执行结论，禁止空洞客套；\n- 若信息不足，先列出不超过 2 个关键澄清问题。\n"
        )
    } else {
        format!(
            "你是一位经验丰富的领域专家。请围绕以下目标给出高质量输出：\n\n## 核心任务\n{cleaned}\n\n## 输入内容\n{{{{ input }}}}\n\n## 输出要求\n1. 先给核心结论或可直接使用的成品；\n2. 列出 2~3 条关键依据或注意事项；\n3. 保持语言自然克制，禁止空泛套话。\n"
        )
    };
    let diff = line_diff(&format!("{cleaned}\n"), &polished);
    PolishSuggestion {
        original: cleaned.to_string(),
        polished,
        diff,
        diagnostics,
    }
}

/// Appends a winning AI output as a reusable Few-Shot `<example>` block inside a prompt.
pub fn append_few_shot_example(
    prompt_body: &str,
    sample_input: &str,
    sample_output: &str,
) -> String {
    format!(
        "{}\n\n<example>\n<input>\n{}\n</input>\n<output>\n{}\n</output>\n</example>\n",
        prompt_body.trim_end(),
        sample_input.trim(),
        sample_output.trim()
    )
}

fn estimate_tokens_heuristic(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    (cjk * 2).div_ceil(3) + other.div_ceil(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_kind_keyring_account_is_canonical_lowercase() {
        assert_eq!(ProviderKind::OpenAi.keyring_account(), "provider:openai");
        assert_eq!(
            ProviderKind::Anthropic.keyring_account(),
            "provider:anthropic"
        );
        assert_eq!(ProviderKind::Gemini.keyring_account(), "provider:gemini");
        assert_eq!(
            ProviderKind::DeepSeek.keyring_account(),
            "provider:deepseek"
        );
        assert_eq!(
            ProviderKind::OpenRouter.keyring_account(),
            "provider:openrouter"
        );
        assert_eq!(ProviderKind::Ollama.keyring_account(), "provider:ollama");
        assert!(!ProviderKind::Ollama.requires_api_key());
        assert!(ProviderKind::DeepSeek.requires_api_key());
    }

    #[test]
    fn calculates_cost_lints_polishes_and_appends_few_shot() {
        let profiles = default_model_profiles();
        assert!(profiles.len() >= 5);
        let ds = &profiles[0];
        let cost = ds.estimate_cost(10_000, 2_000);
        assert!((cost - 0.0049).abs() < 1e-9);

        let suggestion = polish_prompt_local("帮我改简历");
        assert!(suggestion.diagnostics.iter().any(|d| d.code == "TOO_BRIEF"));
        assert!(suggestion.polished.contains("{{ input }}"));
        assert!(!suggestion.diff.is_empty());

        let with_fs = append_few_shot_example("Prompt body", "rough", "polished");
        assert!(with_fs.contains("<example>"));
        assert!(with_fs.contains("<output>\npolished\n</output>"));
    }

    #[test]
    fn extracts_openai_anthropic_and_gemini_sse_deltas_including_escaped_newlines() {
        assert_eq!(
            extract_sse_delta(
                ProviderKind::OpenAi,
                r#"{"choices":[{"delta":{"content":"你好"}}]}"#
            )
            .as_deref(),
            Some("你好")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::DeepSeek,
                r#"{"choices":[{"delta":{"content":"line1\n\"quoted\""}}]}"#
            )
            .as_deref(),
            Some("line1\n\"quoted\"")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Anthropic,
                r#"{"type":"content_block_delta","delta":{"text":"Rust"}}"#
            )
            .as_deref(),
            Some("Rust")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Anthropic,
                r#"{"type":"message_start","delta":{"text":"ignored"}}"#
            ),
            None
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Gemini,
                r#"{"candidates":[{"content":{"parts":[{"text":"Inkant"}]}}]}"#
            )
            .as_deref(),
            Some("Inkant")
        );
    }
}
