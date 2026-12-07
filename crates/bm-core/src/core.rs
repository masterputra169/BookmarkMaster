//! Central coordinator (`Core`) that owns DB, MediaVault fetcher, OpenRouter pipeline workers,
//! auto-clustering, Inbox folder watcher, X API sync, and non-blocking async UI helpers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::{watch, Notify};

use crate::ai::{self, AiClient};
use crate::antigravity;
use crate::classifier::{classify_item, RateLimiter};
use crate::cluster::{run_auto_clustering, ClusterSummary};
use crate::db::{CategoryRow, Db, EventRow, ImportRow, ItemFilter, Stats, UsageTotals};
use crate::fetcher::Fetcher;
use crate::importers::{self, file_sha256};
use crate::metrics::{
    ClusterProgress, HoaxScanProgress, Metrics, MonitorSnapshot, ObsidianSyncProgress,
    XSyncProgress,
};
use crate::model::{FailureKind, Item, Level, Status};
use crate::obsidian;
use crate::openrouter::{ErrorKind, KeyInfo, OpenRouter};
use crate::secrets;
use crate::settings::{Paths, Settings};
use crate::watcher::FolderWatcher;
use crate::x_api;

#[derive(Debug, Clone)]
pub struct ImportSummary {
    pub detected: String,
    pub found: usize,
    pub inserted: usize,
    pub duplicates: usize,
    pub skipped_same_file: bool,
}

/// Complete read-only snapshot built on a background thread so the GUI never stalls on SQLite I/O.
#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub db_version: u64,
    pub external_data_version: i64,
    pub snapshot_day: chrono::NaiveDate,
    pub monitor: MonitorSnapshot,
    pub stats: Stats,
    pub usage_all: UsageTotals,
    pub usage_today: UsageTotals,
    pub items: Vec<Item>,
    pub items_total: i64,
    pub categories: Vec<CategoryRow>,
    pub events: Vec<EventRow>,
    pub imports: Vec<ImportRow>,
    pub failed_items: Vec<Item>,
    pub failure_breakdown: Vec<(FailureKind, i64)>,
    pub archived_breakdown: Vec<(FailureKind, i64)>,
    pub low_confidence_count: i64,
    pub suspicious_count: i64,
    pub unscreened_hoax_count: i64,
    pub fact_checks_running: usize,
}

pub struct Core {
    pub db: Arc<Db>,
    pub metrics: Arc<Metrics>,
    pub paths: Paths,
    fetcher: Arc<Fetcher>,
    limiter: Arc<RateLimiter>,
    rt: tokio::runtime::Handle,
    settings: Mutex<Settings>,
    run_tx: watch::Sender<bool>,
    run_rx: watch::Receiver<bool>,
    wake_fetch: Arc<Notify>,
    wake_classify: Arc<Notify>,
    watcher: Mutex<Option<FolderWatcher>>,
    model_overrides: Mutex<HashMap<i64, String>>,
    fact_checks_running: Arc<std::sync::atomic::AtomicUsize>,
    fact_check_in_flight: Mutex<HashSet<i64>>,
    obsidian_lock: Arc<Mutex<()>>,
}

impl Core {
    pub fn open(paths: Paths, rt: tokio::runtime::Handle) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&paths.data_dir)?;
        let db = Arc::new(Db::open(&paths.db)?);
        let recovered = db.recover_interrupted();
        if recovered > 0 {
            db.log(
                Level::Warn,
                None,
                "system",
                &format!("Memulihkan {recovered} job yang terhenti dari sesi sebelumnya."),
            );
        }

        let mut settings = db.load_settings();
        let _ = std::fs::create_dir_all(&settings.media_dir);
        let _ = std::fs::create_dir_all(&settings.inbox_dir);

        // Vectors from different embedding backends live in incompatible spaces. If the backend
        // changed since the stored vectors were written, drop them so they get recomputed.
        let space = ai::embedding_space(&settings.embedding_model);
        if settings.embedding_space != space {
            let cleared = db.clear_embeddings();
            settings.embedding_space = space;
            let _ = db.save_settings(&settings);
            if cleared > 0 {
                db.log(
                    Level::Info,
                    None,
                    "system",
                    &format!("Ruang embedding berubah — {cleared} vektor lama dihapus dan akan dihitung ulang."),
                );
            }
        }

        let fetcher = Arc::new(Fetcher::new(
            &paths.mv_db,
            PathBuf::from(&settings.media_dir),
            rt.clone(),
        )?);
        let metrics = Arc::new(Metrics::new());
        let (run_tx, run_rx) = watch::channel(false);

        let core = Arc::new(Self {
            db,
            metrics,
            paths,
            fetcher,
            limiter: Arc::new(RateLimiter::new()),
            rt,
            settings: Mutex::new(settings.clone()),
            run_tx,
            run_rx,
            wake_fetch: Arc::new(Notify::new()),
            wake_classify: Arc::new(Notify::new()),
            watcher: Mutex::new(None),
            model_overrides: Mutex::new(HashMap::new()),
            fact_checks_running: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fact_check_in_flight: Mutex::new(HashSet::new()),
            obsidian_lock: Arc::new(Mutex::new(())),
        });

        for worker_idx in 0..8 {
            let c = Arc::clone(&core);
            core.rt.spawn(async move {
                c.fetch_worker_loop(worker_idx).await;
            });
        }
        for worker_idx in 0..12 {
            let c = Arc::clone(&core);
            core.rt.spawn(async move {
                c.classify_worker_loop(worker_idx).await;
            });
        }

        if settings.watch_inbox {
            core.restart_watcher();
        }

        Ok(core)
    }

    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.rt
    }

    // ------------------------------------------------------------------ settings & watcher

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn update_settings(self: &Arc<Self>, new_settings: Settings) -> Result<()> {
        let mut s = new_settings.sanitized();
        let old_space = self.settings().embedding_space.clone();
        let space = ai::embedding_space(&s.embedding_model);
        if s.embedding_space != space {
            s.embedding_space = space.clone();
        }
        if !old_space.is_empty() && old_space != s.embedding_space {
            let cleared = self.db.clear_embeddings();
            if cleared > 0 {
                self.db.log(
                    Level::Info,
                    None,
                    "system",
                    &format!(
                        "Penyedia embedding berubah — {cleared} vektor lama dihapus, clustering akan menghitung ulang."
                    ),
                );
            }
        }
        self.db.save_settings(&s)?;
        let _ = std::fs::create_dir_all(&s.media_dir);
        let _ = std::fs::create_dir_all(&s.inbox_dir);
        let old = {
            let mut g = self.settings.lock().unwrap();
            let prev = g.clone();
            *g = s.clone();
            prev
        };
        if old.watch_inbox != s.watch_inbox || old.inbox_dir != s.inbox_dir {
            self.restart_watcher();
        }
        self.wake_all();
        Ok(())
    }

    /// True when the selected AI provider has usable credentials.
    pub fn ai_ready(&self) -> bool {
        let s = self.settings();
        if s.use_antigravity() {
            antigravity::is_available()
        } else {
            secrets::openrouter_key().is_some()
        }
    }

    /// Client for the provider selected in Settings (OpenRouter API key or Antigravity CLI OAuth).
    pub fn ai_client(&self) -> Option<AiClient> {
        AiClient::from_settings(&self.settings())
    }

    /// Verifies the official Antigravity CLI OAuth session + selected model via headless JSON check.
    pub fn test_antigravity_connection(
        &self,
        model: String,
        on_done: impl FnOnce(Result<antigravity::AntigravityStatus, String>) + Send + 'static,
    ) {
        self.rt.spawn(async move {
            let res = match antigravity::AntigravityClient::new(&model) {
                Ok(c) => c.test_connection().await.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            on_done(res);
        });
    }

    pub fn restart_watcher(self: &Arc<Self>) {
        if let Some(old) = self.watcher.lock().unwrap().take() {
            old.stop();
        }
        let s = self.settings();
        if !s.watch_inbox || s.inbox_dir.trim().is_empty() {
            self.metrics.set_watcher(false, None);
            return;
        }
        let dir = PathBuf::from(&s.inbox_dir);
        let weak = Arc::downgrade(self);
        match FolderWatcher::start(dir.clone(), &self.rt, move |path| {
            if let Some(core) = weak.upgrade() {
                match core.import_file(&path, true) {
                    Ok(sum) if !sum.skipped_same_file => {
                        core.db.log(
                            Level::Info,
                            None,
                            "watcher",
                            &format!(
                                "Auto-impor {} ({}) → {} baru, {} duplikat",
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
                                sum.detected,
                                sum.inserted,
                                sum.duplicates
                            ),
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        core.db.log(
                            Level::Error,
                            None,
                            "watcher",
                            &format!("Gagal auto-impor {}: {e}", path.display()),
                        );
                    }
                }
            }
        }) {
            Ok(w) => {
                *self.watcher.lock().unwrap() = Some(w);
                self.metrics
                    .set_watcher(true, Some(dir.display().to_string()));
                self.db.log(
                    Level::Info,
                    None,
                    "watcher",
                    &format!("Memantau folder Inbox: {}", dir.display()),
                );
            }
            Err(e) => {
                self.metrics.set_watcher(false, None);
                self.db.log(
                    Level::Error,
                    None,
                    "watcher",
                    &format!("Gagal memantau folder {}: {e}", dir.display()),
                );
            }
        }
    }

    // ------------------------------------------------------------------ pipeline controls

    pub fn start_pipeline(&self) {
        let s = self.settings();
        if !self.ai_ready() {
            self.metrics.set_banner(true, ai::not_ready_message(&s));
        } else {
            self.metrics.clear_banner();
        }
        self.metrics.set_pipeline_running(true);
        let _ = self.run_tx.send(true);
        self.wake_all();
        self.db.log(Level::Info, None, "pipeline", "Pipeline dimulai.");
    }

    pub fn pause_pipeline(&self) {
        self.metrics.set_pipeline_running(false);
        let _ = self.run_tx.send(false);
        self.db.log(Level::Info, None, "pipeline", "Pipeline dijeda.");
    }

    pub fn wake_all(&self) {
        self.wake_fetch.notify_waiters();
        self.wake_classify.notify_waiters();
    }

    // ------------------------------------------------------------------ import (sync + async)

    pub fn import_file(&self, path: &Path, skip_if_seen: bool) -> Result<ImportSummary> {
        let hash = if path.is_file() {
            file_sha256(path)?
        } else {
            format!("dir:{}:{}", path.display(), crate::db::now())
        };
        if skip_if_seen && path.is_file() && self.db.import_seen(&hash).is_some() {
            return Ok(ImportSummary {
                detected: "Sudah diimpor".into(),
                found: 0,
                inserted: 0,
                duplicates: 0,
                skipped_same_file: true,
            });
        }
        let s = self.settings();
        let media_root = PathBuf::from(&s.media_dir);
        let res = importers::import_path(path, &s, &media_root)?;
        let import_id = self.db.create_import(&path.display().to_string(), &hash)?;
        let (inserted, dup) = self.db.insert_items(&res.items, Some(import_id))?;
        self.db.finish_import(
            import_id,
            &res.detected,
            res.items.len() as i64,
            inserted as i64,
            res.note.as_deref(),
        );
        self.db.log(
            Level::Info,
            None,
            "import",
            &format!(
                "Impor {} ({}): {} ditemukan, {} baru, {} duplikat",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
                res.detected,
                res.items.len(),
                inserted,
                dup
            ),
        );
        if inserted > 0 {
            if s.auto_start && self.ai_ready() {
                self.start_pipeline();
            } else {
                self.wake_all();
            }
        }
        Ok(ImportSummary {
            detected: res.detected,
            found: res.items.len(),
            inserted,
            duplicates: dup,
            skipped_same_file: false,
        })
    }

    /// Runs file/folder imports on a background blocking thread so the GUI never freezes.
    pub fn import_paths_async(
        self: &Arc<Self>,
        paths: Vec<PathBuf>,
        on_done: impl FnOnce(Result<(usize, usize, String), String>) + Send + 'static,
    ) {
        let core = Arc::clone(self);
        self.rt.spawn_blocking(move || {
            let mut total_new = 0usize;
            let mut total_dup = 0usize;
            let mut detected = Vec::new();
            let mut errs = Vec::new();
            for p in paths {
                match core.import_file(&p, false) {
                    Ok(s) => {
                        total_new += s.inserted;
                        total_dup += s.duplicates;
                        if !detected.contains(&s.detected) {
                            detected.push(s.detected);
                        }
                    }
                    Err(e) => errs.push(format!("{}: {e}", p.display())),
                }
            }
            if errs.is_empty() {
                on_done(Ok((total_new, total_dup, detected.join(" + "))));
            } else {
                on_done(Err(errs.join(" | ")));
            }
        });
    }

    pub fn import_text(&self, text: &str) -> Result<ImportSummary> {
        let s = self.settings();
        let res = importers::import_pasted_text(text, &s);
        let import_id = self
            .db
            .create_import("Input Manual / Paste", &format!("paste:{}", crate::db::now()))?;
        let (inserted, dup) = self.db.insert_items(&res.items, Some(import_id))?;
        self.db.finish_import(
            import_id,
            &res.detected,
            res.items.len() as i64,
            inserted as i64,
            None,
        );
        self.db.log(
            Level::Info,
            None,
            "import",
            &format!(
                "Input manual ({}): {} ditemukan, {} baru, {} duplikat",
                res.detected,
                res.items.len(),
                inserted,
                dup
            ),
        );
        if inserted > 0 {
            if s.auto_start && self.ai_ready() {
                self.start_pipeline();
            } else {
                self.wake_all();
            }
        }
        Ok(ImportSummary {
            detected: res.detected,
            found: res.items.len(),
            inserted,
            duplicates: dup,
            skipped_same_file: false,
        })
    }

    // ------------------------------------------------------------------ workers

    async fn fetch_worker_loop(self: Arc<Self>, worker_idx: usize) {
        let mut rx = self.run_rx.clone();
        loop {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    return;
                }
            }
            let s = self.settings();
            if worker_idx >= s.fetch_workers {
                tokio::time::sleep(Duration::from_millis(650)).await;
                continue;
            }
            let Some(item) = self.db.claim_next(Status::Pending, Status::Fetching) else {
                tokio::select! {
                    _ = self.wake_fetch.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(150)) => {}
                    _ = rx.changed() => {}
                }
                continue;
            };

            let label = item
                .url
                .clone()
                .or_else(|| item.title.clone())
                .unwrap_or_else(|| format!("Item #{}", item.id));
            self.metrics.begin_task(item.id, "fetch", label);

            match self.fetcher.fetch_item(&item, &s).await {
                Ok(out) => {
                    self.db.mark_fetched(
                        item.id,
                        out.title.as_deref(),
                        out.uploader.as_deref(),
                        out.content_platform.as_deref(),
                        out.duration_secs,
                        out.media_kind.map(|k| k.as_str()),
                        &out.files,
                        out.note.as_deref(),
                    );
                    self.metrics.inc_fetch_ok();
                    self.db.log(
                        Level::Info,
                        Some(item.id),
                        "fetch",
                        &format!(
                            "Siap diklasifikasi ({} file media){}",
                            out.files.len(),
                            out.note.as_deref().map(|n| format!(" — {n}")).unwrap_or_default()
                        ),
                    );
                    self.wake_classify.notify_waiters();
                }
                Err(err) => {
                    let fkind = FailureKind::classify(&err);
                    if s.auto_skip_unavailable && fkind == FailureKind::Unavailable {
                        self.db.mark_skipped(item.id, &err);
                        self.metrics.inc_fetch_fail();
                        self.db.log(Level::Warn, Some(item.id), "fetch", &err);
                    } else {
                        self.db.mark_failed(item.id, &err);
                        self.metrics.inc_fetch_fail();
                        self.db.log(Level::Error, Some(item.id), "fetch", &err);
                    }
                }
            }
            self.metrics.end_task(item.id);
        }
    }

    async fn classify_worker_loop(self: Arc<Self>, worker_idx: usize) {
        let mut rx = self.run_rx.clone();
        loop {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    return;
                }
            }
            let s = self.settings();
            if worker_idx >= s.classify_workers {
                tokio::time::sleep(Duration::from_millis(650)).await;
                continue;
            }
            if !self.ai_ready() {
                self.pause_pipeline();
                self.metrics.set_banner(
                    true,
                    format!("Pipeline dijeda: {}", ai::not_ready_message(&s)),
                );
                continue;
            }

            let Some(item) = self.db.claim_next(Status::Ready, Status::Classifying) else {
                tokio::select! {
                    _ = self.wake_classify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(150)) => {}
                    _ = rx.changed() => {}
                }
                continue;
            };

            let Some(client) = AiClient::from_settings(&s) else {
                self.db.set_status(item.id, Status::Ready);
                self.pause_pipeline();
                self.metrics.set_banner(
                    true,
                    format!("Pipeline dijeda: {}", ai::not_ready_message(&s)),
                );
                continue;
            };

            let label = item
                .title
                .clone()
                .or_else(|| item.url.clone())
                .or_else(|| item.text.as_deref().map(|t| t.chars().take(60).collect()))
                .unwrap_or_else(|| format!("Item #{}", item.id));
            self.metrics.begin_task(item.id, "classify", label);

            let forced_model = self.model_overrides.lock().unwrap().remove(&item.id);
            match classify_item(
                &client,
                &self.db,
                &self.limiter,
                &item,
                &s,
                forced_model.as_deref(),
            )
            .await
            {
                Ok(out) => {
                    if let Err(e) = self.db.save_classification(
                        item.id,
                        &out.classification,
                        &out.model_used,
                        &out.raw_json,
                        out.deep,
                    ) {
                        self.db.mark_failed(item.id, &format!("Simpan DB gagal: {e}"));
                        self.metrics.inc_classify_fail();
                    } else {
                        self.db.record_usage(
                            &out.model_used,
                            "classify",
                            out.prompt_tokens,
                            out.output_tokens,
                            out.cost_usd,
                        );
                        self.metrics.record_session_usage(
                            out.prompt_tokens,
                            out.output_tokens,
                            out.cost_usd,
                        );
                        self.metrics.inc_classify_ok();
                        let esc = out
                            .escalated_reason
                            .as_deref()
                            .map(|r| format!(" [{r}]"))
                            .unwrap_or_default();
                        self.db.log(
                            Level::Info,
                            Some(item.id),
                            "classify",
                            &format!(
                                "Kategori: {} ({:.0}%) via {} — {} token (${:.5}){esc}",
                                out.classification.category,
                                out.classification.confidence * 100.0,
                                out.model_used,
                                out.prompt_tokens + out.output_tokens,
                                out.cost_usd
                            ),
                        );

                        if !s.keep_media && item.media_fetched {
                            for p in &item.local_media {
                                let _ = std::fs::remove_file(p);
                            }
                            self.db.clear_fetched_media(item.id);
                        }

                        if s.obsidian_auto_sync && !s.obsidian_vault_dir.trim().is_empty() {
                            self.sync_item_to_obsidian_async(item.id);
                        }

                        let cred = out.classification.credibility.as_str();
                        if cred == "curiga_hoaks" {
                            self.db.log(
                                Level::Warn,
                                Some(item.id),
                                "hoaks",
                                &format!(
                                    "Red-flag hoaks terdeteksi: {}",
                                    out.classification.credibility_reason
                                ),
                            );
                            if s.auto_fact_check && item.fact_verdict.is_none() {
                                self.trigger_fact_check(item.id);
                            }
                        }
                    }
                }
                Err(err) => match err.kind {
                    ErrorKind::Auth => {
                        if let Some(fm) = forced_model {
                            self.model_overrides.lock().unwrap().insert(item.id, fm);
                        }
                        self.db.set_status(item.id, Status::Ready);
                        self.pause_pipeline();
                        let msg = format!(
                            "{} ditolak ({}): {}",
                            err.provider,
                            err.status.unwrap_or(0),
                            err.message
                        );
                        self.metrics.set_banner(true, msg.clone());
                        self.db.log(Level::Error, Some(item.id), "classify", &msg);
                    }
                    ErrorKind::Blocked => {
                        self.db.mark_skipped(item.id, &err.message);
                        self.db.log(Level::Warn, Some(item.id), "classify", &err.message);
                    }
                    _ => {
                        self.db.mark_failed(item.id, &err.to_string());
                        self.metrics.inc_classify_fail();
                        self.db.log(Level::Error, Some(item.id), "classify", &err.to_string());
                    }
                },
            }
            self.metrics.end_task(item.id);
        }
    }

    // ------------------------------------------------------------------ async actions for UI

    pub fn trigger_clustering(self: &Arc<Self>, forced_k: Option<usize>) {
        if !self.metrics.try_start_cluster(ClusterProgress {
            running: true,
            phase: "Menyiapkan clustering...".into(),
            done: 0,
            total: 0,
            last_error: None,
        }) {
            return;
        }
        let Some(client) = self.ai_client() else {
            let s = self.settings();
            self.metrics.set_cluster(ClusterProgress {
                running: false,
                phase: String::new(),
                done: 0,
                total: 0,
                last_error: Some(ai::not_ready_message(&s).to_string()),
            });
            return;
        };
        struct ClusterGuard<'a>(&'a Metrics);
        impl Drop for ClusterGuard<'_> {
            fn drop(&mut self) {
                self.0.finish_cluster_if_running(Some(
                    "Clustering terhenti tak terduga.".into(),
                ));
            }
        }
        let core = Arc::clone(self);
        self.rt.spawn(async move {
            let _guard = ClusterGuard(&core.metrics);
            let s = core.settings();
            match run_auto_clustering(&core.db, &core.metrics, &client, &s, forced_k).await {
                Ok(ClusterSummary {
                    items_clustered,
                    categories_created,
                }) => {
                    core.metrics.set_banner(
                        false,
                        format!(
                            "Auto-clustering selesai: {items_clustered} bookmark dikelompokkan menjadi {categories_created} kategori."
                        ),
                    );
                    if s.obsidian_auto_sync && !s.obsidian_vault_dir.trim().is_empty() {
                        core.trigger_obsidian_sync();
                    }
                }
                Err(e) => {
                    core.metrics.set_cluster(ClusterProgress {
                        running: false,
                        phase: String::new(),
                        done: 0,
                        total: 0,
                        last_error: Some(e.to_string()),
                    });
                    core.db.log(Level::Error, None, "cluster", &e.to_string());
                }
            }
        });
    }

    pub fn restore_original_ai_categories(self: &Arc<Self>) -> Result<(usize, usize)> {
        let (items, cats) = self.db.restore_original_ai_categories()?;
        if items > 0 {
            self.db.log(
                Level::Info,
                None,
                "cluster",
                &format!("Memulihkan kategori asli AI untuk {items} bookmark ({cats} kategori)."),
            );
            let s = self.settings();
            if s.obsidian_auto_sync && !s.obsidian_vault_dir.trim().is_empty() {
                self.trigger_obsidian_sync();
            }
        }
        Ok((items, cats))
    }

    pub fn trigger_x_connect(self: &Arc<Self>) {
        let core = Arc::clone(self);
        self.rt.spawn(async move {
            let s = core.settings();
            core.metrics.set_x_sync(XSyncProgress {
                running: true,
                status: "Menunggu login di browser...".into(),
            });
            match x_api::authorize_interactive(&s.x_client_id, s.x_redirect_port).await {
                Ok(tok) => {
                    let who = tok.username.unwrap_or_else(|| "Terhubung".into());
                    core.metrics.set_x_sync(XSyncProgress {
                        running: false,
                        status: format!("Terhubung sebagai {who}"),
                    });
                    core.db
                        .log(Level::Info, None, "x_api", &format!("OAuth X berhasil ({who})"));
                }
                Err(e) => {
                    core.metrics.set_x_sync(XSyncProgress {
                        running: false,
                        status: format!("Gagal: {e}"),
                    });
                    core.db.log(Level::Error, None, "x_api", &e.to_string());
                }
            }
        });
    }

    /// Syncs X bookmarks. When `incremental` is true, stops paginating immediately as soon as
    /// it reaches bookmarks already saved in SQLite — zero redundant API pages and zero re-downloads.
    pub fn trigger_x_sync(self: &Arc<Self>, max_pages: usize, incremental: bool) {
        let core = Arc::clone(self);
        self.rt.spawn(async move {
            let s = core.settings();
            core.metrics.set_x_sync(XSyncProgress {
                running: true,
                status: if incremental {
                    "Mengecek bookmark X terbaru (sinkron inkremental)...".into()
                } else {
                    "Mengambil seluruh bookmark dari X API v2...".into()
                },
            });
            let known = core.db.known_source_keys("x");
            match x_api::fetch_bookmarks_incremental(&s, max_pages, &known, incremental).await {
                Ok(out) => {
                    let found = out.items.len();
                    let label = if incremental {
                        "X API v2 (Inkremental)"
                    } else {
                        "X API v2 (Penuh)"
                    };
                    if found == 0 {
                        let msg = format!(
                            "Sudah up-to-date! 0 bookmark baru ({} halaman dicek, {} lama dilewati).",
                            out.pages_fetched, out.seen_existing
                        );
                        core.metrics.set_x_sync(XSyncProgress {
                            running: false,
                            status: msg.clone(),
                        });
                        core.db.log(Level::Info, None, "x_api", &msg);
                        return;
                    }
                    let import_id = core
                        .db
                        .create_import("X API v2 /bookmarks", &format!("xapi:{}", crate::db::now()))
                        .ok();
                    match core.db.insert_items(&out.items, import_id) {
                        Ok((ins, dup)) => {
                            if let Some(id) = import_id {
                                core.db.finish_import(id, label, found as i64, ins as i64, None);
                            }
                            let stop_note = if out.stopped_early {
                                " • berhenti otomatis di bookmark lama"
                            } else {
                                ""
                            };
                            let msg = format!(
                                "Sinkronisasi X selesai: +{ins} baru, {} lama dilewati ({} halaman{stop_note}).",
                                dup + out.seen_existing,
                                out.pages_fetched
                            );
                            core.metrics.set_x_sync(XSyncProgress {
                                running: false,
                                status: msg.clone(),
                            });
                            core.db.log(Level::Info, None, "x_api", &msg);
                            if ins > 0 && s.auto_start && core.ai_ready() {
                                core.start_pipeline();
                            }
                        }
                        Err(e) => {
                            core.metrics.set_x_sync(XSyncProgress {
                                running: false,
                                status: format!("Gagal simpan: {e}"),
                            });
                        }
                    }
                }
                Err(e) => {
                    core.metrics.set_x_sync(XSyncProgress {
                        running: false,
                        status: format!("Gagal: {e}"),
                    });
                    core.db.log(Level::Error, None, "x_api", &e.to_string());
                }
            }
        });
    }

    /// Queues bookmarks for Deep Second Brain re-classification (reusing already-downloaded media
    /// on disk without re-downloading) and starts the pipeline automatically if API key is set.
    pub fn queue_deep_reclassify(&self, only_non_deep: bool, category: Option<&str>) -> usize {
        let n = self.db.queue_reclassify(only_non_deep, category);
        if n > 0 {
            let scope = category.unwrap_or("semua kategori");
            let mode = if only_non_deep {
                "yang belum Deep Brain"
            } else {
                "seluruh item (paksa)"
            };
            self.db.log(
                Level::Info,
                None,
                "brain",
                &format!("Menjadwalkan {n} bookmark ({mode} pada {scope}) untuk klasifikasi ulang tanpa unduh ulang media."),
            );
            if self.ai_ready() {
                self.start_pipeline();
            } else {
                self.wake_all();
            }
        }
        n
    }

    /// Hybrid semantic + keyword query across the Second Brain (runs off the UI thread).
    pub fn search_brain_async(
        self: &Arc<Self>,
        query: String,
        category: Option<String>,
        limit: usize,
        on_done: impl FnOnce(Vec<(Item, f32)>, bool) + Send + 'static,
    ) {
        let core = Arc::clone(self);
        self.rt.spawn(async move {
            let mut qvec: Option<Vec<f32>> = None;
            let mut used_semantic = false;
            let s = core.settings();
            if let Ok((mut vecs, _)) = ai::embed_texts(&s.embedding_model, &[query.clone()], 256).await {
                if let Some(mut v) = vecs.pop() {
                    crate::cluster::l2_normalize(&mut v);
                    qvec = Some(v);
                    used_semantic = true;
                }
            }
            let results = core
                .db
                .hybrid_search(qvec.as_deref(), &query, category.as_deref(), limit);
            on_done(results, used_semantic);
        });
    }

    /// Runs a full non-destructive sync of the Second Brain into the configured Obsidian Vault.
    pub fn trigger_obsidian_sync(self: &Arc<Self>) {
        let core = Arc::clone(self);
        self.metrics.set_obsidian_sync(ObsidianSyncProgress {
            running: true,
            status: "Menyinkronkan Second Brain ke Obsidian Vault...".into(),
            last_synced_count: 0,
        });
        self.rt.spawn_blocking(move || {
            let _obs_guard = core.obsidian_lock.lock().unwrap_or_else(|p| p.into_inner());
            let s = core.settings();
            match obsidian::sync_vault_all(&core.db, &s) {
                Ok(sum) => {
                    let total = sum.notes_written + sum.notes_updated;
                    let media_note = if sum.media_copied > 0 {
                        format!(", {} media disalin", sum.media_copied)
                    } else {
                        String::new()
                    };
                    let msg = format!(
                        "Obsidian sync selesai: {} catatan ({} baru, {} diperbarui), {} kategori MOC, {} entitas{media_note}.",
                        total,
                        sum.notes_written,
                        sum.notes_updated,
                        sum.categories_written,
                        sum.entities_written
                    );
                    core.metrics.set_obsidian_sync(ObsidianSyncProgress {
                        running: false,
                        status: msg.clone(),
                        last_synced_count: total,
                    });
                    core.db.log(Level::Info, None, "obsidian", &msg);
                }
                Err(e) => {
                    let msg = format!("Sync Obsidian gagal: {e}");
                    core.metrics.set_obsidian_sync(ObsidianSyncProgress {
                        running: false,
                        status: msg.clone(),
                        last_synced_count: 0,
                    });
                    core.db.log(Level::Error, None, "obsidian", &msg);
                }
            }
        });
    }

    /// Background incremental sync for one bookmark (serialized via `obsidian_lock` so
    /// concurrent classify workers never race on `_Dashboard.md` / MOC files).
    pub fn sync_item_to_obsidian_async(self: &Arc<Self>, item_id: i64) {
        let s = self.settings();
        if !s.obsidian_auto_sync || s.obsidian_vault_dir.trim().is_empty() {
            return;
        }
        let core = Arc::clone(self);
        self.rt.spawn_blocking(move || {
            core.refresh_obsidian_for(item_id, &s);
        });
    }

    pub fn test_openrouter_connection(
        &self,
        api_key: String,
        on_done: impl FnOnce(Result<KeyInfo, String>) + Send + 'static,
    ) {
        self.rt.spawn(async move {
            let c = OpenRouter::new(&api_key);
            let r = c.test_connection().await.map_err(|e| e.to_string());
            on_done(r);
        });
    }

    // ------------------------------------------------------------------ query & snapshot helpers

    pub fn db_version(&self) -> u64 {
        self.db.version()
    }

    pub fn external_data_version(&self) -> i64 {
        self.db.data_version()
    }

    pub fn live_monitor(&self) -> (MonitorSnapshot, usize) {
        (
            self.metrics.snapshot(),
            self.fact_checks_running
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub fn build_ui_snapshot(&self, filter: &ItemFilter, log_level: Option<&str>) -> UiSnapshot {
        let db_version = self.db.version();
        let external_data_version = self.db.data_version();
        let snapshot_day = chrono::Local::now().date_naive();
        let (items, items_total) = self.db.list_items(filter);
        let (failed_items, _) = self.db.list_items(&ItemFilter {
            status: Some("failed".into()),
            limit: 100,
            ..Default::default()
        });
        let threshold = self.settings().escalation_threshold;
        let (low_confidence_count, suspicious_count, unscreened_hoax_count) =
            self.db.snapshot_triage_counts(threshold);
        UiSnapshot {
            db_version,
            external_data_version,
            snapshot_day,
            monitor: self.metrics.snapshot(),
            stats: self.db.stats(),
            usage_all: self.usage_all_time(),
            usage_today: self.usage_today(),
            items,
            items_total,
            categories: self.db.list_categories(),
            events: self.db.list_events(log_level, 200),
            imports: self.db.list_imports(40),
            failed_items,
            failure_breakdown: self.db.failure_counts(),
            archived_breakdown: self.db.archived_failure_counts(),
            low_confidence_count,
            suspicious_count,
            unscreened_hoax_count,
            fact_checks_running: self
                .fact_checks_running
                .load(std::sync::atomic::Ordering::Relaxed),
        }
    }

    pub fn usage_all_time(&self) -> UsageTotals {
        self.db.usage_since(0)
    }

    pub fn usage_today(&self) -> UsageTotals {
        let today = chrono::Local::now().date_naive();
        let start = today
            .and_hms_opt(0, 0, 0)
            .and_then(|ndt| ndt.and_local_timezone(chrono::Local).earliest())
            .map(|dt| dt.timestamp())
            .unwrap_or_else(|| {
                chrono::Utc::now()
                    .date_naive()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp()
            });
        self.db.usage_since(start)
    }

    pub fn retry_item(&self, id: i64) {
        self.db.retry_item(id);
        self.wake_all();
    }

    /// Re-classifies one bookmark directly with the configured escalation model (e.g. `google/gemini-3.8-flash`)
    /// without re-downloading local media and without changing the user's primary model setting.
    pub fn reclassify_item_with_escalation(&self, id: i64) -> String {
        let s = self.settings();
        let model = self.escalation_model_for_actions(&s);
        self.model_overrides.lock().unwrap().insert(id, model.clone());
        if !self.db.retry_item(id) {
            self.model_overrides.lock().unwrap().remove(&id);
            return model;
        }
        self.db.log(
            Level::Info,
            Some(id),
            "classify",
            &format!("Dijadwalkan verifikasi ulang langsung dengan {model}."),
        );
        if self.ai_ready() {
            self.start_pipeline();
        } else {
            self.wake_all();
        }
        model
    }

    // ------------------------------------------------------------------ hoax fact-check & quarantine

    /// Runs a lightweight, text-only batch hoax screening over legacy bookmarks that were
    /// classified before hoax detection existed (does NOT re-upload video/image media or overwrite
    /// existing summaries/categories). Batches 15 items per API call.
    pub fn trigger_hoax_scan_legacy(self: &Arc<Self>, category: Option<String>) -> usize {
        if self.metrics.is_hoax_scan_running() {
            return 0;
        }
        let Some(client) = self.ai_client() else {
            let s = self.settings();
            self.metrics.set_banner(true, ai::not_ready_message(&s).to_string());
            return 0;
        };
        let items = self.db.unscreened_credibility_items(category.as_deref());
        let total = items.len();
        if total == 0 {
            self.metrics.set_hoax_scan(HoaxScanProgress {
                running: false,
                done: 0,
                total: 0,
                suspicious_found: 0,
                status: "Semua bookmark di cakupan ini sudah dipindai hoaks.".into(),
            });
            return 0;
        }

        let scope = category.clone().unwrap_or_else(|| "semua kategori".into());
        if !self.metrics.try_start_hoax_scan(HoaxScanProgress {
            running: true,
            done: 0,
            total,
            suspicious_found: 0,
            status: format!("Memindai {total} bookmark lama ({scope}) dengan teks saja..."),
        }) {
            return 0;
        }
        self.db.log(
            Level::Info,
            None,
            "hoaks",
            &format!("Memulai pemindaian hoaks teks-saja untuk {total} bookmark lama ({scope})."),
        );

        struct HoaxScanGuard<'a>(&'a Metrics);
        impl Drop for HoaxScanGuard<'_> {
            fn drop(&mut self) {
                self.0
                    .finish_hoax_scan_if_running("Pemindaian hoaks dihentikan.");
            }
        }

        let core = Arc::clone(self);
        self.rt.spawn(async move {
            use std::sync::atomic::{AtomicUsize, Ordering};
            const BATCH_SIZE: usize = 15;
            let _guard = HoaxScanGuard(&core.metrics);
            let s = Arc::new(core.settings());
            let client = Arc::new(client);
            let concurrency = s.classify_workers.clamp(1, 6);
            let sem = Arc::new(tokio::sync::Semaphore::new(concurrency));
            let done_cnt = Arc::new(AtomicUsize::new(0));
            let suspicious_ids = Arc::new(Mutex::new(Vec::<i64>::new()));
            let unverified_cnt = Arc::new(AtomicUsize::new(0));
            let errors_cnt = Arc::new(AtomicUsize::new(0));
            let total_cost_bits = Arc::new(Mutex::new(0.0f64));
            let auth_aborted = Arc::new(Mutex::new(Option::<String>::None));

            let mut handles = Vec::new();
            for raw_chunk in items.chunks(BATCH_SIZE) {
                let permit = sem.clone().acquire_owned().await;
                let Ok(permit) = permit else { break };
                if auth_aborted.lock().unwrap().is_some() {
                    drop(permit);
                    break;
                }
                let chunk = raw_chunk.to_vec();
                let core = Arc::clone(&core);
                let client = Arc::clone(&client);
                let s = Arc::clone(&s);
                let done_cnt = Arc::clone(&done_cnt);
                let suspicious_ids = Arc::clone(&suspicious_ids);
                let unverified_cnt = Arc::clone(&unverified_cnt);
                let errors_cnt = Arc::clone(&errors_cnt);
                let total_cost_bits = Arc::clone(&total_cost_bits);
                let auth_aborted = Arc::clone(&auth_aborted);

                handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    if auth_aborted.lock().unwrap().is_some() {
                        return;
                    }
                    let mut local_susp_count = 0usize;
                    match crate::factcheck::screen_credibility_batch(&client, &core.limiter, &chunk, &s).await {
                        Ok(out) => {
                            *total_cost_bits.lock().unwrap() += out.cost_usd;
                            core.db.record_usage(
                                &out.model_used,
                                "hoax_scan",
                                out.prompt_tokens,
                                out.output_tokens,
                                out.cost_usd,
                            );
                            core.metrics.record_session_usage(
                                out.prompt_tokens,
                                out.output_tokens,
                                out.cost_usd,
                            );

                            let mut seen_ids = HashSet::new();
                            let mut local_susp = Vec::new();
                            let mut local_unv = 0usize;
                            for hit in out.hits {
                                if !chunk.iter().any(|c| c.id == hit.id) {
                                    continue;
                                }
                                seen_ids.insert(hit.id);
                                let _ = core.db.save_credibility(hit.id, &hit.credibility, &hit.reason);
                                if hit.credibility == "curiga_hoaks" {
                                    local_susp.push(hit.id);
                                    core.db.log(
                                        Level::Warn,
                                        Some(hit.id),
                                        "hoaks",
                                        &format!("Pindai lama -> Curiga Hoaks: {}", hit.reason),
                                    );
                                } else if hit.credibility == "belum_terverifikasi" {
                                    local_unv += 1;
                                }
                            }
                            local_susp_count = local_susp.len();
                            if !local_susp.is_empty() {
                                suspicious_ids.lock().unwrap().extend(local_susp);
                            }
                            if local_unv > 0 {
                                unverified_cnt.fetch_add(local_unv, Ordering::Relaxed);
                            }
                            let omitted = chunk.iter().filter(|it| !seen_ids.contains(&it.id)).count();
                            if omitted > 0 {
                                core.db.log(
                                    Level::Warn,
                                    None,
                                    "hoaks",
                                    &format!(
                                        "Batch pindai hoaks melewatkan {omitted} bookmark; dibiarkan belum dipindai agar bisa diulang."
                                    ),
                                );
                            }
                        }
                        Err(e) => {
                            errors_cnt.fetch_add(1, Ordering::Relaxed);
                            core.db.log(
                                Level::Error,
                                None,
                                "hoaks",
                                &format!("Batch pindai hoaks gagal: {e}"),
                            );
                            if matches!(e.kind, ErrorKind::Auth) {
                                *auth_aborted.lock().unwrap() = Some(e.to_string());
                            }
                        }
                    }
                    done_cnt.fetch_add(chunk.len(), Ordering::AcqRel);
                    core.metrics.advance_hoax_scan(chunk.len(), local_susp_count);
                }));
            }
            for h in handles {
                let _ = h.await;
            }

            let done = done_cnt.load(Ordering::Acquire).min(total);
            let suspicious_list = suspicious_ids.lock().unwrap().clone();
            let unverified_count = unverified_cnt.load(Ordering::Acquire);
            let errors = errors_cnt.load(Ordering::Acquire);
            let total_cost = *total_cost_bits.lock().unwrap();

            if let Some(auth_err) = auth_aborted.lock().unwrap().clone() {
                core.metrics.set_hoax_scan(HoaxScanProgress {
                    running: false,
                    done,
                    total,
                    suspicious_found: suspicious_list.len(),
                    status: format!("Dihentikan (API ditolak): {auth_err}"),
                });
                return;
            }

            let auto_fc_n = if s.auto_fact_check && !suspicious_list.is_empty() {
                core.spawn_fact_check_batch(suspicious_list.clone());
                suspicious_list.len()
            } else {
                0
            };

            let fc_note = if auto_fc_n > 0 {
                format!(" • {auto_fc_n} otomatis lanjut Cek Fakta Web")
            } else {
                String::new()
            };
            let err_note = if errors > 0 {
                format!(" ({errors} batch error)")
            } else {
                String::new()
            };
            let summary = format!(
                "Pindai hoaks selesai: {done}/{total} dipindai → {} Curiga Hoaks, {unverified_count} Belum Terverifikasi (${total_cost:.4}){fc_note}{err_note}.",
                suspicious_list.len()
            );
            core.metrics.set_hoax_scan(HoaxScanProgress {
                running: false,
                done,
                total,
                suspicious_found: suspicious_list.len(),
                status: summary.clone(),
            });
            core.db.log(Level::Info, None, "hoaks", &summary);
        });

        total
    }

    fn spawn_fact_check_batch(self: &Arc<Self>, ids: Vec<i64>) {
        if ids.is_empty() {
            return;
        }
        let core = Arc::clone(self);
        self.rt.spawn(async move {
            let concurrency = core.settings().classify_workers.clamp(1, 6);
            let sem = Arc::new(tokio::sync::Semaphore::new(concurrency));
            let mut handles = Vec::with_capacity(ids.len());
            for id in ids {
                let Ok(permit) = sem.clone().acquire_owned().await else {
                    break;
                };
                let c = Arc::clone(&core);
                handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    c.run_fact_check(id).await;
                }));
            }
            for h in handles {
                let _ = h.await;
            }
        });
    }

    /// Runs a web-grounded fact check (OpenRouter Web Search plugin) for one bookmark in the background.
    pub fn trigger_fact_check(self: &Arc<Self>, item_id: i64) {
        let core = Arc::clone(self);
        self.rt.spawn(async move {
            core.run_fact_check(item_id).await;
        });
    }

    /// Fact-checks every not-yet-checked bookmark flagged `curiga_hoaks` (and optionally `belum_terverifikasi`).
    pub fn trigger_fact_check_unchecked(self: &Arc<Self>, include_unverified: bool) -> usize {
        let ids = self.db.unchecked_claim_item_ids(include_unverified);
        let n = ids.len();
        if n == 0 {
            return 0;
        }
        self.db.log(
            Level::Info,
            None,
            "hoaks",
            &format!("Menjadwalkan cek fakta web untuk {n} bookmark."),
        );
        self.spawn_fact_check_batch(ids);
        n
    }

    async fn run_fact_check(self: &Arc<Self>, item_id: i64) {
        use std::sync::atomic::Ordering;
        {
            let mut in_flight = self.fact_check_in_flight.lock().unwrap_or_else(|p| p.into_inner());
            if !in_flight.insert(item_id) {
                return;
            }
        }
        struct InFlightGuard<'a> {
            set: &'a Mutex<HashSet<i64>>,
            id: i64,
        }
        impl Drop for InFlightGuard<'_> {
            fn drop(&mut self) {
                self.set.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.id);
            }
        }
        let _flight_guard = InFlightGuard {
            set: &self.fact_check_in_flight,
            id: item_id,
        };

        let Some(client) = self.ai_client() else {
            let s = self.settings();
            self.metrics.set_banner(true, ai::not_ready_message(&s).to_string());
            return;
        };
        let Some(item) = self.db.get_item(item_id) else {
            return;
        };
        let s = self.settings();
        struct FactCheckRunGuard<'a> {
            running: &'a std::sync::atomic::AtomicUsize,
            metrics: &'a Metrics,
            item_id: i64,
        }
        impl Drop for FactCheckRunGuard<'_> {
            fn drop(&mut self) {
                self.metrics.end_task(self.item_id);
                self.running.fetch_sub(1, Ordering::SeqCst);
            }
        }
        self.fact_checks_running.fetch_add(1, Ordering::SeqCst);
        let label = format!(
            "Cek fakta: {}",
            item.summary
                .as_deref()
                .or(item.title.as_deref())
                .or(item.url.as_deref())
                .map(|t| t.chars().take(60).collect::<String>())
                .unwrap_or_else(|| format!("#{item_id}"))
        );
        self.metrics.begin_task(item_id, "factcheck", label);
        let _run_guard = FactCheckRunGuard {
            running: &self.fact_checks_running,
            metrics: &self.metrics,
            item_id,
        };
        match crate::factcheck::fact_check_item(&client, &self.limiter, &item, &s).await {
            Ok(out) => {
                let _ = self.db.save_fact_check(item_id, &out.fact, &out.model_used);
                self.db.record_usage(
                    &out.model_used,
                    "factcheck",
                    out.prompt_tokens,
                    out.output_tokens,
                    out.cost_usd,
                );
                self.metrics
                    .record_session_usage(out.prompt_tokens, out.output_tokens, out.cost_usd);
                let verdict = out.fact.verdict.as_str();
                let level = if matches!(verdict, "hoaks" | "menyesatkan") {
                    Level::Warn
                } else {
                    Level::Info
                };
                let mut msg = format!(
                    "Cek fakta: {} — {} ({} sumber, ${:.4})",
                    crate::model::fact_verdict_label(verdict),
                    out.fact.summary.chars().take(160).collect::<String>(),
                    out.fact.sources.len(),
                    out.cost_usd
                );
                if verdict == "hoaks" && s.auto_quarantine_hoax {
                    self.db.set_quarantined(item_id, true);
                    msg.push_str(" • otomatis dikarantina dari MCP & Obsidian");
                }
                self.db.log(level, Some(item_id), "hoaks", &msg);
                self.sync_item_to_obsidian_async(item_id);
            }
            Err(e) => {
                self.db.log(
                    Level::Error,
                    Some(item_id),
                    "hoaks",
                    &format!("Cek fakta gagal: {e}"),
                );
            }
        }
    }

    /// Manually quarantines / releases a bookmark (excluded from MCP, semantic search, and Obsidian).
    pub fn set_quarantine(self: &Arc<Self>, item_id: i64, on: bool) {
        self.db.set_quarantined(item_id, on);
        self.db.log(
            Level::Info,
            Some(item_id),
            "hoaks",
            if on {
                "Bookmark ditandai hoaks & dikarantina (tidak dipakai AI Agent/MCP & Obsidian)."
            } else {
                "Karantina bookmark dibatalkan."
            },
        );
        let s = self.settings();
        let core = Arc::clone(self);
        self.rt.spawn_blocking(move || core.refresh_obsidian_for(item_id, &s));
    }

    fn refresh_obsidian_for(&self, item_id: i64, s: &Settings) {
        if !s.obsidian_auto_sync || s.obsidian_vault_dir.trim().is_empty() {
            return;
        }
        let _obs_guard = self.obsidian_lock.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(e) = obsidian::sync_single_item(&self.db, item_id, s) {
            self.db.log(
                Level::Warn,
                Some(item_id),
                "obsidian",
                &format!("Auto-sync Obsidian gagal: {e}"),
            );
        }
    }

    /// Re-classifies ALL low-confidence (`Perlu Cek`) bookmarks directly using the escalation model.
    /// Model id used for manual "verify again with the stronger model" actions, per provider.
    fn escalation_model_for_actions(&self, s: &Settings) -> String {
        if s.use_antigravity() {
            if s.antigravity_escalation_model.trim().is_empty() {
                s.antigravity_model.clone()
            } else {
                s.antigravity_escalation_model.clone()
            }
        } else {
            s.escalation_model.clone()
        }
    }

    pub fn reclassify_low_confidence_with_escalation(&self) -> (usize, String) {
        let s = self.settings();
        let ids = self.db.low_confidence_item_ids(s.escalation_threshold);
        let model = self.escalation_model_for_actions(&s);
        if ids.is_empty() {
            return (0, model);
        }
        {
            let mut map = self.model_overrides.lock().unwrap();
            for &id in &ids {
                map.insert(id, model.clone());
            }
        }
        let n = self.db.retry_items_batch(&ids);
        self.db.log(
            Level::Info,
            None,
            "classify",
            &format!(
                "Menjadwalkan {n} bookmark Perlu Cek (< {:.0}%) untuk verifikasi langsung dengan {model}.",
                s.escalation_threshold * 100.0
            ),
        );
        if self.ai_ready() {
            self.start_pipeline();
        } else {
            self.wake_all();
        }
        (n, model)
    }

    pub fn retry_all_failed(&self) -> usize {
        let n = self.db.retry_all_failed();
        if n > 0 {
            self.db.log(Level::Info, None, "pipeline", &format!("Mencoba ulang semua {n} item gagal."));
            self.wake_all();
        }
        n
    }

    /// Smart retry: retries ONLY retryable failures (network/rate-limit/AI/other) and skips
    /// permanent source failures (deleted/unavailable, geo-restricted, login-required).
    pub fn retry_transient_failed(&self) -> (usize, usize) {
        let (retried, skipped) = self.db.retry_transient_failed();
        if retried > 0 {
            self.db.log(
                Level::Info,
                None,
                "pipeline",
                &format!("Coba ulang pintar: {retried} item sementara dijadwalkan ({skipped} permanen dilewati)."),
            );
            self.wake_all();
        }
        (retried, skipped)
    }

    pub fn retry_failed_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        let n = self.db.retry_failed_by_kinds(kinds);
        if n > 0 {
            self.db.log(
                Level::Info,
                None,
                "pipeline",
                &format!("Menjadwalkan ulang {n} item dari kelompok gagal terpilih."),
            );
            self.wake_all();
        }
        n
    }

    pub fn archive_failed_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        let n = self.db.archive_failed_by_kinds(kinds);
        if n > 0 {
            self.db.log(
                Level::Info,
                None,
                "pipeline",
                &format!("Mengarsipkan (lewati) {n} item gagal permanen."),
            );
        }
        n
    }

    pub fn archive_item(&self, id: i64, reason: &str) {
        self.db.mark_skipped(id, reason);
    }

    pub fn rollback_archived_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        let n = self.db.rollback_archived_by_kinds(kinds);
        if n > 0 {
            self.db.log(
                Level::Info,
                None,
                "pipeline",
                &format!("Mengembalikan {n} item arsip ke daftar gagal."),
            );
        }
        n
    }

    pub fn rollback_all_archived(&self) -> usize {
        let n = self.db.rollback_all_archived();
        if n > 0 {
            self.db.log(
                Level::Info,
                None,
                "pipeline",
                &format!("Mengembalikan semua {n} item arsip ke daftar gagal."),
            );
        }
        n
    }

    pub fn rollback_archived_item(&self, id: i64) -> bool {
        let ok = self.db.rollback_archived_item(id);
        if ok {
            self.db.log(
                Level::Info,
                Some(id),
                "pipeline",
                "Item arsip dikembalikan ke daftar gagal.",
            );
        }
        ok
    }

    pub fn retry_archived_by_kinds(&self, kinds: &[FailureKind]) -> usize {
        let n = self.db.retry_archived_by_kinds(kinds);
        if n > 0 {
            self.db.log(
                Level::Info,
                None,
                "pipeline",
                &format!("Menjadwalkan ulang {n} item arsip dari kelompok terpilih."),
            );
            self.wake_all();
        }
        n
    }

    pub fn export_json(&self, dest: &Path) -> Result<usize> {
        let (items, _) = self.db.list_items(&ItemFilter {
            limit: 100_000,
            ..Default::default()
        });
        let rows: Vec<serde_json::Value> = items
            .iter()
            .map(|it| {
                serde_json::json!({
                    "id": it.id,
                    "source": it.source,
                    "url": it.url,
                    "title": it.title,
                    "author": it.uploader.as_deref().or(it.author.as_deref()),
                    "text": it.text,
                    "media_kind": it.media_kind,
                    "status": it.status,
                    "category": it.category,
                    "subcategory": it.subcategory,
                    "tags": it.tags,
                    "summary": it.summary,
                    "content_type": it.content_type,
                    "language": it.language,
                    "confidence": it.confidence,
                    "visual_description": it.visual_description,
                    "audio_description": it.audio_description,
                    "transcript_excerpt": it.transcript_excerpt,
                    "key_points": it.key_points,
                    "actionable_steps": it.actionable_steps,
                    "entities": it.entities,
                    "ocr_text": it.ocr_text,
                    "when_useful": it.when_useful,
                    "deep_extracted": it.deep_extracted,
                    "classified_model": it.classified_model,
                    "classified_at": it.classified_at,
                    "sensitive": it.sensitive,
                    "credibility": it.credibility,
                    "credibility_reason": it.credibility_reason,
                    "fact_verdict": it.fact_verdict,
                    "fact_summary": it.fact_summary,
                    "fact_sources": it.fact_sources,
                    "quarantined": it.quarantined,
                    "saved_at": it.saved_at,
                })
            })
            .collect();
        std::fs::write(dest, serde_json::to_string_pretty(&rows)?)?;
        Ok(rows.len())
    }

    pub fn export_csv(&self, dest: &Path) -> Result<usize> {
        let (items, _) = self.db.list_items(&ItemFilter {
            limit: 100_000,
            ..Default::default()
        });
        let mut buf = String::from(
            "id,source,status,media_kind,category,subcategory,content_type,language,confidence,tags,author,title,url,summary\n",
        );
        for it in &items {
            let fields = [
                it.id.to_string(),
                it.source.clone(),
                it.status.clone(),
                it.media_kind.clone(),
                it.category.clone().unwrap_or_default(),
                it.subcategory.clone().unwrap_or_default(),
                it.content_type.clone().unwrap_or_default(),
                it.language.clone().unwrap_or_default(),
                it.confidence.map(|c| format!("{c:.2}")).unwrap_or_default(),
                it.tags.join("; "),
                it.uploader.clone().or_else(|| it.author.clone()).unwrap_or_default(),
                it.title.clone().unwrap_or_default(),
                it.url.clone().unwrap_or_default(),
                it.summary.clone().unwrap_or_default(),
            ];
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    buf.push(',');
                }
                buf.push('"');
                buf.push_str(&f.replace('"', "\"\"").replace(['\r', '\n'], " "));
                buf.push('"');
            }
            buf.push('\n');
        }
        std::fs::write(dest, buf)?;
        Ok(items.len())
    }
}
