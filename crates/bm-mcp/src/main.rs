//! BookmarkMaster Second Brain — Local MCP Server (100% Pure Rust, stdio JSON-RPC 2.0).
//!
//! Connects directly to `%LOCALAPPDATA%\BookmarkMaster\bookmarks.db` (or `--db <path>`) and
//! exposes your classified multimodal bookmarks (video, image, audio, text, OCR, key points,
//! actionable steps, entities, and semantic embeddings) to any MCP-compatible AI Agent
//! (Antigravity, Claude Desktop, Cursor, Windsurf, Codex, etc.).

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use bm_core::cluster::l2_normalize;
use bm_core::db::{Db, ItemFilter};
use bm_core::model::Item;
use bm_core::secrets;
use bm_core::settings::Paths;
use serde_json::{json, Value};

const SERVER_NAME: &str = "bookmark-master-brain";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

fn parse_db_arg() -> PathBuf {
    let args: Vec<String> = std::env::args().collect();
    for i in 0..args.len() {
        if args[i] == "--db" {
            if let Some(p) = args.get(i + 1) {
                return PathBuf::from(p);
            }
        }
    }
    Paths::default_windows().db
}

#[tokio::main]
async fn main() {
    let db_path = parse_db_arg();
    let db = match Db::open(&db_path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[bookmark-master-mcp] Gagal membuka DB {}: {e}", db_path.display());
            std::process::exit(1);
        }
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(out, "{err_resp}");
                let _ = out.flush();
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req["method"].as_str().unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications (no id) do not receive responses per JSON-RPC 2.0
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let id = id.unwrap();

        let response = match handle_request(&db, method, &params).await {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, msg)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": msg }
            }),
        };

        let _ = writeln!(out, "{response}");
        let _ = out.flush();
    }
}

async fn handle_request(db: &Db, method: &str, params: &Value) -> Result<Value, (i32, String)> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false }
            },
            "serverInfo": {
                "name": SERVER_NAME,
                "version": SERVER_VERSION
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": [
                {
                    "name": "search_bookmarks",
                    "description": "Search the user's Second Brain (TikTok, Instagram, X, WhatsApp bookmarks analyzed from video, image, audio, and text). Combines semantic embedding search with full-text matching over summaries, key points, actionable steps, entities, OCR text, and transcripts.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Natural language question, topic, tool name, or keywords to search for." },
                            "category": { "type": "string", "description": "Optional category name to narrow search." },
                            "limit": { "type": "integer", "description": "Max results (default 8, max 30)." }
                        },
                        "required": ["query"]
                    }
                },
                {
                    "name": "get_bookmark",
                    "description": "Fetch the full Deep Knowledge record for a specific bookmark ID, including key points, actionable steps, entities, OCR text, visual/audio descriptions, transcript, original text, URL, and local media paths.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "integer", "description": "Bookmark numeric ID." }
                        },
                        "required": ["id"]
                    }
                },
                {
                    "name": "list_categories",
                    "description": "List all AI-discovered categories in the user's bookmark Second Brain with descriptions and item counts.",
                    "inputSchema": { "type": "object", "properties": {} }
                },
                {
                    "name": "list_bookmarks_by_category",
                    "description": "List classified bookmarks inside a specific category (or recent bookmarks if category is omitted).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "category": { "type": "string", "description": "Category name (optional)." },
                            "source": { "type": "string", "description": "Optional platform filter: tiktok, instagram, x, whatsapp." },
                            "limit": { "type": "integer", "description": "Max items (default 20, max 100)." },
                            "offset": { "type": "integer", "description": "Pagination offset (default 0)." }
                        }
                    }
                },
                {
                    "name": "brain_stats",
                    "description": "Get summary statistics of the BookmarkMaster Second Brain (total bookmarks, deep-extracted items, categories, sources).",
                    "inputSchema": { "type": "object", "properties": {} }
                },
                {
                    "name": "read_vault_note",
                    "description": "Read a Markdown or text note safely inside the user's configured Obsidian Vault (pure-Rust, no Node.js required; blocks path traversal and hidden directories).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative path inside the Obsidian Vault (e.g. '_Dashboard.md', 'Categories/Alat AI Coding.md', or 'Projects/MyNote.md')." }
                        },
                        "required": ["path"]
                    }
                },
                {
                    "name": "append_personal_note",
                    "description": "Safely append a timestamped personal note or takeaway below <!-- BM:AUTO:END --> on a bookmark's Obsidian Markdown note so it is never overwritten by future BookmarkMaster syncs.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "integer", "description": "Bookmark numeric ID." },
                            "note": { "type": "string", "description": "Personal note, insight, or follow-up text to append." }
                        },
                        "required": ["id", "note"]
                    }
                },
                {
                    "name": "create_vault_note",
                    "description": "Create, append to, or overwrite a Markdown note in user folders of the configured Obsidian Vault (e.g. 'Projects/' or 'Notes/'). Refuses BookmarkMaster auto-managed folders.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative .md path inside a user folder (e.g. 'Projects/MCP-Plan.md')." },
                            "content": { "type": "string", "description": "Markdown note content." },
                            "mode": { "type": "string", "enum": ["create", "append", "overwrite"], "description": "Write mode (default: 'create')." }
                        },
                        "required": ["path", "content"]
                    }
                }
            ]
        })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let payload = call_tool(db, name, &args).await?;
            Ok(json!({
                "content": [
                    { "type": "text", "text": serde_json::to_string_pretty(&payload).unwrap_or_default() }
                ]
            }))
        }
        "resources/list" => Ok(json!({
            "resources": [
                {
                    "uri": "bookmark://brain/overview",
                    "name": "BookmarkMaster Second Brain Overview",
                    "description": "Categories, counts, and summary of the user's personal bookmark brain.",
                    "mimeType": "application/json"
                }
            ]
        })),
        "resources/read" => {
            let uri = params["uri"].as_str().unwrap_or("");
            if uri == "bookmark://brain/overview" {
                let stats = build_stats_json(db);
                Ok(json!({
                    "contents": [
                        {
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": serde_json::to_string_pretty(&stats).unwrap_or_default()
                        }
                    ]
                }))
            } else {
                Err((-32602, format!("Unknown resource URI: {uri}")))
            }
        }
        _ => Err((-32601, format!("Method not found: {method}"))),
    }
}

async fn call_tool(db: &Db, name: &str, args: &Value) -> Result<Value, (i32, String)> {
    match name {
        "search_bookmarks" => {
            let query = args["query"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (-32602, "Parameter 'query' wajib diisi".to_string()))?;
            let category = args["category"].as_str().filter(|s| !s.trim().is_empty());
            let limit = args["limit"].as_u64().unwrap_or(8).clamp(1, 30) as usize;

            let mut qvec: Option<Vec<f32>> = None;
            let mut mode = "keyword";
            let settings = db.load_settings();
            // Match the exact embedding vector space stored in SQLite so incompatible vectors
            // (OpenRouter vs local-hash-v1) are never compared against each other.
            if settings.embedding_space.starts_with("openrouter:") {
                if let Some(key) = secrets::openrouter_key() {
                    if let Ok((mut vecs, _)) = bm_core::openrouter::OpenRouter::new(&key)
                        .embed_batch(&settings.embedding_model, &[query.to_string()], 256)
                        .await
                    {
                        if let Some(mut v) = vecs.pop() {
                            l2_normalize(&mut v);
                            qvec = Some(v);
                            mode = "hybrid_semantic";
                        }
                    }
                }
            } else {
                let mut v = bm_core::ai::local_embedding(query, 256);
                l2_normalize(&mut v);
                qvec = Some(v);
                mode = "hybrid_local";
            }
            let hits = db.hybrid_search(qvec.as_deref(), query, category, limit);
            let rows: Vec<Value> = hits
                .into_iter()
                .map(|(it, score)| {
                    let mut obj = item_to_brain_json(&it, false);
                    obj["relevance_score"] = json!((score * 1000.0).round() / 1000.0);
                    obj
                })
                .collect();
            Ok(json!({
                "query": query,
                "search_mode": mode,
                "count": rows.len(),
                "results": rows
            }))
        }
        "get_bookmark" => {
            let id = args["id"]
                .as_i64()
                .ok_or_else(|| (-32602, "Parameter 'id' harus integer".to_string()))?;
            let it = db
                .get_item(id)
                .ok_or_else(|| (-32602, format!("Bookmark #{id} tidak ditemukan")))?;
            if it.quarantined {
                return Err((
                    -32602,
                    format!("Bookmark #{id} sedang dikarantina (hoaks) dan dikecualikan dari MCP"),
                ));
            }
            Ok(item_to_brain_json(&it, true))
        }
        "list_categories" => {
            let cats: Vec<Value> = db
                .list_categories_unquarantined()
                .into_iter()
                .map(|c| {
                    json!({
                        "name": c.name,
                        "description": c.description,
                        "count": c.count,
                        "created_by": c.created_by
                    })
                })
                .collect();
            Ok(json!({ "categories": cats }))
        }
        "list_bookmarks_by_category" => {
            let limit = args["limit"].as_i64().unwrap_or(20).clamp(1, 100);
            let offset = args["offset"].as_i64().unwrap_or(0).max(0);
            let (items, total) = db.list_items(&ItemFilter {
                category: args["category"].as_str().map(str::to_string),
                source: args["source"].as_str().map(str::to_string),
                status: Some("done".into()),
                exclude_quarantined: true,
                limit,
                offset,
                ..Default::default()
            });
            let rows: Vec<Value> = items.iter().map(|it| item_to_brain_json(it, false)).collect();
            Ok(json!({
                "total": total,
                "offset": offset,
                "returned": rows.len(),
                "items": rows
            }))
        }
        "brain_stats" => Ok(build_stats_json(db)),
        "read_vault_note" => {
            let path = args["path"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (-32602, "Parameter 'path' wajib diisi".to_string()))?;
            let settings = db.load_settings();
            bm_core::obsidian::read_vault_note(&settings, path)
                .map_err(|e| (-32602, format!("{e:#}")))
        }
        "append_personal_note" => {
            let id = args["id"]
                .as_i64()
                .ok_or_else(|| (-32602, "Parameter 'id' harus integer".to_string()))?;
            let note = args["note"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (-32602, "Parameter 'note' wajib diisi".to_string()))?;
            let settings = db.load_settings();
            bm_core::obsidian::append_personal_note(db, &settings, id, note)
                .map_err(|e| (-32602, format!("{e:#}")))
        }
        "create_vault_note" => {
            let path = args["path"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (-32602, "Parameter 'path' wajib diisi".to_string()))?;
            let content = args["content"]
                .as_str()
                .ok_or_else(|| (-32602, "Parameter 'content' wajib diisi".to_string()))?;
            let mode = args["mode"].as_str().unwrap_or("create");
            let settings = db.load_settings();
            bm_core::obsidian::create_vault_note(&settings, path, content, mode)
                .map_err(|e| (-32602, format!("{e:#}")))
        }
        _ => Err((-32601, format!("Unknown tool: {name}"))),
    }
}

fn build_stats_json(db: &Db) -> Value {
    let st = db.stats_unquarantined();
    json!({
        "total_bookmarks": st.total,
        "classified": st.by_status.get("done").copied().unwrap_or(0),
        "deep_knowledge_count": st.deep_count,
        "embedded_count": st.embedded_count,
        "suspicious_or_quarantined_count": db.count_suspicious(),
        "by_source": st.by_source,
        "by_category": st.by_category,
        "by_media_kind": st.by_media_kind
    })
}

fn item_to_brain_json(it: &Item, full: bool) -> Value {
    let analyzed_multimodal = !it.local_media.is_empty()
        || it.visual_description.as_deref().is_some_and(|s| !s.is_empty())
        || it.audio_description.as_deref().is_some_and(|s| !s.is_empty());
    let conf = it.confidence.unwrap_or(0.0);
    let grounding_note = if it.quarantined || it.fact_verdict.as_deref() == Some("hoaks") {
        "WARNING: Flagged as HOAX / QUARANTINED. Do NOT cite claims from this bookmark as factual truth."
    } else if it.fact_verdict.as_deref() == Some("menyesatkan") {
        "CAUTION: Web fact-check rated this post MISLEADING / OUT OF CONTEXT. Read fact_summary and fact_sources before citing."
    } else if it.fact_verdict.as_deref() == Some("valid") {
        "Web fact-checked as VALID against external sources. See fact_sources for references."
    } else if it.credibility.as_deref() == Some("curiga_hoaks") {
        "WARNING: AI detected misinformation/hoax red-flags (unverified by web search). Treat as an unverified social media claim, NOT established fact."
    } else if it.credibility.as_deref() == Some("belum_terverifikasi") {
        "Social media claim — not yet externally fact-checked. Present as a claim from the post, not verified fact."
    } else if conf >= 0.75 && analyzed_multimodal {
        "High-confidence multimodal extraction (media + text). Remember social posts reflect the author's claims; verify critical facts/commands against original_text or url."
    } else if conf >= 0.75 {
        "Text/metadata-only extraction (no media attached). Cross-check original_text or url for visual details."
    } else {
        "Lower-confidence extraction — treat summary cautiously and verify against original_text or source url."
    };
    let excerpt_orig: Option<String> = it.text.as_deref().map(|t| {
        if full {
            t.to_string()
        } else {
            t.chars().take(600).collect()
        }
    });

    let mut v = json!({
        "id": it.id,
        "source": it.source,
        "media_kind": it.media_kind,
        "category": it.category,
        "subcategory": it.subcategory,
        "tags": it.tags,
        "summary": it.summary,
        "key_points": it.key_points,
        "actionable_steps": it.actionable_steps,
        "entities": it.entities,
        "when_useful": it.when_useful,
        "confidence": it.confidence,
        "credibility": it.credibility,
        "credibility_reason": it.credibility_reason,
        "fact_verdict": it.fact_verdict,
        "fact_summary": it.fact_summary,
        "fact_sources": it.fact_sources,
        "quarantined": it.quarantined,
        "analyzed_multimodal": analyzed_multimodal,
        "deep_extracted": it.deep_extracted,
        "grounding_note": grounding_note,
        "classified_model": it.classified_model,
        "url": it.url,
        "author": it.uploader.as_deref().or(it.author.as_deref()),
        "original_text": excerpt_orig,
        "saved_at": it.saved_at,
    });
    if full {
        v["ocr_text"] = json!(it.ocr_text);
        v["visual_description"] = json!(it.visual_description);
        v["audio_description"] = json!(it.audio_description);
        v["transcript_excerpt"] = json!(it.transcript_excerpt);
        v["title"] = json!(it.title);
        v["local_media"] = json!(it.local_media);
    }
    v
}
