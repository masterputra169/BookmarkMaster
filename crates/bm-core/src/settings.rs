use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Filesystem layout of the app.
#[derive(Debug, Clone)]
pub struct Paths {
    pub data_dir: PathBuf,
    pub db: PathBuf,
    pub mv_db: PathBuf,
    pub default_media_dir: PathBuf,
    pub default_inbox_dir: PathBuf,
}

impl Paths {
    pub fn default_windows() -> Self {
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("BookmarkMaster");
        let docs = dirs::document_dir().unwrap_or_else(|| data_dir.clone());
        Self::under(data_dir, docs.join("BookmarkMaster").join("Inbox"))
    }

    pub fn under(data_dir: PathBuf, inbox: PathBuf) -> Self {
        Self {
            db: data_dir.join("bookmarks.db"),
            mv_db: data_dir.join("mediavault-jobs.db"),
            default_media_dir: data_dir.join("media"),
            default_inbox_dir: inbox,
            data_dir,
        }
    }
}

/// User-editable settings (persisted as JSON in the `settings` table).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// OpenRouter multimodal model ID (e.g. `xiaomi/mimo-v2.6-pro`).
    pub model: String,
    /// OpenRouter embedding model ID used for auto-clustering (e.g. `openai/text-embedding-3-small`).
    pub embedding_model: String,
    /// Automatically re-run with `escalation_model` when confidence is below `escalation_threshold`
    /// or when a modality (e.g. PDF) is unsupported by the primary model.
    pub auto_escalate: bool,
    /// Stronger fallback model used for auto-escalation (default: `google/gemini-3.8-flash`).
    pub escalation_model: String,
    /// Confidence threshold (0.30–0.95) below which auto-escalation triggers.
    pub escalation_threshold: f64,
    /// Language for category names, tags and summaries.
    pub output_language: String,
    /// When true, extracts Deep Second Brain knowledge (key_points, actionable_steps, entities, ocr_text, when_useful).
    pub deep_brain_mode: bool,
    pub fetch_workers: usize,
    pub classify_workers: usize,
    /// Client-side throttle for OpenRouter requests.
    pub requests_per_minute: u32,
    /// MediaVault video quality: best / 1080 / 720 / 480 / 360.
    pub video_quality: String,
    pub max_images_per_item: usize,
    /// Larger files are classified from text/metadata only (OpenRouter inline base64 limit).
    pub max_upload_mb: u64,
    /// Keep downloaded media after classification.
    pub keep_media: bool,
    pub media_dir: String,
    pub inbox_dir: String,
    pub watch_inbox: bool,
    /// Start the pipeline automatically after each import.
    pub auto_start: bool,
    pub include_tiktok_likes: bool,
    /// WhatsApp notes shorter than this (no link/media) are skipped.
    pub whatsapp_min_text_len: usize,
    /// Fallback USD per 1M input tokens (used only when OpenRouter does not return `usage.cost`).
    pub price_input_per_m: f64,
    /// Fallback USD per 1M output tokens.
    pub price_output_per_m: f64,
    pub x_client_id: String,
    pub x_redirect_port: u16,
    pub dark_mode: bool,
    /// Path to user's Obsidian Vault folder (empty = disabled).
    pub obsidian_vault_dir: String,
    /// Subfolder inside the Obsidian Vault (default: `BookmarkMaster`).
    pub obsidian_subfolder: String,
    /// Automatically sync each bookmark to Obsidian when classification completes.
    pub obsidian_auto_sync: bool,
    /// Create lightweight `Entities/*.md` hub pages so Obsidian Graph View links related bookmarks.
    pub obsidian_create_entity_notes: bool,
    /// Copy downloaded media into `<Vault>/<Subfolder>/_Media/` for native `![[...]]` embeds.
    pub obsidian_copy_media: bool,
    /// Web-search-enabled model used for hoax fact-checking (OpenRouter `plugins: web`).
    pub fact_check_model: String,
    /// Automatically fact-check bookmarks flagged `curiga_hoaks` right after classification.
    pub auto_fact_check: bool,
    /// Automatically quarantine bookmarks whose fact-check verdict is `hoaks`.
    pub auto_quarantine_hoax: bool,
    /// Number of web results fed to the fact-checker (1–10, ~$0.004 per result on OpenRouter).
    pub fact_check_max_results: u32,
    /// Active AI provider: `openrouter` (API key) or `antigravity` (official `agy` CLI OAuth).
    pub ai_provider: String,
    /// Antigravity CLI model slug used when `ai_provider = antigravity` (e.g. `gemini-3.8-flash-medium`).
    pub antigravity_model: String,
    /// Optional stronger Antigravity model slug used for auto-escalation (e.g. `gemini-4-hydrogen-medium`).
    pub antigravity_escalation_model: String,
    /// Identifier of the embedding vector space stored in SQLite (invalidated on provider change).
    pub embedding_space: String,
    /// Desktop UI display language: `"id"` (Bahasa Indonesia) or `"en"` (English).
    pub ui_language: String,
    /// Automatically move permanently unavailable/deleted links (`UNAVAILABLE_MEDIA`) to `skipped`
    /// instead of cluttering the active `failed` queue.
    pub auto_skip_unavailable: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let paths = Paths::default_windows();
        Self {
            model: "xiaomi/mimo-v2.6-pro".into(),
            embedding_model: "openai/text-embedding-3-small".into(),
            auto_escalate: true,
            escalation_model: "google/gemini-3.8-flash".into(),
            escalation_threshold: 0.72,
            output_language: "Bahasa Indonesia".into(),
            deep_brain_mode: true,
            fetch_workers: 2,
            classify_workers: 2,
            requests_per_minute: 15,
            video_quality: "480".into(),
            max_images_per_item: 4,
            max_upload_mb: 25,
            keep_media: true,
            media_dir: paths.default_media_dir.display().to_string(),
            inbox_dir: paths.default_inbox_dir.display().to_string(),
            watch_inbox: true,
            auto_start: true,
            include_tiktok_likes: false,
            whatsapp_min_text_len: 12,
            price_input_per_m: 0.43,
            price_output_per_m: 0.87,
            x_client_id: String::new(),
            x_redirect_port: 8765,
            dark_mode: true,
            obsidian_vault_dir: String::new(),
            obsidian_subfolder: "BookmarkMaster".into(),
            obsidian_auto_sync: true,
            obsidian_create_entity_notes: true,
            obsidian_copy_media: false,
            fact_check_model: "google/gemini-3.8-flash".into(),
            auto_fact_check: true,
            auto_quarantine_hoax: true,
            fact_check_max_results: 5,
            ai_provider: "openrouter".into(),
            antigravity_model: crate::antigravity::DEFAULT_MODEL.into(),
            antigravity_escalation_model: crate::antigravity::DEFAULT_ESCALATION_MODEL.into(),
            embedding_space: String::new(),
            ui_language: "id".into(),
            auto_skip_unavailable: true,
        }
    }
}

impl Settings {
    pub fn sanitized(mut self) -> Self {
        self.fetch_workers = self.fetch_workers.clamp(1, 8);
        self.classify_workers = self.classify_workers.clamp(1, 12);
        self.requests_per_minute = self.requests_per_minute.clamp(1, 2000);
        if !matches!(self.video_quality.as_str(), "best" | "1080" | "720" | "480" | "360") {
            self.video_quality = "480".into();
        }
        self.max_images_per_item = self.max_images_per_item.clamp(1, 10);
        self.max_upload_mb = self.max_upload_mb.clamp(5, 100);
        // Auto-migrate legacy direct Gemini model names (without `provider/`) to OpenRouter format
        if self.model.trim().is_empty() || !self.model.contains('/') {
            self.model = "xiaomi/mimo-v2.6-pro".into();
        }
        if self.escalation_model.trim().is_empty() || !self.escalation_model.contains('/') {
            self.escalation_model = "google/gemini-3.8-flash".into();
        }
        self.escalation_threshold = self.escalation_threshold.clamp(0.30, 0.95);
        self.fact_check_model = self.fact_check_model.trim().to_string();
        if !self.use_antigravity()
            && (self.fact_check_model.is_empty() || !self.fact_check_model.contains('/'))
        {
            self.fact_check_model = "google/gemini-3.8-flash".into();
        }
        self.fact_check_max_results = self.fact_check_max_results.clamp(1, 10);
        if self.embedding_model.trim().is_empty() || !self.embedding_model.contains('/') {
            self.embedding_model = "openai/text-embedding-3-small".into();
        }
        if self.output_language.trim().is_empty() {
            self.output_language = "Bahasa Indonesia".into();
        }
        if !matches!(self.ai_provider.as_str(), "openrouter" | "antigravity") {
            self.ai_provider = "openrouter".into();
        }
        if self.antigravity_model.trim().is_empty() {
            self.antigravity_model = crate::antigravity::DEFAULT_MODEL.into();
        }
        self.antigravity_escalation_model = self.antigravity_escalation_model.trim().to_string();
        if !matches!(self.ui_language.as_str(), "id" | "en") {
            self.ui_language = "id".into();
        }
        self
    }

    /// True when the Antigravity CLI OAuth provider is selected.
    pub fn use_antigravity(&self) -> bool {
        self.ai_provider.eq_ignore_ascii_case("antigravity")
    }
}
