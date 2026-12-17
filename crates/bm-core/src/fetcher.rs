//! Media fetcher backed by the vendored MediaVault pure-Rust engine (`mv-engine`).
//!
//! For TikTok, Instagram, X, YouTube, Facebook, Threads, and Pinterest links, uses `mv-engine`
//! to extract metadata and download video/photo/audio directly in pure Rust (zero `yt-dlp`/`ffmpeg`).
//! For regular web links or text-only posts, falls back to lightweight HTML OpenGraph/title extraction
//! so Gemini can still classify the bookmark cleanly.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use once_cell::sync::Lazy;
use regex::Regex;

use crate::model::{Item, MediaKind};
use crate::settings::Settings;

static TITLE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
static OG_TITLE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?is)<meta[^>]+property=["']og:title["'][^>]+content=["']([^"']+)["']"#).unwrap()
});
static OG_DESC_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?is)<meta[^>]+(?:property=["']og:description["']|name=["']description["'])[^>]+content=["']([^"']+)["']"#,
    )
    .unwrap()
});

#[derive(Debug, Clone, Default)]
pub struct FetchOutcome {
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub content_platform: Option<String>,
    pub duration_secs: Option<f64>,
    pub media_kind: Option<MediaKind>,
    pub files: Vec<String>,
    pub note: Option<String>,
}

pub struct Fetcher {
    mv_db: Arc<mv_engine::Database>,
    mv_engine: Arc<mv_engine::AppEngine>,
    http: reqwest::Client,
}

impl Fetcher {
    pub fn new(mv_db_path: &Path, default_media_dir: PathBuf, rt: tokio::runtime::Handle) -> anyhow::Result<Self> {
        let _ = std::fs::create_dir_all(&default_media_dir);
        let mv_db = Arc::new(
            mv_engine::Database::open(mv_db_path, default_media_dir)
                .map_err(|e| anyhow::anyhow!("mv-engine db: {e}"))?,
        );
        let previews = Arc::new(mv_engine::PreviewCache::new());
        let mv_engine = Arc::new(mv_engine::AppEngine::new(Arc::clone(&mv_db), previews, rt));
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(20))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()?;
        Ok(Self {
            mv_db,
            mv_engine,
            http,
        })
    }

    pub async fn fetch_item(&self, item: &Item, settings: &Settings) -> Result<FetchOutcome, String> {
        // Already has local media (e.g. WhatsApp attachment)
        if !item.local_media.is_empty() {
            return Ok(FetchOutcome {
                files: item.local_media.clone(),
                ..Default::default()
            });
        }

        let Some(url) = item.url.as_deref().filter(|u| !u.trim().is_empty()) else {
            return Ok(FetchOutcome {
                media_kind: Some(MediaKind::Text),
                ..Default::default()
            });
        };

        // Check if MediaVault supports this platform
        let validated = mv_engine::url_policy::validate_url(url);
        let Ok((clean_url, platform)) = validated else {
            return Ok(self.fetch_generic_webpage(url).await);
        };

        // Step 1: Analyze URL with MediaVault pure-Rust extractors
        let meta = match self.mv_engine.analyze(&clean_url).await {
            Ok(m) => m,
            Err(err) => {
                // If we already have caption/text (e.g., X bookmark text or WhatsApp note), degrade gracefully
                // so Gemini can still classify from text instead of failing completely.
                if item.text.as_deref().is_some_and(|t| t.trim().len() >= 15) {
                    return Ok(FetchOutcome {
                        content_platform: Some(platform),
                        media_kind: Some(MediaKind::Text),
                        note: Some(format!("Unduh media dilewati ({}): memakai teks", err.code)),
                        ..Default::default()
                    });
                }
                // Try webpage metadata fallback before declaring failure
                let web = self.fetch_generic_webpage(&clean_url).await;
                if web.title.is_some() {
                    return Ok(FetchOutcome {
                        content_platform: Some(platform),
                        note: Some(format!("MediaVault {} — memakai metadata halaman", err.code)),
                        ..web
                    });
                }
                return Err(format!("MediaVault [{platform}]: {err}"));
            }
        };

        let mut out = FetchOutcome {
            title: meta.title.clone(),
            uploader: meta.uploader.clone(),
            content_platform: Some(meta.platform.clone()),
            duration_secs: meta.duration_seconds,
            media_kind: None,
            files: Vec::new(),
            note: None,
        };

        let media_dir = PathBuf::from(&settings.media_dir).join(&meta.platform);
        let _ = std::fs::create_dir_all(&media_dir);
        let out_dir_str = media_dir.display().to_string();

        // Step 2: Decide whether to download video or image(s)
        let has_video = meta.supports_mp4 && !meta.available_qualities.is_empty();
        let has_images = !meta.images.is_empty();

        if has_video {
            out.media_kind = Some(MediaKind::Video);
            let req = mv_engine::CreateDownloadRequest {
                url: clean_url.clone(),
                kind: "video".into(),
                quality: settings.video_quality.clone(),
                container: "mp4".into(),
                allow_quality_fallback: true,
                image_index: None,
                output_dir: Some(out_dir_str.clone()),
            };
            match self.run_mv_job(req).await {
                Ok(path) => out.files.push(path),
                Err(e) => {
                    // Fallback to text/title if video CDN blocked/expired
                    if out.title.is_some() || item.text.is_some() {
                        out.note = Some(format!("Gagal unduh video ({e}), klasifikasi dari metadata"));
                    } else {
                        return Err(e);
                    }
                }
            }
            return Ok(out);
        }

        if has_images {
            out.media_kind = Some(MediaKind::Image);
            let count = meta.images.len().min(settings.max_images_per_item.max(1));
            if count == 1 {
                let req = mv_engine::CreateDownloadRequest {
                    url: clean_url.clone(),
                    kind: "image".into(),
                    quality: "best".into(),
                    container: "jpg".into(),
                    allow_quality_fallback: true,
                    image_index: Some(0),
                    output_dir: Some(out_dir_str),
                };
                match self.run_mv_job(req).await {
                    Ok(path) => out.files.push(path),
                    Err(e) => {
                        if out.title.is_some() || item.text.is_some() {
                            out.note = Some(format!("Gagal unduh gambar ({e}), klasifikasi dari metadata"));
                        } else {
                            return Err(e);
                        }
                    }
                }
            } else {
                // Download album as ZIP via MediaVault and extract up to `count` images for Gemini
                let req = mv_engine::CreateDownloadRequest {
                    url: clean_url.clone(),
                    kind: "image".into(),
                    quality: "best".into(),
                    container: "zip".into(),
                    allow_quality_fallback: true,
                    image_index: None,
                    output_dir: Some(out_dir_str),
                };
                match self.run_mv_job(req).await {
                    Ok(zip_path) => {
                        let extracted = unpack_album_zip(Path::new(&zip_path), &media_dir, item.id, count);
                        if !extracted.is_empty() {
                            out.files = extracted;
                            let _ = std::fs::remove_file(&zip_path);
                        } else {
                            out.note = Some("Album kosong, klasifikasi dari metadata".into());
                        }
                    }
                    Err(e) => {
                        if out.title.is_some() || item.text.is_some() {
                            out.note = Some(format!("Gagal unduh album ({e}), klasifikasi dari metadata"));
                        } else {
                            return Err(e);
                        }
                    }
                }
            }
            return Ok(out);
        }

        // No downloadable media (e.g., text-only tweet or caption-only post)
        out.media_kind = Some(MediaKind::Text);
        out.note = Some("Postingan tanpa media video/gambar".into());
        Ok(out)
    }

    async fn run_mv_job(&self, req: mv_engine::CreateDownloadRequest) -> Result<String, String> {
        // Wait if mv-engine's internal 20-job queue is momentarily busy
        let job = {
            let mut tries = 0;
            loop {
                match self.mv_engine.enqueue(req.clone(), None) {
                    Ok(j) => break j,
                    Err(e) if e.code == "QUEUE_FULL" && tries < 20 => {
                        tries += 1;
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    Err(e) => return Err(format!("mv-engine enqueue: {e}")),
                }
            }
        };

        // Poll mv_db until completion (60ms for first 5s, 180ms thereafter, timeout 5 minutes)
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_secs(300);
        loop {
            let poll_ms = if start.elapsed() < Duration::from_secs(5) { 60 } else { 180 };
            tokio::time::sleep(Duration::from_millis(poll_ms)).await;
            let cur = self
                .mv_db
                .get_job(&job.id)
                .map_err(|e| format!("mv-engine status: {e}"))?;
            match cur.status.as_str() {
                "completed" => {
                    let path = cur
                        .output_path
                        .ok_or_else(|| "mv-engine tidak mengembalikan path file".to_string())?;
                    return Ok(path);
                }
                "failed" | "cancelled" | "interrupted" => {
                    let msg = cur
                        .error_message
                        .unwrap_or_else(|| cur.error_code.unwrap_or_else(|| "unduhan gagal".into()));
                    return Err(msg);
                }
                _ => {
                    if tokio::time::Instant::now() >= deadline {
                        let _ = self.mv_engine.cancel(&job.id);
                        return Err("Unduhan timeout (5 menit)".into());
                    }
                }
            }
        }
    }

    async fn fetch_generic_webpage(&self, url: &str) -> FetchOutcome {
        let mut out = FetchOutcome {
            content_platform: Some("web".into()),
            media_kind: Some(MediaKind::Link),
            ..Default::default()
        };
        let Ok(resp) = self.http.get(url).send().await else {
            return out;
        };
        if !resp.status().is_success() {
            return out;
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ct.contains("text/html") && !ct.contains("application/xhtml") {
            return out;
        }
        let Ok(bytes) = resp.bytes().await else {
            return out;
        };
        let slice = &bytes[..bytes.len().min(256 * 1024)];
        let html = String::from_utf8_lossy(slice);
        let og_title = OG_TITLE_RE
            .captures(&html)
            .and_then(|c| c.get(1))
            .map(|m| decode_html_entities(m.as_str()));
        let title_tag = TITLE_RE
            .captures(&html)
            .and_then(|c| c.get(1))
            .map(|m| decode_html_entities(m.as_str()));
        let og_desc = OG_DESC_RE
            .captures(&html)
            .and_then(|c| c.get(1))
            .map(|m| decode_html_entities(m.as_str()));

        let title = og_title.or(title_tag).filter(|s| !s.is_empty());
        out.title = match (title, og_desc.filter(|s| !s.is_empty())) {
            (Some(t), Some(d)) => Some(format!("{t} — {d}")),
            (Some(t), None) => Some(t),
            (None, Some(d)) => Some(d),
            (None, None) => None,
        };
        out
    }
}

fn unpack_album_zip(zip_path: &Path, media_dir: &Path, item_id: i64, limit: usize) -> Vec<String> {
    use std::io::Read as _;
    const MAX_IMG_BYTES: u64 = 50 * 1024 * 1024;
    const MAX_ALBUM_TOTAL_BYTES: u64 = 250 * 1024 * 1024;

    let Ok(f) = File::open(zip_path) else {
        return Vec::new();
    };
    let Ok(mut arc) = zip::ZipArchive::new(f) else {
        return Vec::new();
    };
    let dest_dir = media_dir.join(format!("album_{item_id}"));
    let _ = std::fs::create_dir_all(&dest_dir);
    let mut out = Vec::new();
    let mut total_bytes: u64 = 0;
    for i in 0..arc.len() {
        if out.len() >= limit || total_bytes >= MAX_ALBUM_TOTAL_BYTES {
            break;
        }
        let Ok(e) = arc.by_index(i) else { continue };
        if e.is_dir() || e.size() > MAX_IMG_BYTES {
            continue;
        }
        let Ok(ename) = e.name() else { continue };
        let Some(fname) = Path::new(ename.as_ref())
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !matches!(MediaKind::from_path(&fname), Some(MediaKind::Image)) {
            continue;
        }
        let dst = dest_dir.join(format!("{:02}_{fname}", out.len() + 1));
        if let Ok(mut w) = File::create(&dst) {
            let cap = (MAX_ALBUM_TOTAL_BYTES - total_bytes).min(MAX_IMG_BYTES);
            let mut limited = e.take(cap + 1);
            match std::io::copy(&mut limited, &mut w) {
                Ok(n) if n <= cap => {
                    total_bytes += n;
                    out.push(dst.display().to_string());
                }
                _ => {
                    drop(w);
                    let _ = std::fs::remove_file(&dst);
                }
            }
        }
    }
    out
}

fn decode_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
