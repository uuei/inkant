//! Inkant Tauri v2 desktop bridge exposing core search, template, and security commands.

use std::collections::HashMap;
use std::path::PathBuf;

use inkant_core::{PromptDoc, load_vault};
use inkant_os::default_spotlight_hotkey;
use inkant_search::{SearchHit, search_hot_path};
use inkant_security::{SensitiveFinding, scan_sensitive_data};
use inkant_template::{estimate_tokens_fast, render_template};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RenderResponse {
    pub rendered: String,
    pub estimated_tokens: usize,
    pub sensitive_findings: Vec<SensitiveFinding>,
}

#[derive(Debug, Serialize)]
pub struct AppBootstrapInfo {
    pub version: &'static str,
    pub os: &'static str,
    pub default_hotkey: &'static str,
}

fn default_vault_dir() -> PathBuf {
    let sample = PathBuf::from("../../vault-samples");
    if sample.exists() {
        sample
    } else {
        PathBuf::from("./vault-samples")
    }
}

#[tauri::command]
fn get_bootstrap_info() -> AppBootstrapInfo {
    AppBootstrapInfo {
        version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        default_hotkey: default_spotlight_hotkey(),
    }
}

#[tauri::command]
fn list_assets(vault_path: Option<String>) -> Result<Vec<PromptDoc>, String> {
    let dir = vault_path
        .map(PathBuf::from)
        .unwrap_or_else(default_vault_dir);
    load_vault(&dir).map_err(|e| e.to_string())
}

#[tauri::command]
fn search_assets(query: String, vault_path: Option<String>) -> Result<Vec<SearchHit>, String> {
    let dir = vault_path
        .map(PathBuf::from)
        .unwrap_or_else(default_vault_dir);
    let docs = load_vault(&dir).map_err(|e| e.to_string())?;
    Ok(search_hot_path(&docs, &query, 30))
}

#[tauri::command]
fn render_prompt(
    body: String,
    variables: HashMap<String, String>,
) -> Result<RenderResponse, String> {
    let rendered = render_template(&body, &variables).map_err(|e| e.to_string())?;
    let estimated_tokens = estimate_tokens_fast(&rendered);
    let sensitive_findings = scan_sensitive_data(&rendered);
    Ok(RenderResponse {
        rendered,
        estimated_tokens,
        sensitive_findings,
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_info,
            list_assets,
            search_assets,
            render_prompt,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Inkant desktop application");
}
