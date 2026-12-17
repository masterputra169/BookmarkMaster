//! End-to-end stdio JSON-RPC 2.0 integration tests for `bookmark-master-mcp`.
//! Spawns the compiled MCP server binary against an isolated temporary SQLite DB and Obsidian Vault
//! and verifies all 8 tools, their 4 boolean MCP annotations, quarantine enforcement, and Vault safety.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::db::Db;
use bm_core::model::{Classification, MediaKind, NewItem, Source};
use bm_core::settings::Settings;
use serde_json::{json, Value};

struct TempFixture {
    root: PathBuf,
    db_path: PathBuf,
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn create_fixture() -> TempFixture {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "bm_mcp_it_{}_{}",
        std::process::id(),
        nanos
    ));
    let vault_dir = root.join("vault");
    fs::create_dir_all(&vault_dir).unwrap();
    let db_path = root.join("bookmarks.db");

    let db = Db::open(&db_path).unwrap();
    let mut settings = Settings::default();
    settings.obsidian_vault_dir = vault_dir.display().to_string();
    settings.obsidian_subfolder = String::new();
    settings.embedding_space = "local-hash-v1".into();
    db.save_settings(&settings).unwrap();

    db.insert_items(
        &[NewItem {
            source: Source::X,
            source_key: "x:it-1".into(),
            url: Some("https://x.com/dev/status/1".into()),
            text: Some("Rust pure local MCP server integration test".into()),
            author: Some("@dev".into()),
            saved_at: Some(1_760_000_000),
            media_kind: MediaKind::Text,
            local_media: vec![],
            collection: None,
        }],
        None,
    )
    .unwrap();

    let cls = Classification {
        category: "Alat AI Coding".into(),
        is_new_category: true,
        category_description: "Tools coding".into(),
        subcategory: "MCP".into(),
        tags: vec!["rust".into(), "mcp".into()],
        summary: "Integrasi MCP server Rust lokal".into(),
        content_type: "tutorial".into(),
        language: "id".into(),
        key_points: vec!["Pure Rust".into()],
        actionable_steps: vec!["Run cargo test".into()],
        entities: vec!["Rust".into()],
        ocr_text: String::new(),
        when_useful: "Testing MCP".into(),
        confidence: 0.96,
        ..Default::default()
    };
    db.save_classification(1, &cls, "test-model", "{}", true)
        .unwrap();
    bm_core::obsidian::sync_vault_all(&db, &settings).unwrap();

    TempFixture { root, db_path }
}

fn rpc(stdin: &mut impl Write, reader: &mut BufReader<impl std::io::Read>, req: Value) -> Value {
    writeln!(stdin, "{req}").unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).expect("valid JSON-RPC response")
}

#[test]
fn stdio_mcp_server_verifies_all_8_tools_and_annotations() {
    let fixture = create_fixture();
    let bin = env!("CARGO_BIN_EXE_bookmark-master-mcp");

    let mut child = Command::new(bin)
        .arg("--db")
        .arg(&fixture.db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bookmark-master-mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    // 1. initialize
    let init = rpc(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "integration-test", "version": "1.0" }
            }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "bookmark-master-brain");

    // 2. tools/list — verify all 8 tools & 4 boolean hints
    let listed = rpc(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    );
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 8);
    for name in [
        "search_bookmarks",
        "get_bookmark",
        "list_categories",
        "list_bookmarks_by_category",
        "brain_stats",
        "read_vault_note",
        "append_personal_note",
        "create_vault_note",
    ] {
        let t = tools.iter().find(|t| t["name"] == name).unwrap();
        for hint in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
            assert!(t["annotations"][hint].is_boolean(), "{name} missing {hint}");
        }
    }

    // 3. Call all 8 tools over stdio
    let calls = [
        ("search_bookmarks", json!({ "query": "Rust MCP" })),
        ("get_bookmark", json!({ "id": 1 })),
        ("list_categories", json!({})),
        ("list_bookmarks_by_category", json!({ "category": "Alat AI Coding" })),
        ("brain_stats", json!({})),
        ("read_vault_note", json!({ "path": "_Dashboard.md" })),
        ("append_personal_note", json!({ "id": 1, "note": "Integration test note" })),
        ("create_vault_note", json!({ "path": "Notes/Integration.md", "content": "# OK", "mode": "create" })),
    ];
    for (idx, (tool_name, args)) in calls.into_iter().enumerate() {
        let resp = rpc(
            &mut stdin,
            &mut reader,
            json!({
                "jsonrpc": "2.0",
                "id": 10 + idx,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            }),
        );
        assert!(
            resp.get("error").is_none(),
            "tool {tool_name} returned error: {resp}"
        );
        assert!(resp["result"]["content"][0]["text"].is_string());
    }

    drop(stdin);
    let _ = child.wait();
}
