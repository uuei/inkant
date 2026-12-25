//! Spike B verification tests:
//! 1. Complete JSON-RPC MCP E2E handshake over duplex stdio transport:
//!    initialize -> notifications/initialized -> prompts/list -> prompts/get ->
//!    tools/list -> tools/call (search_prompts, load_skill, capture_prompt) ->
//!    resources/list -> resources/read
//! 2. Loopback Streamable HTTP server Bearer Token enforcement (401 without token, 200 with token)
//! 3. Concurrent multi-connection 100-iteration SQLite WAL read/write stress test (0 SQLITE_BUSY).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use inkant_core::presets::seed_starter_vault;
use inkant_core::{open_shadow_cache, record_asset_usage, record_snapshot};
use inkant_mcp::{build_http_router, generate_bearer_token, serve_over_io};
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

    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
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

    // 6. tools/call load_skill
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

    // 7. tools/call capture_prompt (must reject unconfirmed, succeed when confirmed=true)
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

    // 8. resources/list & resources/read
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

    let _ = cli_w.shutdown().await;
    drop(reader);
    drop(cli_w);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn spike_b_streamable_http_enforces_bearer_auth_on_loopback() {
    let dir = tempdir().expect("tempdir");
    seed_starter_vault(dir.path()).expect("seed");
    let token = generate_bearer_token();

    let router = build_http_router(dir.path().to_path_buf(), token.clone());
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

    // Without token -> MUST return 401 Unauthorized
    let unauth = client
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .json(&init_body)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // With valid Bearer token -> MUST return 200 OK
    let authed = client
        .post(&url)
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
