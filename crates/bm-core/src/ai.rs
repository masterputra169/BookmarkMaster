//! Provider-agnostic AI layer.
//!
//! The app supports two official, interchangeable backends:
//! - **OpenRouter** (`/api/v1/chat/completions`, embeddings, web plugin) via an API key.
//! - **Antigravity CLI** (official `agy -p` headless OAuth session with native multimodal `read_file`
//!   and web search).
//!
//! [`AiClient`] hides the difference: classifier, fact-checker and clustering only see
//! `chat_json` / `chat_json_web` / `embed_batch`. Shared wire types ([`ApiError`], [`Usage`],
//! [`ContentPart`]) live here so both providers produce identical results.

use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::antigravity::AntigravityClient;
use crate::openrouter::OpenRouter;
use crate::secrets;
use crate::settings::Settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Bad / missing credentials or insufficient credits — pause the pipeline.
    Auth,
    /// 429 after retries.
    RateLimit,
    /// Network / 5xx after retries.
    Transient,
    /// Content blocked or capability mismatch.
    Blocked,
    /// Malformed request / response.
    Invalid,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    /// Human readable provider label (`OpenRouter`, `Antigravity`).
    pub provider: &'static str,
    pub kind: ErrorKind,
    pub status: Option<u16>,
    pub message: String,
    pub retry_after: Option<Duration>,
}

impl ApiError {
    pub fn new(provider: &'static str, kind: ErrorKind, status: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            provider,
            kind,
            status,
            message: message.into(),
            retry_after: None,
        }
    }

    pub fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(s) => write!(f, "{} {s}: {}", self.provider, self.message),
            None => write!(f, "{}: {}", self.provider, self.message),
        }
    }
}

impl std::error::Error for ApiError {}

#[derive(Debug, Clone, Copy, Default)]
pub struct Usage {
    pub prompt_tokens: i64,
    pub output_tokens: i64,
    /// Exact USD cost reported by the provider (`usage.cost` on OpenRouter).
    pub reported_cost_usd: Option<f64>,
}

#[derive(Debug, Clone)]
pub enum ContentPart {
    Text(String),
    ImageDataUrl(String),
    VideoDataUrl(String),
    Audio { data_b64: String, format: String },
    File { filename: String, data_url: String },
    /// Local media file path (used by Antigravity CLI `read_file` without base64 overhead).
    LocalMedia { path: String, mime: String },
}

impl ContentPart {
    /// OpenRouter / OpenAI chat-completions wire shape.
    pub fn to_json(&self) -> Value {
        match self {
            ContentPart::Text(t) => json!({ "type": "text", "text": t }),
            ContentPart::ImageDataUrl(url) => json!({
                "type": "image_url",
                "image_url": { "url": url }
            }),
            ContentPart::VideoDataUrl(url) => json!({
                "type": "video_url",
                "video_url": { "url": url }
            }),
            ContentPart::Audio { data_b64, format } => json!({
                "type": "input_audio",
                "input_audio": { "data": data_b64, "format": format }
            }),
            ContentPart::File { filename, data_url } => json!({
                "type": "file",
                "file": { "filename": filename, "file_data": data_url }
            }),
            ContentPart::LocalMedia { path, mime } => json!({
                "type": "text",
                "text": format!("[Media lokal ({mime}): {path}]")
            }),
        }
    }
}

/// Reads a local file and encodes it as the right multimodal [`ContentPart`].
pub async fn encode_media(path: &Path, mime: &str) -> Result<ContentPart, ApiError> {
    let bytes = tokio::fs::read(path).await.map_err(|e| {
        ApiError::new("Media", ErrorKind::Invalid, None, format!("baca {}: {e}", path.display()))
    })?;
    let b64 = tokio::task::spawn_blocking(move || {
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    })
    .await
    .map_err(|e| ApiError::new("Media", ErrorKind::Transient, None, format!("encode: {e}")))?;

    if mime.starts_with("image/") {
        return Ok(ContentPart::ImageDataUrl(format!("data:{mime};base64,{b64}")));
    }
    if mime.starts_with("video/") {
        return Ok(ContentPart::VideoDataUrl(format!("data:{mime};base64,{b64}")));
    }
    if mime.starts_with("audio/") {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp3")
            .to_ascii_lowercase();
        let format = match ext.as_str() {
            "opus" | "ogg" => "ogg",
            "m4a" | "mp4" => "m4a",
            "wav" => "wav",
            "flac" => "flac",
            "aac" => "aac",
            _ => "mp3",
        };
        return Ok(ContentPart::Audio {
            data_b64: b64,
            format: format.to_string(),
        });
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("document.pdf")
        .to_string();
    Ok(ContentPart::File {
        filename,
        data_url: format!("data:{mime};base64,{b64}"),
    })
}

/// Strips markdown fences and extracts the outermost JSON object/array.
pub fn extract_json_text(s: &str) -> &str {
    let t = s.trim();
    let t = t
        .strip_prefix("```json")
        .or_else(|| t.strip_prefix("```JSON"))
        .or_else(|| t.strip_prefix("```"))
        .unwrap_or(t);
    let t = t.strip_suffix("```").unwrap_or(t).trim();
    if serde_json::from_str::<Value>(t).is_ok() {
        return t;
    }
    let start = t.find(['{', '[']);
    let end = t.rfind(['}', ']']);
    if let (Some(a), Some(b)) = (start, end) {
        if b > a {
            return &t[a..=b];
        }
    }
    t
}

/// True for ids that belong to the Antigravity CLI slug catalog (no `/` prefix).
fn looks_like_antigravity_model(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    !id.is_empty()
        && !id.contains('/')
        && (id.starts_with("gemini-")
            || id.starts_with("claude-")
            || id.starts_with("gpt-oss"))
}

/// The active AI backend for one operation.
#[derive(Clone)]
pub enum AiClient {
    OpenRouter(OpenRouter),
    Antigravity(AntigravityClient),
}

impl AiClient {
    /// Builds the client configured in `settings`, or `None` when not authenticated yet.
    pub fn from_settings(settings: &Settings) -> Option<Self> {
        if settings.use_antigravity() {
            AntigravityClient::new(&settings.antigravity_model)
                .ok()
                .map(AiClient::Antigravity)
        } else {
            secrets::openrouter_key().map(|k| AiClient::OpenRouter(OpenRouter::new(&k)))
        }
    }

    pub fn provider(&self) -> &'static str {
        match self {
            AiClient::OpenRouter(_) => "OpenRouter",
            AiClient::Antigravity(_) => "Antigravity",
        }
    }

    pub fn supports_video(&self) -> bool {
        matches!(self, AiClient::OpenRouter(_) | AiClient::Antigravity(_))
    }

    pub fn supports_audio(&self) -> bool {
        matches!(self, AiClient::OpenRouter(_) | AiClient::Antigravity(_))
    }

    pub fn supports_pdf(&self) -> bool {
        matches!(self, AiClient::OpenRouter(_) | AiClient::Antigravity(_))
    }

    /// Effective model id for a single-model request (cluster naming, fact-check, hoax scan).
    pub fn resolve_model(&self, requested: &str) -> String {
        let req = requested.trim();
        match self {
            AiClient::OpenRouter(_) => req.to_string(),
            AiClient::Antigravity(c) => {
                if looks_like_antigravity_model(req) {
                    req.to_string()
                } else {
                    c.model().to_string()
                }
            }
        }
    }

    /// Model id as written into the usage table / logs.
    pub fn label_model(&self, model: &str) -> String {
        match self {
            AiClient::OpenRouter(_) => model.trim().to_string(),
            AiClient::Antigravity(_) => format!("antigravity/{}", model.trim()),
        }
    }

    /// Primary + escalation model ids for the active provider.
    pub fn resolve_models(&self, settings: &Settings) -> (String, String) {
        match self {
            AiClient::OpenRouter(_) => (
                settings.model.trim().to_string(),
                settings.escalation_model.trim().to_string(),
            ),
            AiClient::Antigravity(c) => {
                let primary = c.model().to_string();
                let esc = settings.antigravity_escalation_model.trim();
                let escalation = if esc.is_empty() {
                    primary.clone()
                } else {
                    esc.to_string()
                };
                (primary, escalation)
            }
        }
    }

    pub async fn media_part(&self, path: &Path, mime: &str) -> Result<ContentPart, ApiError> {
        if matches!(self, AiClient::Antigravity(_)) {
            return Ok(ContentPart::LocalMedia {
                path: path.display().to_string(),
                mime: mime.to_string(),
            });
        }
        encode_media(path, mime).await
    }

    pub async fn chat_json(
        &self,
        model: &str,
        system: &str,
        parts: &[ContentPart],
        schema_name: &str,
        schema: &Value,
    ) -> Result<(Value, String, Usage), ApiError> {
        match self {
            AiClient::OpenRouter(c) => c.chat_json(model, system, parts, schema_name, schema).await,
            AiClient::Antigravity(c) => {
                let (v, raw, usage, _) = c
                    .chat_json(model, system, parts, schema_name, schema, false, 0)
                    .await?;
                Ok((v, raw, usage))
            }
        }
    }

    pub async fn chat_json_web(
        &self,
        model: &str,
        system: &str,
        parts: &[ContentPart],
        schema_name: &str,
        schema: &Value,
        max_results: u32,
    ) -> Result<(Value, String, Usage, Vec<String>), ApiError> {
        match self {
            AiClient::OpenRouter(c) => {
                c.chat_json_web(model, system, parts, schema_name, schema, max_results)
                    .await
            }
            AiClient::Antigravity(c) => {
                c.chat_json(model, system, parts, schema_name, schema, true, max_results)
                    .await
            }
        }
    }

    /// Embeddings always go through OpenRouter when a key exists (Antigravity CLI has no embeddings API);
    /// otherwise a deterministic local embedding keeps clustering/search working offline.
    pub async fn embed_batch(
        &self,
        model: &str,
        texts: &[String],
        dims: u32,
    ) -> Result<(Vec<Vec<f32>>, Usage), ApiError> {
        embed_texts(model, texts, dims).await
    }
}

/// Embeddings for the current feature set.
pub async fn embed_texts(
    model: &str,
    texts: &[String],
    dims: u32,
) -> Result<(Vec<Vec<f32>>, Usage), ApiError> {
    if let Some(key) = secrets::openrouter_key() {
        return OpenRouter::new(&key).embed_batch(model, texts, dims).await;
    }
    let dims = dims.max(8) as usize;
    Ok((
        texts.iter().map(|t| local_embedding(t, dims)).collect(),
        Usage::default(),
    ))
}

/// Stable identifier of the vector space stored in SQLite. Changing it invalidates embeddings.
pub fn embedding_space(model: &str) -> String {
    if secrets::openrouter_key().is_some() {
        format!("openrouter:{}", model.trim())
    } else {
        "local-hash-v1".to_string()
    }
}

/// Deterministic hashed bag-of-words embedding (256-d by default), used when no embedding API is
/// available. Cosine similarity over these vectors approximates token overlap, which is enough to
/// group and search bookmarks offline (quality is below a real embedding model).
pub fn local_embedding(text: &str, dims: usize) -> Vec<f32> {
    let dims = dims.max(8);
    let mut v = vec![0.0f32; dims];
    let lower = text.to_lowercase();
    let mut prev_tok: Option<&str> = None;
    for tok in lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() > 1)
    {
        add_feature(&mut v, tok, 1.0);
        if let Some(prev) = prev_tok {
            add_bigram_feature(&mut v, prev, tok, 0.5);
        }
        prev_tok = Some(tok);
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-9 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
    v
}

fn add_feature(v: &mut [f32], feature: &str, weight: f32) {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in feature.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let idx = (h as usize) % v.len();
    let sign = if h & (1 << 63) != 0 { -1.0 } else { 1.0 };
    v[idx] += sign * weight;
}

fn add_bigram_feature(v: &mut [f32], a: &str, b: &str, weight: f32) {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in a.as_bytes() {
        h ^= *byte as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= 0x1f;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    for byte in b.as_bytes() {
        h ^= *byte as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let idx = (h as usize) % v.len();
    let sign = if h & (1 << 63) != 0 { -1.0 } else { 1.0 };
    v[idx] += sign * weight;
}

/// The message shown when the selected provider is not authenticated yet.
pub fn not_ready_message(settings: &Settings) -> &'static str {
    if settings.use_antigravity() {
        "Antigravity CLI (agy) belum terpasang atau belum login. Buka Pengaturan → AI & Model → Antigravity (OAuth)."
    } else {
        "OpenRouter API Key belum diatur. Buka Pengaturan → AI & Model untuk memasukkan API Key agar AI dapat mulai mengklasifikasi."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_fenced_or_chatty_replies() {
        let f = "\u{60}\u{60}\u{60}";
        assert_eq!(
            extract_json_text(&format!("{f}json\n{{\"a\":1}}\n{f}")),
            "{\"a\":1}"
        );
        assert_eq!(
            extract_json_text("Berikut hasilnya: {\"a\":1} semoga membantu"),
            "{\"a\":1}"
        );
        assert_eq!(extract_json_text("{\"a\":1}"), "{\"a\":1}");
    }

    #[test]
    fn local_embeddings_are_deterministic_and_normalized() {
        let a = local_embedding("resep nasi goreng spesial", 256);
        let b = local_embedding("resep nasi goreng spesial", 256);
        assert_eq!(a, b);
        let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4);
        assert_eq!(a.len(), 256);
    }

    #[test]
    fn local_embeddings_prefer_related_text() {
        let q = local_embedding("nasional berita politik", 256);
        let near = local_embedding("berita politik nasional hari ini", 256);
        let far = local_embedding("resep kue coklat lembut", 256);
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert!(dot(&q, &near) > dot(&q, &far));
    }
}
