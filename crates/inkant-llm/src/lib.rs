//! Multi-provider async streaming LLM engine for Inkant:
//! - Unified SSE streaming client for OpenAI, Anthropic, Gemini, DeepSeek, OpenRouter, Ollama
//! - Globally shared `LazyLock<reqwest::Client>` with connection pooling & connect/read timeouts
//! - Millisecond-responsive cancellable streaming (`stream_completion_cancellable`) with
//!   0ms first-token push, 20ms delta coalescing, TTFT-phase TCP drop, and 512 KiB output cap
//! - Hardened SSE protocol parser (filters Gemini `thought: true` parts, concatenates multi-part
//!   chunks, detects HTTP 200 SSE stream `error` payloads across all providers, forwards `temperature`)
//! - Concurrent streaming Side-by-Side Arena (`run_arena_streaming`) with per-model fault isolation
//! - Instant 10-rule Prompt Health Linter (`evaluate_prompt_health`) + idempotent Diff Polisher
//!   + Few-Shot `<example>` capture helper.

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use inkant_core::{DiffLine, line_diff};
use inkant_security::SensitiveFinding;
use inkant_template::TemplateHealthReport;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// Hard upper bound (512 KiB) on accumulated completion output bytes per stream to prevent OOM (#41 High#4).
pub const MAX_COMPLETION_BYTES: usize = 512 * 1024;
/// Coalescing window applied after the first token to avoid overwhelming WebView IPC at 200+ tok/s.
const DELTA_COALESCE_WINDOW: Duration = Duration::from_millis(20);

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
    #[error("Upstream SSE stream error: {0}")]
    UpstreamStreamError(String),
    #[error("Completion output exceeded maximum size limit ({0} bytes)")]
    OutputTooLarge(usize),
    #[error("Completion cancelled by caller")]
    Cancelled,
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

/// Returns the approximate context window size (in tokens) for a known model profile.
fn context_window_for_model(model_id: &str) -> usize {
    match model_id {
        "deepseek-chat" => 128_000,
        "claude-sonnet-4-5" => 200_000,
        "gemini-2.5-flash" => 1_000_000,
        "gpt-4.1-mini" => 1_000_000,
        "qwen2.5:7b" => 32_768,
        _ => 128_000,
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
    #[serde(default)]
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaEntryResult {
    pub model_id: String,
    pub display_name: String,
    pub ok: Option<CompletionResult>,
    pub error: Option<String>,
}

/// Legacy delta event emitted by [`stream_completion`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamDeltaEvent {
    pub run_id: String,
    pub model_id: String,
    pub delta: String,
    pub done: bool,
}

/// Real-time structured streaming event pushed over Tauri IPC channels (`#39 P0-1`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "camelCase")]
pub enum LlmStreamEvent {
    Started {
        run_id: String,
        model_id: String,
        display_name: String,
    },
    Delta {
        run_id: String,
        model_id: String,
        delta: String,
        ttft_ms: u64,
        elapsed_ms: u64,
        output_tokens: usize,
        tps: f64,
        estimated_cost_usd: f64,
    },
    Finished {
        run_id: String,
        model_id: String,
        result: CompletionResult,
    },
    Error {
        run_id: String,
        model_id: String,
        message: String,
    },
}

/// One-click remediation action attached to a [`LintDiagnostic`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LintQuickFix {
    AddUndeclaredVar(String),
    RemoveUnusedVar(String),
    RedactSensitive,
    AppendOutputContract,
}

/// Static diagnostic finding produced by Inkant's instant local Prompt Linter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintDiagnostic {
    pub severity: String,
    pub code: String,
    pub message: String,
    pub suggestion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_fix: Option<LintQuickFix>,
}

/// Per-model input cost & context-window footprint estimate returned in [`PromptHealthReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCostEstimate {
    pub model_id: String,
    pub display_name: String,
    pub provider: ProviderKind,
    pub input_tokens: usize,
    pub single_call_usd: f64,
    pub per_1k_calls_usd: f64,
    pub context_window: usize,
    pub context_ratio: f64,
}

/// Comprehensive 0-100 health score, diagnostics, quick fixes, and multi-model cost radar
/// returned by [`evaluate_prompt_health`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptHealthReport {
    pub score: u8,
    pub grade: String,
    pub diagnostics: Vec<LintDiagnostic>,
    pub cost_estimates: Vec<ModelCostEstimate>,
    pub fast_tokens: usize,
    pub dangling_includes: Vec<String>,
    pub cyclic_includes: Vec<String>,
    pub undeclared_vars: Vec<String>,
    pub unused_vars: Vec<String>,
    pub syntax_error: Option<String>,
    pub resolved_includes: Vec<String>,
}

/// Result of polishing a rough prompt (either via LLM or instant local structural upgrade).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolishSuggestion {
    pub original: String,
    pub polished: String,
    pub diff: Vec<DiffLine>,
    pub diagnostics: Vec<LintDiagnostic>,
}

fn build_provider_request_body(req: &CompletionRequest) -> (String, serde_json::Value) {
    match req.model.provider {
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
            (url, body)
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
            if let Some(temp) = req.temperature {
                body["temperature"] = serde_json::json!(temp);
            }
            (url, body)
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
            if let Some(temp) = req.temperature {
                body["generationConfig"] = serde_json::json!({ "temperature": temp });
            }
            (url, body)
        }
    }
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        match cancel_rx.changed().await {
            Ok(()) => {
                if *cancel_rx.borrow() {
                    return;
                }
            }
            Err(_) => {
                // Sender dropped without signalling cancellation: remain pending rather than
                // spuriously cancelling an active stream.
                std::future::pending::<()>().await;
            }
        }
    }
}

fn build_completion_result(
    run_id: String,
    req: &CompletionRequest,
    full_text: String,
    input_tokens: usize,
    ttft_ms: Option<u64>,
    started: Instant,
    cancelled: bool,
) -> CompletionResult {
    let total_ms = started.elapsed().as_millis().max(1) as u64;
    let output_tokens = estimate_tokens_heuristic(&full_text);
    let tps = (output_tokens as f64) / (total_ms as f64 / 1000.0);
    let estimated_cost_usd = req.model.estimate_cost(input_tokens, output_tokens);

    CompletionResult {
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
        cancelled,
    }
}

/// Streams a completion with real-time [`LlmStreamEvent`] push and millisecond-level cancellation:
/// - Wraps both HTTP `send()` (TTFT phase) and SSE `stream.next()` in `tokio::select! { biased; ... }`
/// - Pushes the first token with 0ms delay and coalesces subsequent deltas in 20ms windows
/// - On cancellation, drops the TCP stream immediately while preserving all generated text & metrics (`cancelled: true`)
/// - Enforces [`MAX_COMPLETION_BYTES`] (512 KiB) and surfaces HTTP 200 SSE stream errors cleanly.
pub async fn stream_completion_cancellable<F>(
    run_id: String,
    req: &CompletionRequest,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_event: F,
) -> Result<CompletionResult, LlmError>
where
    F: FnMut(LlmStreamEvent),
{
    let client = &*LLM_HTTP_CLIENT;
    let model_id = req.model.id.clone();

    if req.model.provider.requires_api_key()
        && req.api_key.as_deref().unwrap_or("").trim().is_empty()
    {
        let err = LlmError::UnconfiguredProvider(req.model.display_name.clone());
        on_event(LlmStreamEvent::Error {
            run_id,
            model_id,
            message: err.to_string(),
        });
        return Err(err);
    }

    on_event(LlmStreamEvent::Started {
        run_id: run_id.clone(),
        model_id: model_id.clone(),
        display_name: req.model.display_name.clone(),
    });

    let started = Instant::now();
    let input_tokens = estimate_tokens_heuristic(&req.user_prompt)
        + req
            .system_prompt
            .as_deref()
            .map(estimate_tokens_heuristic)
            .unwrap_or(0);

    let (url, body) = build_provider_request_body(req);
    let req_builder = match req.model.provider {
        ProviderKind::OpenAi
        | ProviderKind::DeepSeek
        | ProviderKind::OpenRouter
        | ProviderKind::Ollama => {
            let mut b = client.post(&url).json(&body);
            if let Some(key) = &req.api_key
                && !key.is_empty()
            {
                b = b.bearer_auth(key);
            }
            b
        }
        ProviderKind::Anthropic => client
            .post(&url)
            .header("x-api-key", req.api_key.as_deref().unwrap_or(""))
            .header("anthropic-version", "2023-06-01")
            .json(&body),
        ProviderKind::Gemini => client
            .post(&url)
            .header("x-goog-api-key", req.api_key.as_deref().unwrap_or(""))
            .json(&body),
    };

    let response = tokio::select! {
        biased;
        _ = wait_for_cancel(&mut cancel_rx) => {
            let result = build_completion_result(run_id.clone(), req, String::new(), input_tokens, None, started, true);
            on_event(LlmStreamEvent::Finished {
                run_id,
                model_id,
                result: result.clone(),
            });
            return Ok(result);
        }
        res = req_builder.send() => {
            match res {
                Ok(r) => r,
                Err(err) => {
                    on_event(LlmStreamEvent::Error {
                        run_id,
                        model_id,
                        message: err.to_string(),
                    });
                    return Err(LlmError::Http(err));
                }
            }
        }
    };

    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel_rx) => {
                let result = build_completion_result(run_id.clone(), req, String::new(), input_tokens, None, started, true);
                on_event(LlmStreamEvent::Finished {
                    run_id,
                    model_id,
                    result: result.clone(),
                });
                return Ok(result);
            }
            text = response.text() => text.unwrap_or_default(),
        };
        let err = LlmError::UpstreamStatus { status, body };
        on_event(LlmStreamEvent::Error {
            run_id,
            model_id,
            message: err.to_string(),
        });
        return Err(err);
    }

    let mut stream = response.bytes_stream().eventsource();
    let mut full_text = String::with_capacity(2048);
    let mut pending_delta = String::new();
    let mut ttft_ms: Option<u64> = None;
    let mut first_emitted = false;
    let mut last_flush = Instant::now();
    let mut cancelled = false;

    let flush_pending = |pending: &mut String,
                         full: &str,
                         ttft: Option<u64>,
                         last_flush_ts: &mut Instant,
                         cb: &mut F| {
        if pending.is_empty() {
            return;
        }
        let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
        let output_tokens = estimate_tokens_heuristic(full);
        let tps = (output_tokens as f64) / (elapsed_ms as f64 / 1000.0);
        let estimated_cost_usd = req.model.estimate_cost(input_tokens, output_tokens);
        cb(LlmStreamEvent::Delta {
            run_id: run_id.clone(),
            model_id: model_id.clone(),
            delta: std::mem::take(pending),
            ttft_ms: ttft.unwrap_or(elapsed_ms),
            elapsed_ms,
            output_tokens,
            tps,
            estimated_cost_usd,
        });
        *last_flush_ts = Instant::now();
    };

    loop {
        let flush_deadline = tokio::time::Instant::from_std(last_flush + DELTA_COALESCE_WINDOW);
        let has_pending = !pending_delta.is_empty();

        tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel_rx) => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep_until(flush_deadline), if has_pending => {
                flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
            }
            maybe_event = stream.next() => {
                let Some(event) = maybe_event else {
                    break;
                };
                let ev = match event {
                    Ok(ev) => ev,
                    Err(e) => {
                        flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
                        let err = LlmError::StreamParse(e.to_string());
                        on_event(LlmStreamEvent::Error {
                            run_id,
                            model_id,
                            message: err.to_string(),
                        });
                        return Err(err);
                    }
                };
                let data = ev.data.trim();
                let is_error_event = ev.event.eq_ignore_ascii_case("error");
                if data == "[DONE]" && !is_error_event {
                    break;
                }
                if data.is_empty() {
                    if is_error_event {
                        flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
                        let err = LlmError::UpstreamStreamError("upstream SSE error event".to_string());
                        on_event(LlmStreamEvent::Error {
                            run_id,
                            model_id,
                            message: err.to_string(),
                        });
                        return Err(err);
                    }
                    continue;
                }
                let piece_opt = match extract_sse_delta(req.model.provider, data) {
                    Ok(p) => {
                        if is_error_event {
                            flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
                            let msg = if let Ok(val) = serde_json::from_str::<serde_json::Value>(data) {
                                format_sse_error_value(&val)
                            } else {
                                data.to_string()
                            };
                            let err = LlmError::UpstreamStreamError(msg);
                            on_event(LlmStreamEvent::Error {
                                run_id,
                                model_id,
                                message: err.to_string(),
                            });
                            return Err(err);
                        }
                        p
                    }
                    Err(err) => {
                        flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
                        on_event(LlmStreamEvent::Error {
                            run_id,
                            model_id,
                            message: err.to_string(),
                        });
                        return Err(err);
                    }
                };
                if let Some(piece) = piece_opt
                    && !piece.is_empty()
                {
                    if full_text.len().saturating_add(piece.len()) > MAX_COMPLETION_BYTES {
                        flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
                        let err = LlmError::OutputTooLarge(MAX_COMPLETION_BYTES);
                        on_event(LlmStreamEvent::Error {
                            run_id,
                            model_id,
                            message: err.to_string(),
                        });
                        return Err(err);
                    }
                    if ttft_ms.is_none() {
                        ttft_ms = Some(started.elapsed().as_millis() as u64);
                    }
                    full_text.push_str(&piece);
                    pending_delta.push_str(&piece);

                    if !first_emitted || last_flush.elapsed() >= DELTA_COALESCE_WINDOW {
                        first_emitted = true;
                        flush_pending(&mut pending_delta, &full_text, ttft_ms, &mut last_flush, &mut on_event);
                    }
                }
            }
        }
    }

    flush_pending(
        &mut pending_delta,
        &full_text,
        ttft_ms,
        &mut last_flush,
        &mut on_event,
    );

    let result = build_completion_result(
        run_id.clone(),
        req,
        full_text,
        input_tokens,
        ttft_ms,
        started,
        cancelled,
    );
    on_event(LlmStreamEvent::Finished {
        run_id,
        model_id,
        result: result.clone(),
    });
    Ok(result)
}

/// Streams a completion from any supported provider and computes live TTFT/TPS/cost metrics.
/// Thin backwards-compatible wrapper over [`stream_completion_cancellable`].
pub async fn stream_completion<F>(
    req: &CompletionRequest,
    mut on_delta: F,
) -> Result<CompletionResult, LlmError>
where
    F: FnMut(StreamDeltaEvent),
{
    let run_id = uuid::Uuid::new_v4().to_string();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    stream_completion_cancellable(run_id, req, cancel_rx, |ev| match ev {
        LlmStreamEvent::Delta {
            run_id,
            model_id,
            delta,
            ..
        } => {
            on_delta(StreamDeltaEvent {
                run_id,
                model_id,
                delta,
                done: false,
            });
        }
        LlmStreamEvent::Finished {
            run_id, model_id, ..
        } => {
            on_delta(StreamDeltaEvent {
                run_id,
                model_id,
                delta: String::new(),
                done: true,
            });
        }
        LlmStreamEvent::Started { .. } | LlmStreamEvent::Error { .. } => {}
    })
    .await
}

#[derive(Deserialize)]
struct OpenAiChunk<'a> {
    #[serde(default, borrow)]
    choices: Vec<OpenAiChoice<'a>>,
    #[serde(default)]
    error: Option<serde_json::Value>,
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
    #[serde(default)]
    error: Option<serde_json::Value>,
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
    #[serde(default)]
    error: Option<serde_json::Value>,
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
    #[serde(default)]
    thought: bool,
}

fn format_sse_error_value(val: &serde_json::Value) -> String {
    let raw = if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
        if let Some(kind) = val.get("type").and_then(|v| v.as_str()) {
            format!("{kind}: {msg}")
        } else if let Some(code) = val.get("code") {
            format!("[{code}] {msg}")
        } else {
            msg.to_string()
        }
    } else if let Some(s) = val.as_str() {
        s.to_string()
    } else {
        val.to_string()
    };
    if raw.len() > 512 {
        let cut = raw.floor_char_boundary(512);
        format!("{}…", &raw[..cut])
    } else {
        raw
    }
}

fn extract_sse_delta<'a>(
    provider: ProviderKind,
    json_str: &'a str,
) -> Result<Option<Cow<'a, str>>, LlmError> {
    match provider {
        ProviderKind::OpenAi
        | ProviderKind::DeepSeek
        | ProviderKind::OpenRouter
        | ProviderKind::Ollama => {
            let Ok(chunk) = serde_json::from_str::<OpenAiChunk<'a>>(json_str) else {
                return Ok(None);
            };
            if let Some(err_val) = chunk.error {
                return Err(LlmError::UpstreamStreamError(format_sse_error_value(
                    &err_val,
                )));
            }
            Ok(chunk
                .choices
                .into_iter()
                .next()
                .and_then(|c| c.delta.content))
        }
        ProviderKind::Anthropic => {
            let Ok(chunk) = serde_json::from_str::<AnthropicChunk<'a>>(json_str) else {
                return Ok(None);
            };
            if chunk.kind == "error" || chunk.error.is_some() {
                let msg = chunk
                    .error
                    .as_ref()
                    .map(format_sse_error_value)
                    .unwrap_or_else(|| json_str.to_string());
                return Err(LlmError::UpstreamStreamError(msg));
            }
            if chunk.kind == "content_block_delta" {
                Ok(chunk.delta.and_then(|d| d.text))
            } else {
                Ok(None)
            }
        }
        ProviderKind::Gemini => {
            let Ok(chunk) = serde_json::from_str::<GeminiChunk<'a>>(json_str) else {
                return Ok(None);
            };
            if let Some(err_val) = chunk.error {
                return Err(LlmError::UpstreamStreamError(format_sse_error_value(
                    &err_val,
                )));
            }
            let Some(parts) = chunk
                .candidates
                .into_iter()
                .next()
                .and_then(|c| c.content)
                .map(|c| c.parts)
            else {
                return Ok(None);
            };

            let mut visible: Vec<Cow<'a, str>> = Vec::new();
            for part in parts {
                if part.thought {
                    continue;
                }
                if let Some(text) = part.text
                    && !text.is_empty()
                {
                    visible.push(text);
                }
            }
            match visible.len() {
                0 => Ok(None),
                1 => Ok(visible.into_iter().next()),
                _ => {
                    let mut combined = String::with_capacity(visible.iter().map(|s| s.len()).sum());
                    for piece in visible {
                        combined.push_str(&piece);
                    }
                    Ok(Some(Cow::Owned(combined)))
                }
            }
        }
    }
}

/// Runs 2-4 models concurrently in a real-time streaming Side-by-Side Arena with shared
/// cancellation and per-model fault isolation (`#39 P0-1`).
pub async fn run_arena_streaming(
    run_id: String,
    requests: Vec<CompletionRequest>,
    cancel_rx: watch::Receiver<bool>,
    on_event: Arc<dyn Fn(LlmStreamEvent) + Send + Sync>,
) -> Vec<ArenaEntryResult> {
    let mut set = JoinSet::new();
    for (idx, req) in requests.into_iter().enumerate() {
        let rid = run_id.clone();
        let rx = cancel_rx.clone();
        let cb = Arc::clone(&on_event);
        set.spawn(async move {
            let model_id = req.model.id.clone();
            let display_name = req.model.display_name.clone();
            match stream_completion_cancellable(rid, &req, rx, move |ev| cb(ev)).await {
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

/// Runs 2-4 models concurrently in a Side-by-Side Arena with per-model fault isolation.
/// Thin backwards-compatible wrapper over [`run_arena_streaming`].
pub async fn run_arena(requests: Vec<CompletionRequest>) -> Vec<ArenaEntryResult> {
    let run_id = uuid::Uuid::new_v4().to_string();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    run_arena_streaming(run_id, requests, cancel_rx, Arc::new(|_| {})).await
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
            quick_fix: None,
        });
    }
    if !trimmed.contains("{{") {
        diags.push(LintDiagnostic {
            severity: "info".into(),
            code: "NO_VARIABLES".into(),
            message: "未包含 {{ 变量 }} 填空位，复用性较低".into(),
            suggestion: "把每次会变化的内容抽成 {{ input }} 或下拉选项变量".into(),
            quick_fix: None,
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
            quick_fix: Some(LintQuickFix::AppendOutputContract),
        });
    }
    if trimmed.contains("简洁") && trimmed.contains("越详细越好") {
        diags.push(LintDiagnostic {
            severity: "error".into(),
            code: "CONFLICTING_CONSTRAINTS".into(),
            message: "检测到自相矛盾指令：「简洁」与「越详细越好」同时存在".into(),
            suggestion: "统一为单一清晰的篇幅与密度要求".into(),
            quick_fix: None,
        });
    }
    diags
}

/// Evaluates a prompt across 10 static engineering rules, producing a 0–100 health score,
/// `A/B/C/D` grade, actionable [`LintQuickFix`] diagnostics, and single/1k-call cost radar
/// across all 5 default model profiles (`#39 P0-3`).
pub fn evaluate_prompt_health(
    body: &str,
    tmpl: &TemplateHealthReport,
    sensitive: &[SensitiveFinding],
) -> PromptHealthReport {
    let mut score: i32 = 100;
    let mut diagnostics: Vec<LintDiagnostic> = Vec::new();

    // Rule 1: Template syntax error (-35)
    if let Some(ref syntax_err) = tmpl.syntax_error {
        score -= 35;
        diagnostics.push(LintDiagnostic {
            severity: "error".into(),
            code: "TEMPLATE_SYNTAX_ERROR".into(),
            message: format!("模板语法错误：{syntax_err}"),
            suggestion: "修复未闭合的 `{{ ... }}` 或 `{% ... %}` 语法标记".into(),
            quick_fix: None,
        });
    }

    // Rule 2: Sensitive data detected (-30)
    if !sensitive.is_empty() {
        score -= 30;
        let previews: Vec<&str> = sensitive
            .iter()
            .take(3)
            .map(|s| s.preview.as_str())
            .collect();
        diagnostics.push(LintDiagnostic {
            severity: "error".into(),
            code: "SENSITIVE_DATA_DETECTED".into(),
            message: format!(
                "检测到 {} 处疑似密钥/隐私信息（{}）",
                sensitive.len(),
                previews.join("、")
            ),
            suggestion: "一键脱敏替换敏感片段，或改用变量占位符运行时注入".into(),
            quick_fix: Some(LintQuickFix::RedactSensitive),
        });
    }

    // Rule 3: Dangling or cyclic @include (-25)
    if !tmpl.dangling_includes.is_empty() || !tmpl.cyclic_includes.is_empty() {
        score -= 25;
        for slug in &tmpl.dangling_includes {
            diagnostics.push(LintDiagnostic {
                severity: "error".into(),
                code: "DANGLING_INCLUDE".into(),
                message: format!("引用了不存在的卡片：`@include({slug})`"),
                suggestion: "检查卡片 ID 拼写，或先创建对应 Rule/Skill 资产".into(),
                quick_fix: None,
            });
        }
        for slug in &tmpl.cyclic_includes {
            diagnostics.push(LintDiagnostic {
                severity: "error".into(),
                code: "CYCLIC_INCLUDE".into(),
                message: format!("检测到循环引用：`@include({slug})`"),
                suggestion: "打破循环依赖以保持组合 DAG 无环".into(),
                quick_fix: None,
            });
        }
    }

    // Rules 4, 5, 6, 9 from structural linter
    for diag in lint_prompt(body) {
        match diag.code.as_str() {
            "CONFLICTING_CONSTRAINTS" => score -= 15,
            "MISSING_OUTPUT_CONTRACT" => score -= 10,
            "TOO_BRIEF" => score -= 10,
            "NO_VARIABLES" => score -= 3,
            _ => {}
        }
        diagnostics.push(diag);
    }

    // Rule 7: Undeclared variables (-8 each)
    for var in &tmpl.undeclared_vars {
        score -= 8;
        diagnostics.push(LintDiagnostic {
            severity: "warning".into(),
            code: "UNDECLARED_VARIABLE".into(),
            message: format!("正文使用了未声明变量 `{{{{ {var} }}}}`"),
            suggestion: "将其收录至 Frontmatter 变量胶囊，可配置中文标题、选项与默认值".into(),
            quick_fix: Some(LintQuickFix::AddUndeclaredVar(var.clone())),
        });
    }

    // Rule 8: Unused declared variables (-4 each)
    for var in &tmpl.unused_vars {
        score -= 4;
        diagnostics.push(LintDiagnostic {
            severity: "info".into(),
            code: "UNUSED_VARIABLE".into(),
            message: format!("Frontmatter 声明了未使用的变量 `{var}`"),
            suggestion: "从变量列表移除冗余声明，或在正文中插入该变量占位符".into(),
            quick_fix: Some(LintQuickFix::RemoveUnusedVar(var.clone())),
        });
    }

    // Rule 10: Long prompt > 4,000 tokens (-5)
    if tmpl.fast_tokens > 4_000 {
        score -= 5;
        diagnostics.push(LintDiagnostic {
            severity: "info".into(),
            code: "PROMPT_TOO_LONG".into(),
            message: format!(
                "提示词约 {} tokens（超过 4,000 tokens 建议阈值）",
                tmpl.fast_tokens
            ),
            suggestion: "将通用规则或参考背景拆分为独立 Rule/Skill 卡片并通过 @include(slug) 复用"
                .into(),
            quick_fix: None,
        });
    }

    let clamped = score.clamp(0, 100) as u8;
    let grade = match clamped {
        90..=100 => "A",
        75..=89 => "B",
        60..=74 => "C",
        _ => "D",
    }
    .to_string();

    let input_tokens = tmpl.fast_tokens;
    let cost_estimates: Vec<ModelCostEstimate> = default_model_profiles()
        .into_iter()
        .map(|profile| {
            let context_window = context_window_for_model(&profile.id);
            let single_call_usd = profile.estimate_cost(input_tokens, 0);
            let per_1k_calls_usd = single_call_usd * 1000.0;
            let context_ratio = ((input_tokens as f64) / (context_window as f64)).min(1.0);
            ModelCostEstimate {
                model_id: profile.id,
                display_name: profile.display_name,
                provider: profile.provider,
                input_tokens,
                single_call_usd,
                per_1k_calls_usd,
                context_window,
                context_ratio,
            }
        })
        .collect();

    PromptHealthReport {
        score: clamped,
        grade,
        diagnostics,
        cost_estimates,
        fast_tokens: tmpl.fast_tokens,
        dangling_includes: tmpl.dangling_includes.clone(),
        cyclic_includes: tmpl.cyclic_includes.clone(),
        undeclared_vars: tmpl.undeclared_vars.clone(),
        unused_vars: tmpl.unused_vars.clone(),
        syntax_error: tmpl.syntax_error.clone(),
        resolved_includes: tmpl.resolved_includes.clone(),
    }
}

/// Instant local structural polisher that turns a rough human idea into a structured
/// parameterized template with red/green Diff lines (works offline or before LLM call).
/// Idempotent: calling it again on a prompt that already contains `## 输出约束` or
/// `## 输出要求` never appends duplicate sections (#41 Med#8).
pub fn polish_prompt_local(rough: &str) -> PolishSuggestion {
    let diagnostics = lint_prompt(rough);
    let cleaned = rough.trim();
    let polished = if cleaned.contains("{{") && cleaned.lines().count() >= 4 {
        if cleaned.contains("## 输出约束") || cleaned.contains("## 输出要求") {
            format!("{cleaned}\n")
        } else {
            format!(
                "{cleaned}\n\n## 输出约束\n- 直接给出可执行结论，禁止空洞客套；\n- 若信息不足，先列出不超过 2 个关键澄清问题。\n"
            )
        }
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
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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
    fn calculates_cost_lints_polishes_idempotently_and_appends_few_shot() {
        let profiles = default_model_profiles();
        assert!(profiles.len() >= 5);
        let ds = &profiles[0];
        let cost = ds.estimate_cost(10_000, 2_000);
        assert!((cost - 0.0049).abs() < 1e-9);

        let suggestion = polish_prompt_local("帮我改简历");
        assert!(suggestion.diagnostics.iter().any(|d| d.code == "TOO_BRIEF"));
        assert!(suggestion.polished.contains("{{ input }}"));
        assert!(!suggestion.diff.is_empty());

        // Idempotency: re-polishing an already structured prompt must NEVER duplicate `## 输出约束` (#41 Med#8)
        let structured = "你是首席架构师。\n请分析 {{ code }}。\n给出步骤列表。\n输出 Diff。";
        let once = polish_prompt_local(structured);
        assert_eq!(once.polished.matches("## 输出约束").count(), 1);
        let twice = polish_prompt_local(&once.polished);
        assert_eq!(twice.polished.matches("## 输出约束").count(), 1);
        assert_eq!(once.polished, twice.polished);

        let with_fs = append_few_shot_example("Prompt body", "rough", "polished");
        assert!(with_fs.contains("<example>"));
        assert!(with_fs.contains("<output>\npolished\n</output>"));
    }

    #[test]
    fn forwards_temperature_to_openai_anthropic_and_gemini_bodies() {
        for (provider, expected_path) in [
            (ProviderKind::OpenAi, "temperature"),
            (ProviderKind::Anthropic, "temperature"),
            (ProviderKind::Gemini, "generationConfig"),
        ] {
            let req = CompletionRequest {
                model: ModelProfile {
                    id: "test-model".into(),
                    display_name: "Test".into(),
                    provider,
                    base_url: "https://api.example.com".into(),
                    input_usd_per_million: 0.0,
                    output_usd_per_million: 0.0,
                },
                api_key: Some("sk-test".into()),
                system_prompt: Some("sys".into()),
                user_prompt: "hi".into(),
                temperature: Some(0.25),
            };
            let (_url, body) = build_provider_request_body(&req);
            if expected_path == "generationConfig" {
                assert_eq!(body["generationConfig"]["temperature"], 0.25);
            } else {
                assert_eq!(body["temperature"], 0.25);
            }
        }
    }

    #[test]
    fn extracts_sse_deltas_skips_gemini_thought_concatenates_parts_and_surfaces_stream_errors() {
        assert_eq!(
            extract_sse_delta(
                ProviderKind::OpenAi,
                r#"{"choices":[{"delta":{"content":"你好"}}]}"#
            )
            .unwrap()
            .as_deref(),
            Some("你好")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::DeepSeek,
                r#"{"choices":[{"delta":{"content":"line1\n\"quoted\""}}]}"#
            )
            .unwrap()
            .as_deref(),
            Some("line1\n\"quoted\"")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Anthropic,
                r#"{"type":"content_block_delta","delta":{"text":"Rust"}}"#
            )
            .unwrap()
            .as_deref(),
            Some("Rust")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Anthropic,
                r#"{"type":"message_start","delta":{"text":"ignored"}}"#
            )
            .unwrap(),
            None
        );

        // Gemini thinking part (`thought: true`) MUST be skipped, and multiple non-thought parts concatenated!
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Gemini,
                r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"secret chain of thought"},{"text":"Hello "},{"text":"Inkant!"}]}}]}"#
            )
            .unwrap()
            .as_deref(),
            Some("Hello Inkant!")
        );
        assert_eq!(
            extract_sse_delta(
                ProviderKind::Gemini,
                r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"only thinking"}]}}]}"#
            )
            .unwrap(),
            None
        );

        // HTTP 200 SSE stream error objects MUST return Err(LlmError::UpstreamStreamError) (#41 High#4)
        for (provider, payload) in [
            (
                ProviderKind::Anthropic,
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            ),
            (
                ProviderKind::OpenRouter,
                r#"{"error":{"code":429,"message":"Rate limit exceeded"}}"#,
            ),
            (
                ProviderKind::Gemini,
                r#"{"error":{"code":503,"message":"Service unavailable"}}"#,
            ),
        ] {
            let res = extract_sse_delta(provider, payload);
            assert!(
                matches!(res, Err(LlmError::UpstreamStreamError(_))),
                "expected UpstreamStreamError for {provider:?}, got {res:?}"
            );
        }
    }

    #[test]
    fn llm_stream_event_serializes_with_exact_ipc_contract() {
        let started = serde_json::to_value(LlmStreamEvent::Started {
            run_id: "r1".into(),
            model_id: "deepseek-chat".into(),
            display_name: "DeepSeek Chat".into(),
        })
        .unwrap();
        assert_eq!(started["event"], "started");
        assert_eq!(started["data"]["run_id"], "r1");
        assert_eq!(started["data"]["model_id"], "deepseek-chat");
        assert_eq!(started["data"]["display_name"], "DeepSeek Chat");

        let delta = serde_json::to_value(LlmStreamEvent::Delta {
            run_id: "r1".into(),
            model_id: "deepseek-chat".into(),
            delta: "hi".into(),
            ttft_ms: 42,
            elapsed_ms: 100,
            output_tokens: 5,
            tps: 50.0,
            estimated_cost_usd: 0.0001,
        })
        .unwrap();
        assert_eq!(delta["event"], "delta");
        assert_eq!(delta["data"]["ttft_ms"], 42);
        assert_eq!(delta["data"]["output_tokens"], 5);
    }

    #[test]
    fn evaluates_10_rule_prompt_health_score_grade_quick_fixes_and_cost_radar() {
        let clean_tmpl = TemplateHealthReport {
            syntax_error: None,
            dangling_includes: vec![],
            cyclic_includes: vec![],
            undeclared_vars: vec![],
            unused_vars: vec![],
            fast_tokens: 120,
            resolved_includes: vec![],
        };
        let clean = evaluate_prompt_health(
            "你是一位资深 Rust 架构师，请审查以下代码并以分点列表格式输出修复建议：\n{{ code }}",
            &clean_tmpl,
            &[],
        );
        assert_eq!(clean.score, 100);
        assert_eq!(clean.grade, "A");
        assert!(clean.diagnostics.is_empty());
        assert_eq!(clean.cost_estimates.len(), 5);
        assert!(clean.cost_estimates[0].single_call_usd > 0.0);
        assert_eq!(clean.cost_estimates[4].single_call_usd, 0.0); // Ollama local

        // Broken template with sensitive finding, dangling include, undeclared & unused vars, and >4k tokens
        let findings = inkant_security::scan_sensitive_data(
            "key=sk-ant-1234567890abcdefghij123456 请简洁且越详细越好",
        );
        let bad_tmpl = TemplateHealthReport {
            syntax_error: None,
            dangling_includes: vec!["missing-rule".into()],
            cyclic_includes: vec![],
            undeclared_vars: vec!["foo".into()],
            unused_vars: vec!["bar".into()],
            fast_tokens: 4_500,
            resolved_includes: vec![],
        };
        let report = evaluate_prompt_health("请简洁且越详细越好 {{ foo }}", &bad_tmpl, &findings);
        assert!(report.score < 40);
        assert_eq!(report.grade, "D");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.quick_fix == Some(LintQuickFix::RedactSensitive))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.quick_fix == Some(LintQuickFix::AddUndeclaredVar("foo".into())))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.quick_fix == Some(LintQuickFix::RemoveUnusedVar("bar".into())))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.quick_fix == Some(LintQuickFix::AppendOutputContract))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code == "PROMPT_TOO_LONG")
        );
    }

    #[tokio::test]
    async fn stream_completion_cancellable_supports_ttft_cancel_midstream_preserve_and_arena() {
        // 1. Mock SSE server that streams 2 fast chunks, pauses 2s, then sends a 3rd chunk.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 2048];
                    let _ = socket.read(&mut req_buf).await;
                    let req_str = String::from_utf8_lossy(&req_buf);
                    if req_str.contains("HANG_TTFT") {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        return;
                    }
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
                    let _ = socket.write_all(headers.as_bytes()).await;
                    let write_chunk = |data: &str| format!("{:x}\r\n{data}\r\n", data.len());
                    let ev1 = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n";
                    let _ = socket.write_all(write_chunk(ev1).as_bytes()).await;
                    let _ = socket.flush().await;

                    if req_str.contains("PAUSE_MIDSTREAM") {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        return;
                    }

                    let ev2 = "data: {\"choices\":[{\"delta\":{\"content\":\"World\"}}]}\n\ndata: [DONE]\n\n";
                    let _ = socket.write_all(write_chunk(ev2).as_bytes()).await;
                    let _ = socket.write_all(b"0\r\n\r\n").await;
                    let _ = socket.flush().await;
                });
            }
        });

        let make_req = |prompt: &str| CompletionRequest {
            model: ModelProfile {
                id: "mock-model".into(),
                display_name: "Mock Model".into(),
                provider: ProviderKind::Ollama,
                base_url: format!("http://{addr}/v1"),
                input_usd_per_million: 0.0,
                output_usd_per_million: 0.0,
            },
            api_key: None,
            system_prompt: None,
            user_prompt: prompt.into(),
            temperature: Some(0.1),
        };

        // Case A: TTFT-phase cancellation aborts within milliseconds without waiting 5s!
        let (tx_ttft, rx_ttft) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = tx_ttft.send(true);
        });
        let t0 = Instant::now();
        let res_ttft = stream_completion_cancellable(
            "run-ttft".into(),
            &make_req("HANG_TTFT"),
            rx_ttft,
            |_| {},
        )
        .await
        .expect("cancelled cleanly");
        assert!(res_ttft.cancelled);
        assert!(res_ttft.text.is_empty());
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "TTFT cancellation took too long: {:?}",
            t0.elapsed()
        );

        // Case B: Mid-stream cancellation preserves partial text & emits Started -> Delta -> Finished
        let (tx_mid, rx_mid) = watch::channel(false);
        let events_mid = Arc::new(Mutex::new(Vec::<String>::new()));
        let events_mid_cb = Arc::clone(&events_mid);
        let res_mid = stream_completion_cancellable(
            "run-mid".into(),
            &make_req("PAUSE_MIDSTREAM"),
            rx_mid,
            move |ev| {
                let tag = match &ev {
                    LlmStreamEvent::Started { .. } => "started",
                    LlmStreamEvent::Delta { .. } => {
                        let _ = tx_mid.send(true);
                        "delta"
                    }
                    LlmStreamEvent::Finished { .. } => "finished",
                    LlmStreamEvent::Error { .. } => "error",
                };
                events_mid_cb.lock().unwrap().push(tag.to_string());
            },
        )
        .await
        .expect("mid-stream cancel preserves partial");
        assert!(res_mid.cancelled);
        assert_eq!(res_mid.text, "Hello ");
        assert_eq!(
            *events_mid.lock().unwrap(),
            vec!["started", "delta", "finished"]
        );

        // Case C: Arena streaming completes normally and streams events
        let (_tx_ok, rx_ok) = watch::channel(false);
        let arena_events = Arc::new(Mutex::new(0usize));
        let arena_events_cb = Arc::clone(&arena_events);
        let arena_res = run_arena_streaming(
            "run-arena".into(),
            vec![make_req("NORMAL")],
            rx_ok,
            Arc::new(move |_| {
                *arena_events_cb.lock().unwrap() += 1;
            }),
        )
        .await;
        assert_eq!(arena_res.len(), 1);
        let completed = arena_res[0].ok.as_ref().expect("arena ok");
        assert!(!completed.cancelled);
        assert_eq!(completed.text, "Hello World");
        assert!(*arena_events.lock().unwrap() >= 3);

        server.abort();
    }

    #[tokio::test]
    async fn sse_terminates_immediately_on_done_and_surfaces_non_json_error_events() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 2048];
                    let _ = socket.read(&mut req_buf).await;
                    let req_str = String::from_utf8_lossy(&req_buf);
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
                    let _ = socket.write_all(headers.as_bytes()).await;
                    let write_chunk = |data: &str| format!("{:x}\r\n{data}\r\n", data.len());

                    if req_str.contains("KEEPALIVE_DONE") {
                        // Send delta + [DONE] and hold socket open for 10s without closing TCP!
                        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"Fast Done\"}}]}\n\ndata: [DONE]\n\n";
                        let _ = socket.write_all(write_chunk(payload).as_bytes()).await;
                        let _ = socket.flush().await;
                        tokio::time::sleep(Duration::from_secs(10)).await;
                    } else {
                        // Send 1 delta followed by non-JSON `event: error` frame
                        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"Partial\"}}]}\n\nevent: error\ndata: upstream gateway timeout\n\n";
                        let _ = socket.write_all(write_chunk(payload).as_bytes()).await;
                        let _ = socket.write_all(b"0\r\n\r\n").await;
                        let _ = socket.flush().await;
                    }
                });
            }
        });

        let make_req = |prompt: &str| CompletionRequest {
            model: ModelProfile {
                id: "mock-sse".into(),
                display_name: "Mock SSE".into(),
                provider: ProviderKind::Ollama,
                base_url: format!("http://{addr}/v1"),
                input_usd_per_million: 0.0,
                output_usd_per_million: 0.0,
            },
            api_key: None,
            system_prompt: None,
            user_prompt: prompt.into(),
            temperature: None,
        };

        // 1. `[DONE]` MUST break immediately without waiting for server TCP EOF / 30s read timeout
        let (_tx1, rx1) = watch::channel(false);
        let t0 = Instant::now();
        let res = stream_completion_cancellable(
            "run-done".into(),
            &make_req("KEEPALIVE_DONE"),
            rx1,
            |_| {},
        )
        .await
        .expect("must succeed immediately on [DONE]");
        assert_eq!(res.text, "Fast Done");
        assert!(!res.cancelled);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "[DONE] did not terminate stream promptly: {:?}",
            t0.elapsed()
        );

        // 2. Non-JSON `event: error` MUST flush partial delta, emit Error event, and return Err
        let (_tx2, rx2) = watch::channel(false);
        let seen_events = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_cb = Arc::clone(&seen_events);
        let err = stream_completion_cancellable(
            "run-err".into(),
            &make_req("NON_JSON_ERROR"),
            rx2,
            move |ev| {
                let tag = match ev {
                    LlmStreamEvent::Started { .. } => "started".to_string(),
                    LlmStreamEvent::Delta { delta, .. } => format!("delta:{delta}"),
                    LlmStreamEvent::Finished { .. } => "finished".to_string(),
                    LlmStreamEvent::Error { message, .. } => format!("error:{message}"),
                };
                seen_cb.lock().unwrap().push(tag);
            },
        )
        .await
        .expect_err("non-JSON event: error must fail");
        assert!(
            matches!(err, LlmError::UpstreamStreamError(ref msg) if msg.contains("upstream gateway timeout")),
            "unexpected error: {err:?}"
        );
        let evs = seen_events.lock().unwrap();
        assert!(evs.iter().any(|e| e == "delta:Partial"));
        assert!(
            evs.iter()
                .any(|e| e.starts_with("error:") && e.contains("upstream gateway timeout"))
        );

        server.abort();
    }
}
