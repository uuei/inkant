//! Security foundation for Inkant:
//! 1. OS-native secret storage (`keyring`: Windows Credential Manager / macOS Keychain / Linux Secret Service)
//! 2. Local microsecond Privacy Shield (PII & credential scanner) backed by a 1-pass `RegexSet` prefilter,
//!    ASCII word boundaries (`(?-u:\b)`) for 100% CJK-adjacent recall, merged overlap redaction,
//!    and exact UTF-16 code-unit offsets for JS/React UIs.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use regex::{Regex, RegexSet};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const KEYRING_SERVICE: &str = "dev.inkant.app";

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("OS keychain error: {0}")]
    Keyring(String),
}

/// Abstract secret storage trait so API keys never touch plaintext disk configs.
pub trait SecretStore: Send + Sync {
    fn set_secret(&self, account: &str, secret: &str) -> Result<(), SecurityError>;
    fn get_secret(&self, account: &str) -> Result<Option<String>, SecurityError>;
    fn delete_secret(&self, account: &str) -> Result<(), SecurityError>;
}

/// OS Keychain implementation backed by `keyring` (Windows Credential Manager / macOS Keychain / Secret Service).
#[derive(Debug, Default)]
pub struct OsKeyringStore;

impl SecretStore for OsKeyringStore {
    fn set_secret(&self, account: &str, secret: &str) -> Result<(), SecurityError> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account)
            .map_err(|e| SecurityError::Keyring(e.to_string()))?;
        entry
            .set_password(secret)
            .map_err(|e| SecurityError::Keyring(e.to_string()))
    }

    fn get_secret(&self, account: &str) -> Result<Option<String>, SecurityError> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account)
            .map_err(|e| SecurityError::Keyring(e.to_string()))?;
        match entry.get_password() {
            Ok(pw) => Ok(Some(pw)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecurityError::Keyring(e.to_string())),
        }
    }

    fn delete_secret(&self, account: &str) -> Result<(), SecurityError> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account)
            .map_err(|e| SecurityError::Keyring(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(SecurityError::Keyring(e.to_string())),
        }
    }
}

/// Deterministic in-memory store used for headless CI & unit testing.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    map: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecretStore {
    fn set_secret(&self, account: &str, secret: &str) -> Result<(), SecurityError> {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account.to_string(), secret.to_string());
        Ok(())
    }

    fn get_secret(&self, account: &str) -> Result<Option<String>, SecurityError> {
        Ok(self
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(account)
            .cloned())
    }

    fn delete_secret(&self, account: &str) -> Result<(), SecurityError> {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(account);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveKind {
    ApiKey,
    AwsAccessKey,
    JwtToken,
    PrivateKey,
    DatabaseUrl,
    ChineseMobile,
    ChineseIdCard,
    PrivateIpv4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensitiveFinding {
    pub kind: SensitiveKind,
    pub preview: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub utf16_start: usize,
    pub utf16_end: usize,
}

const RAW_RULES: &[(SensitiveKind, &str)] = &[
    // API keys: OpenAI/Anthropic/DeepSeek (`sk-*`), GitHub (`ghp_/gho_/ghu_/ghs_/ghr_/github_pat_`),
    // Google (`AIza*`), Alibaba Cloud (`LTAI*`), Slack (`xox[baprs]-*`).
    (
        SensitiveKind::ApiKey,
        r"(?-u:\b)(?:sk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{30,}|AIza[0-9A-Za-z_\-]{30,}|LTAI[A-Za-z0-9]{16,24}|xox[baprs]-[0-9A-Za-z\-]{10,})(?-u:\b)",
    ),
    // AWS permanent (`AKIA`) and STS temporary (`ASIA`) access key IDs.
    (
        SensitiveKind::AwsAccessKey,
        r"(?-u:\b)(?:AKIA|ASIA)[0-9A-Z]{16}(?-u:\b)",
    ),
    // JSON Web Tokens.
    (
        SensitiveKind::JwtToken,
        r"(?-u:\b)eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}(?-u:\b)",
    ),
    // PEM-encoded private key blocks (matches full BEGIN..END block, truncated Base64 body, or bare header).
    (
        SensitiveKind::PrivateKey,
        r"(?s)-----BEGIN (?:(?:RSA|EC|DSA|OPENSSH|PGP|ENCRYPTED) )?PRIVATE KEY-----(?:.*?-----END (?:(?:RSA|EC|DSA|OPENSSH|PGP|ENCRYPTED) )?PRIVATE KEY-----|(?:(?:\r?\n[A-Za-z0-9+/=]{16,})+(?:\r?\n[A-Za-z0-9+/=]{2,})?))?",
    ),
    // Database / broker connection URIs containing embedded `user:password@host` or `:password@host` (e.g. Redis).
    (
        SensitiveKind::DatabaseUrl,
        r#"(?-u:\b)(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|rediss?|amqps?)://[^\s:@/"'<>]{0,128}:[^\s@/"'<>]{1,128}@[^\s/"'<>]+"#,
    ),
    // Mainland China 11-digit mobile numbers (ASCII boundary works directly adjacent to CJK).
    (
        SensitiveKind::ChineseMobile,
        r"(?-u:\b)1[3-9][0-9]{9}(?-u:\b)",
    ),
    // Mainland China 18-character resident ID card numbers.
    (
        SensitiveKind::ChineseIdCard,
        r"(?-u:\b)[1-9][0-9]{5}(?:19|20)[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[0-9]{3}[0-9Xx](?-u:\b)",
    ),
    // Strict RFC1918 private IPv4 (each octet strictly validated to 0..=255).
    (
        SensitiveKind::PrivateIpv4,
        r"(?-u:\b)(?:10(?:\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|192\.168(?:\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){2}|172\.(?:1[6-9]|2[0-9]|3[01])(?:\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){2})(?-u:\b)",
    ),
];

static PATTERN_SET: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new(RAW_RULES.iter().map(|(_, pat)| *pat)).expect("valid sensitive RegexSet")
});

static PATTERNS: LazyLock<Vec<(SensitiveKind, Regex)>> = LazyLock::new(|| {
    RAW_RULES
        .iter()
        .map(|(kind, pat)| (*kind, Regex::new(pat).expect("valid sensitive Regex")))
        .collect()
});

/// Rejects false-positive numeric/IP matches embedded inside version strings, OIDs, or
/// decimal literals (e.g. `10.0.0.1.99`, `v1.10.2.3.4`, `0.13800138000`, `13800138000.5`)
/// while preserving legitimate sentence-ending punctuation (e.g. `host is 10.0.0.1.`).
#[inline]
fn is_valid_numeric_boundary(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    if start > 0 && bytes[start - 1] == b'.' {
        return false;
    }
    if end + 1 < bytes.len() && bytes[end] == b'.' && bytes[end + 1].is_ascii_alphanumeric() {
        return false;
    }
    true
}

/// Scans text locally in microseconds using a single-pass `RegexSet` prefilter and returns
/// redacted previews plus both UTF-8 byte and UTF-16 code-unit offsets.
pub fn scan_sensitive_data(text: &str) -> Vec<SensitiveFinding> {
    if text.is_empty() {
        return Vec::new();
    }
    let set_matches = PATTERN_SET.matches(text);
    if !set_matches.matched_any() {
        return Vec::new();
    }

    let mut findings = Vec::new();
    for rule_idx in set_matches.into_iter() {
        let (kind, ref re) = PATTERNS[rule_idx];
        let needs_dot_guard = matches!(
            kind,
            SensitiveKind::PrivateIpv4
                | SensitiveKind::ChineseMobile
                | SensitiveKind::ChineseIdCard
        );
        for m in re.find_iter(text) {
            if needs_dot_guard && !is_valid_numeric_boundary(text, m.start(), m.end()) {
                continue;
            }
            findings.push(SensitiveFinding {
                kind,
                preview: mask_preview(kind, m.as_str()),
                byte_start: m.start(),
                byte_end: m.end(),
                utf16_start: 0,
                utf16_end: 0,
            });
        }
    }

    findings.sort_by_key(|f| (f.byte_start, Reverse(f.byte_end)));

    // Populate UTF-16 offsets linearly in a single forward pass over `text`.
    let mut byte_cursor = 0usize;
    let mut utf16_cursor = 0usize;
    for f in &mut findings {
        if f.byte_start >= byte_cursor {
            utf16_cursor += text[byte_cursor..f.byte_start].encode_utf16().count();
            byte_cursor = f.byte_start;
            let span_utf16 = text[f.byte_start..f.byte_end].encode_utf16().count();
            f.utf16_start = utf16_cursor;
            f.utf16_end = utf16_cursor + span_utf16;
        } else {
            // Overlapping match starting before current cursor: compute directly.
            let start16 = text[..f.byte_start].encode_utf16().count();
            let len16 = text[f.byte_start..f.byte_end].encode_utf16().count();
            f.utf16_start = start16;
            f.utf16_end = start16 + len16;
        }
    }

    findings
}

/// Replaces all detected sensitive spans with `[REDACTED:<kind>]`, sorting by
/// `(byte_start, Reverse(byte_end))` and merging overlapping spans so tail bytes never leak.
pub fn redact_sensitive_data(text: &str) -> String {
    let findings = scan_sensitive_data(text);
    if findings.is_empty() {
        return text.to_string();
    }

    // Merge overlapping intervals while preserving the leftmost/longest span's kind.
    let mut merged: Vec<(usize, usize, SensitiveKind)> = Vec::with_capacity(findings.len());
    for f in findings {
        if let Some(last) = merged.last_mut()
            && f.byte_start <= last.1
        {
            if f.byte_end > last.1 {
                last.1 = f.byte_end;
            }
            continue;
        }
        merged.push((f.byte_start, f.byte_end, f.kind));
    }

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (start, end, kind) in merged {
        out.push_str(&text[cursor..start]);
        out.push_str(&format!("[REDACTED:{kind:?}]"));
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn mask_preview(kind: SensitiveKind, raw: &str) -> String {
    match kind {
        SensitiveKind::ChineseMobile if raw.len() == 11 && raw.is_ascii() => {
            format!("{}****{}", &raw[..3], &raw[7..])
        }
        SensitiveKind::PrivateKey => "-----BEGIN …PRIVATE KEY-----".to_string(),
        _ => {
            let char_count = raw.chars().count();
            if char_count <= 8 {
                return "***".to_string();
            }
            let head: String = raw.chars().take(4).collect();
            let tail: String = raw
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("{head}…{tail}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_redacts_secrets_and_pii_including_cjk_adjacent() {
        let sample = "key=sk-ant-1234567890abcdefghij123456, aws=AKIAIOSFODNN7EXAMPLE, tel=13800138000, host=192.168.1.42";
        let hits = scan_sensitive_data(sample);
        let kinds: Vec<SensitiveKind> = hits.iter().map(|h| h.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SensitiveKind::ApiKey,
                SensitiveKind::AwsAccessKey,
                SensitiveKind::ChineseMobile,
                SensitiveKind::PrivateIpv4
            ]
        );
        // Tightened 11-digit mobile preview
        assert_eq!(hits[2].preview, "138****8000");

        let redacted = redact_sensitive_data(sample);
        assert!(!redacted.contains("sk-ant-"));
        assert!(!redacted.contains("13800138000"));
        assert!(redacted.contains("[REDACTED:ApiKey]"));

        // CJK-adjacent detection (previously 0 hits under Unicode \b!)
        let cjk = "🚀手机号13800138000，密钥sk-ant-1234567890abcdefghij123456，内网192.168.1.42";
        let cjk_hits = scan_sensitive_data(cjk);
        assert_eq!(cjk_hits.len(), 3);
        assert_eq!(cjk_hits[0].kind, SensitiveKind::ChineseMobile);
        assert_eq!(cjk_hits[1].kind, SensitiveKind::ApiKey);
        assert_eq!(cjk_hits[2].kind, SensitiveKind::PrivateIpv4);

        // Verify UTF-16 spans match JS String.slice even after 4-byte emoji + CJK
        let utf16: Vec<u16> = cjk.encode_utf16().collect();
        let mobile_slice =
            String::from_utf16(&utf16[cjk_hits[0].utf16_start..cjk_hits[0].utf16_end]).unwrap();
        assert_eq!(mobile_slice, "13800138000");
    }

    #[test]
    fn detects_pem_db_uri_cloud_github_slack_and_rejects_invalid_ipv4() {
        let payload = concat!(
            "pem=-----BEGIN RSA PRIVATE KEY-----\n",
            "db=postgres://admin:supersecret@10.0.0.5:5432/prod\n",
            "ali=LTAI5tAbCdEfGhIjKlMnOpQr\n",
            "sts=ASIAIOSFODNN7EXAMPLE\n",
            "gh=gho_1234567890abcdefghij123456\n",
            "slack=xoxb-1234567890-abcdef123456\n",
            "bogus_ip=192.168.999.999"
        );
        let hits = scan_sensitive_data(payload);
        assert!(hits.iter().any(|h| h.kind == SensitiveKind::PrivateKey));
        assert!(hits.iter().any(|h| h.kind == SensitiveKind::DatabaseUrl));
        assert!(hits.iter().any(|h| h.kind == SensitiveKind::AwsAccessKey));
        assert_eq!(
            hits.iter()
                .filter(|h| h.kind == SensitiveKind::ApiKey)
                .count(),
            3 // LTAI, gho_, xoxb-
        );
        // 192.168.999.999 must NOT match PrivateIpv4 (10.0.0.5 inside db URI matches once)
        assert_eq!(
            hits.iter()
                .filter(|h| h.kind == SensitiveKind::PrivateIpv4)
                .count(),
            1
        );

        // Overlapping DatabaseUrl + inner PrivateIpv4 must cleanly merge without leaking tail bytes
        let redacted = redact_sensitive_data(payload);
        assert!(!redacted.contains("supersecret"));
        assert!(!redacted.contains("10.0.0.5"));
        assert!(redacted.contains("[REDACTED:DatabaseUrl]"));
        assert!(redacted.contains("bogus_ip=192.168.999.999"));
    }

    #[test]
    fn redacts_full_multiline_pem_blocks_and_password_only_redis_uris() {
        let full_pem = concat!(
            "before\n",
            "-----BEGIN OPENSSH PRIVATE KEY-----\n",
            "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\n",
            "QyNTUxOQAAACBSUPERSECRETKEYBODYLINE1234567890ABCDEF==\n",
            "-----END OPENSSH PRIVATE KEY-----\n",
            "after"
        );
        let redacted_full = redact_sensitive_data(full_pem);
        assert!(redacted_full.contains("[REDACTED:PrivateKey]"));
        assert!(!redacted_full.contains("b3BlbnNzaC1rZXktdjE"));
        assert!(!redacted_full.contains("SUPERSECRETKEYBODYLINE"));
        assert!(!redacted_full.contains("END OPENSSH PRIVATE KEY"));
        assert!(redacted_full.starts_with("before\n"));
        assert!(redacted_full.ends_with("\nafter"));

        // Truncated PEM without END line must still redact the Base64 body lines, preserving trailing prose
        let truncated_pem = concat!(
            "-----BEGIN RSA PRIVATE KEY-----\n",
            "MIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8PbnGy0AHB7Mhg\n",
            "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXo=\n\n",
            "请帮我排查配置问题"
        );
        let redacted_trunc = redact_sensitive_data(truncated_pem);
        assert!(redacted_trunc.contains("[REDACTED:PrivateKey]"));
        assert!(!redacted_trunc.contains("MIIEpAIBAAKCAQEA"));
        assert!(!redacted_trunc.contains("YWJjZGVmZ2hp"));
        assert!(redacted_trunc.contains("请帮我排查配置问题"));

        // Password-only Redis URI without username (`redis://:pass@host:6379`)
        let redis =
            "缓存配置 redis://:s3cr3tPass!@127.0.0.1:6379/0 与 rediss://:tok99@cache.prod:6380";
        let hits = scan_sensitive_data(redis);
        assert_eq!(
            hits.iter()
                .filter(|h| h.kind == SensitiveKind::DatabaseUrl)
                .count(),
            2
        );
        let redacted_redis = redact_sensitive_data(redis);
        assert!(!redacted_redis.contains("s3cr3tPass!"));
        assert!(!redacted_redis.contains("tok99"));
        assert!(redacted_redis.contains("[REDACTED:DatabaseUrl]"));
    }

    #[test]
    fn rejects_version_oid_and_decimal_false_positives_for_ipv4_and_mobile() {
        let benign = "oid=10.0.0.1.99 release=v1.10.2.3.4 ratio=0.13800138000 float=13800138000.5 tag=192.168.1.1.rc1";
        let hits = scan_sensitive_data(benign);
        assert!(
            hits.is_empty(),
            "expected zero false positives for versions/decimals, got {hits:?}"
        );
        assert_eq!(redact_sensitive_data(benign), benign);

        // Sentence-ending periods MUST still match legitimate private IPs and mobile numbers
        let real = "Server is 10.0.0.1. Call 13800138000.";
        let real_hits = scan_sensitive_data(real);
        assert_eq!(real_hits.len(), 2);
        assert_eq!(real_hits[0].kind, SensitiveKind::PrivateIpv4);
        assert_eq!(real_hits[1].kind, SensitiveKind::ChineseMobile);
    }

    #[test]
    fn memory_secret_store_roundtrips() {
        let store = MemorySecretStore::default();
        assert_eq!(store.get_secret("openai").unwrap(), None);
        store.set_secret("openai", "sk-test-secret").unwrap();
        assert_eq!(
            store.get_secret("openai").unwrap().as_deref(),
            Some("sk-test-secret")
        );
        store.delete_secret("openai").unwrap();
        assert_eq!(store.get_secret("openai").unwrap(), None);
    }
}
