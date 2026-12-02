use std::path::Path;

use serde::{Deserialize, Serialize};

/// Where a bookmark was saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    TikTok,
    Instagram,
    X,
    WhatsApp,
    Other,
}

impl Source {
    pub const ALL: [Source; 5] = [
        Source::TikTok,
        Source::Instagram,
        Source::X,
        Source::WhatsApp,
        Source::Other,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Source::TikTok => "tiktok",
            Source::Instagram => "instagram",
            Source::X => "x",
            Source::WhatsApp => "whatsapp",
            Source::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "tiktok" => Source::TikTok,
            "instagram" => Source::Instagram,
            "x" => Source::X,
            "whatsapp" => Source::WhatsApp,
            _ => Source::Other,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Source::TikTok => "TikTok",
            Source::Instagram => "Instagram",
            Source::X => "X",
            Source::WhatsApp => "WhatsApp",
            Source::Other => "Lainnya",
        }
    }
}

/// What kind of content a bookmark carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Video,
    Image,
    Audio,
    Document,
    Text,
    Link,
}

impl MediaKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaKind::Video => "video",
            MediaKind::Image => "image",
            MediaKind::Audio => "audio",
            MediaKind::Document => "document",
            MediaKind::Text => "text",
            MediaKind::Link => "link",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "video" => MediaKind::Video,
            "image" => MediaKind::Image,
            "audio" => MediaKind::Audio,
            "document" => MediaKind::Document,
            "text" => MediaKind::Text,
            _ => MediaKind::Link,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            MediaKind::Video => "Video",
            MediaKind::Image => "Gambar",
            MediaKind::Audio => "Audio",
            MediaKind::Document => "Dokumen",
            MediaKind::Text => "Teks",
            MediaKind::Link => "Tautan",
        }
    }

    pub fn from_path(path: &str) -> Option<MediaKind> {
        let ext = Path::new(path)
            .extension()?
            .to_str()?
            .to_ascii_lowercase();
        Some(match ext.as_str() {
            "mp4" | "3gp" | "mov" | "webm" | "mkv" | "avi" | "mpeg" | "mpg" => MediaKind::Video,
            "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic" | "heif" => MediaKind::Image,
            "opus" | "ogg" | "m4a" | "mp3" | "aac" | "wav" | "flac" | "aiff" => MediaKind::Audio,
            "pdf" | "txt" => MediaKind::Document,
            _ => return None,
        })
    }
}

/// MIME type understood by the Gemini API for a local file.
pub fn mime_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" => "video/mp4",
        "3gp" => "video/3gpp",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mpeg" | "mpg" => "video/mpeg",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "opus" | "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mp3",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "aiff" => "audio/aiff",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Processing state of a bookmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Status {
    /// Imported, media still has to be downloaded.
    Pending,
    Fetching,
    /// Media available (or not needed); waiting for the AI.
    Ready,
    Classifying,
    Done,
    Failed,
    Skipped,
}

impl Status {
    pub const ALL: [Status; 7] = [
        Status::Pending,
        Status::Fetching,
        Status::Ready,
        Status::Classifying,
        Status::Done,
        Status::Failed,
        Status::Skipped,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Fetching => "fetching",
            Status::Ready => "ready",
            Status::Classifying => "classifying",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Skipped => "skipped",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "pending" => Status::Pending,
            "fetching" => Status::Fetching,
            "ready" => Status::Ready,
            "classifying" => Status::Classifying,
            "done" => Status::Done,
            "failed" => Status::Failed,
            _ => Status::Skipped,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Status::Pending => "Menunggu unduh",
            Status::Fetching => "Mengunduh",
            Status::Ready => "Menunggu AI",
            Status::Classifying => "Diklasifikasi",
            Status::Done => "Selesai",
            Status::Failed => "Gagal",
            Status::Skipped => "Dilewati",
        }
    }
}

/// A bookmark produced by an importer, before it is stored.
#[derive(Debug, Clone, PartialEq)]
pub struct NewItem {
    pub source: Source,
    /// Deduplication key (canonical media id when known, e.g. `tiktok:7234…`).
    pub source_key: String,
    pub url: Option<String>,
    pub text: Option<String>,
    pub author: Option<String>,
    /// Unix seconds.
    pub saved_at: Option<i64>,
    pub media_kind: MediaKind,
    /// Media already on disk (WhatsApp attachments).
    pub local_media: Vec<String>,
    /// Instagram collection / WhatsApp chat name.
    pub collection: Option<String>,
}

impl NewItem {
    /// Whether the media still has to be downloaded before classification.
    pub fn needs_fetch(&self) -> bool {
        self.local_media.is_empty()
            && self.url.is_some()
            && !matches!(self.media_kind, MediaKind::Text)
    }
}

/// A stored bookmark joined with its classification.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: i64,
    pub source: String,
    pub source_key: String,
    pub url: Option<String>,
    pub text: Option<String>,
    pub author: Option<String>,
    pub saved_at: Option<i64>,
    pub imported_at: i64,
    pub media_kind: String,
    pub local_media: Vec<String>,
    pub media_fetched: bool,
    pub collection: Option<String>,
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub content_platform: Option<String>,
    pub duration_secs: Option<f64>,
    pub updated_at: i64,
    // classification
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub tags: Vec<String>,
    pub summary: Option<String>,
    pub content_type: Option<String>,
    pub language: Option<String>,
    pub confidence: Option<f64>,
    pub visual_description: Option<String>,
    pub audio_description: Option<String>,
    pub transcript_excerpt: Option<String>,
    pub key_points: Vec<String>,
    pub actionable_steps: Vec<String>,
    pub entities: Vec<String>,
    pub ocr_text: Option<String>,
    pub when_useful: Option<String>,
    pub deep_extracted: bool,
    pub classified_model: Option<String>,
    pub classified_at: Option<i64>,
    pub sensitive: bool,
    /// AI red-flag credibility label from classification: `bukan_klaim`, `wajar`, `belum_terverifikasi`, `curiga_hoaks`.
    pub credibility: Option<String>,
    pub credibility_reason: Option<String>,
    /// Web fact-check verdict: `valid`, `menyesatkan`, `hoaks`, `tidak_dapat_diverifikasi`.
    pub fact_verdict: Option<String>,
    pub fact_summary: Option<String>,
    pub fact_sources: Vec<String>,
    pub fact_checked_at: Option<i64>,
    pub fact_model: Option<String>,
    /// User/automatic quarantine: excluded from MCP, semantic search, and Obsidian sync.
    pub quarantined: bool,
}

impl Item {
    pub fn is_suspicious(&self) -> bool {
        matches!(self.fact_verdict.as_deref(), Some("hoaks" | "menyesatkan"))
            || (self.fact_verdict.is_none()
                && self.credibility.as_deref() == Some("curiga_hoaks"))
    }
}

/// Credibility labels the classifier may emit.
pub const CREDIBILITY_VALUES: [&str; 4] = ["bukan_klaim", "wajar", "belum_terverifikasi", "curiga_hoaks"];

pub fn credibility_label(v: &str) -> &'static str {
    match v {
        "wajar" => "Klaim Wajar",
        "belum_terverifikasi" => "Belum Terverifikasi",
        "curiga_hoaks" => "Curiga Hoaks",
        _ => "Bukan Klaim Faktual",
    }
}

pub fn fact_verdict_label(v: &str) -> &'static str {
    match v {
        "valid" => "Fakta Valid",
        "menyesatkan" => "Menyesatkan",
        "hoaks" => "Hoaks",
        _ => "Tak Dapat Diverifikasi",
    }
}

/// Result of a web-grounded fact check.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FactCheck {
    pub verdict: String,
    pub summary: String,
    pub sources: Vec<String>,
}

/// Structured answer requested from OpenRouter for one bookmark.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Classification {
    pub category: String,
    pub is_new_category: bool,
    pub category_description: String,
    pub subcategory: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub content_type: String,
    pub language: String,
    pub visual_description: String,
    pub audio_description: String,
    pub transcript_excerpt: String,
    pub key_points: Vec<String>,
    pub actionable_steps: Vec<String>,
    pub entities: Vec<String>,
    pub ocr_text: String,
    pub when_useful: String,
    pub confidence: f64,
    pub sensitive: bool,
    pub credibility: String,
    pub credibility_reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// Structured failure taxonomy so permanently dead / geo-blocked / login-gated items
/// can be grouped cleanly and skipped during normal retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FailureKind {
    /// Post deleted, removed, or invalid URL — permanent, skip on retry.
    Unavailable,
    /// Region or IP blocked by the source platform (`GEO_RESTRICTED`) — skip normal retry; retry only after changing region/VPN.
    GeoRestricted,
    /// Private account, age-restricted, or sign-in required (`LOGIN_REQUIRED`) — skip normal retry.
    LoginRequired,
    /// Temporary network, DNS, TLS, or timeout error — retryable.
    Network,
    /// Temporary rate-limit, quota, or WAF challenge — retryable after cooldown.
    RateLimit,
    /// AI provider / JSON / CLI / auth error — retryable (downloaded media is preserved).
    AiError,
    /// Other uncategorized error — retryable.
    Other,
}

impl FailureKind {
    pub const ALL: [FailureKind; 7] = [
        FailureKind::GeoRestricted,
        FailureKind::Unavailable,
        FailureKind::LoginRequired,
        FailureKind::Network,
        FailureKind::RateLimit,
        FailureKind::AiError,
        FailureKind::Other,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            FailureKind::Unavailable => "unavailable",
            FailureKind::GeoRestricted => "geo_restricted",
            FailureKind::LoginRequired => "login_required",
            FailureKind::Network => "network",
            FailureKind::RateLimit => "rate_limit",
            FailureKind::AiError => "ai_error",
            FailureKind::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unavailable" => Some(FailureKind::Unavailable),
            "geo_restricted" => Some(FailureKind::GeoRestricted),
            "login_required" => Some(FailureKind::LoginRequired),
            "network" => Some(FailureKind::Network),
            "rate_limit" => Some(FailureKind::RateLimit),
            "ai_error" => Some(FailureKind::AiError),
            "other" => Some(FailureKind::Other),
            _ => None,
        }
    }

    /// Classifies an item's `last_error` text into a deterministic bucket.
    pub fn classify(error: &str) -> Self {
        let up = error.to_ascii_uppercase();
        if up.contains("GEO_RESTRICTED") || up.contains("REGION-RESTRICTED") {
            return FailureKind::GeoRestricted;
        }
        if up.contains("UNAVAILABLE_MEDIA")
            || up.contains("INVALID_URL")
            || up.contains("UNSUPPORTED_PLATFORM")
            || up.contains("NOT A PUBLIC SINGLE POST")
            || up.contains("MEDIA IS UNAVAILABLE")
            || up.contains("404")
        {
            return FailureKind::Unavailable;
        }
        if up.contains("LOGIN_REQUIRED")
            || up.contains("REQUIRES SIGN-IN")
            || up.contains("PRIVATE")
        {
            return FailureKind::LoginRequired;
        }
        if up.contains("WAF_BLOCKED")
            || up.contains("429")
            || up.contains("RATE LIMIT")
            || up.contains("QUOTA")
        {
            return FailureKind::RateLimit;
        }
        if up.contains("NETWORK_ERROR")
            || up.contains("TIMEOUT")
            || up.contains("TIMED OUT")
            || up.contains("CONNECTION")
            || up.contains("UNTRUSTED")
        {
            return FailureKind::Network;
        }
        if up.contains("ANTIGRAVITY")
            || up.contains("OPENROUTER")
            || up.contains("CHATGPT")
            || up.contains("JSON")
            || up.contains("AGY")
        {
            return FailureKind::AiError;
        }
        FailureKind::Other
    }

    /// True for source-side blocks/deletions that should be skipped by standard "Retry Transient".
    pub fn is_permanent(&self) -> bool {
        matches!(
            self,
            FailureKind::Unavailable | FailureKind::GeoRestricted | FailureKind::LoginRequired
        )
    }

    pub fn is_retryable(&self) -> bool {
        !self.is_permanent()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_mediavault_and_ai_errors_deterministically() {
        assert_eq!(
            FailureKind::classify("MediaVault [tiktok]: This media is region-restricted, or this IP address is blocked by the source. (GEO_RESTRICTED)"),
            FailureKind::GeoRestricted
        );
        assert_eq!(
            FailureKind::classify("MediaVault [tiktok]: Media is unavailable or not a public single post. (UNAVAILABLE_MEDIA)"),
            FailureKind::Unavailable
        );
        assert_eq!(
            FailureKind::classify("MediaVault [tiktok]: The source requires sign-in, access verification, or is rate-limiting this network. (LOGIN_REQUIRED)"),
            FailureKind::LoginRequired
        );
        assert_eq!(
            FailureKind::classify("MediaVault [tiktok]: Connection to the source failed. (NETWORK_ERROR)"),
            FailureKind::Network
        );
        assert_eq!(
            FailureKind::classify("Antigravity: JSON tidak valid dari Antigravity: EOF"),
            FailureKind::AiError
        );
        assert!(FailureKind::GeoRestricted.is_permanent());
        assert!(FailureKind::Unavailable.is_permanent());
        assert!(FailureKind::LoginRequired.is_permanent());
        assert!(FailureKind::Network.is_retryable());
        assert!(FailureKind::AiError.is_retryable());
    }
}
