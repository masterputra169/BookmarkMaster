//! SQLite persistence for bookmarks, classifications, categories, imports, usage and events.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::model::{Classification, FailureKind, Item, Level, NewItem, Status};
use crate::settings::Settings;

pub const UNCATEGORIZED: &str = "Lainnya";

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug, Clone, Default)]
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

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).ok();
        }
        let conn = Connection::open(path).with_context(|| format!("membuka {}", path.display()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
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
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Items left mid-flight by a crash/close go back to their queue.
    pub fn recover_interrupted(&self) -> usize {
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
    }

    // ------------------------------------------------------------------ settings

    pub fn load_settings(&self) -> Settings {
        let raw: Option<String> = self
            .c()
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
        Ok(())
    }

    // ------------------------------------------------------------------ imports

    pub fn import_seen(&self, hash: &str) -> Option<ImportRow> {
        self.c()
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
        let c = self.c();
        c.execute(
            "INSERT INTO imports(path, file_hash, created_at) VALUES(?1, ?2, ?3)",
            params![path, hash, now()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn finish_import(&self, id: i64, detected: &str, found: i64, new: i64, note: Option<&str>) {
        let _ = self.c().execute(
            "UPDATE imports SET detected=?2, items_found=?3, items_new=?4, note=?5 WHERE id=?1",
            params![id, detected, found, new, note],
        );
    }

    pub fn list_imports(&self, limit: i64) -> Vec<ImportRow> {
        let c = self.c();
        let mut st = match c.prepare(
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
        let mut c = self.c();
        let tx = c.transaction()?;
        let mut inserted = 0usize;
        let mut dup = 0usize;
        {
            let mut ins = tx.prepare(
                "INSERT OR IGNORE INTO items(source, source_key, url, text, author, saved_at, imported_at,
                    import_id, media_kind, local_media, collection, status, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?7)",
            )?;
            let mut enrich = tx.prepare(
                "UPDATE items SET text = COALESCE(text, ?2), author = COALESCE(author, ?3),
                    saved_at = COALESCE(saved_at, ?4), collection = COALESCE(collection, ?5)
                 WHERE source_key = ?1",
            )?;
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
                } else {
                    dup += 1;
                    enrich.execute(params![
                        it.source_key,
                        it.text,
                        it.author,
                        it.saved_at,
                        it.collection
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok((inserted, dup))
    }

    /// Atomically moves the oldest item in `from` to `to` and returns it.
    pub fn claim_next(&self, from: Status, to: Status) -> Option<Item> {
        let c = self.c();
        let id: Option<i64> = c
            .query_row(
                "UPDATE items SET status=?2, updated_at=?3
                 WHERE id = (SELECT id FROM items WHERE status=?1 ORDER BY id LIMIT 1)
                 RETURNING id",
                params![from.as_str(), to.as_str(), now()],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let id = id?;
        drop(c);
        self.get_item(id)
    }

    pub fn get_item(&self, id: i64) -> Option<Item> {
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items i LEFT JOIN classifications c ON c.item_id = i.id WHERE i.id=?1"
        );
        self.c()
            .query_row(&sql, [id], row_to_item)
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_status(&self, id: i64, status: Status) {
        let _ = self.c().execute(
            "UPDATE items SET status=?2, updated_at=?3 WHERE id=?1",
            params![id, status.as_str(), now()],
        );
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
        let _ = self.c().execute(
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
    }

    pub fn clear_fetched_media(&self, id: i64) {
        let _ = self.c().execute(
            "UPDATE items SET local_media='[]', media_fetched=0 WHERE id=?1",
            [id],
        );
    }

    pub fn mark_failed(&self, id: i64, error: &str) {
        let _ = self.c().execute(
            "UPDATE items SET status='failed', attempts=attempts+1, last_error=?2, updated_at=?3 WHERE id=?1",
            params![id, error, now()],
        );
    }

    pub fn mark_skipped(&self, id: i64, reason: &str) {
        let _ = self.c().execute(
            "UPDATE items SET status='skipped', last_error=?2, updated_at=?3 WHERE id=?1",
            params![id, reason, now()],
        );
    }

    /// Failed item goes back to the start of the pipeline (download again if it has a URL
    /// and no media yet).
    pub fn retry_item(&self, id: i64) {
        let _ = self.c().execute(
            "UPDATE items SET status = CASE
                    WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                    ELSE 'ready' END,
                last_error=NULL, updated_at=?2
             WHERE id=?1 AND status IN ('failed','skipped','done')",
            params![id, now()],
        );
    }

    pub fn retry_all_failed(&self) -> usize {
        self.c()
            .execute(
                "UPDATE items SET status = CASE
                        WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                        ELSE 'ready' END,
                    last_error=NULL, updated_at=?1
                 WHERE status='failed'",
                [now()],
            )
            .unwrap_or(0)
    }

    /// Returns grouped counts of currently `failed` items by [`FailureKind`], sorted descending.
    pub fn failure_counts(&self) -> Vec<(FailureKind, i64)> {
        let mut map: std::collections::HashMap<FailureKind, i64> = std::collections::HashMap::new();
        let c = self.c();
        if let Ok(mut st) = c.prepare("SELECT COALESCE(last_error, '') FROM items WHERE status='failed'") {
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
        let c = self.c();
        let rows: Vec<(i64, String)> = match c
            .prepare("SELECT id, COALESCE(last_error, '') FROM items WHERE status='failed'")
        {
            Ok(mut st) => st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut retried = 0usize;
        let mut skipped = 0usize;
        let ts = now();
        for (id, err) in rows {
            if FailureKind::classify(&err).is_retryable() {
                if c.execute(
                    "UPDATE items SET status = CASE
                            WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                            ELSE 'ready' END,
                        last_error=NULL, updated_at=?2
                     WHERE id=?1 AND status='failed'",
                    params![id, ts],
                )
                .unwrap_or(0)
                    > 0
                {
                    retried += 1;
                }
            } else {
                skipped += 1;
            }
        }
        (retried, skipped)
    }

    /// Retries all `failed` (or `skipped`) items whose classified failure matches one of `kinds`.
    pub fn retry_failed_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let c = self.c();
        let rows: Vec<(i64, String)> = match c
            .prepare("SELECT id, COALESCE(last_error, '') FROM items WHERE status IN ('failed','skipped')")
        {
            Ok(mut st) => st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut retried = 0usize;
        let ts = now();
        for (id, err) in rows {
            if kinds.contains(&FailureKind::classify(&err)) {
                if c.execute(
                    "UPDATE items SET status = CASE
                            WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                            ELSE 'ready' END,
                        last_error=NULL, updated_at=?2
                     WHERE id=?1",
                    params![id, ts],
                )
                .unwrap_or(0)
                    > 0
                {
                    retried += 1;
                }
            }
        }
        retried
    }

    /// Moves matching `failed` items into `status='skipped'` (archived) so permanently dead or
    /// geo-blocked links stop cluttering active errors while preserving their URL & reason.
    pub fn archive_failed_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let c = self.c();
        let rows: Vec<(i64, String)> = match c
            .prepare("SELECT id, COALESCE(last_error, '') FROM items WHERE status='failed'")
        {
            Ok(mut st) => st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut archived = 0usize;
        let ts = now();
        for (id, err) in rows {
            if kinds.contains(&FailureKind::classify(&err)) {
                if c.execute(
                    "UPDATE items SET status='skipped', updated_at=?2 WHERE id=?1 AND status='failed'",
                    params![id, ts],
                )
                .unwrap_or(0)
                    > 0
                {
                    archived += 1;
                }
            }
        }
        archived
    }

    /// Returns grouped counts of currently archived (`skipped`) items by [`FailureKind`], sorted descending.
    pub fn archived_failure_counts(&self) -> Vec<(FailureKind, i64)> {
        let mut map: std::collections::HashMap<FailureKind, i64> = std::collections::HashMap::new();
        let c = self.c();
        if let Ok(mut st) = c.prepare("SELECT COALESCE(last_error, '') FROM items WHERE status='skipped'") {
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
        let c = self.c();
        let rows: Vec<(i64, String)> = match c
            .prepare("SELECT id, COALESCE(last_error, '') FROM items WHERE status='skipped'")
        {
            Ok(mut st) => st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut restored = 0usize;
        let ts = now();
        for (id, err) in rows {
            if kinds.contains(&FailureKind::classify(&err)) {
                if c.execute(
                    "UPDATE items SET status='failed', updated_at=?2 WHERE id=?1 AND status='skipped'",
                    params![id, ts],
                )
                .unwrap_or(0)
                    > 0
                {
                    restored += 1;
                }
            }
        }
        restored
    }

    /// Rolls back ALL archived (`skipped`) items to `failed` status, preserving `last_error`.
    pub fn rollback_all_archived(&self) -> usize {
        self.c()
            .execute(
                "UPDATE items SET status='failed', updated_at=?1 WHERE status='skipped'",
                [now()],
            )
            .unwrap_or(0)
    }

    /// Rolls back one archived (`skipped`) item to `failed` status, preserving `last_error`.
    pub fn rollback_archived_item(&self, id: i64) -> bool {
        self.c()
            .execute(
                "UPDATE items SET status='failed', updated_at=?2 WHERE id=?1 AND status='skipped'",
                params![id, now()],
            )
            .unwrap_or(0)
            > 0
    }

    /// Retries ONLY archived (`skipped`) items whose classified failure matches one of `kinds`.
    pub fn retry_archived_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        if kinds.is_empty() {
            return 0;
        }
        let c = self.c();
        let rows: Vec<(i64, String)> = match c
            .prepare("SELECT id, COALESCE(last_error, '') FROM items WHERE status='skipped'")
        {
            Ok(mut st) => st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut retried = 0usize;
        let ts = now();
        for (id, err) in rows {
            if kinds.contains(&FailureKind::classify(&err)) {
                if c.execute(
                    "UPDATE items SET status = CASE
                            WHEN url IS NOT NULL AND local_media = '[]' AND media_kind NOT IN ('text') THEN 'pending'
                            ELSE 'ready' END,
                        last_error=NULL, updated_at=?2
                     WHERE id=?1 AND status='skipped'",
                    params![id, ts],
                )
                .unwrap_or(0)
                    > 0
                {
                    retried += 1;
                }
            }
        }
        retried
    }

    pub fn count_suspicious(&self) -> i64 {
        self.c()
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM items i LEFT JOIN classifications c ON c.item_id = i.id
                     WHERE {SUSPICIOUS_SQL}"
                ),
                [],
                |r| r.get(0),
            )
            .unwrap_or(0)
    }

    /// Done items flagged `curiga_hoaks` or `belum_terverifikasi` that have never been web fact-checked.
    pub fn unchecked_claim_item_ids(&self, include_unverified: bool) -> Vec<i64> {
        let cond = if include_unverified {
            "c.credibility IN ('curiga_hoaks', 'belum_terverifikasi')"
        } else {
            "c.credibility = 'curiga_hoaks'"
        };
        let c = self.c();
        let Ok(mut st) = c.prepare(&format!(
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
        Ok(())
    }

    pub fn set_quarantined(&self, item_id: i64, on: bool) {
        let _ = self.c().execute(
            "UPDATE items SET quarantined=?2, updated_at=?3 WHERE id=?1",
            params![item_id, on as i64, now()],
        );
    }

    /// Counts classified (`done`) items that have never received a `credibility` hoax screening label.
    pub fn count_unscreened_credibility(&self, category: Option<&str>) -> i64 {
        let c = self.c();
        match category.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cat) => c
                .query_row(
                    "SELECT COUNT(*) FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''
                       AND c.category = ?1 COLLATE NOCASE",
                    [cat],
                    |r| r.get(0),
                )
                .unwrap_or(0),
            None => c
                .query_row(
                    "SELECT COUNT(*) FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0),
        }
    }

    /// Returns classified (`done`) items whose `credibility` has not been screened yet.
    pub fn unscreened_credibility_items(&self, category: Option<&str>) -> Vec<Item> {
        let c = self.c();
        match category.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cat) => {
                let sql = format!(
                    "SELECT {ITEM_COLUMNS} FROM items i
                     JOIN classifications c ON c.item_id = i.id
                     WHERE i.status = 'done' AND COALESCE(c.credibility, '') = ''
                       AND c.category = ?1 COLLATE NOCASE
                     ORDER BY i.id DESC"
                );
                let Ok(mut st) = c.prepare(&sql) else {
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
                let Ok(mut st) = c.prepare(&sql) else {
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
        Ok(())
    }

    pub fn count_low_confidence(&self, threshold: f64) -> i64 {
        self.c()
            .query_row(
                "SELECT COUNT(*) FROM items i
                 JOIN classifications c ON c.item_id = i.id
                 WHERE i.status = 'done' AND c.confidence IS NOT NULL AND c.confidence < ?1",
                [threshold],
                |r| r.get(0),
            )
            .unwrap_or(0)
    }

    pub fn low_confidence_item_ids(&self, threshold: f64) -> Vec<i64> {
        let c = self.c();
        let Ok(mut st) = c.prepare(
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
        let _ = self.c().execute("DELETE FROM items WHERE id=?1", [id]);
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
                let c = self.c();
                let res = match c.prepare("SELECT id, COALESCE(last_error, '') FROM items WHERE status IN ('failed','skipped')") {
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
            let like = format!("%{}%", s.replace('%', "").replace('_', ""));
            args.push(rusqlite::types::Value::Text(like));
            let n = args.len();
            wh.push(format!(
                "(i.text LIKE ?{n} OR i.title LIKE ?{n} OR i.url LIKE ?{n} OR i.author LIKE ?{n}
                  OR c.summary LIKE ?{n} OR c.tags LIKE ?{n} OR c.category LIKE ?{n} OR c.subcategory LIKE ?{n}
                  OR c.key_points LIKE ?{n} OR c.actionable_steps LIKE ?{n} OR c.entities LIKE ?{n}
                  OR c.ocr_text LIKE ?{n} OR c.when_useful LIKE ?{n} OR c.transcript_excerpt LIKE ?{n})"
            ));
        }
        let where_sql = if wh.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wh.join(" AND "))
        };
        let c = self.c();
        let total: i64 = c
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM items i LEFT JOIN classifications c ON c.item_id=i.id {where_sql}"
                ),
                rusqlite::params_from_iter(args.iter()),
                |r| r.get(0),
            )
            .unwrap_or(0);
        let limit = if f.limit <= 0 { 100 } else { f.limit };
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items i LEFT JOIN classifications c ON c.item_id=i.id {where_sql}
             ORDER BY COALESCE(i.saved_at, i.imported_at) DESC, i.id DESC LIMIT {limit} OFFSET {}",
            f.offset.max(0)
        );
        let items = match c.prepare(&sql) {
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
        let c = self.c();
        let Ok(mut st) = c.prepare("SELECT source_key FROM items WHERE source = ?1") else {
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
    }

    /// Hybrid semantic + keyword search across the Second Brain (used by GUI & MCP server).
    pub fn hybrid_search(
        &self,
        query_vec: Option<&[f32]>,
        query_text: &str,
        category: Option<&str>,
        limit: usize,
    ) -> Vec<(Item, f32)> {
        let c = self.c();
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
        let mut st = match c.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows: Vec<(Item, Option<Vec<f32>>)> = if let Some(cat) = category {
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
                        sem_score = qv.iter().zip(ev.iter()).map(|(a, b)| a * b).sum::<f32>().max(0.0);
                    }
                }
                let mut kw_score = 0.0f32;
                if !terms.is_empty() {
                    let hay = format!(
                        "{} {} {} {} {} {} {} {} {} {}",
                        it.category.as_deref().unwrap_or(""),
                        it.subcategory.as_deref().unwrap_or(""),
                        it.summary.as_deref().unwrap_or(""),
                        it.tags.join(" "),
                        it.key_points.join(" "),
                        it.actionable_steps.join(" "),
                        it.entities.join(" "),
                        it.ocr_text.as_deref().unwrap_or(""),
                        it.when_useful.as_deref().unwrap_or(""),
                        it.transcript_excerpt.as_deref().unwrap_or(""),
                    )
                    .to_lowercase();
                    let hits = terms.iter().filter(|t| hay.contains(t.as_str())).count();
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
        tx.commit()?;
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
        let c = self.c();
        let mut st = match c.prepare(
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

    /// Renames a category; renaming onto an existing name merges the two.
    pub fn rename_category(&self, old: &str, new: &str) -> Result<()> {
        let new = normalize_category(new);
        let mut c = self.c();
        let tx = c.transaction()?;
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
        tx.commit()?;
        Ok(())
    }

    pub fn set_category_description(&self, name: &str, desc: &str) {
        let _ = self.c().execute(
            "UPDATE categories SET description=?2 WHERE name=?1",
            params![name, desc],
        );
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
        Ok(())
    }

    pub fn prune_empty_categories(&self) -> usize {
        self.c()
            .execute(
                "DELETE FROM categories WHERE name NOT IN (SELECT DISTINCT category FROM classifications)",
                [],
            )
            .unwrap_or(0)
    }

    // ------------------------------------------------------------------ clustering

    pub fn cluster_inputs(&self) -> Vec<ClusterInput> {
        let c = self.c();
        let mut st = match c.prepare(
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
    }

    /// Drops every stored embedding (used when the embedding provider/model changes so vectors
    /// from two incompatible spaces are never compared).
    pub fn clear_embeddings(&self) -> usize {
        self.c()
            .execute("UPDATE classifications SET embedding=NULL WHERE embedding IS NOT NULL", [])
            .unwrap_or(0)
    }

    /// Replaces the whole taxonomy with clustering output.
    pub fn apply_clusters(&self, categories: &[(String, String)], assignment: &[(i64, String)]) -> Result<()> {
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
            let mut up = tx.prepare(
                "UPDATE classifications SET category=(SELECT name FROM categories WHERE name=?2) WHERE item_id=?1",
            )?;
            for (id, name) in assignment {
                up.execute(params![id, normalize_category(name)])?;
            }
        }
        tx.execute(
            "DELETE FROM categories WHERE name NOT IN (SELECT DISTINCT category FROM classifications)",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------------ usage

    pub fn record_usage(&self, model: &str, kind: &str, prompt: i64, output: i64, cost: f64) {
        let _ = self.c().execute(
            "INSERT INTO usage(ts, model, kind, prompt_tokens, output_tokens, cost_usd) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![now(), model, kind, prompt, output, cost],
        );
    }

    pub fn usage_since(&self, since: i64) -> UsageTotals {
        self.c()
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(cost_usd),0)
                 FROM usage WHERE ts >= ?1",
                [since],
                |r| {
                    Ok(UsageTotals {
                        requests: r.get(0)?,
                        prompt_tokens: r.get(1)?,
                        output_tokens: r.get(2)?,
                        cost_usd: r.get(3)?,
                    })
                },
            )
            .unwrap_or_default()
    }

    // ------------------------------------------------------------------ events

    pub fn log(&self, level: Level, item_id: Option<i64>, stage: &str, message: &str) {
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

    pub fn list_events(&self, level: Option<&str>, limit: i64) -> Vec<EventRow> {
        let c = self.c();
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
        let mut st = match c.prepare(sql) {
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
    }

    // ------------------------------------------------------------------ stats

    pub fn stats(&self) -> Stats {
        let c = self.c();
        let pairs = |sql: &str| -> Vec<(String, i64)> {
            match c.prepare(sql) {
                Ok(mut st) => st
                    .query_map([], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get(1)?)))
                    .map(|it| it.filter_map(|x| x.ok()).collect())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            }
        };
        let by_status: HashMap<String, i64> =
            pairs("SELECT status, COUNT(*) FROM items GROUP BY status").into_iter().collect();
        let deep_count: i64 = c
            .query_row("SELECT COUNT(*) FROM classifications WHERE deep_extracted = 1", [], |r| r.get(0))
            .unwrap_or(0);
        let embedded_count: i64 = c
            .query_row("SELECT COUNT(*) FROM classifications WHERE embedding IS NOT NULL", [], |r| r.get(0))
            .unwrap_or(0);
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
}
