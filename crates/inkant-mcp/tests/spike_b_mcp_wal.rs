//! Spike B & Security/Performance regression tests for `inkant-mcp`:
//! 1. Complete JSON-RPC MCP E2E handshake over duplex stdio transport:
//!    initialize -> notifications/initialized -> prompts/list -> prompts/get ->
//!    tools/list -> tools/call (search_prompts, load_skill, capture_prompt) ->
//!    resources/list -> resources/read
//! 2. Resource URI scheme/kind validation, `load_skill` Skill|Rule enforcement,
//!    `capture_prompt` ID/size/no-overwrite guards, and `VaultWatcher` external refresh
//! 3. High-frequency `search_prompts` and `prompts/get` resident hot-path latency check
//! 4. Loopback Streamable HTTP server security hardening:
//!    - Rejects short/weak bearer tokens (<32 bytes)
//!    - Enforces 401 without valid Bearer token
//!    - Enforces 403 on DNS rebinding / cross-origin (`Origin: https://evil.example`, `Host: evil.example`)
//!    - Enforces 413 on request bodies > 1 MiB
//! 5. Concurrent multi-connection 400-tx SQLite WAL read/write stress test (0 SQLITE_BUSY).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use inkant_core::presets::seed_starter_vault;
use inkant_core::{open_shadow_cache, record_asset_usage, record_snapshot, write_atomic};
use inkant_mcp::{
    MAX_CAPTURE_BODY_BYTES, MAX_HTTP_BODY_BYTES, McpError, build_http_router,
    generate_bearer_token, serve_over_io,
};
use serde_json::Value;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn send_rpc(
    writer: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
    reader: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    payload: &Value,
) -> Value {
    let mut line = serde_json::to_string(payload).expect("serialize rpc");
    line.push('\n');
    writer.write_all(line.as_bytes()).await.expect("write rpc");
    writer.flush().await.expect("flush rpc");

    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.expect("read rpc");
    serde_json::from_str(&resp_line).expect("valid json-rpc response")
}

#[tokio::test]
async fn spike_b_mcp_stdio_full_protocol_e2e() {
    let dir = tempdir().expect("tempdir");
    seed_starter_vault(dir.path()).expect("seed 12 starter cards");

    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_stream);
    let vault_path = dir.path().to_path_buf();
    let server_task = tokio::spawn(async move {
        let _ = serve_over_io(vault_path, srv_r, srv_w).await;
    });

    let (cli_r, mut cli_w) = tokio::io::split(client_stream);
    let mut reader = BufReader::new(cli_r);

    // 1. initialize
    let init_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "spike-b-test", "version": "0.1.0" }
            }
        }),
    )
    .await;
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "inkant");

    // 2. notifications/initialized (no response expected)
    cli_w
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    cli_w.flush().await.unwrap();

    // 3. prompts/list
    let list_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "prompts/list", "params": {} }),
    )
    .await;
    let prompts = list_resp["result"]["prompts"]
        .as_array()
        .expect("prompts array");
    assert_eq!(prompts.len(), 12);

    // 4. prompts/get with template variable substitution
    let get_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "prompts/get",
            "params": {
                "name": "code-review",
                "arguments": { "language": "Rust", "focus": "并发与安全", "code": "fn demo() {}" }
            }
        }),
    )
    .await;
    let msg_text = get_resp["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("prompt message text");
    assert!(msg_text.contains("fn demo() {}"));

    // 5. tools/call search_prompts using Chinese Pinyin initials ("dmsc")
    let search_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "search_prompts",
                "arguments": { "query": "dmsc", "limit": 5 }
            }
        }),
    )
    .await;
    let search_json_str = search_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text");
    assert!(search_json_str.contains("code-review"));

    // 6. tools/call load_skill: allows Skill and Rule, rejects Prompt
    let skill_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "load_skill",
                "arguments": { "id": "rust-auditor" }
            }
        }),
    )
    .await;
    let skill_text = skill_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(skill_text.contains("Rust Async & Safety Auditor"));

    let rule_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 501,
            "method": "tools/call",
            "params": {
                "name": "load_skill",
                "arguments": { "id": "no-ai-slop" }
            }
        }),
    )
    .await;
    assert!(
        rule_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Zero AI Slop")
    );

    let prompt_as_skill = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 502,
            "method": "tools/call",
            "params": {
                "name": "load_skill",
                "arguments": { "id": "code-review" }
            }
        }),
    )
    .await;
    assert!(
        prompt_as_skill.get("error").is_some(),
        "load_skill must reject Prompt assets"
    );

    // 7. tools/call capture_prompt guards: unconfirmed, reserved ID, oversized body, overwrite existing
    let rejected = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "capture_prompt",
                "arguments": { "id": "mcp-added", "title": "MCP Captured", "body": "Hello", "confirmed": false }
            }
        }),
    )
    .await;
    assert!(
        rejected.get("error").is_some(),
        "unconfirmed capture must fail"
    );

    let reserved_id = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 601,
            "method": "tools/call",
            "params": {
                "name": "capture_prompt",
                "arguments": { "id": "CON", "title": "Reserved", "body": "Hello", "confirmed": true }
            }
        }),
    )
    .await;
    assert!(
        reserved_id.get("error").is_some(),
        "Windows reserved ID must be rejected"
    );

    let oversized_body = "x".repeat(MAX_CAPTURE_BODY_BYTES + 1);
    let oversized = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 602,
            "method": "tools/call",
            "params": {
                "name": "capture_prompt",
                "arguments": { "id": "too-big", "title": "Too Big", "body": oversized_body, "confirmed": true }
            }
        }),
    )
    .await;
    assert!(
        oversized.get("error").is_some(),
        "body > 256 KiB must be rejected"
    );

    let overwrite_existing = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 603,
            "method": "tools/call",
            "params": {
                "name": "capture_prompt",
                "arguments": { "id": "code-review", "title": "Hijack", "body": "Evil", "confirmed": true }
            }
        }),
    )
    .await;
    assert!(
        overwrite_existing.get("error").is_some(),
        "capture_prompt must refuse to overwrite existing asset ID"
    );

    let saved = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "capture_prompt",
                "arguments": { "id": "mcp-added", "title": "MCP Captured", "body": "Hello from MCP", "confirmed": true }
            }
        }),
    )
    .await;
    assert!(
        saved["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"saved\":true")
    );

    // Capturing the exact same ID a second time (different casing) must also be rejected
    let overwrite_captured = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 701,
            "method": "tools/call",
            "params": {
                "name": "capture_prompt",
                "arguments": { "id": "MCP-ADDED", "title": "Dup", "body": "Overwrite", "confirmed": true }
            }
        }),
    )
    .await;
    assert!(
        overwrite_captured.get("error").is_some(),
        "case-insensitive duplicate capture must be rejected"
    );

    // 8. resources/read: valid matching scheme succeeds, wrong or unknown scheme fails
    let res_read = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "resources/read",
            "params": { "uri": "prompt://mcp-added" }
        }),
    )
    .await;
    assert!(
        res_read["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Hello from MCP")
    );

    let bad_scheme = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 801,
            "method": "resources/read",
            "params": { "uri": "evil://code-review" }
        }),
    )
    .await;
    assert!(
        bad_scheme.get("error").is_some(),
        "unknown resource URI scheme must fail"
    );

    let mismatched_scheme = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 802,
            "method": "resources/read",
            "params": { "uri": "prompt://rust-auditor" }
        }),
    )
    .await;
    assert!(
        mismatched_scheme.get("error").is_some(),
        "mismatched scheme for Skill asset must fail"
    );

    let matching_skill = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 803,
            "method": "resources/read",
            "params": { "uri": "skill://rust-auditor" }
        }),
    )
    .await;
    assert!(
        matching_skill["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Rust Async & Safety Auditor")
    );

    // 9. Hot-path latency benchmark: 30x search_prompts + 30x prompts/get on resident McpState
    let mut search_ms = Vec::with_capacity(30);
    for i in 0..30u64 {
        let t0 = Instant::now();
        let resp = send_rpc(
            &mut cli_w,
            &mut reader,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1000 + i,
                "method": "tools/call",
                "params": { "name": "search_prompts", "arguments": { "query": "dmsc", "limit": 5 } }
            }),
        )
        .await;
        search_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert!(
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("code-review")
        );
    }
    search_ms.sort_by(|a, b| a.total_cmp(b));
    let search_p50 = search_ms[search_ms.len() / 2];

    let mut get_ms = Vec::with_capacity(30);
    for i in 0..30u64 {
        let t0 = Instant::now();
        let resp = send_rpc(
            &mut cli_w,
            &mut reader,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2000 + i,
                "method": "prompts/get",
                "params": {
                    "name": "code-review",
                    "arguments": { "language": "Rust", "focus": "性能与内存", "code": "fn fast() {}" }
                }
            }),
        )
        .await;
        get_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert!(
            resp["result"]["messages"][0]["content"]["text"]
                .as_str()
                .unwrap()
                .contains("fn fast() {}")
        );
    }
    get_ms.sort_by(|a, b| a.total_cmp(b));
    let get_p50 = get_ms[get_ms.len() / 2];

    // Even in unoptimized debug builds, resident hot-path P50 must be well under 5ms
    // (previously 78.4ms search / 33.9ms prompts/get in release!).
    assert!(
        search_p50 < 5.0,
        "resident search_prompts P50 too slow: {search_p50:.3}ms"
    );
    assert!(
        get_p50 < 5.0,
        "resident prompts/get P50 too slow: {get_p50:.3}ms"
    );

    // 10. External disk write picked up incrementally by zero-polling blocking VaultWatcher
    let ext_path = dir.path().join("external-watch-test.md");
    write_atomic(
        &ext_path,
        "---\nid: external-watch-test\ntitle: External Watch Card\nkind: prompt\n---\n\nSynced by watcher! 排查并发锁竞争与 wal_fts_marker_77 故障。",
    )
    .expect("write external file");

    let mut saw_external = false;
    for attempt in 0..25 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let check = send_rpc(
            &mut cli_w,
            &mut reader,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3000 + attempt,
                "method": "resources/read",
                "params": { "uri": "prompt://external-watch-test" }
            }),
        )
        .await;
        if check["result"]["contents"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains("Synced by watcher!"))
        {
            saw_external = true;
            break;
        }
    }
    assert!(
        saw_external,
        "background VaultWatcher should incrementally refresh external vault edits"
    );

    // 11. Multi-word body full-text search MUST recall via SQLite FTS5 (`matched_fulltext: true`)
    let fts_resp = send_rpc(
        &mut cli_w,
        &mut reader,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3500,
            "method": "tools/call",
            "params": {
                "name": "search_prompts",
                "arguments": { "query": "并发锁竞争 wal_fts_marker_77", "limit": 5 }
            }
        }),
    )
    .await;
    let fts_text = fts_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("fts tool text");
    assert!(
        fts_text.contains("external-watch-test") && fts_text.contains("\"matched_fulltext\":true"),
        "expected multi-word FTS5 body recall for external-watch-test, got: {fts_text}"
    );

    // 12. Verify initial startup SQLite sync populated `assets` AND `prompts/get` / `load_skill` persisted `use_count > 0` & `chars_saved > 0`
    let db_path = dir.path().join(".inkant").join("cache.db");
    let mut synced_ok = false;
    for _ in 0..20 {
        if let Ok(conn) = open_shadow_cache(&db_path) {
            let asset_count: i64 = conn
                .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
                .unwrap_or(0);
            let (cr_uses, cr_chars): (i64, i64) = conn
                .query_row(
                    "SELECT use_count, chars_saved FROM assets WHERE id = 'code-review'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap_or((0, 0));
            let skill_chars: i64 = conn
                .query_row(
                    "SELECT chars_saved FROM assets WHERE id = 'rust-auditor'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if asset_count >= 12 && cr_uses > 0 && cr_chars > 0 && skill_chars > 0 {
                synced_ok = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        synced_ok,
        "initial MCP boot sync must populate SQLite `assets` (>=12) and persist `prompts/get` & `load_skill` use_count/chars_saved > 0"
    );

    let _ = cli_w.shutdown().await;
    drop(reader);
    drop(cli_w);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn spike_b_streamable_http_enforces_bearer_auth_dns_rebinding_and_body_limits() {
    let dir = tempdir().expect("tempdir");
    seed_starter_vault(dir.path()).expect("seed");

    // 1. Short/weak Bearer tokens MUST be rejected at router construction time
    assert!(matches!(
        build_http_router(dir.path().to_path_buf(), String::new()),
        Err(McpError::WeakBearerToken(_))
    ));
    assert!(matches!(
        build_http_router(dir.path().to_path_buf(), "too-short-token".to_string()),
        Err(McpError::WeakBearerToken(_))
    ));

    let token = generate_bearer_token();
    let router = build_http_router(dir.path().to_path_buf(), token.clone())
        .expect("valid 64-char bearer token must succeed");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let client = reqwest::Client::new();
    let url = format!("http://{addr}/mcp");
    let init_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "http-test", "version": "0.1.0" }
        }
    });

    // 2. DNS Rebinding / CSRF: malicious Origin MUST return 403 Forbidden (even with valid token!)
    let evil_origin = client
        .post(&url)
        .header("Origin", "https://evil.example")
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body)
        .send()
        .await
        .unwrap();
    assert_eq!(evil_origin.status(), reqwest::StatusCode::FORBIDDEN);

    // 2b. Multiple Origin headers MUST return 403 Forbidden even when the first is loopback!
    let mut multi_origin_headers = reqwest::header::HeaderMap::new();
    multi_origin_headers.append(
        reqwest::header::ORIGIN,
        reqwest::header::HeaderValue::from_static("http://127.0.0.1:1420"),
    );
    multi_origin_headers.append(
        reqwest::header::ORIGIN,
        reqwest::header::HeaderValue::from_static("https://evil.example"),
    );
    let multi_origin = client
        .post(&url)
        .headers(multi_origin_headers)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body)
        .send()
        .await
        .unwrap();
    assert_eq!(multi_origin.status(), reqwest::StatusCode::FORBIDDEN);

    // 3. DNS Rebinding: spoofed Host header MUST return 403 Forbidden
    let evil_host = client
        .post(&url)
        .header("Host", "evil.example:38421")
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body)
        .send()
        .await
        .unwrap();
    assert_eq!(evil_host.status(), reqwest::StatusCode::FORBIDDEN);

    // 4. Without token -> MUST return 401 Unauthorized
    let unauth = client
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 5. Oversized body (> 1 MiB) -> MUST return 413 Payload Too Large
    let huge_payload = "a".repeat(MAX_HTTP_BODY_BYTES + 128);
    let oversized = client
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .body(huge_payload)
        .send()
        .await
        .unwrap();
    assert_eq!(oversized.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);

    // 6. With valid loopback Origin + valid Bearer token -> MUST return 200 OK
    let authed = client
        .post(&url)
        .header("Origin", "http://127.0.0.1:1420")
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body)
        .send()
        .await
        .unwrap();
    assert_eq!(authed.status(), reqwest::StatusCode::OK);
    let text = authed.text().await.unwrap();
    assert!(
        text.contains("inkant"),
        "expected inkant server info in {text}"
    );

    srv.abort();
}

#[test]
fn spike_b_sqlite_wal_100_concurrent_reads_and_writes_zero_busy() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join(".inkant").join("cache.db");
    // Initialize schema once
    {
        let conn = open_shadow_cache(&db_path).expect("init wal db");
        conn.execute(
            "INSERT INTO assets (id, title, alias, kind, tags, path, content_hash) VALUES ('cr', 'Code Review', 'cr', 'prompt', 'rust', 'cr.md', 'h0')",
            [],
        )
        .unwrap();
    }

    let busy_errors = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();

    // Simulate 2 independent desktop + MCP worker threads pounding 100 concurrent WAL transactions each
    for worker in 0..4 {
        let path = db_path.clone();
        let errs = Arc::clone(&busy_errors);
        handles.push(std::thread::spawn(move || {
            let conn = open_shadow_cache(&path).expect("open wal conn");
            for i in 0..100 {
                let res = if worker % 2 == 0 {
                    record_snapshot(&conn, "cr", &format!("worker-{worker}-iter-{i}"), None)
                        .map(|_| ())
                } else {
                    record_asset_usage(&conn, "cr")
                };
                if let Err(e) = res {
                    eprintln!("WAL error: {e}");
                    errs.fetch_add(1, Ordering::SeqCst);
                }
            }
        }));
    }

    for h in handles {
        h.join().expect("thread join");
    }
    assert_eq!(
        busy_errors.load(Ordering::SeqCst),
        0,
        "Spike B gate failed: encountered SQLITE_BUSY errors under concurrent WAL stress"
    );
}
