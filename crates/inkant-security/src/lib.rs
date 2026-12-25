//! Local Privacy Shield (PII & secret scanner) that warns users before sending
//! accidentally pasted API keys, JWTs, Chinese phone numbers, or private IPs.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveKind {
    ApiKey,
    JwtToken,
    ChineseMobile,
    PrivateIpv4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensitiveFinding {
    pub kind: SensitiveKind,
    pub preview: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

static PATTERNS: LazyLock<Vec<(SensitiveKind, Regex)>> = LazyLock::new(|| {
    vec![
        (
            SensitiveKind::ApiKey,
            Regex::new(r"\b(?:sk-[A-Za-z0-9_\-]{20,}|ghp_[A-Za-z0-9]{20,}|AIza[0-9A-Za-z_\-]{30,})\b")
                .expect("valid api key regex"),
        ),
        (
            SensitiveKind::JwtToken,
            Regex::new(r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\b")
                .expect("valid jwt regex"),
        ),
        (
            SensitiveKind::ChineseMobile,
            Regex::new(r"\b1[3-9]\d{9}\b").expect("valid cn mobile regex"),
        ),
        (
            SensitiveKind::PrivateIpv4,
            Regex::new(r"\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3})\b")
                .expect("valid private ip regex"),
        ),
    ]
});

/// Scans text locally in microseconds and returns redacted previews of sensitive hits.
pub fn scan_sensitive_data(text: &str) -> Vec<SensitiveFinding> {
    let mut findings = Vec::new();
    for (kind, re) in PATTERNS.iter() {
        for m in re.find_iter(text) {
            findings.push(SensitiveFinding {
                kind: *kind,
                preview: mask_preview(m.as_str()),
                byte_start: m.start(),
                byte_end: m.end(),
            });
        }
    }
    findings.sort_by_key(|f| f.byte_start);
    findings
}

fn mask_preview(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= 8 {
        return "***".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_api_key_phone_and_private_ip() {
        let sample = "key=sk-1234567890abcdefghij123456, tel=13800138000, host=192.168.1.42";
        let hits = scan_sensitive_data(sample);
        let kinds: Vec<SensitiveKind> = hits.iter().map(|h| h.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SensitiveKind::ApiKey,
                SensitiveKind::ChineseMobile,
                SensitiveKind::PrivateIpv4
            ]
        );
        assert!(hits[0].preview.starts_with("sk-1"));
    }
}
