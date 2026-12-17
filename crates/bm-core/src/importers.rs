//! Importers for official exports from TikTok, Instagram, X (Twitter), WhatsApp, and plain URL lists.
//!
//! Supports direct files (`.json`, `.js`, `.txt`, `.csv`) and `.zip` archives (e.g. Meta/TikTok
//! data export archives and WhatsApp "Export Chat with media" zips).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::links::{canonicalize, extract_urls, source_for_platform};
use crate::model::{MediaKind, NewItem, Source};
use crate::settings::Settings;

#[derive(Debug, Clone)]
pub struct ImportResult {
    pub detected: String,
    pub items: Vec<NewItem>,
    pub note: Option<String>,
}

/// Computes SHA-256 hex digest of a file (for duplicate-import detection).
pub fn file_sha256(path: &Path) -> Result<String> {
    let mut f = File::open(path).with_context(|| format!("membuka {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

const MAX_TEXT_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MEDIA_FILE_BYTES: u64 = 150 * 1024 * 1024;
const MAX_ZIP_MEDIA_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;

fn read_text_bounded(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path).with_context(|| format!("membaca metadata {}", path.display()))?;
    if meta.len() > MAX_TEXT_FILE_BYTES {
        anyhow::bail!("File {} melebihi batas 128 MB", path.display());
    }
    std::fs::read_to_string(path).with_context(|| format!("membaca {}", path.display()))
}

/// Auto-detects format and parses an export file or archive into [`NewItem`]s.
pub fn import_path(path: &Path, settings: &Settings, media_root: &Path) -> Result<ImportResult> {
    if path.is_dir() {
        return import_directory(path, settings, media_root);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "zip" => import_zip(path, settings, media_root),
        "json" => {
            let text = read_text_bounded(path)?;
            import_json_str(&text, settings)
        }
        "js" => {
            let text = read_text_bounded(path)?;
            let stripped = strip_x_js_wrapper(&text);
            import_json_str(stripped, settings)
        }
        "txt" | "csv" | "md" => {
            let text = read_text_bounded(path)?;
            let parent = path.parent();
            let chat_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string());
            if looks_like_whatsapp(&text) {
                let items = parse_whatsapp_chat(&text, parent, chat_name.as_deref(), settings);
                Ok(ImportResult {
                    detected: "WhatsApp Chat".into(),
                    items,
                    note: None,
                })
            } else {
                let items = parse_url_lines(&text);
                Ok(ImportResult {
                    detected: "Daftar URL".into(),
                    items,
                    note: None,
                })
            }
        }
        _ => anyhow::bail!("Format file tidak didukung: .{ext}"),
    }
}

/// Parses raw pasted URLs or WhatsApp snippet from the UI.
pub fn import_pasted_text(text: &str, settings: &Settings) -> ImportResult {
    let trimmed = text.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(res) = import_json_str(trimmed, settings) {
            if !res.items.is_empty() {
                return res;
            }
        }
    }
    if looks_like_whatsapp(trimmed) {
        let items = parse_whatsapp_chat(trimmed, None, Some("Paste WhatsApp"), settings);
        return ImportResult {
            detected: "WhatsApp Chat".into(),
            items,
            note: None,
        };
    }
    ImportResult {
        detected: "Daftar URL".into(),
        items: parse_url_lines(trimmed),
        note: None,
    }
}

fn import_directory(dir: &Path, settings: &Settings, media_root: &Path) -> Result<ImportResult> {
    let mut all = Vec::new();
    let mut sources: HashSet<String> = HashSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let relevant = name.contains("saved_posts")
                || name.contains("saved_collections")
                || name.contains("tiktok")
                || name.contains("favorite")
                || name.contains("bookmark")
                || name.contains("chat")
                || name.ends_with(".txt")
                || name.ends_with(".json")
                || name.ends_with(".js");
            if !relevant {
                continue;
            }
            if let Ok(res) = import_path(&p, settings, media_root) {
                if !res.items.is_empty() {
                    sources.insert(res.detected);
                    all.extend(res.items);
                }
            }
        }
    }
    let detected = if sources.is_empty() {
        "Folder".into()
    } else {
        let mut v: Vec<_> = sources.into_iter().collect();
        v.sort();
        v.join(" + ")
    };
    Ok(ImportResult {
        detected,
        items: dedupe_new_items(all),
        note: None,
    })
}

fn import_zip(path: &Path, settings: &Settings, media_root: &Path) -> Result<ImportResult> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).context("gagal membuka arsip ZIP")?;

    // Inspect filenames inside the ZIP to classify what kind of export this is.
    let mut names: Vec<String> = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        if let Ok(e) = archive.by_index(i) {
            if let Ok(ename) = e.name() {
                names.push(ename.into_owned());
            }
        }
    }

    let mut all_items: Vec<NewItem> = Vec::new();
    let mut detected_parts: Vec<String> = Vec::new();

    // 1. Check for WhatsApp export zip (has _chat.txt or "WhatsApp Chat ... .txt")
    let wa_txts: Vec<usize> = names
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with("_chat.txt")
                || (lower.ends_with(".txt") && lower.contains("whatsapp"))
        })
        .map(|(i, _)| i)
        .collect();

    if !wa_txts.is_empty() {
        let hash = file_sha256(path).unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string());
        let extract_dir = media_root.join("whatsapp").join(&hash[..12.min(hash.len())]);
        std::fs::create_dir_all(&extract_dir)?;

        // Extract media attachments safely (prevent zip-slip and zip bombs).
        let mut total_extracted: u64 = 0;
        for i in 0..archive.len() {
            if total_extracted >= MAX_ZIP_MEDIA_TOTAL_BYTES {
                break;
            }
            let Ok(entry) = archive.by_index(i) else {
                continue;
            };
            if entry.is_dir() || entry.size() > MAX_MEDIA_FILE_BYTES {
                continue;
            }
            let Ok(ename) = entry.name() else {
                continue;
            };
            let Some(fname) = Path::new(ename.as_ref())
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if MediaKind::from_path(&fname).is_some() {
                let dest = extract_dir.join(sanitize_basename(&fname));
                if !dest.exists() {
                    if let Ok(mut out) = File::create(&dest) {
                        let remaining = (MAX_ZIP_MEDIA_TOTAL_BYTES - total_extracted).min(MAX_MEDIA_FILE_BYTES);
                        let mut limited = entry.take(remaining + 1);
                        match std::io::copy(&mut limited, &mut out) {
                            Ok(n) if n <= remaining => total_extracted += n,
                            _ => {
                                drop(out);
                                let _ = std::fs::remove_file(&dest);
                            }
                        }
                    }
                }
            }
        }

        let chat_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());

        for idx in wa_txts {
            if let Ok(mut entry) = archive.by_index(idx) {
                let mut text = String::new();
                if entry.read_to_string(&mut text).is_ok() {
                    let items = parse_whatsapp_chat(
                        &text,
                        Some(&extract_dir),
                        chat_name.as_deref(),
                        settings,
                    );
                    if !items.is_empty() {
                        detected_parts.push("WhatsApp ZIP".into());
                        all_items.extend(items);
                    }
                }
            }
        }
    }

    // 2. Check for TikTok / Instagram / X JSON/JS files inside ZIP.
    for (i, name) in names.iter().enumerate() {
        let lower = name.to_ascii_lowercase();
        let is_meta_saved = lower.ends_with("saved_posts.json")
            || lower.ends_with("saved_collections.json");
        let is_tiktok = lower.ends_with("user_data_tiktok.json")
            || lower.ends_with("user_data.json")
            || (lower.contains("favorite") && lower.ends_with(".json"));
        let is_x = lower.ends_with("bookmarks.js")
            || lower.ends_with("bookmarks.json")
            || lower.ends_with("like.js");
        if !(is_meta_saved || is_tiktok || is_x) {
            continue;
        }
        if let Ok(mut entry) = archive.by_index(i) {
            // Guard against huge unrelated JSON files (> 128 MB)
            if entry.size() > 128 * 1024 * 1024 {
                continue;
            }
            let mut text = String::new();
            if entry.read_to_string(&mut text).is_ok() {
                let body = if lower.ends_with(".js") {
                    strip_x_js_wrapper(&text)
                } else {
                    text.as_str()
                };
                if let Ok(res) = import_json_str(body, settings) {
                    if !res.items.is_empty() {
                        detected_parts.push(res.detected);
                        all_items.extend(res.items);
                    }
                }
            }
        }
    }

    detected_parts.sort();
    detected_parts.dedup();
    let detected = if detected_parts.is_empty() {
        "ZIP (kosong)".into()
    } else {
        detected_parts.join(" + ")
    };
    Ok(ImportResult {
        detected,
        items: dedupe_new_items(all_items),
        note: None,
    })
}

fn sanitize_basename(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Strips `window.YTD.bookmarks.part0 = ` prefix from X archive `.js` files.
pub fn strip_x_js_wrapper(raw: &str) -> &str {
    let s = raw.trim().trim_start_matches('\u{feff}');
    if let Some(pos) = s.find('=') {
        let prefix = &s[..pos];
        if prefix.contains("window.") || prefix.contains("YTD") {
            return s[pos + 1..].trim().trim_end_matches(';').trim();
        }
    }
    s
}

pub fn import_json_str(raw: &str, settings: &Settings) -> Result<ImportResult> {
    let cleaned = raw.trim().trim_start_matches('\u{feff}');
    let v: Value = serde_json::from_str(cleaned).context("JSON tidak valid")?;

    // Try TikTok official export
    let tt = parse_tiktok_json(&v, settings.include_tiktok_likes);
    if !tt.is_empty() {
        return Ok(ImportResult {
            detected: "TikTok Export".into(),
            items: dedupe_new_items(tt),
            note: None,
        });
    }

    // Try Instagram official export
    let ig = parse_instagram_json(&v);
    if !ig.is_empty() {
        return Ok(ImportResult {
            detected: "Instagram Export".into(),
            items: dedupe_new_items(ig),
            note: None,
        });
    }

    // Try X / Twitter export (archive, API v2, or third-party JSON)
    let x = parse_x_json(&v);
    if !x.is_empty() {
        return Ok(ImportResult {
            detected: "X Export".into(),
            items: dedupe_new_items(x),
            note: None,
        });
    }

    // Fallback: extract any URLs found inside JSON strings
    let urls = parse_url_lines(cleaned);
    Ok(ImportResult {
        detected: "JSON Umum".into(),
        items: urls,
        note: None,
    })
}

// ============================================================================
// TikTok official export
// ============================================================================

fn parse_tiktok_json(v: &Value, include_likes: bool) -> Vec<NewItem> {
    let mut out = Vec::new();

    // Known paths in TikTok "Download your data" JSON across 2023–2026 exports:
    let fav_pointers = [
        "/Activity/Favorite Videos/FavoriteVideoList",
        "/Your Activity/Favorite Videos/FavoriteVideoList",
        "/Likes and Favorites/Favorite Videos/FavoriteVideoList",
        "/Favorite Videos/FavoriteVideoList",
        "/FavoriteVideoList",
    ];
    for ptr in fav_pointers {
        if let Some(arr) = v.pointer(ptr).and_then(Value::as_array) {
            extract_tiktok_list(arr, Some("Favorites"), &mut out);
        }
    }

    // Collections inside TikTok exports
    let col_pointers = [
        "/Activity/Favorite Collections/FavoriteCollectionList",
        "/Your Activity/Favorite Collections/FavoriteCollectionList",
        "/Likes and Favorites/Favorite Collections/FavoriteCollectionList",
    ];
    for ptr in col_pointers {
        if let Some(arr) = v.pointer(ptr).and_then(Value::as_array) {
            for col in arr {
                let name = col["CollectionName"]
                    .as_str()
                    .or_else(|| col["Name"].as_str())
                    .unwrap_or("Collection");
                if let Some(videos) = col["VideoList"]
                    .as_array()
                    .or_else(|| col["FavoriteVideoList"].as_array())
                {
                    extract_tiktok_list(videos, Some(name), &mut out);
                }
            }
        }
    }

    if include_likes {
        let like_pointers = [
            "/Activity/Like List/ItemFavoriteList",
            "/Your Activity/Like List/ItemFavoriteList",
            "/Likes and Favorites/Like List/ItemFavoriteList",
            "/Like List/ItemFavoriteList",
            "/ItemFavoriteList",
        ];
        for ptr in like_pointers {
            if let Some(arr) = v.pointer(ptr).and_then(Value::as_array) {
                extract_tiktok_list(arr, Some("Likes"), &mut out);
            }
        }
    }

    out
}

fn extract_tiktok_list(arr: &[Value], collection: Option<&str>, out: &mut Vec<NewItem>) {
    for entry in arr {
        let link = entry["Link"]
            .as_str()
            .or_else(|| entry["link"].as_str())
            .or_else(|| entry["Url"].as_str())
            .or_else(|| entry["url"].as_str());
        let Some(raw_url) = link else { continue };
        let Some(canon) = canonicalize(raw_url) else {
            continue;
        };
        let saved_at = entry["Date"]
            .as_str()
            .or_else(|| entry["date"].as_str())
            .and_then(parse_timestamp);
        let text = entry["Sound"]
            .as_str()
            .or_else(|| entry["Title"].as_str())
            .map(str::to_string);
        out.push(NewItem {
            source: Source::TikTok,
            source_key: canon.key,
            url: Some(canon.url),
            text,
            author: None,
            saved_at,
            media_kind: MediaKind::Video,
            local_media: vec![],
            collection: collection.map(str::to_string),
        });
    }
}

// ============================================================================
// Instagram official export (saved_posts.json & saved_collections.json)
// ============================================================================

/// Meta exports UTF-8 strings erroneously encoded as Latin-1 code points in JSON.
pub fn fix_meta_mojibake(s: &str) -> String {
    if !s.chars().any(|c| (c as u32) >= 0x80 && (c as u32) <= 0xFF) {
        return s.to_string();
    }
    let bytes: Option<Vec<u8>> = s
        .chars()
        .map(|c| u8::try_from(c as u32).ok())
        .collect();
    match bytes.and_then(|b| String::from_utf8(b).ok()) {
        Some(fixed) => fixed,
        None => s.to_string(),
    }
}

fn parse_instagram_json(v: &Value) -> Vec<NewItem> {
    let mut out = Vec::new();

    // 1. saved_posts.json -> { "saved_saved_media": [ { "title": "author", "string_map_data": { "Saved on": { "href": "...", "timestamp": 123 } } } ] }
    if let Some(arr) = v["saved_saved_media"].as_array() {
        for entry in arr {
            let author = entry["title"]
                .as_str()
                .map(fix_meta_mojibake)
                .filter(|s| !s.is_empty());
            let map = &entry["string_map_data"];
            let saved = map
                .get("Saved on")
                .or_else(|| map.get("Shared By"))
                .or_else(|| map.as_object().and_then(|m| m.values().next()));
            let Some(saved) = saved else { continue };
            let Some(href) = saved["href"].as_str() else {
                continue;
            };
            let Some(canon) = canonicalize(href) else {
                continue;
            };
            let saved_at = saved["timestamp"].as_i64();
            let kind = if canon.url.contains("/reel/") || canon.url.contains("/tv/") {
                MediaKind::Video
            } else {
                MediaKind::Image
            };
            out.push(NewItem {
                source: Source::Instagram,
                source_key: canon.key,
                url: Some(canon.url),
                text: None,
                author,
                saved_at,
                media_kind: kind,
                local_media: vec![],
                collection: Some("Saved".into()),
            });
        }
    }

    // 2. saved_collections.json -> { "saved_saved_collections": [ { "title": "Collection", "string_map_data": { "Name": ... } }, ... ] }
    if let Some(arr) = v["saved_saved_collections"].as_array() {
        let mut current_col = "Saved".to_string();
        for entry in arr {
            if let Some(name) = entry
                .pointer("/string_map_data/Name/value")
                .and_then(Value::as_str)
            {
                current_col = fix_meta_mojibake(name);
            }
            let map = &entry["string_map_data"];
            if let Some(obj) = map.as_object() {
                for (_, val) in obj {
                    if let Some(href) = val["href"].as_str() {
                        if let Some(canon) = canonicalize(href) {
                            let saved_at = val["timestamp"].as_i64();
                            let author = val["value"]
                                .as_str()
                                .map(fix_meta_mojibake)
                                .filter(|s| !s.is_empty());
                            let kind = if canon.url.contains("/reel/") {
                                MediaKind::Video
                            } else {
                                MediaKind::Image
                            };
                            out.push(NewItem {
                                source: Source::Instagram,
                                source_key: canon.key,
                                url: Some(canon.url),
                                text: None,
                                author,
                                saved_at,
                                media_kind: kind,
                                local_media: vec![],
                                collection: Some(current_col.clone()),
                            });
                        }
                    }
                }
            }
        }
    }

    out
}

// ============================================================================
// X (Twitter) export (archive JSON/JS, X API v2 dump, browser extension JSON)
// ============================================================================

fn parse_x_json(v: &Value) -> Vec<NewItem> {
    let mut out = Vec::new();

    // Case A: X API v2 response `{ "data": [ { "id": "...", "text": "...", ... } ], "includes": { "users": [...] } }`
    if let Some(arr) = v["data"].as_array() {
        let mut users: HashMap<String, String> = HashMap::new();
        if let Some(uarr) = v.pointer("/includes/users").and_then(Value::as_array) {
            for u in uarr {
                if let (Some(id), Some(un)) = (u["id"].as_str(), u["username"].as_str()) {
                    users.insert(id.to_string(), format!("@{un}"));
                }
            }
        }
        let mut media_types: HashMap<String, MediaKind> = HashMap::new();
        if let Some(marr) = v.pointer("/includes/media").and_then(Value::as_array) {
            for m in marr {
                if let (Some(k), Some(t)) = (m["media_key"].as_str(), m["type"].as_str()) {
                    let kind = match t {
                        "video" | "animated_gif" => MediaKind::Video,
                        "photo" => MediaKind::Image,
                        _ => MediaKind::Link,
                    };
                    media_types.insert(k.to_string(), kind);
                }
            }
        }
        for tw in arr {
            let Some(id) = tw["id"].as_str() else { continue };
            if !id.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let text = tw["text"].as_str().map(str::to_string);
            let author = tw["author_id"]
                .as_str()
                .and_then(|aid| users.get(aid).cloned());
            let saved_at = tw["created_at"].as_str().and_then(parse_timestamp);
            let user_seg = author
                .as_deref()
                .map(|a| a.trim_start_matches('@'))
                .unwrap_or("i");
            let media_kind = tw
                .pointer("/attachments/media_keys")
                .and_then(Value::as_array)
                .and_then(|ks| {
                    ks.iter()
                        .filter_map(|k| k.as_str())
                        .find_map(|k| media_types.get(k).copied())
                })
                .unwrap_or(MediaKind::Link);
            out.push(NewItem {
                source: Source::X,
                source_key: format!("x:{id}"),
                url: Some(format!("https://x.com/{user_seg}/status/{id}")),
                text,
                author,
                saved_at,
                media_kind,
                local_media: vec![],
                collection: Some("Bookmarks".into()),
            });
        }
        if !out.is_empty() {
            return out;
        }
    }

    // Case B: Array of tweet/bookmark objects (X archive `bookmarks.js`/`like.js` or extension JSON)
    if let Some(arr) = v.as_array() {
        for entry in arr {
            let obj = entry
                .get("bookmark")
                .or_else(|| entry.get("like"))
                .or_else(|| entry.get("tweet"))
                .unwrap_or(entry);
            let id = obj["tweetId"]
                .as_str()
                .or_else(|| obj["id_str"].as_str())
                .or_else(|| obj["id"].as_str())
                .or_else(|| obj["rest_id"].as_str());
            let raw_url = obj["expandedUrl"]
                .as_str()
                .or_else(|| obj["url"].as_str())
                .or_else(|| obj["tweet_url"].as_str());
            let text = obj["fullText"]
                .as_str()
                .or_else(|| obj["full_text"].as_str())
                .or_else(|| obj["text"].as_str())
                .map(str::to_string);
            let author = obj["screen_name"]
                .as_str()
                .or_else(|| obj["username"].as_str())
                .or_else(|| obj["author"].as_str())
                .map(|s| {
                    if s.starts_with('@') {
                        s.to_string()
                    } else {
                        format!("@{s}")
                    }
                });
            let saved_at = obj["created_at"]
                .as_str()
                .or_else(|| obj["timestamp"].as_str())
                .and_then(parse_timestamp)
                .or_else(|| obj["timestamp"].as_i64());

            if let Some(u) = raw_url.and_then(canonicalize) {
                if u.platform == "x" {
                    out.push(NewItem {
                        source: Source::X,
                        source_key: u.key,
                        url: Some(u.url),
                        text,
                        author,
                        saved_at,
                        media_kind: MediaKind::Link,
                        local_media: vec![],
                        collection: Some("Bookmarks".into()),
                    });
                    continue;
                }
            }
            if let Some(tid) = id.filter(|s| s.len() >= 5 && s.chars().all(|c| c.is_ascii_digit())) {
                let user_seg = author
                    .as_deref()
                    .map(|a| a.trim_start_matches('@'))
                    .unwrap_or("i");
                out.push(NewItem {
                    source: Source::X,
                    source_key: format!("x:{tid}"),
                    url: Some(format!("https://x.com/{user_seg}/status/{tid}")),
                    text,
                    author,
                    saved_at,
                    media_kind: MediaKind::Link,
                    local_media: vec![],
                    collection: Some("Bookmarks".into()),
                });
            }
        }
    }

    out
}

// ============================================================================
// WhatsApp Export Chat (.txt + local media)
// ============================================================================

// Matches Android & iOS WhatsApp chat lines across English & Indonesian locales:
//   Android: `28/11/26, 19.23 - Putra: pesan` or `11/28/26, 7:23 PM - Putra: pesan`
//   iOS:     `[28/11/26, 19.23.42] Putra: pesan` or `[11/28/2026, 7:23:42 PM] Putra: pesan`
static WA_LINE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^[\u{200e}\u{200f}\u{feff}]*(?:\[(\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4}),?\s+(\d{1,2}[:.]\d{2}(?:[:.]\d{2})?(?:\s*[AaPp][Mm])?)\]\s*|(\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4}),?\s+(\d{1,2}[:.]\d{2}(?:[:.]\d{2})?(?:\s*[AaPp][Mm])?)\s*[-–]\s*)([^:\r\n]{1,80}):\s?(.*)$"
    )
    .unwrap()
});

// Matches attached filename in English or Indonesian:
//   Android EN: `VID-20261128-WA0001.mp4 (file attached)`
//   Android ID: `IMG-20261128-WA0002.jpg (file terlampir)`
//   iOS EN/ID:  `<attached: 00000012-VIDEO-2026-11-28-19-23-00.mp4>` or `<terlampir: ...>`
static WA_ATTACH_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(?:<(?:attached|terlampir):\s*([^>\r\n]+)>|([^\s<>:\r\n]+\.(?:mp4|3gp|mov|webm|jpg|jpeg|png|webp|gif|opus|ogg|m4a|mp3|wav|aac|pdf))\s*\((?:file attached|file terlampir|berkas terlampir)\))"
    )
    .unwrap()
});

pub fn looks_like_whatsapp(text: &str) -> bool {
    let mut hits = 0usize;
    for line in text.lines().take(30) {
        if WA_LINE_RE.is_match(line.trim_end_matches('\r')) {
            hits += 1;
            if hits >= 2 {
                return true;
            }
        }
    }
    hits >= 1 && (text.contains("(file attached)") || text.contains("(file terlampir)") || text.contains("<attached:") || text.contains("<terlampir:"))
}

struct WaMessage {
    ts: Option<i64>,
    sender: String,
    body: String,
}

pub fn parse_whatsapp_chat(
    text: &str,
    media_dir: Option<&Path>,
    chat_name: Option<&str>,
    settings: &Settings,
) -> Vec<NewItem> {
    let mut messages: Vec<WaMessage> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(cap) = WA_LINE_RE.captures(line) {
            let date_s = cap.get(1).or_else(|| cap.get(3)).map(|m| m.as_str()).unwrap_or("");
            let time_s = cap.get(2).or_else(|| cap.get(4)).map(|m| m.as_str()).unwrap_or("");
            let sender = cap.get(5).map(|m| m.as_str().trim().to_string()).unwrap_or_default();
            let body = cap.get(6).map(|m| m.as_str().to_string()).unwrap_or_default();
            messages.push(WaMessage {
                ts: parse_wa_datetime(date_s, time_s),
                sender,
                body,
            });
        } else if let Some(last) = messages.last_mut() {
            if !last.body.is_empty() {
                last.body.push('\n');
            }
            last.body.push_str(line);
        }
    }

    let collection = chat_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut out = Vec::new();

    for (idx, msg) in messages.into_iter().enumerate() {
        let body = msg.body.trim().trim_start_matches(['\u{200e}', '\u{200f}']).to_string();
        if body.is_empty()
            || body.eq_ignore_ascii_case("<media omitted>")
            || body.eq_ignore_ascii_case("<media tidak disertakan>")
            || body.eq_ignore_ascii_case("pesan ini telah dihapus")
            || body.eq_ignore_ascii_case("this message was deleted")
            || body.eq_ignore_ascii_case("anda menghapus pesan ini")
            || body.eq_ignore_ascii_case("you deleted this message")
        {
            continue;
        }

        // 1. Check for local media attachment
        let mut local_media: Vec<String> = Vec::new();
        let mut attached_kind: Option<MediaKind> = None;
        let mut clean_body = body.clone();
        for cap in WA_ATTACH_RE.captures_iter(&body) {
            let fname = cap
                .get(1)
                .or_else(|| cap.get(2))
                .map(|m| m.as_str().trim())
                .unwrap_or("");
            if fname.is_empty() {
                continue;
            }
            if let Some(m) = cap.get(0) {
                clean_body = clean_body.replace(m.as_str(), "").trim().to_string();
            }
            if let Some(kind) = MediaKind::from_path(fname) {
                attached_kind.get_or_insert(kind);
            }
            if let Some(dir) = media_dir {
                let candidate = dir.join(fname);
                let alt = dir.join(sanitize_basename(fname));
                if candidate.is_file() {
                    local_media.push(candidate.display().to_string());
                } else if alt.is_file() {
                    local_media.push(alt.display().to_string());
                }
            }
        }

        let urls = extract_urls(&clean_body);
        let note_text = if clean_body.is_empty() {
            None
        } else {
            Some(clean_body.clone())
        };

        // If message has local media, create a bookmark item for the media (+ caption).
        if !local_media.is_empty() {
            let first = &local_media[0];
            let key = format!(
                "wa:media:{}:{}",
                collection.as_deref().unwrap_or("chat"),
                Path::new(first)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
            );
            out.push(NewItem {
                source: Source::WhatsApp,
                source_key: key,
                url: urls.first().cloned(),
                text: note_text.clone(),
                author: Some(msg.sender.clone()),
                saved_at: msg.ts,
                media_kind: attached_kind.unwrap_or(MediaKind::Document),
                local_media,
                collection: collection.clone(),
            });
            continue;
        }

        // If message contains one or more URLs, create an item per URL (preserves social links shared in WA!).
        if !urls.is_empty() {
            for raw_url in urls {
                if let Some(canon) = canonicalize(&raw_url) {
                    let kind = match canon.platform.as_str() {
                        "tiktok" | "youtube" => MediaKind::Video,
                        "instagram" if canon.url.contains("/reel/") => MediaKind::Video,
                        _ => MediaKind::Link,
                    };
                    out.push(NewItem {
                        source: Source::WhatsApp,
                        source_key: canon.key,
                        url: Some(canon.url),
                        text: note_text.clone(),
                        author: Some(msg.sender.clone()),
                        saved_at: msg.ts,
                        media_kind: kind,
                        local_media: vec![],
                        collection: collection.clone(),
                    });
                }
            }
            continue;
        }

        // Pure text note saved in private WhatsApp chat.
        if clean_body.chars().count() >= settings.whatsapp_min_text_len {
            let mut h = Sha256::new();
            h.update(msg.sender.as_bytes());
            h.update(b"|");
            h.update(msg.ts.unwrap_or(idx as i64).to_le_bytes());
            h.update(b"|");
            h.update(clean_body.as_bytes());
            let key = format!("wa:text:{}", &hex_lower(&h.finalize())[..20]);
            out.push(NewItem {
                source: Source::WhatsApp,
                source_key: key,
                url: None,
                text: Some(clean_body),
                author: Some(msg.sender),
                saved_at: msg.ts,
                media_kind: MediaKind::Text,
                local_media: vec![],
                collection: collection.clone(),
            });
        }
    }

    dedupe_new_items(out)
}

// ============================================================================
// Plain URL list fallback
// ============================================================================

pub fn parse_url_lines(text: &str) -> Vec<NewItem> {
    let mut out = Vec::new();
    for raw in extract_urls(text) {
        let Some(canon) = canonicalize(&raw) else {
            continue;
        };
        let source = source_for_platform(&canon.platform);
        let media_kind = match canon.platform.as_str() {
            "tiktok" | "youtube" => MediaKind::Video,
            "instagram" if canon.url.contains("/reel/") => MediaKind::Video,
            _ => MediaKind::Link,
        };
        out.push(NewItem {
            source,
            source_key: canon.key,
            url: Some(canon.url),
            text: None,
            author: None,
            saved_at: None,
            media_kind,
            local_media: vec![],
            collection: None,
        });
    }
    dedupe_new_items(out)
}

fn dedupe_new_items(items: Vec<NewItem>) -> Vec<NewItem> {
    let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        if seen.insert(it.source_key.clone()) {
            out.push(it);
        }
    }
    out
}

// ============================================================================
// Date/time parsing helpers
// ============================================================================

fn parse_timestamp(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    if let Ok(dt) = chrono::DateTime::parse_from_str(s, "%a %b %d %H:%M:%S %z %Y") {
        return Some(dt.timestamp());
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S UTC",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(ndt.and_utc().timestamp());
        }
    }
    None
}

fn parse_wa_datetime(date_s: &str, time_s: &str) -> Option<i64> {
    let parts: Vec<u32> = date_s
        .split(['/', '.', '-'])
        .filter_map(|p| p.parse::<u32>().ok())
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let year = if parts[2] < 100 {
        2000 + parts[2] as i32
    } else {
        parts[2] as i32
    };
    // Heuristic: Indonesian / European exports use DD/MM/YY; US uses MM/DD/YY.
    let (day, month) = if parts[0] > 12 {
        (parts[0], parts[1])
    } else if parts[1] > 12 {
        (parts[1], parts[0])
    } else {
        // Default DD/MM for Indonesia
        (parts[0], parts[1])
    };
    let date = NaiveDate::from_ymd_opt(year, month, day)?;

    let upper = time_s.trim().to_ascii_uppercase();
    let is_pm = upper.ends_with("PM");
    let is_am = upper.ends_with("AM");
    let clean_t = upper.trim_end_matches("AM").trim_end_matches("PM").trim();
    let tparts: Vec<u32> = clean_t
        .split([':', '.'])
        .filter_map(|p| p.parse::<u32>().ok())
        .collect();
    if tparts.len() < 2 {
        return None;
    }
    let mut hour = tparts[0];
    if is_pm && hour < 12 {
        hour += 12;
    } else if is_am && hour == 12 {
        hour = 0;
    }
    let min = tparts[1];
    let sec = tparts.get(2).copied().unwrap_or(0);
    let time = NaiveTime::from_hms_opt(hour, min, sec)?;
    Some(NaiveDateTime::new(date, time).and_utc().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tiktok_export_favorites_and_likes() {
        let json = r#"{
            "Activity": {
                "Favorite Videos": {
                    "FavoriteVideoList": [
                        {"Date": "2026-10-01 12:30:00", "Link": "https://www.tiktokv.com/share/video/7234567890123456789/"}
                    ]
                },
                "Like List": {
                    "ItemFavoriteList": [
                        {"Date": "2026-10-02 10:00:00", "Link": "https://www.tiktokv.com/share/video/7234567890999999999/"}
                    ]
                }
            }
        }"#;
        let mut s = Settings::default();
        let r1 = import_json_str(json, &s).unwrap();
        assert_eq!(r1.detected, "TikTok Export");
        assert_eq!(r1.items.len(), 1);
        assert_eq!(r1.items[0].source_key, "tiktok:7234567890123456789");

        s.include_tiktok_likes = true;
        let r2 = import_json_str(json, &s).unwrap();
        assert_eq!(r2.items.len(), 2);
    }

    #[test]
    fn parses_instagram_saved_and_fixes_mojibake() {
        let json = r#"{
            "saved_saved_media": [
                {
                    "title": "chef_nusantara",
                    "string_map_data": {
                        "Saved on": {
                            "href": "https://www.instagram.com/reel/Cx1Ab_2/?igsh=abc",
                            "timestamp": 1730000000
                        }
                    }
                }
            ]
        }"#;
        let r = import_json_str(json, &Settings::default()).unwrap();
        assert_eq!(r.detected, "Instagram Export");
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].media_kind, MediaKind::Video);
        assert_eq!(r.items[0].source_key, "instagram:Cx1Ab_2");
        assert_eq!(fix_meta_mojibake("Caf\u{00c3}\u{00a9}"), "Café");
    }

    #[test]
    fn parses_x_js_archive_and_api_v2() {
        let js = r#"window.YTD.bookmarks.part0 = [{"bookmark":{"tweetId":"1790000000000000001","fullText":"Rust async guide"}}];"#;
        let r = import_json_str(strip_x_js_wrapper(js), &Settings::default()).unwrap();
        assert_eq!(r.detected, "X Export");
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].source_key, "x:1790000000000000001");
    }

    #[test]
    fn parses_whatsapp_chat_links_notes_and_media() {
        let tmp = std::env::temp_dir().join(format!("bm_wa_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("VID-20261128-WA0001.mp4"), b"fake").unwrap();

        let chat = "\
28/11/26, 19.20 - Putra: Cek video ini https://www.tiktok.com/@dev/video/7234567890123456789
28/11/26, 19.21 - Putra: VID-20261128-WA0001.mp4 (file terlampir)
Resep nasi goreng enak
28/11/26, 19.22 - Putra: Catatan penting belajar Rust dan egui untuk desktop Windows
28/11/26, 19.23 - Putra: ok
";
        let items = parse_whatsapp_chat(chat, Some(&tmp), Some("Catatan Pribadi"), &Settings::default());
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].source, Source::WhatsApp);
        assert_eq!(items[0].source_key, "tiktok:7234567890123456789");
        assert_eq!(items[1].media_kind, MediaKind::Video);
        assert_eq!(items[1].local_media.len(), 1);
        assert_eq!(items[2].media_kind, MediaKind::Text);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
