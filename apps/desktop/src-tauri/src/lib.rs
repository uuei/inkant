//! Inkant (墨咒) Tauri v2 Desktop Backend:
//! - Dual-window architecture: lightweight resident `spotlight` + lazy/destroyable `studio`
//! - Exposes full Vault, Hybrid Pinyin+FTS5 Search, Template/Context Render, Time-Machine Diff,
//!   BYOK AI Laboratory (Polisher + Concurrent Arena + OS Keyring), MCP 1-Click Config,
//!   Skill/Rule Exporters, Importers, and GitHub Pack Installer.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use inkant_core::importers::{
    export_rules_one_way, export_skill_one_way, import_cherry_studio_json, import_csv,
    import_obsidian_folder, import_raycast_json,
};
use inkant_core::presets::seed_starter_vault;
use inkant_core::{
    AssetFrontmatter, AssetKind, DiffLine, PromptDoc, SnapshotRecord, VariableSpec, line_diff,
    list_snapshots, load_vault, open_shadow_cache, record_asset_usage, record_snapshot,
    set_snapshot_starred, write_atomic,
};
use inkant_llm::{
    ArenaEntryResult, CompletionRequest, CompletionResult, ModelProfile, PolishSuggestion,
    append_few_shot_example, default_model_profiles, polish_prompt_local, run_arena,
    stream_completion,
};
use inkant_mcp::{McpClientTarget, generate_client_mcp_config};
use inkant_os::{OsDiagnostics, default_spotlight_hotkey, diagnose_os};
use inkant_search::{SearchEngine, SearchHit};
use inkant_security::{OsKeyringStore, SecretStore, SensitiveFinding, scan_sensitive_data};
use inkant_template::{
    RenderContext, read_pinned_git_context, render_full, resolve_variable_specs,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

struct AppState {
    vault_dir: Mutex<PathBuf>,
    search: Mutex<SearchEngine>,
}

#[derive(Debug, Serialize)]
pub struct AppBootstrapInfo {
    pub version: &'static str,
    pub os: &'static str,
    pub default_hotkey: &'static str,
    pub vault_path: String,
    pub diagnostics: OsDiagnostics,
}

#[derive(Debug, Serialize)]
pub struct AssetSummary {
    pub doc: PromptDoc,
    pub resolved_variables: Vec<VariableSpec>,
}

#[derive(Debug, Serialize)]
pub struct RenderResponse {
    pub rendered: String,
    pub exact_tokens: usize,
    pub fast_tokens: usize,
    pub resolved_includes: Vec<String>,
    pub sensitive_findings: Vec<SensitiveFinding>,
}

#[derive(Debug, Deserialize)]
pub struct SaveAssetPayload {
    pub id: String,
    pub title: String,
    pub alias: Option<String>,
    pub kind: AssetKind,
    pub tags: Vec<String>,
    pub description: Option<String>,
    pub variables: Vec<VariableSpec>,
    pub body: String,
    pub snapshot_label: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GitRepoPreview {
    pub repo_path: String,
    pub branch: String,
    pub diff_bytes: usize,
    pub diff_preview: String,
}

#[derive(Debug, Serialize)]
pub struct ModelProfileStatus {
    pub profile: ModelProfile,
    pub has_api_key: bool,
}

fn resolve_default_vault_dir() -> PathBuf {
    let candidates = [
        PathBuf::from("../../vault-samples"),
        PathBuf::from("./vault-samples"),
    ];
    for c in candidates {
        if c.exists() {
            return fs::canonicalize(&c).unwrap_or(c);
        }
    }
    let fallback = std::env::temp_dir().join("inkant-vault");
    let _ = seed_starter_vault(&fallback);
    fallback
}

fn reindex_vault(state: &AppState, vault: &Path) -> Result<Vec<PromptDoc>, String> {
    let docs = load_vault(vault).map_err(|e| e.to_string())?;
    let db_path = vault.join(".inkant").join("cache.db");
    let mut conn = open_shadow_cache(&db_path).map_err(|e| e.to_string())?;
    let mut engine = state.search.lock().unwrap_or_else(|e| e.into_inner());
    engine
        .rebuild_index(&mut conn, &docs)
        .map_err(|e| e.to_string())?;
    Ok(docs)
}

#[tauri::command]
fn get_bootstrap_info(state: State<'_, AppState>) -> AppBootstrapInfo {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    AppBootstrapInfo {
        version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        default_hotkey: default_spotlight_hotkey(),
        vault_path: vault.to_string_lossy().into_owned(),
        diagnostics: diagnose_os(),
    }
}

#[tauri::command]
fn seed_starter_cards_cmd(state: State<'_, AppState>) -> Result<usize, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let count = seed_starter_vault(&vault).map_err(|e| e.to_string())?;
    let _ = reindex_vault(&state, &vault)?;
    Ok(count)
}

#[tauri::command]
fn list_assets(state: State<'_, AppState>) -> Result<Vec<AssetSummary>, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let docs = reindex_vault(&state, &vault)?;
    let mut out = Vec::with_capacity(docs.len());
    for doc in docs {
        let resolved_variables = resolve_variable_specs(&doc).unwrap_or_default();
        out.push(AssetSummary {
            doc,
            resolved_variables,
        });
    }
    Ok(out)
}

#[tauri::command]
fn search_assets(state: State<'_, AppState>, query: String) -> Result<Vec<SearchHit>, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let db_path = vault.join(".inkant").join("cache.db");
    let conn = open_shadow_cache(&db_path).map_err(|e| e.to_string())?;
    let engine = state.search.lock().unwrap_or_else(|e| e.into_inner());
    engine
        .search_hybrid(&conn, &query, 40)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_asset(state: State<'_, AppState>, payload: SaveAssetPayload) -> Result<PromptDoc, String> {
    if payload.id.is_empty()
        || !payload
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Asset ID must use ASCII letters, digits, '-' or '_'".into());
    }
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let dest = match payload.kind {
        AssetKind::Skill => vault.join("skills").join(&payload.id).join("SKILL.md"),
        AssetKind::Rule => vault.join("rules").join(format!("{}.md", payload.id)),
        _ => vault.join(format!("{}.md", payload.id)),
    };
    let mut doc = PromptDoc {
        frontmatter: AssetFrontmatter {
            id: payload.id.clone(),
            title: payload.title,
            alias: payload.alias,
            kind: payload.kind,
            tags: payload.tags,
            description: payload.description,
            variables: payload.variables,
        },
        body: payload.body,
        path: dest.clone(),
        content_hash: String::new(),
    };
    let md = doc.to_markdown().map_err(|e| e.to_string())?;
    doc.content_hash = write_atomic(&dest, &md).map_err(|e| e.to_string())?;

    let db_path = vault.join(".inkant").join("cache.db");
    let conn = open_shadow_cache(&db_path).map_err(|e| e.to_string())?;
    let _ = record_snapshot(
        &conn,
        &doc.frontmatter.id,
        &doc.body,
        payload.snapshot_label.as_deref(),
    );
    let _ = reindex_vault(&state, &vault)?;
    Ok(doc)
}

#[tauri::command]
fn record_use(state: State<'_, AppState>, asset_id: String) -> Result<(), String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let db_path = vault.join(".inkant").join("cache.db");
    let conn = open_shadow_cache(&db_path).map_err(|e| e.to_string())?;
    record_asset_usage(&conn, &asset_id).map_err(|e| e.to_string())?;
    state
        .search
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record_local_use(&asset_id);
    Ok(())
}

#[tauri::command]
fn render_prompt(
    state: State<'_, AppState>,
    id: String,
    body: String,
    variables: HashMap<String, String>,
    clipboard: Option<String>,
    pinned_git_repo: Option<String>,
    readable_url_text: Option<String>,
) -> Result<RenderResponse, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let docs = load_vault(&vault).unwrap_or_default();
    let ctx = RenderContext {
        variables,
        clipboard,
        pinned_git_repo: pinned_git_repo.map(PathBuf::from),
        readable_url_text,
        base_dir: Some(vault),
    };
    let out = render_full(&id, &body, &ctx, &|slug| {
        docs.iter()
            .find(|d| d.frontmatter.id == slug)
            .map(|d| d.body.clone())
    })
    .map_err(|e| e.to_string())?;

    let sensitive_findings = scan_sensitive_data(&out.text);
    Ok(RenderResponse {
        rendered: out.text,
        exact_tokens: out.exact_tokens,
        fast_tokens: out.fast_tokens,
        resolved_includes: out.resolved_includes,
        sensitive_findings,
    })
}

#[tauri::command]
fn read_git_repo_info(repo_path: String) -> GitRepoPreview {
    let (branch, diff) = read_pinned_git_context(Path::new(&repo_path));
    let diff_bytes = diff.len();
    let diff_preview: String = diff.chars().take(1200).collect();
    GitRepoPreview {
        repo_path,
        branch,
        diff_bytes,
        diff_preview,
    }
}

#[tauri::command]
async fn fetch_readable_url_cmd(url: String) -> Result<String, String> {
    inkant_template::fetch_url_readable(&url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_asset_snapshots(
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<Vec<SnapshotRecord>, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let conn =
        open_shadow_cache(&vault.join(".inkant").join("cache.db")).map_err(|e| e.to_string())?;
    list_snapshots(&conn, &asset_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn diff_texts(old: String, new: String) -> Vec<DiffLine> {
    line_diff(&old, &new)
}

#[tauri::command]
fn toggle_snapshot_star(
    state: State<'_, AppState>,
    snapshot_id: i64,
    starred: bool,
) -> Result<(), String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let conn =
        open_shadow_cache(&vault.join(".inkant").join("cache.db")).map_err(|e| e.to_string())?;
    set_snapshot_starred(&conn, snapshot_id, starred).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_model_profiles_cmd() -> Vec<ModelProfileStatus> {
    let store = OsKeyringStore;
    default_model_profiles()
        .into_iter()
        .map(|profile| {
            let key_name = format!("provider:{:?}", profile.provider);
            let has_api_key = store.get_secret(&key_name).ok().flatten().is_some();
            ModelProfileStatus {
                profile,
                has_api_key,
            }
        })
        .collect()
}

#[tauri::command]
fn save_provider_key(provider_key: String, secret: String) -> Result<(), String> {
    OsKeyringStore
        .set_secret(&provider_key, &secret)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn polish_prompt_cmd(rough: String) -> PolishSuggestion {
    polish_prompt_local(&rough)
}

#[tauri::command]
async fn run_quick_completion_cmd(
    model_id: String,
    user_prompt: String,
    system_prompt: Option<String>,
) -> Result<CompletionResult, String> {
    let profile = default_model_profiles()
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| format!("Unknown model `{model_id}`"))?;
    let key_name = format!("provider:{:?}", profile.provider);
    let api_key = OsKeyringStore.get_secret(&key_name).ok().flatten();
    let req = CompletionRequest {
        model: profile,
        api_key,
        system_prompt,
        user_prompt,
        temperature: Some(0.3),
    };
    stream_completion(&req, |_| {})
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_model_arena_cmd(
    model_ids: Vec<String>,
    user_prompt: String,
    system_prompt: Option<String>,
) -> Vec<ArenaEntryResult> {
    let all = default_model_profiles();
    let store = OsKeyringStore;
    let requests: Vec<CompletionRequest> = model_ids
        .into_iter()
        .filter_map(|id| all.iter().find(|m| m.id == id).cloned())
        .map(|profile| {
            let key_name = format!("provider:{:?}", profile.provider);
            let api_key = store.get_secret(&key_name).ok().flatten();
            CompletionRequest {
                model: profile,
                api_key,
                system_prompt: system_prompt.clone(),
                user_prompt: user_prompt.clone(),
                temperature: Some(0.3),
            }
        })
        .collect();
    run_arena(requests).await
}

#[tauri::command]
fn append_few_shot_cmd(body: String, sample_input: String, sample_output: String) -> String {
    append_few_shot_example(&body, &sample_input, &sample_output)
}

#[tauri::command]
fn generate_mcp_config_cmd(
    state: State<'_, AppState>,
    client: McpClientTarget,
) -> serde_json::Value {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    generate_client_mcp_config(client, "inkant", &vault.to_string_lossy())
}

#[tauri::command]
fn export_skill_cmd(
    state: State<'_, AppState>,
    id: String,
    target_dir: String,
) -> Result<String, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let docs = load_vault(&vault).map_err(|e| e.to_string())?;
    let doc = docs
        .iter()
        .find(|d| d.frontmatter.id == id)
        .ok_or_else(|| format!("Skill `{id}` not found"))?;
    let dest = export_skill_one_way(doc, Path::new(&target_dir)).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().into_owned())
}

#[tauri::command]
fn export_rules_cmd(
    state: State<'_, AppState>,
    ids: Vec<String>,
    dest_file: String,
) -> Result<String, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let docs = load_vault(&vault).map_err(|e| e.to_string())?;
    let selected: Vec<&PromptDoc> = ids
        .iter()
        .filter_map(|id| docs.iter().find(|d| &d.frontmatter.id == id))
        .collect();
    let dest = export_rules_one_way(&selected, Path::new(&dest_file)).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().into_owned())
}

#[tauri::command]
fn import_assets_cmd(
    state: State<'_, AppState>,
    format: String,
    payload: String,
) -> Result<usize, String> {
    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let created = match format.as_str() {
        "raycast" => import_raycast_json(&payload, &vault),
        "cherry" => import_cherry_studio_json(&payload, &vault),
        "csv" => import_csv(&payload, &vault),
        "obsidian" => import_obsidian_folder(Path::new(&payload), &vault),
        other => return Err(format!("Unsupported import format: {other}")),
    }
    .map_err(|e| e.to_string())?;
    let _ = reindex_vault(&state, &vault)?;
    Ok(created.len())
}

#[tauri::command]
async fn install_github_pack_cmd(
    state: State<'_, AppState>,
    repo_slug: String,
) -> Result<usize, String> {
    // Strictly validate `owner/repo` format to prevent SSRF or path traversal.
    let cleaned = repo_slug
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let Some((owner, repo)) = cleaned.split_once('/') else {
        return Err(
            "Expected GitHub repository as `owner/repo` or `https://github.com/owner/repo`".into(),
        );
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && !s.contains("..")
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    if !valid_part(owner) || !valid_part(repo) {
        return Err("Invalid GitHub repository identifier".into());
    }

    let api_url = format!("https://api.github.com/repos/{owner}/{repo}/contents");
    let client = reqwest::Client::builder()
        .user_agent("Inkant-Pack-Installer/0.1")
        .build()
        .map_err(|e| e.to_string())?;
    let entries: Vec<serde_json::Value> = client
        .get(&api_url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    let vault = state
        .vault_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let pack_dir = vault.join("packs").join(format!("{owner}-{repo}"));
    let mut installed = 0usize;
    for entry in entries {
        let name = entry["name"].as_str().unwrap_or("");
        let dl = entry["download_url"].as_str();
        if name.ends_with(".md")
            && !name.eq_ignore_ascii_case("README.md")
            && !name.contains('/')
            && !name.contains('\\')
            && !name.contains("..")
            && let Some(download_url) = dl
        {
            let body = client
                .get(download_url)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .text()
                .await
                .map_err(|e| e.to_string())?;
            write_atomic(&pack_dir.join(name), &body).map_err(|e| e.to_string())?;
            installed += 1;
        }
    }
    let _ = reindex_vault(&state, &vault)?;
    Ok(installed)
}

/// Opens the lazy Studio window on demand (enforcing max 2 WebViews total;
/// closing Studio destroys its WebView and reclaims RAM).
#[tauri::command]
fn open_studio_window(app: AppHandle) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window("studio") {
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(
        &app,
        "studio",
        WebviewUrl::App("index.html?mode=studio".into()),
    )
    .title("Inkant Studio（墨咒工作台）")
    .inner_size(1240.0, 800.0)
    .min_inner_size(900.0, 600.0)
    .center()
    .build()
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let vault = resolve_default_vault_dir();
    let docs = load_vault(&vault).unwrap_or_default();
    let search = SearchEngine::from_docs(&docs);

    tauri::Builder::default()
        .manage(AppState {
            vault_dir: Mutex::new(vault),
            search: Mutex::new(search),
        })
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_info,
            seed_starter_cards_cmd,
            list_assets,
            search_assets,
            save_asset,
            record_use,
            render_prompt,
            read_git_repo_info,
            fetch_readable_url_cmd,
            list_asset_snapshots,
            diff_texts,
            toggle_snapshot_star,
            list_model_profiles_cmd,
            save_provider_key,
            polish_prompt_cmd,
            run_quick_completion_cmd,
            run_model_arena_cmd,
            append_few_shot_cmd,
            generate_mcp_config_cmd,
            export_skill_cmd,
            export_rules_cmd,
            import_assets_cmd,
            install_github_pack_cmd,
            open_studio_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Inkant desktop application");
}
