//! SQLite persistence for bookmarks, classifications, categories, imports, usage and events.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};

use crate::model::{Classification, FailureKind, Item, Level, NewItem, Status};
use crate::settings::Settings;

pub const UNCATEGORIZED: &str = "Lainnya";

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemFilter {
    pub source: Option<String>,
    pub status: Option<String>,
    pub category: Option<String>,
    pub media_kind: Option<String>,
    pub search: Option<String>,
    /// When `Some(threshold)`, only returns done items whose classification confidence is `< threshold`.
    pub max_confidence: Option<f64>,
    /// Only items flagged `curiga_hoaks` by AI or fact-checked as `hoaks`/`menyesatkan`, or quarantined.
    pub suspicious_only: bool,
    /// Hide quarantined items (used by MCP server and Obsidian sync).
    pub exclude_quarantined: bool,
    /// Filter failed/skipped items by classified [`FailureKind`] slug (e.g. `"geo_restricted"`).
    pub failure_kind: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone)]
pub struct CategoryRow {
    pub name: String,
    pub description: String,
    pub count: i64,
    pub created_by: String,
}

#[derive(Debug, Clone)]
pub struct ImportRow {
    pub id: i64,
    pub path: String,
    pub detected: String,
    pub items_found: i64,
    pub items_new: i64,
    pub created_at: i64,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EventRow {
    pub id: i64,
    pub ts: i64,
    pub level: String,
    pub item_id: Option<i64>,
    pub stage: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct UsageTotals {
    pub requests: i64,
    pub prompt_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub total: i64,
    pub deep_count: i64,
    pub embedded_count: i64,
    pub by_status: HashMap<String, i64>,
    pub by_source: Vec<(String, i64)>,
    pub by_category: Vec<(String, i64)>,
    pub by_content_type: Vec<(String, i64)>,
    pub by_language: Vec<(String, i64)>,
    pub by_media_kind: Vec<(String, i64)>,
    pub by_month: Vec<(String, i64)>,
}

impl Stats {
    pub fn count(&self, s: Status) -> i64 {
        self.by_status.get(s.as_str()).copied().unwrap_or(0)
    }
}

/// Item that still needs an embedding / cluster assignment.
#[derive(Debug, Clone)]
pub struct ClusterInput {
    pub item_id: i64,
    pub text: String,
    pub category: String,
    pub summary: String,
    pub embedding: Option<Vec<f32>>,
}

pub struct Db {
    conn: Mutex<Connection>,
    read_conn: Option<Mutex<Connection>>,
    version: AtomicU64,
}

const ITEM_COLUMNS: &str = "i.id, i.source, i.source_key, i.url, i.text, i.author, i.saved_at, i.imported_at,
    i.media_kind, i.local_media, i.media_fetched, i.collection, i.status, i.attempts, i.last_error,
    i.title, i.uploader, i.content_platform, i.duration_secs, i.updated_at,
    c.category, c.subcategory, c.tags, c.summary, c.content_type, c.language, c.confidence,
    c.visual_description, c.audio_description, c.transcript_excerpt, c.model, c.created_at, c.sensitive,
    c.key_points, c.actionable_steps, c.entities, c.ocr_text, c.when_useful, c.deep_extracted,
    c.credibility, c.credibility_reason, i.fact_verdict, i.fact_summary, i.fact_sources, i.fact_checked_at,
    i.fact_model, i.quarantined";

/// Index of the first column after `ITEM_COLUMNS` (used when selecting extra columns like `c.embedding`).
const ITEM_COLUMNS_LEN: usize = 47;

/// SQL predicate (on aliases `i`, `c`) for items needing hoax attention.
const SUSPICIOUS_SQL: &str = "(COALESCE(i.quarantined, 0) = 1
    OR i.fact_verdict IN ('hoaks', 'menyesatkan')
    OR (i.fact_verdict IS NULL AND c.credibility = 'curiga_hoaks'))";

fn parse_json_vec(raw: Option<String>) -> Vec<String> {
    raw.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn row_to_item(r: &Row) -> rusqlite::Result<Item> {
    let media: String = r.get(9)?;
    let tags: Option<String> = r.get(22)?;
    Ok(Item {
        id: r.get(0)?,
        source: r.get(1)?,
        source_key: r.get(2)?,
        url: r.get(3)?,
        text: r.get(4)?,
        author: r.get(5)?,
        saved_at: r.get(6)?,
        imported_at: r.get(7)?,
        media_kind: r.get(8)?,
        local_media: serde_json::from_str(&media).unwrap_or_default(),
        media_fetched: r.get::<_, i64>(10)? != 0,
        collection: r.get(11)?,
        status: r.get(12)?,
        attempts: r.get(13)?,
        last_error: r.get(14)?,
        title: r.get(15)?,
        uploader: r.get(16)?,
        content_platform: r.get(17)?,
        duration_secs: r.get(18)?,
        updated_at: r.get(19)?,
        category: r.get(20)?,
        subcategory: r.get(21)?,
        tags: parse_json_vec(tags),
        summary: r.get(23)?,
        content_type: r.get(24)?,
        language: r.get(25)?,
        confidence: r.get(26)?,
        visual_description: r.get(27)?,
        audio_description: r.get(28)?,
        transcript_excerpt: r.get(29)?,
        classified_model: r.get(30)?,
        classified_at: r.get(31)?,
        sensitive: r.get::<_, Option<i64>>(32)?.unwrap_or(0) != 0,
        key_points: parse_json_vec(r.get(33)?),
        actionable_steps: parse_json_vec(r.get(34)?),
        entities: parse_json_vec(r.get(35)?),
        ocr_text: r.get(36)?,
        when_useful: r.get(37)?,
        deep_extracted: r.get::<_, Option<i64>>(38)?.unwrap_or(0) != 0,
        credibility: r.get::<_, Option<String>>(39)?.filter(|s| !s.is_empty()),
        credibility_reason: r.get::<_, Option<String>>(40)?.filter(|s| !s.is_empty()),
        fact_verdict: r.get::<_, Option<String>>(41)?.filter(|s| !s.is_empty()),
        fact_summary: r.get::<_, Option<String>>(42)?.filter(|s| !s.is_empty()),
        fact_sources: parse_json_vec(r.get(43)?),
        fact_checked_at: r.get(44)?,
        fact_model: r.get(45)?,
        quarantined: r.get::<_, Option<i64>>(46)?.unwrap_or(0) != 0,
    })
}

fn vec_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn blob_to_vec(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn fast_dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut ac = a.chunks_exact(4);
    let mut bc = b.chunks_exact(4);
    for (x, y) in ac.by_ref().zip(bc.by_ref()) {
        s0 += x[0] * y[0];
        s1 += x[1] * y[1];
        s2 += x[2] * y[2];
        s3 += x[3] * y[3];
    }
    let rem: f32 = ac.remainder().iter().zip(bc.remainder()).map(|(x, y)| x * y).sum();
    s0 + s1 + s2 + s3 + rem
}

/// Zero-allocation case-insensitive substring match when both haystack and needle are ASCII,
/// with exact Unicode lowercase fallback when either side contains non-ASCII characters.
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_empty() {
        return false;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        if hb.len() < nb.len() {
            return false;
        }
        return hb.windows(nb.len()).any(|w| {
            w.iter()
                .zip(nb.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        });
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// Builds an FTS5 trigram `MATCH` query when every whitespace token is ASCII and has length >= 3;
/// returns `None` for shorter or non-ASCII queries so `list_items` uses the 16-column `LIKE` fallback.
fn build_fts_query(raw: &str) -> Option<String> {
    let mut tokens = Vec::new();
    for tok in raw.split_whitespace() {
        if !tok.is_ascii() || tok.len() < 3 {
            return None;
        }
        let escaped = tok.replace('"', "\"\"");
        tokens.push(format!("\"{escaped}\""));
    }
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

fn escape_like_pattern(tok: &str) -> String {
    let mut out = String::with_capacity(tok.len() + 2);
    out.push('%');
    for ch in tok.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('%');
    out
}

fn sync_fts_row(conn: &Connection, item_id: i64) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM items_fts WHERE rowid=?1")?
        .execute([item_id])?;
    conn.prepare_cached(
        "INSERT INTO items_fts(rowid, title, text, author, url, category, subcategory, tags, summary,
            visual_description, audio_description, transcript_excerpt, key_points, actionable_steps,
            entities, ocr_text, when_useful)
         SELECT i.id, COALESCE(i.title,''), COALESCE(i.text,''), COALESCE(i.author,''), COALESCE(i.url,''),
                COALESCE(c.category,''), COALESCE(c.subcategory,''), COALESCE(c.tags,''), COALESCE(c.summary,''),
                COALESCE(c.visual_description,''), COALESCE(c.audio_description,''), COALESCE(c.transcript_excerpt,''),
                COALESCE(c.key_points,''), COALESCE(c.actionable_steps,''), COALESCE(c.entities,''),
                COALESCE(c.ocr_text,''), COALESCE(c.when_useful,'')
         FROM items i LEFT JOIN classifications c ON c.item_id = i.id
         WHERE i.id = ?1",
    )?
    .execute([item_id])?;
    Ok(())
}

fn delete_fts_row(conn: &Connection, item_id: i64) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM items_fts WHERE rowid=?1")?
        .execute([item_id])?;
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).ok();
        }
        let conn = Connection::open(path).with_context(|| format!("membuka {}", path.display()))?;
        Self::init(conn, Some(path))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut conn: Connection, path: Option<&Path>) -> Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -64000;
            PRAGMA mmap_size = 268435456;
            PRAGMA busy_timeout = 5000;
            CREATE TABLE IF NOT EXISTS items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source TEXT NOT NULL,
                source_key TEXT NOT NULL UNIQUE,
                url TEXT,
                text TEXT,
                author TEXT,
                saved_at INTEGER,
                imported_at INTEGER NOT NULL,
                import_id INTEGER,
                media_kind TEXT NOT NULL,
                local_media TEXT NOT NULL DEFAULT '[]',
                media_fetched INTEGER NOT NULL DEFAULT 0,
                collection TEXT,
                status TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                title TEXT,
                uploader TEXT,
                content_platform TEXT,
                duration_secs REAL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_items_status ON items(status, id);
            CREATE INDEX IF NOT EXISTS idx_items_source ON items(source);
            CREATE TABLE IF NOT EXISTS classifications (
                item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
                category TEXT NOT NULL,
                subcategory TEXT,
                tags TEXT NOT NULL DEFAULT '[]',
                summary TEXT,
                content_type TEXT,
                language TEXT,
                confidence REAL,
                visual_description TEXT,
                audio_description TEXT,
                transcript_excerpt TEXT,
                sensitive INTEGER NOT NULL DEFAULT 0,
                model TEXT,
                raw_json TEXT,
                embedding BLOB,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_class_category ON classifications(category);
            CREATE TABLE IF NOT EXISTS categories (
                name TEXT PRIMARY KEY COLLATE NOCASE,
                description TEXT NOT NULL DEFAULT '',
                created_by TEXT NOT NULL DEFAULT 'ai',
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS imports (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL,
                file_hash TEXT NOT NULL,
                detected TEXT NOT NULL DEFAULT '',
                items_found INTEGER NOT NULL DEFAULT 0,
                items_new INTEGER NOT NULL DEFAULT 0,
                note TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_imports_hash ON imports(file_hash);
            CREATE TABLE IF NOT EXISTS usage (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts INTEGER NOT NULL,
                model TEXT NOT NULL,
                kind TEXT NOT NULL,
                prompt_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cost_usd REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_usage_ts ON usage(ts);
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts INTEGER NOT NULL,
                level TEXT NOT NULL,
                item_id INTEGER,
                stage TEXT NOT NULL,
                message TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_level ON events(level, id);
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;
        // Safe idempotent migrations for Deep Second Brain columns on existing databases
        for ddl in [
            "ALTER TABLE classifications ADD COLUMN key_points TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE classifications ADD COLUMN actionable_steps TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE classifications ADD COLUMN entities TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE classifications ADD COLUMN ocr_text TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE classifications ADD COLUMN when_useful TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE classifications ADD COLUMN deep_extracted INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE classifications ADD COLUMN credibility TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE classifications ADD COLUMN credibility_reason TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE items ADD COLUMN fact_verdict TEXT",
            "ALTER TABLE items ADD COLUMN fact_summary TEXT",
            "ALTER TABLE items ADD COLUMN fact_sources TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE items ADD COLUMN fact_checked_at INTEGER",
            "ALTER TABLE items ADD COLUMN fact_model TEXT",
            "ALTER TABLE items ADD COLUMN quarantined INTEGER NOT NULL DEFAULT 0",
        ] {
            let _ = conn.execute(ddl, []);
        }
        // Covering & expression indexes + FTS5 trigram full-text search virtual table
        let fts_sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='items_fts'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(existing_sql) = fts_sql {
            if !existing_sql.to_ascii_lowercase().contains("trigram") {
                conn.execute("DROP TABLE IF EXISTS items_fts", [])?;
            }
        }
        conn.execute_batch(
            "
            CREATE INDEX IF NOT EXISTS idx_items_order ON items(COALESCE(saved_at, imported_at) DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_items_status_order ON items(status, COALESCE(saved_at, imported_at) DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_items_quarantined ON items(quarantined);
            CREATE INDEX IF NOT EXISTS idx_items_fact_verdict ON items(fact_verdict);
            CREATE INDEX IF NOT EXISTS idx_items_media_kind ON items(media_kind);
            CREATE INDEX IF NOT EXISTS idx_class_confidence ON classifications(confidence);
            CREATE INDEX IF NOT EXISTS idx_class_deep ON classifications(deep_extracted);
            CREATE INDEX IF NOT EXISTS idx_class_credibility ON classifications(credibility);
            CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
                title, text, author, url, category, subcategory, tags, summary,
                visual_description, audio_description, transcript_excerpt,
                key_points, actionable_steps, entities, ocr_text, when_useful,
                tokenize='trigram'
            );
            ",
        )?;
        // Atomic idempotent FTS5 reconciliation whenever row counts diverge
        let items_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
            .unwrap_or(0);
        let fts_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM items_fts", [], |r| r.get(0))
            .unwrap_or(0);
        if items_count != fts_count {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM items_fts", [])?;
            tx.execute(
                "INSERT INTO items_fts(rowid, title, text, author, url, category, subcategory, tags, summary,
                    visual_description, audio_description, transcript_excerpt, key_points, actionable_steps,
                    entities, ocr_text, when_useful)
                 SELECT i.id, COALESCE(i.title,''), COALESCE(i.text,''), COALESCE(i.author,''), COALESCE(i.url,''),
                        COALESCE(c.category,''), COALESCE(c.subcategory,''), COALESCE(c.tags,''), COALESCE(c.summary,''),
                        COALESCE(c.visual_description,''), COALESCE(c.audio_description,''), COALESCE(c.transcript_excerpt,''),
                        COALESCE(c.key_points,''), COALESCE(c.actionable_steps,''), COALESCE(c.entities,''),
                        COALESCE(c.ocr_text,''), COALESCE(c.when_useful,'')
                 FROM items i LEFT JOIN classifications c ON c.item_id = i.id",
                [],
            )?;
            tx.commit()?;
        }

        let read_conn = path.and_then(|p| {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let rc = Connection::open_with_flags(p, flags).ok()?;
            let _ = rc.execute_batch(
                "
                PRAGMA temp_store = MEMORY;
                PRAGMA cache_size = -64000;
                PRAGMA mmap_size = 268435456;
                PRAGMA busy_timeout = 5000;
                PRAGMA query_only = ON;
                ",
            );
            Some(Mutex::new(rc))
        });

        Ok(Self {
            conn: Mutex::new(conn),
            read_conn,
            version: AtomicU64::new(1),
        })
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// SQLite file change counter visible to `read_conn` (detects external process writes such as MCP/CLI).
    pub fn data_version(&self) -> i64 {
        self.rc()
            .prepare_cached("PRAGMA data_version")
            .and_then(|mut st| st.query_row([], |r| r.get(0)))
            .unwrap_or(0)
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::Release);
    }

    fn c(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Read-only connection handle (separate WAL connection on file-backed DBs so UI queries and
    /// semantic search never contend with background write transactions).
    fn rc(&self) -> MutexGuard<'_, Connection> {
        match &self.read_conn {
            Some(m) => m.lock().unwrap_or_else(|p| p.into_inner()),
            None => self.c(),
        }
    }

    /// Items left mid-flight by a crash/close go back to their queue.
    pub fn recover_interrupted(&self) -> usize {
        let total = {
            let c = self.c();
            let t = now();
            let a = c
                .execute(
                    "UPDATE items SET status='pending', updated_at=?1 WHERE status='fetching'",
                    [t],
                )
                .unwrap_or(0);
            let b = c
                .execute(
                    "UPDATE items SET status='ready', updated_at=?1 WHERE status='classifying'",
                    [t],
                )
                .unwrap_or(0);
            a + b
        };
        if total > 0 {
            self.bump();
        }
        total
    }

    // ------------------------------------------------------------------ settings

    pub fn load_settings(&self) -> Settings {
        let raw: Option<String> = self
            .rc()
            .query_row("SELECT value FROM settings WHERE key='settings'", [], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        raw.and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .sanitized()
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        let json = serde_json::to_string(s)?;
        self.c().execute(
            "INSERT INTO settings(key, value) VALUES('settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [json],
        )?;
        self.bump();
        Ok(())
    }

    // ------------------------------------------------------------------ imports

    pub fn import_seen(&self, hash: &str) -> Option<ImportRow> {
        self.rc()
            .query_row(
                "SELECT id, path, detected, items_found, items_new, created_at, note FROM imports
                 WHERE file_hash=?1 ORDER BY id DESC LIMIT 1",
                [hash],
                |r| {
                    Ok(ImportRow {
                        id: r.get(0)?,
                        path: r.get(1)?,
                        detected: r.get(2)?,
                        items_found: r.get(3)?,
                        items_new: r.get(4)?,
                        created_at: r.get(5)?,
                        note: r.get(6)?,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn create_import(&self, path: &str, hash: &str) -> Result<i64> {
        let id = {
            let c = self.c();
            c.execute(
                "INSERT INTO imports(path, file_hash, created_at) VALUES(?1, ?2, ?3)",
                params![path, hash, now()],
            )?;
            c.last_insert_rowid()
        };
        self.bump();
        Ok(id)
    }

    pub fn finish_import(&self, id: i64, detected: &str, found: i64, new: i64, note: Option<&str>) {
        let _ = self.c().execute(
            "UPDATE imports SET detected=?2, items_found=?3, items_new=?4, note=?5 WHERE id=?1",
            params![id, detected, found, new, note],
        );
        self.bump();
    }

    pub fn list_imports(&self, limit: i64) -> Vec<ImportRow> {
        let c = self.rc();
        let mut st = match c.prepare_cached(
            "SELECT id, path, detected, items_found, items_new, created_at, note FROM imports ORDER BY id DESC LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map([limit], |r| {
            Ok(ImportRow {
                id: r.get(0)?,
                path: r.get(1)?,
                detected: r.get(2)?,
                items_found: r.get(3)?,
                items_new: r.get(4)?,
                created_at: r.get(5)?,
                note: r.get(6)?,
            })
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default()
    }

    // ------------------------------------------------------------------ items

    /// Inserts new bookmarks; duplicates (same `source_key`) are ignored, but a duplicate may
    /// enrich an existing row with text it was missing. Returns `(inserted, duplicates)`.
    pub fn insert_items(&self, items: &[NewItem], import_id: Option<i64>) -> Result<(usize, usize)> {
        let mut touched_ids: Vec<i64> = Vec::new();
        let (inserted, dup) = {
            let mut c = self.c();
            let tx = c.transaction()?;
            let mut inserted = 0usize;
            let mut dup = 0usize;
            {
                let mut ins = tx.prepare_cached(
                    "INSERT OR IGNORE INTO items(source, source_key, url, text, author, saved_at, imported_at,
                        import_id, media_kind, local_media, collection, status, updated_at)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?7)",
                )?;
                let mut enrich = tx.prepare_cached(
                    "UPDATE items SET text = COALESCE(text, ?2), author = COALESCE(author, ?3),
                        saved_at = COALESCE(saved_at, ?4), collection = COALESCE(collection, ?5)
                     WHERE source_key = ?1",
                )?;
                let mut find_id = tx.prepare_cached("SELECT id FROM items WHERE source_key = ?1")?;
                let t = now();
                for it in items {
                    let status = if it.needs_fetch() {
                        Status::Pending
                    } else {
                        Status::Ready
                    };
                    let media = serde_json::to_string(&it.local_media)?;
                    let n = ins.execute(params![
                        it.source.as_str(),
                        it.source_key,
                        it.url,
                        it.text,
                        it.author,
                        it.saved_at,
                        t,
                        import_id,
                        it.media_kind.as_str(),
                        media,
                        it.collection,
                        status.as_str(),
                    ])?;
                    if n == 1 {
                        inserted += 1;
                        touched_ids.push(tx.last_insert_rowid());
                    } else {
                        dup += 1;
                        let upd = enrich.execute(params![
                            it.source_key,
                            it.text,
                            it.author,
                            it.saved_at,
                            it.collection
                        ])?;
                        if upd > 0 {
                            if let Ok(existing_id) = find_id.query_row([&it.source_key], |r| r.get::<_, i64>(0)) {
                                touched_ids.push(existing_id);
                            }
                        }
                    }
                }
            }
            for id in touched_ids {
                let _ = sync_fts_row(&tx, id);
            }
            tx.commit()?;
            (inserted, dup)
        };
        if inserted > 0 || dup > 0 {
            self.bump();
        }
        Ok((inserted, dup))
    }

    /// Atomically moves the oldest item in `from` to `to` and returns it.
    pub fn claim_next(&self, from: Status, to: Status) -> Option<Item> {
        let id = {
            let c = self.c();
            c.query_row(
                "UPDATE items SET status=?2, updated_at=?3
                 WHERE id = (SELECT id FROM items WHERE status=?1 ORDER BY id LIMIT 1)
                 RETURNING id",
                params![from.as_str(), to.as_str(), now()],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
        }?;
        self.bump();
        self.get_item(id)
    }

    pub fn get_item(&self, id: i64) -> Option<Item> {
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items i LEFT JOIN classifications c ON c.item_id = i.id WHERE i.id=?1"
        );
        self.rc()
            .prepare_cached(&sql)
            .ok()?
            .query_row([id], row_to_item)
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_status(&self, id: i64, status: Status) {
        let _ = self.c().execute(
            "UPDATE items SET status=?2, updated_at=?3 WHERE id=?1",
            params![id, status.as_str(), now()],
        );
        self.bump();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mark_fetched(
        &self,
        id: i64,
        title: Option<&str>,
        uploader: Option<&str>,
        content_platform: Option<&str>,
        duration: Option<f64>,
        media_kind: Option<&str>,
        files: &[String],
        note: Option<&str>,
    ) {
        let media = serde_json::to_string(files).unwrap_or_else(|_| "[]".into());
        {
            let c = self.c();
            let _ = c.execute(
                "UPDATE items SET status='ready', title=COALESCE(?2, title), uploader=COALESCE(?3, uploader),
                    content_platform=COALESCE(?4, content_platform), duration_secs=COALESCE(?5, duration_secs),
                    media_kind=COALESCE(?6, media_kind), local_media=?7, media_fetched=?8, last_error=?9, updated_at=?10
                 WHERE id=?1",
                params![
                    id,
                    title,
                    uploader,
                    content_platform,
                    duration,
                    media_kind,
                    media,
                    (!files.is_empty()) as i64,
                    note,
                    now()
                ],
            );
            if title.is_some() {
                let _ = sync_fts_row(&c, id);
            }
        }
        self.bump();
    }

    pub fn clear_fetched_media(&self, id: i64) {
        let _ = self.c().execute(
            "UPDATE items SET local_media='[]', media_fetched=0 WHERE id=?1",
            [id],
        );
        self.bump();
    }

    pub fn mark_failed(&self, id: i64, error: &str) {
        let _ = self.c().execute(
            "UPDATE items SET status='failed', attempts=attempts+1, last_error=?2, updated_at=?3 WHERE id=?1",
            params![id, error, now()],
        );
        self.bump();
    }

    pub fn mark_skipped(&self, id: i64, reason: &str) {
        let _ = self.c().execute(
            "UPDATE items SET status='skipped', last_error=?2, updated_at=?3 WHERE id=?1",
            params![id, reason, now()],
        );
        self.bump();
    }

    /// Failed item goes back to the start of the pipeline (download again if it has a URL
    /// and no media yet). Returns `true` if a row actually transitioned.
    pub fn retry_item(&self, id: i64) -> bool {
        let updated = self
            .c()
            .execute(
                "UPDATE items SET status = CASE
                        WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                        ELSE 'ready' END,
                    last_error=NULL, updated_at=?2
                 WHERE id=?1 AND status IN ('failed','skipped','done')",
                params![id, now()],
            )
            .unwrap_or(0);
        if updated > 0 {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Batch version of [`Self::retry_item`] in a single SQLite transaction.
    pub fn retry_items_batch(&self, ids: &[i64]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let updated = {
            let mut c = self.c();
            let Ok(tx) = c.transaction() else {
                return 0;
            };
            let ts = now();
            let mut n = 0usize;
            {
                let Ok(mut st) = tx.prepare_cached(
                    "UPDATE items SET status = CASE
                            WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                            ELSE 'ready' END,
                        last_error=NULL, updated_at=?2
                     WHERE id=?1 AND status IN ('failed','skipped','done')",
                ) else {
                    return 0;
                };
                for &id in ids {
                    n += st.execute(params![id, ts]).unwrap_or(0);
                }
            }
            if tx.commit().is_ok() { n } else { 0 }
        };
        if updated > 0 {
            self.bump();
        }
        updated
    }

    pub fn retry_all_failed(&self) -> usize {
        let n = self
            .c()
            .execute(
                "UPDATE items SET status = CASE
                        WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                        ELSE 'ready' END,
                    last_error=NULL, updated_at=?1
                 WHERE status='failed'",
                [now()],
            )
            .unwrap_or(0);
        if n > 0 {
            self.bump();
        }
        n
    }

    /// Returns grouped counts of currently `failed` items by [`FailureKind`], sorted descending.
    pub fn failure_counts(&self) -> Vec<(FailureKind, i64)> {
        let mut map: HashMap<FailureKind, i64> = HashMap::new();
        let c = self.rc();
        if let Ok(mut st) = c.prepare_cached("SELECT COALESCE(last_error, '') FROM items WHERE status='failed'") {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
                for err in rows.flatten() {
                    *map.entry(FailureKind::classify(&err)).or_insert(0) += 1;
                }
            }
        }
        let mut out: Vec<(FailureKind, i64)> = map.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out
    }

    /// Retries ONLY retryable/transient failures (`Network`, `RateLimit`, `AiError`, `Other`),
    /// skipping permanent source blocks (`Unavailable`, `GeoRestricted`, `LoginRequired`).
    /// Returns `(retried_count, skipped_permanent_count)`.
    pub fn retry_transient_failed(&self) -> (usize, usize) {
        let (retried, skipped) = {
            let mut c = self.c();
            let rows: Vec<(i64, String)> = match c
                .prepare_cached("SELECT id, COALESCE(last_error, '') FROM items WHERE status='failed'")
            {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            let mut retried = 0usize;
            let mut skipped = 0usize;
            if let Ok(tx) = c.transaction() {
                let ts = now();
                {
                    if let Ok(mut st) = tx.prepare_cached(
                        "UPDATE items SET status = CASE
                                WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                                ELSE 'ready' END,
                            last_error=NULL, updated_at=?2
                         WHERE id=?1 AND status='failed'",
                    ) {
                        for (id, err) in rows {
                            if FailureKind::classify(&err).is_retryable() {
                                if st.execute(params![id, ts]).unwrap_or(0) > 0 {
                                    retried += 1;
                                }
                            } else {
                                skipped += 1;
                            }
                        }
                    }
                }
                let _ = tx.commit();
            }
            (retried, skipped)
        };
        if retried > 0 {
            self.bump();
        }
        (retried, skipped)
    }

    /// Retries all `failed` (or `skipped`) items whose classified failure matches one of `kinds`.
    pub fn retry_failed_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let retried = {
            let mut c = self.c();
            let rows: Vec<(i64, String)> = match c
                .prepare_cached("SELECT id, COALESCE(last_error, '') FROM items WHERE status IN ('failed','skipped')")
            {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            let mut retried = 0usize;
            if let Ok(tx) = c.transaction() {
                let ts = now();
                {
                    if let Ok(mut st) = tx.prepare_cached(
                        "UPDATE items SET status = CASE
                                WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                                ELSE 'ready' END,
                            last_error=NULL, updated_at=?2
                         WHERE id=?1",
                    ) {
                        for (id, err) in rows {
                            if kinds.contains(&FailureKind::classify(&err)) && st.execute(params![id, ts]).unwrap_or(0) > 0 {
                                retried += 1;
                            }
                        }
                    }
                }
                let _ = tx.commit();
            }
            retried
        };
        if retried > 0 {
            self.bump();
        }
        retried
    }

    /// Moves matching `failed` items into `status='skipped'` (archived) so permanently dead or
    /// geo-blocked links stop cluttering active errors while preserving their URL & reason.
    pub fn archive_failed_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let archived = {
            let mut c = self.c();
            let rows: Vec<(i64, String)> = match c
                .prepare_cached("SELECT id, COALESCE(last_error, '') FROM items WHERE status='failed'")
            {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            let mut archived = 0usize;
            if let Ok(tx) = c.transaction() {
                let ts = now();
                {
                    if let Ok(mut st) = tx.prepare_cached(
                        "UPDATE items SET status='skipped', updated_at=?2 WHERE id=?1 AND status='failed'",
                    ) {
                        for (id, err) in rows {
                            if kinds.contains(&FailureKind::classify(&err)) && st.execute(params![id, ts]).unwrap_or(0) > 0 {
                                archived += 1;
                            }
                        }
                    }
                }
                let _ = tx.commit();
            }
            archived
        };
        if archived > 0 {
            self.bump();
        }
        archived
    }

    /// Returns grouped counts of currently archived (`skipped`) items by [`FailureKind`], sorted descending.
    pub fn archived_failure_counts(&self) -> Vec<(FailureKind, i64)> {
        let mut map: HashMap<FailureKind, i64> = HashMap::new();
        let c = self.rc();
        if let Ok(mut st) = c.prepare_cached("SELECT COALESCE(last_error, '') FROM items WHERE status='skipped'") {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
                for err in rows.flatten() {
                    *map.entry(FailureKind::classify(&err)).or_insert(0) += 1;
                }
            }
        }
        let mut out: Vec<(FailureKind, i64)> = map.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out
    }

    /// Rolls back matching archived (`skipped`) items to `failed` status, preserving `last_error`.
    pub fn rollback_archived_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let restored = {
            let mut c = self.c();
            let rows: Vec<(i64, String)> = match c
                .prepare_cached("SELECT id, COALESCE(last_error, '') FROM items WHERE status='skipped'")
            {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            let mut restored = 0usize;
            if let Ok(tx) = c.transaction() {
                let ts = now();
                {
                    if let Ok(mut st) = tx.prepare_cached(
                        "UPDATE items SET status='failed', updated_at=?2 WHERE id=?1 AND status='skipped'",
                    ) {
                        for (id, err) in rows {
                            if kinds.contains(&FailureKind::classify(&err)) && st.execute(params![id, ts]).unwrap_or(0) > 0 {
                                restored += 1;
                            }
                        }
                    }
                }
                let _ = tx.commit();
            }
            restored
        };
        if restored > 0 {
            self.bump();
        }
        restored
    }

    /// Rolls back ALL archived (`skipped`) items to `failed` status, preserving `last_error`.
    pub fn rollback_all_archived(&self) -> usize {
        let n = self
            .c()
            .execute(
                "UPDATE items SET status='failed', updated_at=?1 WHERE status='skipped'",
                [now()],
            )
            .unwrap_or(0);
        if n > 0 {
            self.bump();
        }
        n
    }

    /// Rolls back one archived (`skipped`) item to `failed` status, preserving `last_error`.
    pub fn rollback_archived_item(&self, id: i64) -> bool {
        let ok = self
            .c()
            .execute(
                "UPDATE items SET status='failed', updated_at=?2 WHERE id=?1 AND status='skipped'",
                params![id, now()],
            )
            .unwrap_or(0)
            > 0;
        if ok {
            self.bump();
        }
        ok
    }

    /// Retries ONLY archived (`skipped`) items whose classified failure matches one of `kinds`.
    pub fn retry_archived_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let retried = {
            let mut c = self.c();
            let rows: Vec<(i64, String)> = match c
                .prepare_cached("SELECT id, COALESCE(last_error, '') FROM items WHERE status='skipped'")
            {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            let mut retried = 0usize;
            if let Ok(tx) = c.transaction() {
                let ts = now();
                {
                    if let Ok(mut st) = tx.prepare_cached(
                        "UPDATE items SET status = CASE
                                WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                                ELSE 'ready' END,
                            last_error=NULL, updated_at=?2
                         WHERE id=?1 AND status='skipped'",
                    ) {
                        for (id, err) in rows {
                            if kinds.contains(&FailureKind::classify(&err)) && st.execute(params![id, ts]).unwrap_or(0) > 0 {
                                retried += 1;
                            }
                        }
                    }
                }
                let _ = tx.commit();
            }
            retried
        };
        if retried > 0 {
            self.bump();
        }
        retried
    }

    /// Single-pass count of `(low_confidence, suspicious, unscreened_hoax)` for fast dashboard snapshots.
    pub fn snapshot_triage_counts(&self, low_conf_threshold: f64) -> (i64, i64, i64) {
        let sql = format!(
            "SELECT
                COALESCE(SUM(CASE WHEN i.status = 'done' AND c.confidence IS NOT NULL AND c.confidence < ?1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN {SUSPICIOUS_SQL} THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.status = 'done' AND c.item_id IS NOT NULL AND COALESCE(c.credibility, '') = '' THEN 1 ELSE 0 END), 0)
             FROM items i LEFT JOIN classifications c ON c.item_id = i.id"
        );
        self.rc()
            .prepare_cached(&sql)
            .and_then(|mut st| st.query_row([low_conf_threshold], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))))
            .unwrap_or((0, 0, 0))
    }

    pub fn count_suspicious(&self) -> i64 {
        let sql = format!(
            "SELECT COUNT(*) FROM items i LEFT JOIN classifications c ON c.item_id = i.id
             WHERE {SUSPICIOUS_SQL}"
        );
        self.rc()
            .prepare_cached(&sql)
            .and_then(|mut st| st.query_row([], |r| r.get(0)))
            .unwrap_or(0)
    }

    /// Done items flagged `curiga_hoaks` or `belum_terverifikasi` that have never been web fact-checked.
    pub fn unchecked_claim_item_ids(&self, include_unverified: bool) -> Vec<i64> {
        let cond = if include_unverified {
            "c.credibility IN ('curiga_hoaks', 'belum_terverifikasi')"
        } else {
            "c.credibility = 'curiga_hoaks'"
        };
        let c = self.rc();
        let Ok(mut st) = c.prepare_cached(&format!(
            "SELECT i.id FROM items i JOIN classifications c ON c.item_id = i.id
             WHERE i.status = 'done' AND i.fact_verdict IS NULL AND {cond}
             ORDER BY i.id DESC"
        )) else {
            return Vec::new();
        };
        st.query_map([], |r| r.get::<_, i64>(0))
            .map(|it| it.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    }

    pub fn save_fact_check(&self, item_id: i64, fc: &crate::model::FactCheck, model: &str) -> Result<()> {
        self.c().execute(
            "UPDATE items SET fact_verdict=?2, fact_summary=?3, fact_sources=?4, fact_checked_at=?5, fact_model=?6
             WHERE id=?1",
            params![
                item_id,
                fc.verdict.trim(),
                fc.summary.trim(),
                serde_json::to_string(&fc.sources)?,
                now(),
                model
            ],
        )?;
        self.bump();
        Ok(())
    }

    pub fn set_quarantined(&self, item_id: i64, on: bool) {
        let _ = self.c().execute(
            "UPDATE items SET quarantined=?2, updated_at=?3 WHERE id=?1",
            params![item_id, on as i64, now()],
        );
        self.bump();
    }

    /// Counts classified (`done`) items that have never received a `credibility` hoax screening label.
    pub fn count_unscreened_credibility(&self, category: Option<&str>) -> i64 {
        let c = self.rc();
        match category.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cat) => c
                .prepare_cached(
                    "SELECT COUNT(*) FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''
                       AND c.category = ?1 COLLATE NOCASE",
                )
                .and_then(|mut st| st.query_row([cat], |r| r.get(0)))
                .unwrap_or(0),
            None => c
                .prepare_cached(
                    "SELECT COUNT(*) FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''",
                )
                .and_then(|mut st| st.query_row([], |r| r.get(0)))
                .unwrap_or(0),
        }
    }

    /// Returns classified (`done`) items whose `credibility` has not been screened yet.
    pub fn unscreened_credibility_items(&self, category: Option<&str>) -> Vec<Item> {
        let c = self.rc();
        match category.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cat) => {
                let sql = format!(
                    "SELECT {ITEM_COLUMNS} FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''
                       AND c.category = ?1 COLLATE NOCASE
                     ORDER BY i.id DESC"
                );
                let Ok(mut st) = c.prepare_cached(&sql) else {
                    return Vec::new();
                };
                st.query_map([cat], row_to_item)
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default()
            }
            None => {
                let sql = format!(
                    "SELECT {ITEM_COLUMNS} FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''
                     ORDER BY i.id DESC"
                );
                let Ok(mut st) = c.prepare_cached(&sql) else {
                    return Vec::new();
                };
                st.query_map([], row_to_item)
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default()
            }
        }
    }

    /// Updates ONLY the credibility screening fields on an already-classified item
    /// (preserves existing summary, category, tags, embeddings, and Deep Brain fields).
    pub fn save_credibility(&self, item_id: i64, credibility: &str, reason: &str) -> Result<()> {
        self.c().execute(
            "UPDATE classifications SET credibility=?2, credibility_reason=?3 WHERE item_id=?1",
            params![item_id, credibility.trim(), reason.trim()],
        )?;
        self.bump();
        Ok(())
    }

    pub fn count_low_confidence(&self, threshold: f64) -> i64 {
        self.rc()
            .prepare_cached(
                "SELECT COUNT(*) FROM items i
                 JOIN classifications c ON c.item_id = i.id
                 WHERE i.status = 'done' AND c.confidence IS NOT NULL AND c.confidence < ?1",
            )
            .and_then(|mut st| st.query_row([threshold], |r| r.get(0)))
            .unwrap_or(0)
    }

    pub fn low_confidence_item_ids(&self, threshold: f64) -> Vec<i64> {
        let c = self.rc();
        let Ok(mut st) = c.prepare_cached(
            "SELECT i.id FROM items i
             JOIN classifications c ON c.item_id = i.id
             WHERE i.status = 'done' AND c.confidence IS NOT NULL AND c.confidence < ?1
             ORDER BY c.confidence ASC, i.id DESC",
        ) else {
            return Vec::new();
        };
        st.query_map([threshold], |r| r.get::<_, i64>(0))
            .map(|it| it.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    }

    pub fn delete_item(&self, id: i64) {
        let deleted = {
            let mut c = self.c();
            let Ok(tx) = c.transaction() else {
                return;
            };
            let _ = delete_fts_row(&tx, id);
            let n = tx.execute("DELETE FROM items WHERE id=?1", [id]).unwrap_or(0);
            let _ = tx.commit();
            n
        };
        if deleted > 0 {
            self.bump();
        }
    }

    pub fn list_items(&self, f: &ItemFilter) -> (Vec<Item>, i64) {
        let mut wh: Vec<String> = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        let mut push = |cond: &str, v: String| {
            args.push(rusqlite::types::Value::Text(v));
            wh.push(cond.replace('?', &format!("?{}", args.len())));
        };
        if let Some(s) = f.source.as_ref().filter(|s| !s.is_empty()) {
            push("i.source = ?", s.clone());
        }
        if let Some(s) = f.status.as_ref().filter(|s| !s.is_empty()) {
            push("i.status = ?", s.clone());
        }
        if let Some(s) = f.media_kind.as_ref().filter(|s| !s.is_empty()) {
            push("i.media_kind = ?", s.clone());
        }
        if let Some(s) = f.category.as_ref().filter(|s| !s.is_empty()) {
            push("c.category = ? COLLATE NOCASE", s.clone());
        }
        if let Some(th) = f.max_confidence {
            args.push(rusqlite::types::Value::Real(th));
            let n = args.len();
            wh.push(format!(
                "i.status = 'done' AND c.confidence IS NOT NULL AND c.confidence < ?{n}"
            ));
        }
        if f.suspicious_only {
            wh.push(SUSPICIOUS_SQL.to_string());
        }
        if f.exclude_quarantined {
            wh.push("COALESCE(i.quarantined, 0) = 0".to_string());
        }
        if let Some(target_kind) = f
            .failure_kind
            .as_deref()
            .and_then(FailureKind::parse)
        {
            let matching_ids: Vec<i64> = {
                let c = self.rc();
                let res = match c.prepare_cached("SELECT id, COALESCE(last_error, '') FROM items WHERE status IN ('failed','skipped')") {
                    Ok(mut st) => st
                        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                        .map(|it| {
                            it.filter_map(|x| x.ok())
                                .filter(|(_, err)| FailureKind::classify(err) == target_kind)
                                .map(|(id, _)| id)
                                .collect()
                        })
                        .unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                res
            };
            if matching_ids.is_empty() {
                return (Vec::new(), 0);
            }
            let id_list = matching_ids
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            wh.push(format!("i.id IN ({id_list})"));
        }
        if let Some(s) = f.search.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if let Some(fts_q) = build_fts_query(s) {
                args.push(rusqlite::types::Value::Text(fts_q));
                let n = args.len();
                wh.push(format!(
                    "i.id IN (SELECT rowid FROM items_fts WHERE items_fts MATCH ?{n})"
                ));
            } else {
                for tok in s.split_whitespace() {
                    let like = escape_like_pattern(tok);
                    args.push(rusqlite::types::Value::Text(like));
                    let n = args.len();
                    wh.push(format!(
                        "(i.text LIKE ?{n} ESCAPE '\\' OR i.title LIKE ?{n} ESCAPE '\\' OR i.url LIKE ?{n} ESCAPE '\\' OR i.author LIKE ?{n} ESCAPE '\\'
                          OR c.summary LIKE ?{n} ESCAPE '\\' OR c.tags LIKE ?{n} ESCAPE '\\' OR c.category LIKE ?{n} ESCAPE '\\' OR c.subcategory LIKE ?{n} ESCAPE '\\'
                          OR c.visual_description LIKE ?{n} ESCAPE '\\' OR c.audio_description LIKE ?{n} ESCAPE '\\'
                          OR c.key_points LIKE ?{n} ESCAPE '\\' OR c.actionable_steps LIKE ?{n} ESCAPE '\\' OR c.entities LIKE ?{n} ESCAPE '\\'
                          OR c.ocr_text LIKE ?{n} ESCAPE '\\' OR c.when_useful LIKE ?{n} ESCAPE '\\' OR c.transcript_excerpt LIKE ?{n} ESCAPE '\\')"
                    ));
                }
            }
        }
        let where_sql = if wh.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wh.join(" AND "))
        };
        let c = self.rc();
        let count_sql = format!(
            "SELECT COUNT(*) FROM items i LEFT JOIN classifications c ON c.item_id=i.id {where_sql}"
        );
        let total: i64 = c
            .prepare_cached(&count_sql)
            .and_then(|mut st| st.query_row(rusqlite::params_from_iter(args.iter()), |r| r.get(0)))
            .unwrap_or(0);
        let limit = if f.limit <= 0 { 100 } else { f.limit };
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items i LEFT JOIN classifications c ON c.item_id=i.id {where_sql}
             ORDER BY COALESCE(i.saved_at, i.imported_at) DESC, i.id DESC LIMIT {limit} OFFSET {}",
            f.offset.max(0)
        );
        let items = match c.prepare_cached(&sql) {
            Ok(mut st) => st
                .query_map(rusqlite::params_from_iter(args.iter()), row_to_item)
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        (items, total)
    }

    // ------------------------------------------------------------------ classification

    /// Returns all existing `source_key`s for a platform (used by incremental X API sync).
    pub fn known_source_keys(&self, source: &str) -> HashSet<String> {
        let c = self.rc();
        let Ok(mut st) = c.prepare_cached("SELECT source_key FROM items WHERE source = ?1") else {
            return HashSet::new();
        };
        st.query_map([source], |r| r.get::<_, String>(0))
            .map(|it| it.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    }

    /// Queues already-classified bookmarks for Deep Brain re-classification WITHOUT re-downloading
    /// media that already exists on disk.
    /// - `only_non_deep`: if true, skips items already enriched with `deep_extracted = 1`.
    /// - `category`: if `Some`, restricts re-classification to that category.
    pub fn queue_reclassify(&self, only_non_deep: bool, category: Option<&str>) -> usize {
        let n = {
            let c = self.c();
            let t = now();
            let deep_cond = if only_non_deep {
                "AND COALESCE(c.deep_extracted, 0) = 0"
            } else {
                ""
            };
            match category.filter(|s| !s.trim().is_empty()) {
                Some(cat) => {
                    let sql = format!(
                        "UPDATE items SET status = CASE
                                WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                                ELSE 'ready' END,
                            last_error = NULL, updated_at = ?1
                         WHERE id IN (
                             SELECT i.id FROM items i
                             JOIN classifications c ON c.item_id = i.id
                             WHERE i.status = 'done' AND c.category = ?2 COLLATE NOCASE {deep_cond}
                         )"
                    );
                    c.execute(&sql, params![t, cat]).unwrap_or(0)
                }
                None => {
                    let sql = format!(
                        "UPDATE items SET status = CASE
                                WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                                ELSE 'ready' END,
                            last_error = NULL, updated_at = ?1
                         WHERE id IN (
                             SELECT i.id FROM items i
                             JOIN classifications c ON c.item_id = i.id
                             WHERE i.status = 'done' {deep_cond}
                         )"
                    );
                    c.execute(&sql, [t]).unwrap_or(0)
                }
            }
        };
        if n > 0 {
            self.bump();
        }
        n
    }

    /// Hybrid semantic + keyword search across the Second Brain (used by GUI & MCP server).
    pub fn hybrid_search(
        &self,
        query_vec: Option<&[f32]>,
        query_text: &str,
        category: Option<&str>,
        limit: usize,
    ) -> Vec<(Item, f32)> {
        let rows: Vec<(Item, Option<Vec<f32>>)> = {
            let c = self.rc();
            let sql = if category.is_some() {
                format!(
                    "SELECT {ITEM_COLUMNS}, c.embedding FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE c.category = ?1 COLLATE NOCASE AND COALESCE(i.quarantined, 0) = 0"
                )
            } else {
                format!(
                    "SELECT {ITEM_COLUMNS}, c.embedding FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE COALESCE(i.quarantined, 0) = 0"
                )
            };
            let mut st = match c.prepare_cached(&sql) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            if let Some(cat) = category {
                st.query_map([cat], |r| {
                    let it = row_to_item(r)?;
                    let emb: Option<Vec<u8>> = r.get(ITEM_COLUMNS_LEN)?;
                    Ok((it, emb.map(|b| blob_to_vec(&b)).filter(|v| !v.is_empty())))
                })
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default()
            } else {
                st.query_map([], |r| {
                    let it = row_to_item(r)?;
                    let emb: Option<Vec<u8>> = r.get(ITEM_COLUMNS_LEN)?;
                    Ok((it, emb.map(|b| blob_to_vec(&b)).filter(|v| !v.is_empty())))
                })
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default()
            }
        };

        let terms: Vec<String> = query_text
            .to_lowercase()
            .split_whitespace()
            .filter(|t| t.len() >= 2)
            .map(str::to_string)
            .collect();

        let mut scored: Vec<(Item, f32)> = rows
            .into_iter()
            .filter_map(|(it, emb)| {
                let mut sem_score = 0.0f32;
                if let (Some(qv), Some(ev)) = (query_vec, emb.as_deref()) {
                    if qv.len() == ev.len() {
                        sem_score = fast_dot(qv, ev).max(0.0);
                    }
                }
                let mut kw_score = 0.0f32;
                if !terms.is_empty() {
                    let hits = terms
                        .iter()
                        .filter(|t| {
                            let tl = t.as_str();
                            it.category.as_deref().is_some_and(|s| contains_ci(s, tl))
                                || it.subcategory.as_deref().is_some_and(|s| contains_ci(s, tl))
                                || it.summary.as_deref().is_some_and(|s| contains_ci(s, tl))
                                || it.tags.iter().any(|s| contains_ci(s, tl))
                                || it.key_points.iter().any(|s| contains_ci(s, tl))
                                || it.actionable_steps.iter().any(|s| contains_ci(s, tl))
                                || it.entities.iter().any(|s| contains_ci(s, tl))
                                || it.ocr_text.as_deref().is_some_and(|s| contains_ci(s, tl))
                                || it.when_useful.as_deref().is_some_and(|s| contains_ci(s, tl))
                                || it.transcript_excerpt.as_deref().is_some_and(|s| contains_ci(s, tl))
                        })
                        .count();
                    kw_score = hits as f32 / terms.len() as f32;
                }
                let score = if query_vec.is_some() {
                    sem_score * 0.65 + kw_score * 0.35
                } else {
                    kw_score
                };
                if score > 0.05 || terms.is_empty() {
                    Some((it, score))
                } else {
                    None
                }
            })
            .collect();

        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored.truncate(limit.max(1));
        scored
    }

    pub fn save_classification(
        &self,
        item_id: i64,
        cl: &Classification,
        model: &str,
        raw: &str,
        deep: bool,
    ) -> Result<()> {
        {
            let mut c = self.c();
            let tx = c.transaction()?;
            let category = normalize_category(&cl.category);
            let t = now();
            tx.execute(
                "INSERT INTO categories(name, description, created_by, created_at) VALUES(?1, ?2, 'ai', ?3)
                 ON CONFLICT(name) DO UPDATE SET description = CASE WHEN categories.description = '' THEN excluded.description ELSE categories.description END",
                params![category, cl.category_description.trim(), t],
            )?;
            let stored: String = tx.query_row(
                "SELECT name FROM categories WHERE name = ?1",
                [&category],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO classifications(item_id, category, subcategory, tags, summary, content_type, language,
                    confidence, visual_description, audio_description, transcript_excerpt, sensitive, model, raw_json,
                    key_points, actionable_steps, entities, ocr_text, when_useful, deep_extracted, created_at,
                    credibility, credibility_reason)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
                 ON CONFLICT(item_id) DO UPDATE SET category=excluded.category, subcategory=excluded.subcategory,
                    tags=excluded.tags, summary=excluded.summary, content_type=excluded.content_type,
                    language=excluded.language, confidence=excluded.confidence,
                    visual_description=excluded.visual_description, audio_description=excluded.audio_description,
                    transcript_excerpt=excluded.transcript_excerpt, sensitive=excluded.sensitive, model=excluded.model,
                    raw_json=excluded.raw_json, key_points=excluded.key_points,
                    actionable_steps=excluded.actionable_steps, entities=excluded.entities,
                    ocr_text=excluded.ocr_text, when_useful=excluded.when_useful,
                    deep_extracted=excluded.deep_extracted, embedding=NULL, created_at=excluded.created_at,
                    credibility=excluded.credibility, credibility_reason=excluded.credibility_reason",
                params![
                    item_id,
                    stored,
                    cl.subcategory.trim(),
                    serde_json::to_string(&cl.tags)?,
                    cl.summary.trim(),
                    cl.content_type.trim(),
                    cl.language.trim(),
                    cl.confidence,
                    cl.visual_description.trim(),
                    cl.audio_description.trim(),
                    cl.transcript_excerpt.trim(),
                    cl.sensitive as i64,
                    model,
                    raw,
                    serde_json::to_string(&cl.key_points)?,
                    serde_json::to_string(&cl.actionable_steps)?,
                    serde_json::to_string(&cl.entities)?,
                    cl.ocr_text.trim(),
                    cl.when_useful.trim(),
                    deep as i64,
                    t,
                    cl.credibility.trim(),
                    cl.credibility_reason.trim()
                ],
            )?;
            tx.execute(
                "UPDATE items SET status='done', last_error=NULL, updated_at=?2 WHERE id=?1",
                params![item_id, t],
            )?;
            let _ = sync_fts_row(&tx, item_id);
            tx.commit()?;
        }
        self.bump();
        Ok(())
    }

    /// Existing categories (name, description) most used first — fed to the prompt.
    pub fn categories_for_prompt(&self, limit: usize) -> Vec<(String, String)> {
        self.list_categories()
            .into_iter()
            .filter(|c| c.count > 0 || c.created_by == "cluster")
            .take(limit)
            .map(|c| (c.name, c.description))
            .collect()
    }

    pub fn list_categories(&self) -> Vec<CategoryRow> {
        let c = self.rc();
        let mut st = match c.prepare_cached(
            "SELECT k.name, k.description, k.created_by, COUNT(c.item_id) AS n
             FROM categories k LEFT JOIN classifications c ON c.category = k.name
             GROUP BY k.name ORDER BY n DESC, k.name",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map([], |r| {
            Ok(CategoryRow {
                name: r.get(0)?,
                description: r.get(1)?,
                created_by: r.get(2)?,
                count: r.get(3)?,
            })
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default()
    }

    /// Categories counted over non-quarantined items (used by MCP tools).
    pub fn list_categories_unquarantined(&self) -> Vec<CategoryRow> {
        let c = self.rc();
        let mut st = match c.prepare_cached(
            "SELECT k.name, k.description, k.created_by, COUNT(ci.item_id) AS n
             FROM categories k
             LEFT JOIN (
                 SELECT c.item_id, c.category
                 FROM classifications c
                 JOIN items i ON i.id = c.item_id
                 WHERE COALESCE(i.quarantined, 0) = 0
             ) ci ON ci.category = k.name
             GROUP BY k.name ORDER BY n DESC, k.name",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map([], |r| {
            Ok(CategoryRow {
                name: r.get(0)?,
                description: r.get(1)?,
                created_by: r.get(2)?,
                count: r.get(3)?,
            })
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default()
    }

    /// Renames a category; renaming onto an existing name merges the two.
    pub fn rename_category(&self, old: &str, new: &str) -> Result<()> {
        let new = normalize_category(new);
        {
            let mut c = self.c();
            let tx = c.transaction()?;
            let affected_ids: Vec<i64> = {
                let mut st = tx.prepare_cached(
                    "SELECT item_id FROM classifications WHERE category=?1 COLLATE NOCASE",
                )?;
                st.query_map([old], |r| r.get::<_, i64>(0))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default()
            };
            let desc: String = tx
                .query_row("SELECT description FROM categories WHERE name=?1", [old], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            tx.execute(
                "INSERT INTO categories(name, description, created_by, created_at) VALUES(?1, ?2, 'user', ?3)
                 ON CONFLICT(name) DO NOTHING",
                params![new, desc, now()],
            )?;
            let target: String = tx.query_row("SELECT name FROM categories WHERE name=?1", [&new], |r| r.get(0))?;
            tx.execute(
                "UPDATE classifications SET category=?2 WHERE category=?1 COLLATE NOCASE",
                params![old, target],
            )?;
            if !old.eq_ignore_ascii_case(&target) {
                tx.execute("DELETE FROM categories WHERE name=?1", [old])?;
            } else {
                tx.execute("UPDATE categories SET name=?2 WHERE name=?1", params![old, new])?;
                tx.execute("UPDATE classifications SET category=?2 WHERE category=?1 COLLATE NOCASE", params![old, new])?;
            }
            for id in affected_ids {
                let _ = sync_fts_row(&tx, id);
            }
            tx.commit()?;
        }
        self.bump();
        Ok(())
    }

    pub fn set_category_description(&self, name: &str, desc: &str) {
        let _ = self.c().execute(
            "UPDATE categories SET description=?2 WHERE name=?1",
            params![name, desc],
        );
        self.bump();
    }

    /// Deletes a category; its items move to [`UNCATEGORIZED`].
    pub fn delete_category(&self, name: &str) -> Result<()> {
        if name.eq_ignore_ascii_case(UNCATEGORIZED) {
            return Ok(());
        }
        self.rename_category(name, UNCATEGORIZED)
    }

    pub fn set_item_category(&self, item_id: i64, category: &str) -> Result<()> {
        let category = normalize_category(category);
        {
            let c = self.c();
            c.execute(
                "INSERT INTO categories(name, description, created_by, created_at) VALUES(?1, '', 'user', ?2)
                 ON CONFLICT(name) DO NOTHING",
                params![category, now()],
            )?;
            c.execute(
                "UPDATE classifications SET category=(SELECT name FROM categories WHERE name=?2) WHERE item_id=?1",
                params![item_id, category],
            )?;
            let _ = sync_fts_row(&c, item_id);
        }
        self.bump();
        Ok(())
    }

    pub fn prune_empty_categories(&self) -> usize {
        let n = self
            .c()
            .execute(
                "DELETE FROM categories WHERE name NOT IN (SELECT DISTINCT category FROM classifications)",
                [],
            )
            .unwrap_or(0);
        if n > 0 {
            self.bump();
        }
        n
    }

    /// Restores each item's original AI-assigned category & description from `classifications.raw_json`
    /// (allowing instant non-destructive rollback after auto-clustering) and prunes empty categories.
    /// Returns `(restored_items, distinct_categories)`.
    pub fn restore_original_ai_categories(&self) -> Result<(usize, usize)> {
        let (restored, distinct_cats) = {
            let mut c = self.c();
            let tx = c.transaction()?;
            let rows: Vec<(i64, String)> = {
                let mut st = tx.prepare_cached(
                    "SELECT item_id, COALESCE(raw_json, '') FROM classifications",
                )?;
                let collected = st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                    .filter_map(|x| x.ok())
                    .collect();
                collected
            };

            let mut parsed: Vec<(i64, String, String)> = Vec::with_capacity(rows.len());
            let mut cat_descs: HashMap<String, String> = HashMap::new();
            for (item_id, raw) in rows {
                if let Some((cat, desc)) = extract_original_category(&raw) {
                    if !desc.is_empty() {
                        cat_descs.entry(cat.clone()).or_insert(desc.clone());
                    } else {
                        cat_descs.entry(cat.clone()).or_default();
                    }
                    parsed.push((item_id, cat, desc));
                }
            }
            if parsed.is_empty() {
                return Ok((0, 0));
            }

            let t = now();
            {
                let mut up_cat = tx.prepare_cached(
                    "INSERT INTO categories(name, description, created_by, created_at) VALUES(?1, ?2, 'ai', ?3)
                     ON CONFLICT(name) DO UPDATE SET
                        description = CASE WHEN categories.description = '' THEN excluded.description ELSE categories.description END,
                        created_by = 'ai'",
                )?;
                for (name, desc) in &cat_descs {
                    up_cat.execute(params![name, desc, t])?;
                }
            }

            let mut restored_ids = Vec::with_capacity(parsed.len());
            {
                let mut up_cls = tx.prepare_cached(
                    "UPDATE classifications SET category=(SELECT name FROM categories WHERE name=?2) WHERE item_id=?1",
                )?;
                for (item_id, cat, _) in &parsed {
                    up_cls.execute(params![item_id, cat])?;
                    restored_ids.push(*item_id);
                }
            }

            tx.execute(
                "DELETE FROM categories WHERE name NOT IN (SELECT DISTINCT category FROM classifications)",
                [],
            )?;
            let distinct: usize = tx
                .query_row("SELECT COUNT(DISTINCT category) FROM classifications", [], |r| r.get::<_, usize>(0))
                .unwrap_or(cat_descs.len());

            if restored_ids.len() > 100 {
                tx.execute("DELETE FROM items_fts", [])?;
                tx.execute(
                    "INSERT INTO items_fts(rowid, title, text, author, url, category, subcategory, tags, summary,
                        visual_description, audio_description, transcript_excerpt, key_points, actionable_steps,
                        entities, ocr_text, when_useful)
                     SELECT i.id, COALESCE(i.title,''), COALESCE(i.text,''), COALESCE(i.author,''), COALESCE(i.url,''),
                            COALESCE(c.category,''), COALESCE(c.subcategory,''), COALESCE(c.tags,''), COALESCE(c.summary,''),
                            COALESCE(c.visual_description,''), COALESCE(c.audio_description,''), COALESCE(c.transcript_excerpt,''),
                            COALESCE(c.key_points,''), COALESCE(c.actionable_steps,''), COALESCE(c.entities,''),
                            COALESCE(c.ocr_text,''), COALESCE(c.when_useful,'')
                     FROM items i LEFT JOIN classifications c ON c.item_id = i.id",
                    [],
                )?;
            } else {
                for id in &restored_ids {
                    let _ = sync_fts_row(&tx, *id);
                }
            }
            tx.commit()?;
            (restored_ids.len(), distinct)
        };
        if restored > 0 {
            self.bump();
        }
        Ok((restored, distinct_cats))
    }

    // ------------------------------------------------------------------ clustering

    pub fn cluster_inputs(&self) -> Vec<ClusterInput> {
        let c = self.rc();
        let mut st = match c.prepare_cached(
            "SELECT c.item_id, c.category, COALESCE(c.subcategory,''), c.tags, COALESCE(c.summary,''),
                    COALESCE(i.title,''), c.embedding, COALESCE(c.key_points,'[]'),
                    COALESCE(c.entities,'[]'), COALESCE(c.when_useful,'')
             FROM classifications c JOIN items i ON i.id = c.item_id ORDER BY c.item_id",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map([], |r| {
            let category: String = r.get(1)?;
            let sub: String = r.get(2)?;
            let tags: String = r.get(3)?;
            let summary: String = r.get(4)?;
            let title: String = r.get(5)?;
            let emb: Option<Vec<u8>> = r.get(6)?;
            let kp: String = r.get(7)?;
            let ent: String = r.get(8)?;
            let wu: String = r.get(9)?;
            let tags: Vec<String> = serde_json::from_str(&tags).unwrap_or_default();
            let key_points: Vec<String> = serde_json::from_str(&kp).unwrap_or_default();
            let entities: Vec<String> = serde_json::from_str(&ent).unwrap_or_default();
            let text = format!(
                "Topik: {sub}. Entitas: {}. Tag: {}. Ringkasan: {summary}. Poin: {}. Berguna untuk: {wu}. {title}",
                entities.join(", "),
                tags.join(", "),
                key_points.join("; ")
            );
            Ok(ClusterInput {
                item_id: r.get(0)?,
                text,
                category,
                summary,
                embedding: emb.map(|b| blob_to_vec(&b)).filter(|v| !v.is_empty()),
            })
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default()
    }

    pub fn set_embedding(&self, item_id: i64, v: &[f32]) {
        let _ = self.c().execute(
            "UPDATE classifications SET embedding=?2 WHERE item_id=?1",
            params![item_id, vec_to_blob(v)],
        );
        self.bump();
    }

    /// Saves a batch of embedding vectors inside a single SQLite transaction.
    pub fn set_embeddings_batch(&self, batch: &[(i64, Vec<f32>)]) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        {
            let mut c = self.c();
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare_cached(
                    "UPDATE classifications SET embedding=?2 WHERE item_id=?1",
                )?;
                for (id, v) in batch {
                    st.execute(params![id, vec_to_blob(v)])?;
                }
            }
            tx.commit()?;
        }
        self.bump();
        Ok(())
    }

    /// Drops every stored embedding (used when the embedding provider/model changes so vectors
    /// from two incompatible spaces are never compared).
    pub fn clear_embeddings(&self) -> usize {
        let n = self
            .c()
            .execute("UPDATE classifications SET embedding=NULL WHERE embedding IS NOT NULL", [])
            .unwrap_or(0);
        if n > 0 {
            self.bump();
        }
        n
    }

    /// Replaces the whole taxonomy with clustering output.
    pub fn apply_clusters(&self, categories: &[(String, String)], assignment: &[(i64, String)]) -> Result<()> {
        {
            let mut c = self.c();
            let tx = c.transaction()?;
            let t = now();
            for (name, desc) in categories {
                tx.execute(
                    "INSERT INTO categories(name, description, created_by, created_at) VALUES(?1, ?2, 'cluster', ?3)
                     ON CONFLICT(name) DO UPDATE SET description=excluded.description, created_by='cluster'",
                    params![normalize_category(name), desc, t],
                )?;
            }
            {
                let mut up = tx.prepare_cached(
                    "UPDATE classifications SET category=(SELECT name FROM categories WHERE name=?2) WHERE item_id=?1",
                )?;
                for (id, name) in assignment {
                    up.execute(params![id, normalize_category(name)])?;
                }
            }
            for (id, _) in assignment {
                let _ = sync_fts_row(&tx, *id);
            }
            tx.execute(
                "DELETE FROM categories WHERE name NOT IN (SELECT DISTINCT category FROM classifications)",
                [],
            )?;
            tx.commit()?;
        }
        self.bump();
        Ok(())
    }

    // ------------------------------------------------------------------ usage

    pub fn record_usage(&self, model: &str, kind: &str, prompt: i64, output: i64, cost: f64) {
        let _ = self.c().execute(
            "INSERT INTO usage(ts, model, kind, prompt_tokens, output_tokens, cost_usd) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![now(), model, kind, prompt, output, cost],
        );
        self.bump();
    }

    pub fn usage_since(&self, since: i64) -> UsageTotals {
        self.rc()
            .prepare_cached(
                "SELECT COUNT(*), COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(cost_usd),0)
                 FROM usage WHERE ts >= ?1",
            )
            .and_then(|mut st| {
                st.query_row([since], |r| {
                    Ok(UsageTotals {
                        requests: r.get(0)?,
                        prompt_tokens: r.get(1)?,
                        output_tokens: r.get(2)?,
                        cost_usd: r.get(3)?,
                    })
                })
            })
            .unwrap_or_default()
    }

    // ------------------------------------------------------------------ events

    pub fn log(&self, level: Level, item_id: Option<i64>, stage: &str, message: &str) {
        {
            let c = self.c();
            let _ = c.execute(
                "INSERT INTO events(ts, level, item_id, stage, message) VALUES(?1, ?2, ?3, ?4, ?5)",
                params![now(), level.as_str(), item_id, stage, message],
            );
            let id = c.last_insert_rowid();
            if id % 500 == 0 {
                let _ = c.execute("DELETE FROM events WHERE id < ?1", [id - 20_000]);
            }
        }
        self.bump();
    }

    pub fn list_events(&self, level: Option<&str>, limit: i64) -> Vec<EventRow> {
        let c = self.rc();
        let (sql, arg): (&str, String) = match level {
            Some(l) => (
                "SELECT id, ts, level, item_id, stage, message FROM events WHERE level=?1 ORDER BY id DESC LIMIT ?2",
                l.to_string(),
            ),
            None => (
                "SELECT id, ts, level, item_id, stage, message FROM events WHERE ?1 = ?1 ORDER BY id DESC LIMIT ?2",
                String::new(),
            ),
        };
        let mut st = match c.prepare_cached(sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map(params![arg, limit], |r| {
            Ok(EventRow {
                id: r.get(0)?,
                ts: r.get(1)?,
                level: r.get(2)?,
                item_id: r.get(3)?,
                stage: r.get(4)?,
                message: r.get(5)?,
            })
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default()
    }

    pub fn clear_events(&self) {
        let _ = self.c().execute("DELETE FROM events", []);
        self.bump();
    }

    // ------------------------------------------------------------------ stats

    pub fn stats(&self) -> Stats {
        let c = self.rc();
        let pairs = |sql: &str| -> Vec<(String, i64)> {
            match c.prepare_cached(sql) {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            }
        };
        let by_status: HashMap<String, i64> =
            pairs("SELECT status, COUNT(*) FROM items GROUP BY status").into_iter().collect();
        let (deep_count, embedded_count): (i64, i64) = c
            .prepare_cached(
                "SELECT COALESCE(SUM(CASE WHEN deep_extracted = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN embedding IS NOT NULL THEN 1 ELSE 0 END), 0)
                 FROM classifications",
            )
            .and_then(|mut st| st.query_row([], |r| Ok((r.get(0)?, r.get(1)?))))
            .unwrap_or((0, 0));
        Stats {
            total: by_status.values().sum(),
            deep_count,
            embedded_count,
            by_status,
            by_source: pairs("SELECT source, COUNT(*) n FROM items GROUP BY source ORDER BY n DESC"),
            by_category: pairs(
                "SELECT category, COUNT(*) n FROM classifications GROUP BY category ORDER BY n DESC",
            ),
            by_content_type: pairs(
                "SELECT LOWER(content_type), COUNT(*) n FROM classifications WHERE content_type <> '' GROUP BY LOWER(content_type) ORDER BY n DESC LIMIT 12",
            ),
            by_language: pairs(
                "SELECT language, COUNT(*) n FROM classifications WHERE language <> '' GROUP BY language ORDER BY n DESC LIMIT 10",
            ),
            by_media_kind: pairs("SELECT media_kind, COUNT(*) n FROM items GROUP BY media_kind ORDER BY n DESC"),
            by_month: pairs(
                "SELECT strftime('%Y-%m', COALESCE(saved_at, imported_at), 'unixepoch') m, COUNT(*) FROM items
                 GROUP BY m ORDER BY m DESC LIMIT 24",
            )
            .into_iter()
            .rev()
            .collect(),
        }
    }

    /// Summary statistics excluding quarantined bookmarks (used by MCP tools).
    pub fn stats_unquarantined(&self) -> Stats {
        let c = self.rc();
        let pairs = |sql: &str| -> Vec<(String, i64)> {
            match c.prepare_cached(sql) {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            }
        };
        let by_status: HashMap<String, i64> = pairs(
            "SELECT status, COUNT(*) FROM items WHERE COALESCE(quarantined, 0) = 0 GROUP BY status",
        )
        .into_iter()
        .collect();
        let (deep_count, embedded_count): (i64, i64) = c
            .prepare_cached(
                "SELECT COALESCE(SUM(CASE WHEN c.deep_extracted = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN c.embedding IS NOT NULL THEN 1 ELSE 0 END), 0)
                 FROM classifications c JOIN items i ON i.id = c.item_id
                 WHERE COALESCE(i.quarantined, 0) = 0",
            )
            .and_then(|mut st| st.query_row([], |r| Ok((r.get(0)?, r.get(1)?))))
            .unwrap_or((0, 0));
        Stats {
            total: by_status.values().sum(),
            deep_count,
            embedded_count,
            by_status,
            by_source: pairs(
                "SELECT source, COUNT(*) n FROM items WHERE COALESCE(quarantined, 0) = 0 GROUP BY source ORDER BY n DESC",
            ),
            by_category: pairs(
                "SELECT c.category, COUNT(*) n FROM classifications c JOIN items i ON i.id = c.item_id WHERE COALESCE(i.quarantined, 0) = 0 GROUP BY c.category ORDER BY n DESC",
            ),
            by_content_type: pairs(
                "SELECT LOWER(c.content_type), COUNT(*) n FROM classifications c JOIN items i ON i.id = c.item_id WHERE COALESCE(i.quarantined, 0) = 0 AND c.content_type <> '' GROUP BY LOWER(c.content_type) ORDER BY n DESC LIMIT 12",
            ),
            by_language: pairs(
                "SELECT c.language, COUNT(*) n FROM classifications c JOIN items i ON i.id = c.item_id WHERE COALESCE(i.quarantined, 0) = 0 AND c.language <> '' GROUP BY c.language ORDER BY n DESC LIMIT 10",
            ),
            by_media_kind: pairs(
                "SELECT media_kind, COUNT(*) n FROM items WHERE COALESCE(quarantined, 0) = 0 GROUP BY media_kind ORDER BY n DESC",
            ),
            by_month: pairs(
                "SELECT strftime('%Y-%m', COALESCE(saved_at, imported_at), 'unixepoch') m, COUNT(*) FROM items
                 WHERE COALESCE(quarantined, 0) = 0
                 GROUP BY m ORDER BY m DESC LIMIT 24",
            )
            .into_iter()
            .rev()
            .collect(),
        }
    }
}

fn extract_original_category(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(crate::ai::extract_json_text(trimmed)).ok()?;
    let read_pair = |obj: &serde_json::Value| -> Option<(String, String)> {
        let cat = obj["category"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
        let desc = obj["category_description"].as_str().unwrap_or("").trim().to_string();
        Some((normalize_category(cat), desc))
    };
    if let Some(pair) = read_pair(&val) {
        return Some(pair);
    }
    if let Some(pair) = read_pair(&val["structured_output"]) {
        return Some(pair);
    }
    if let Some(inner) = val["result"].as_str() {
        if let Ok(inner_val) = serde_json::from_str::<serde_json::Value>(crate::ai::extract_json_text(inner)) {
            if let Some(pair) = read_pair(&inner_val) {
                return Some(pair);
            }
        }
    }
    None
}

/// Trims, collapses whitespace and title-cases the first letter of a category name.
pub fn normalize_category(raw: &str) -> String {
    let s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let s: String = s.chars().take(48).collect();
    let s = s.trim_matches(|c: char| c == '"' || c == '\'' || c == '.' || c == ' ');
    if s.is_empty() {
        return UNCATEGORIZED.to_string();
    }
    let mut ch = s.chars();
    match ch.next() {
        Some(f) => f.to_uppercase().collect::<String>() + ch.as_str(),
        None => UNCATEGORIZED.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MediaKind, Source};

    fn item(key: &str, url: Option<&str>, kind: MediaKind) -> NewItem {
        NewItem {
            source: Source::TikTok,
            source_key: key.into(),
            url: url.map(Into::into),
            text: None,
            author: None,
            saved_at: Some(1_700_000_000),
            media_kind: kind,
            local_media: vec![],
            collection: None,
        }
    }

    #[test]
    fn insert_dedupes_and_claims_in_order() {
        let db = Db::open_in_memory().unwrap();
        let items = vec![
            item("tiktok:1", Some("https://www.tiktok.com/@_/video/1"), MediaKind::Video),
            item("tiktok:1", Some("https://www.tiktok.com/@_/video/1"), MediaKind::Video),
            item("note:1", None, MediaKind::Text),
        ];
        let (ins, dup) = db.insert_items(&items, None).unwrap();
        assert_eq!((ins, dup), (2, 1));
        let st = db.stats();
        assert_eq!(st.count(Status::Pending), 1);
        assert_eq!(st.count(Status::Ready), 1);
        let a = db.claim_next(Status::Pending, Status::Fetching).unwrap();
        assert_eq!(a.source_key, "tiktok:1");
        assert!(db.claim_next(Status::Pending, Status::Fetching).is_none());
        assert_eq!(db.recover_interrupted(), 1);
    }

    #[test]
    fn classification_categories_rename_merge() {
        let db = Db::open_in_memory().unwrap();
        db.insert_items(
            &[item("a", None, MediaKind::Text), item("b", None, MediaKind::Text)],
            None,
        )
        .unwrap();
        let a = db.claim_next(Status::Ready, Status::Classifying).unwrap();
        let b = db.claim_next(Status::Ready, Status::Classifying).unwrap();
        let mut cl = Classification {
            category: "teknologi".into(),
            tags: vec!["rust".into()],
            summary: "belajar rust".into(),
            ..Default::default()
        };
        db.save_classification(a.id, &cl, "m", "{}", false).unwrap();
        cl.category = "Masakan".into();
        cl.key_points = vec!["tips masak cepat".into()];
        db.save_classification(b.id, &cl, "m", "{}", true).unwrap();
        assert_eq!(db.stats().deep_count, 1);
        assert_eq!(db.queue_reclassify(true, None), 1);
        assert_eq!(db.stats().count(Status::Ready), 1);
        db.save_classification(a.id, &cl, "m", "{}", true).unwrap();
        db.set_item_category(a.id, "Teknologi").unwrap();
        let cats = db.list_categories();
        assert_eq!(cats.len(), 2);
        assert!(cats.iter().any(|c| c.name == "Teknologi" && c.count == 1));
        db.rename_category("Masakan", "TEKNOLOGI").unwrap();
        let cats = db.list_categories();
        assert_eq!(cats.len(), 1);
        assert_eq!(cats[0].count, 2);
        let (rows, total) = db.list_items(&ItemFilter {
            search: Some("rust".into()),
            ..Default::default()
        });
        assert_eq!(total, 2);
        assert_eq!(rows[0].category.as_deref(), Some("Teknologi"));
        assert_eq!(db.stats().count(Status::Done), 2);
    }

    #[test]
    fn settings_roundtrip_and_usage() {
        let db = Db::open_in_memory().unwrap();
        let mut s = db.load_settings();
        s.requests_per_minute = 42;
        db.save_settings(&s).unwrap();
        assert_eq!(db.load_settings().requests_per_minute, 42);
        db.record_usage("m", "classify", 100, 20, 0.01);
        let u = db.usage_since(0);
        assert_eq!((u.requests, u.prompt_tokens, u.output_tokens), (1, 100, 20));
        db.log(Level::Error, Some(1), "fetch", "boom");
        assert_eq!(db.list_events(Some("error"), 10).len(), 1);
        assert_eq!(db.list_events(None, 10).len(), 1);
    }

    #[test]
    fn archive_and_rollback_preserve_error_and_counts() {
        let db = Db::open_in_memory().unwrap();
        let make = |k: &str| NewItem {
            source: Source::TikTok,
            source_key: k.into(),
            url: Some(format!("https://www.tiktok.com/@_/video/{k}")),
            text: None,
            author: None,
            saved_at: None,
            media_kind: MediaKind::Video,
            local_media: vec![],
            collection: None,
        };
        db.insert_items(&[make("101"), make("102"), make("103")], None).unwrap();
        db.mark_failed(1, "MediaVault [tiktok]: region-restricted (GEO_RESTRICTED)");
        db.mark_failed(2, "MediaVault [tiktok]: unavailable (UNAVAILABLE_MEDIA)");
        db.mark_failed(3, "MediaVault [tiktok]: requires sign-in (LOGIN_REQUIRED)");

        assert_eq!(db.archive_failed_by_kinds(&[FailureKind::GeoRestricted, FailureKind::Unavailable]), 2);
        let arc = db.archived_failure_counts();
        assert_eq!(arc.len(), 2);
        assert_eq!(db.stats().count(Status::Skipped), 2);
        assert_eq!(db.stats().count(Status::Failed), 1);

        // Rollback only GeoRestricted back to failed
        assert_eq!(db.rollback_archived_by_kinds(&[FailureKind::GeoRestricted]), 1);
        assert_eq!(db.stats().count(Status::Failed), 2);
        assert_eq!(db.stats().count(Status::Skipped), 1);

        // Rollback remaining single item by id
        assert!(db.rollback_archived_item(2));
        assert_eq!(db.stats().count(Status::Skipped), 0);
        assert_eq!(db.stats().count(Status::Failed), 3);
        let item2 = db.get_item(2).unwrap();
        assert!(item2.last_error.as_deref().unwrap_or("").contains("UNAVAILABLE_MEDIA"));
    }

    #[test]
    fn perf_benchmark_2500_bookmarks() {
        use std::time::Instant;

        let dir = std::env::temp_dir().join(format!("bm_perf_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("perf.db");
        let db = Db::open(&db_path).unwrap();

        let new_items: Vec<NewItem> = (0..2500)
            .map(|i| NewItem {
                source: if i % 2 == 0 { Source::X } else { Source::TikTok },
                source_key: format!("perf:{i}"),
                url: Some(format!("https://example.com/post/{i}")),
                text: Some(format!("Catatan bookmark ke-{i} tentang pemrograman {}", if i == 1337 { "quantumrust" } else { "harian" })),
                author: Some(format!("user_{}", i % 50)),
                saved_at: Some(1_700_000_000 + i),
                media_kind: MediaKind::Text,
                local_media: vec![],
                collection: None,
            })
            .collect();

        let t_ins = Instant::now();
        let (ins, _) = db.insert_items(&new_items, None).unwrap();
        assert_eq!(ins, 2500);
        let ins_ms = t_ins.elapsed().as_secs_f64() * 1000.0;

        // Classify and save all 2500 items with realistic fields + embeddings
        {
            let mut c = db.c();
            let tx = c.transaction().unwrap();
            let t = now();
            tx.execute(
                "INSERT INTO categories(name, description, created_by, created_at) VALUES('Teknologi', 'Tech', 'ai', ?1) ON CONFLICT DO NOTHING",
                [t],
            ).unwrap();
            {
                let mut ins_cl = tx.prepare_cached(
                    "INSERT INTO classifications(item_id, category, subcategory, tags, summary, content_type, language, confidence,
                        key_points, actionable_steps, entities, ocr_text, when_useful, deep_extracted, created_at, credibility, credibility_reason)
                     VALUES(?1, 'Teknologi', 'Rust', '[\"rust\",\"perf\"]', ?2, 'tutorial', 'id', ?3, '[]', '[]', '[]', '', '', 1, ?4, ?5, '')",
                ).unwrap();
                let mut up_it = tx.prepare_cached("UPDATE items SET status='done' WHERE id=?1").unwrap();
                for i in 1..=2500i64 {
                    let sum = if i == 1339 {
                        "Tutorial optimasi database SQLite FTS5 dengan quantumrust indexing"
                    } else {
                        "Ringkasan bookmark pengembangan perangkat lunak modern"
                    };
                    let conf = if i % 50 == 0 { 0.45 } else { 0.92 };
                    let cred = if i % 100 == 0 { "curiga_hoaks" } else { "wajar" };
                    ins_cl.execute(params![i, sum, conf, t, cred]).unwrap();
                    up_it.execute([i]).unwrap();
                }
            }
            tx.execute("DELETE FROM items_fts", []).unwrap();
            tx.execute(
                "INSERT INTO items_fts(rowid, title, text, author, url, category, subcategory, tags, summary,
                    visual_description, audio_description, transcript_excerpt, key_points, actionable_steps,
                    entities, ocr_text, when_useful)
                 SELECT i.id, COALESCE(i.title,''), COALESCE(i.text,''), COALESCE(i.author,''), COALESCE(i.url,''),
                        COALESCE(c.category,''), COALESCE(c.subcategory,''), COALESCE(c.tags,''), COALESCE(c.summary,''),
                        COALESCE(c.visual_description,''), COALESCE(c.audio_description,''), COALESCE(c.transcript_excerpt,''),
                        COALESCE(c.key_points,''), COALESCE(c.actionable_steps,''), COALESCE(c.entities,''),
                        COALESCE(c.ocr_text,''), COALESCE(c.when_useful,'')
                 FROM items i LEFT JOIN classifications c ON c.item_id = i.id",
                [],
            ).unwrap();
            tx.commit().unwrap();
        }
        db.bump();

        let emb_batch: Vec<(i64, Vec<f32>)> = (1..=2500i64)
            .map(|i| {
                let txt = if i == 1338 {
                    "quantumrust database sqlite fts5 indexing"
                } else {
                    "pengembangan perangkat lunak modern"
                };
                (i, crate::ai::local_embedding(txt, 256))
            })
            .collect();
        let t_emb = Instant::now();
        db.set_embeddings_batch(&emb_batch).unwrap();
        let emb_ms = t_emb.elapsed().as_secs_f64() * 1000.0;

        let t_list = Instant::now();
        let (rows, total) = db.list_items(&ItemFilter {
            limit: 100,
            ..Default::default()
        });
        let list_ms = t_list.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rows.len(), 100);
        assert_eq!(total, 2500);

        let t_fts = Instant::now();
        let (fts_rows, fts_total) = db.list_items(&ItemFilter {
            search: Some("quantumrust".into()),
            limit: 100,
            ..Default::default()
        });
        let fts_ms = t_fts.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(fts_total, 2);
        assert_eq!(fts_rows.len(), 2);

        let t_url = Instant::now();
        let (url_rows, url_total) = db.list_items(&ItemFilter {
            search: Some("post/1337".into()),
            limit: 100,
            ..Default::default()
        });
        let url_ms = t_url.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(url_total, 1);
        assert_eq!(url_rows.len(), 1);

        let t_stats = Instant::now();
        let st = db.stats();
        let (low_n, susp_n, unsc_n) = db.snapshot_triage_counts(0.7);
        let stats_ms = t_stats.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(st.total, 2500);
        assert_eq!(st.deep_count, 2500);
        assert_eq!(st.embedded_count, 2500);
        assert_eq!(low_n, 50);
        assert_eq!(susp_n, 25);
        assert_eq!(unsc_n, 0);

        let qvec = crate::ai::local_embedding("quantumrust sqlite indexing", 256);
        let t_hyb = Instant::now();
        let hits = db.hybrid_search(Some(&qvec), "quantumrust", None, 10);
        let hyb_ms = t_hyb.elapsed().as_secs_f64() * 1000.0;
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0.id, 1338);

        let retry_ids: Vec<i64> = (1..=200i64).collect();
        let t_ret = Instant::now();
        assert_eq!(db.retry_items_batch(&retry_ids), 200);
        let ret_ms = t_ret.elapsed().as_secs_f64() * 1000.0;

        println!(
            "[BENCH 2500 items] insert={ins_ms:.2}ms emb_batch={emb_ms:.2}ms list_100={list_ms:.2}ms fts5={fts_ms:.2}ms like_fallback={url_ms:.2}ms stats+triage={stats_ms:.2}ms hybrid_search={hyb_ms:.2}ms retry_200={ret_ms:.2}ms"
        );

        assert!(list_ms < 250.0, "list_items took {list_ms:.2}ms");
        assert!(fts_ms < 250.0, "fts5 search took {fts_ms:.2}ms");
        assert!(stats_ms < 250.0, "stats+triage took {stats_ms:.2}ms");
        assert!(ret_ms < 250.0, "retry_items_batch took {ret_ms:.2}ms");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invariant_fts_trigram_and_like_parity() {
        let dir = std::env::temp_dir().join(format!("bm_fts_inv_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("fts.db");
        {
            let db = Db::open(&db_path).unwrap();
            db.insert_items(
                &[
                    NewItem {
                        source: Source::X,
                        source_key: "k1".into(),
                        url: Some("https://example.com/1".into()),
                        text: Some("Check out BookmarkMaster app".into()),
                        author: Some("Alice".into()),
                        saved_at: None,
                        media_kind: MediaKind::Text,
                        local_media: vec![],
                        collection: None,
                    },
                    NewItem {
                        source: Source::TikTok,
                        source_key: "k2".into(),
                        url: Some("https://example.com/2".into()),
                        text: Some("video clip".into()),
                        author: Some("Bob".into()),
                        saved_at: None,
                        media_kind: MediaKind::Video,
                        local_media: vec![],
                        collection: None,
                    },
                ],
                None,
            )
            .unwrap();
            db.save_classification(
                2,
                &Classification {
                    category: "Visual".into(),
                    visual_description: "A golden sunset over the ocean".into(),
                    summary: "Rust guide".into(),
                    ..Default::default()
                },
                "m",
                "{}",
                true,
            )
            .unwrap();

            // 1. Infix substring match via FTS5 trigram ("master" inside "BookmarkMaster")
            let (rows, total) = db.list_items(&ItemFilter {
                search: Some("master".into()),
                ..Default::default()
            });
            assert_eq!(total, 1);
            assert_eq!(rows[0].source_key, "k1");

            // 2. Symmetry across FTS5 and LIKE fallback for visual_description + punctuation/token queries
            let (_, t_fts) = db.list_items(&ItemFilter {
                search: Some("sunset".into()),
                ..Default::default()
            });
            let (_, t_like_punct) = db.list_items(&ItemFilter {
                search: Some("sun!set".replace("sun!set", "su")).into(),
                ..Default::default()
            });
            let (_, t_like_visual) = db.list_items(&ItemFilter {
                search: Some("golden\u{00A0}ocean".replace('\u{00A0}', " ")).into(),
                ..Default::default()
            });
            // Force LIKE fallback with non-ASCII prefix/token alongside visual_description match:
            // Note: `"un"` has len 2 (< 3) so build_fts_query returns None and uses LIKE fallback.
            let (_, t_2char) = db.list_items(&ItemFilter {
                search: Some("un".into()),
                ..Default::default()
            });
            assert_eq!(t_fts, 1);
            assert_eq!(t_like_punct, 1);
            assert_eq!(t_like_visual, 1);
            assert_eq!(t_2char, 1);

            // 3. Multi-column token AND works via both FTS5 and multi-token LIKE fallback
            let (_, t_multi_fts) = db.list_items(&ItemFilter {
                search: Some("Bob Rust".into()),
                ..Default::default()
            });
            let (_, t_multi_like) = db.list_items(&ItemFilter {
                search: Some("Bo Ru".into()),
                ..Default::default()
            });
            assert_eq!(t_multi_fts, 1);
            assert_eq!(t_multi_like, 1);

            // 4. Delete cleans up FTS row atomically; corrupted FTS count auto-repairs on reopen
            db.delete_item(1);
            let (_, after_del) = db.list_items(&ItemFilter {
                search: Some("BookmarkMaster".into()),
                ..Default::default()
            });
            assert_eq!(after_del, 0);

            // Simulate out-of-sync external delete from FTS only
            db.c().execute("DELETE FROM items_fts", []).unwrap();
        }
        let reopened = Db::open(&db_path).unwrap();
        let (_, repaired_total) = reopened.list_items(&ItemFilter {
            search: Some("sunset".into()),
            ..Default::default()
        });
        assert_eq!(repaired_total, 1);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invariant_triage_counts_and_unquarantined_stats() {
        let db = Db::open_in_memory().unwrap();
        db.insert_items(
            &[item("u1", None, MediaKind::Text), item("u2", None, MediaKind::Text)],
            None,
        )
        .unwrap();
        // Status::Done without a classifications row must NOT count as unscreened
        db.set_status(1, Status::Done);
        let (_, _, unsc) = db.snapshot_triage_counts(0.7);
        assert_eq!(unsc, db.count_unscreened_credibility(None));
        assert_eq!(unsc, 0);

        // Quarantined item must be excluded from MCP category counts & unquarantined stats
        db.save_classification(
            2,
            &Classification {
                category: "HoaxCat".into(),
                credibility: "curiga_hoaks".into(),
                summary: "bad claim".into(),
                ..Default::default()
            },
            "m",
            "{}",
            true,
        )
        .unwrap();
        db.set_quarantined(2, true);

        let st_unq = db.stats_unquarantined();
        assert_eq!(st_unq.total, 1);
        assert_eq!(st_unq.deep_count, 0);
        let cats_unq = db.list_categories_unquarantined();
        assert_eq!(cats_unq.iter().find(|c| c.name == "HoaxCat").unwrap().count, 0);
    }

    #[test]
    fn invariant_contains_ci_unicode_exact() {
        assert!(contains_ci("Kelvin scale", "k"));
        assert!(contains_ci("İSTANBUL", "i"));
        assert!(contains_ci("BookmarkMaster", "master"));
        assert!(!contains_ci("BookmarkMaster", "xyz"));
    }

    #[test]
    fn restore_original_ai_categories_recovers_after_clustering() {
        let db = Db::open_in_memory().unwrap();
        db.insert_items(
            &[item("r1", None, MediaKind::Text), item("r2", None, MediaKind::Text)],
            None,
        )
        .unwrap();
        let raw1 = r#"{"category":"Teknologi & AI","category_description":"Semua tentang AI"}"#;
        let raw2 = r#"{"structured_output":{"category":"Keuangan & Kripto","category_description":"Investasi & Web3"}}"#;
        db.save_classification(
            1,
            &Classification {
                category: "Teknologi & AI".into(),
                category_description: "Semua tentang AI".into(),
                summary: "ai".into(),
                ..Default::default()
            },
            "m",
            raw1,
            true,
        )
        .unwrap();
        db.save_classification(
            2,
            &Classification {
                category: "Keuangan & Kripto".into(),
                category_description: "Investasi & Web3".into(),
                summary: "kripto".into(),
                ..Default::default()
            },
            "m",
            raw2,
            true,
        )
        .unwrap();

        // Simulate clustering overwriting categories into 1/2 broad clusters
        db.apply_clusters(
            &[("Cluster A".into(), "Broad cluster".into())],
            &[(1, "Cluster A".into()), (2, "Cluster A".into())],
        )
        .unwrap();
        assert_eq!(db.list_categories().len(), 1);

        let (restored, distinct) = db.restore_original_ai_categories().unwrap();
        assert_eq!((restored, distinct), (2, 2));
        let cats = db.list_categories();
        assert_eq!(cats.len(), 2);
        assert!(cats.iter().any(|c| c.name == "Teknologi & AI" && c.created_by == "ai"));
        assert!(cats.iter().any(|c| c.name == "Keuangan & Kripto" && c.created_by == "ai"));
        let (_, fts_hits) = db.list_items(&ItemFilter {
            search: Some("Kripto".into()),
            ..Default::default()
        });
        assert_eq!(fts_hits, 1);
    }
}
