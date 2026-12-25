//! Security foundation for Inkant:
//! 1. OS-native secret storage (`keyring`: Windows Credential Manager / macOS Keychain / Linux Secret Service)
//! 2. Local microsecond Privacy Shield (PII & credential scanner) warning users before pasting/sending secrets.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use regex::Regex;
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
}

static PATTERNS: LazyLock<Vec<(SensitiveKind, Regex)>> = LazyLock::new(|| {
    vec![
        (
            SensitiveKind::ApiKey,
            Regex::new(r"\b(?:sk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}|ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{30,}|AIza[0-9A-Za-z_\-]{30,})\b")
                .expect("valid api key regex"),
        ),
        (
            SensitiveKind::AwsAccessKey,
            Regex::new(r"\bAKIA[0-9A-Z]{16}\b").expect("valid aws key regex"),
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
            SensitiveKind::ChineseIdCard,
            Regex::new(r"\b[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]\b")
                .expect("valid cn id regex"),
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

/// Replaces all detected sensitive spans with `[REDACTED:<kind>]`.
pub fn redact_sensitive_data(text: &str) -> String {
    let findings = scan_sensitive_data(text);
    if findings.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for f in findings {
        if f.byte_start < cursor {
            continue;
        }
        out.push_str(&text[cursor..f.byte_start]);
        out.push_str(&format!("[REDACTED:{:?}]", f.kind));
        cursor = f.byte_end;
    }
    out.push_str(&text[cursor..]);
    out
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
    fn detects_and_redacts_secrets_and_pii() {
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
        let redacted = redact_sensitive_data(sample);
        assert!(!redacted.contains("sk-ant-"));
        assert!(!redacted.contains("13800138000"));
        assert!(redacted.contains("[REDACTED:ApiKey]"));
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
