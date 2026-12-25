//! Multi-provider LLM streaming abstractions, cost estimation, and Side-by-Side
//! Arena metrics (TTFT / TPS / estimated USD cost).

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("Provider not configured: {0}")]
    UnconfiguredProvider(String),
    #[error("Upstream request failed: {0}")]
    RequestFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    OpenAi,
    Anthropic,
    Gemini,
    DeepSeek,
    OpenRouter,
    Ollama,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    pub provider: ProviderKind,
    pub base_url: String,
    pub input_usd_per_million: f64,
    pub output_usd_per_million: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamMetrics {
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub estimated_cost_usd: f64,
}

impl ModelProfile {
    /// Estimates total USD cost for a given input/output token count.
    pub fn estimate_cost(&self, input_tokens: usize, output_tokens: usize) -> f64 {
        (input_tokens as f64 / 1_000_000.0) * self.input_usd_per_million
            + (output_tokens as f64 / 1_000_000.0) * self.output_usd_per_million
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_cost_accurately() {
        let model = ModelProfile {
            id: "deepseek-chat".into(),
            provider: ProviderKind::DeepSeek,
            base_url: "https://api.deepseek.com".into(),
            input_usd_per_million: 0.27,
            output_usd_per_million: 1.10,
        };
        let cost = model.estimate_cost(10_000, 2_000);
        assert!((cost - 0.0049).abs() < 1e-9);
    }
}
