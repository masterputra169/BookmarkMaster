//! URL extraction and canonicalisation (used for deduplication across sources).

use once_cell::sync::Lazy;
use regex::Regex;
use url::Url;

use crate::model::Source;

static URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"https?://[^\s<>"'`\]\[{}|\\^]+"#).unwrap());

/// All http(s) URLs in a piece of text, trailing punctuation trimmed, order preserved, unique.
pub fn extract_urls(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in URL_RE.find_iter(text) {
        let mut u = m.as_str();
        while let Some(last) = u.chars().last() {
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')' | '*' | '_' | '~') {
                u = &u[..u.len() - last.len_utf8()];
            } else {
                break;
            }
        }
        // Unbalanced "(" inside means the ")" belonged to the URL (wikipedia style).
        let u = if u.matches('(').count() > u.matches(')').count() {
            let end = m.as_str();
            if end.len() > u.len() && end[u.len()..].starts_with(')') {
                &end[..u.len() + 1]
            } else {
                u
            }
        } else {
            u
        };
        if Url::parse(u).is_ok() && !out.iter().any(|x| x == u) {
            out.push(u.to_string());
        }
    }
    out
}

/// Canonical form of a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canonical {
    /// Dedup key, e.g. `tiktok:7234567890123456789`.
    pub key: String,
    /// URL suitable for the MediaVault extractors.
    pub url: String,
    /// Platform that hosts the content (`tiktok`, `instagram`, `x`, `youtube`, …, or `web`).
    pub platform: String,
}

fn host_is(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

pub fn canonicalize(raw: &str) -> Option<Canonical> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segs: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();

    // TikTok (tiktok.com, tiktokv.com share links from the data export)
    if host_is(&host, "tiktok.com") || host_is(&host, "tiktokv.com") {
        if host.starts_with("vm.") || host.starts_with("vt.") {
            let code = segs.first()?;
            return Some(Canonical {
                key: format!("tiktok:short:{code}"),
                url: format!("https://{host}/{code}/"),
                platform: "tiktok".into(),
            });
        }
        let handle = segs
            .iter()
            .find_map(|s| s.strip_prefix('@'))
            .filter(|h| !h.is_empty());
        let is_photo = segs.iter().any(|s| *s == "photo");
        let id = segs
            .iter()
            .rev()
            .find(|s| s.len() >= 10 && s.chars().all(|c| c.is_ascii_digit()))?;
        let kind = if is_photo { "photo" } else { "video" };
        return Some(Canonical {
            key: format!("tiktok:{id}"),
            url: format!("https://www.tiktok.com/@{}/{kind}/{id}", handle.unwrap_or("_")),
            platform: "tiktok".into(),
        });
    }

    // Instagram
    if host_is(&host, "instagram.com") || host == "instagr.am" {
        let pos = segs
            .iter()
            .position(|s| matches!(*s, "p" | "reel" | "reels" | "tv"))?;
        let code = segs.get(pos + 1)?;
        let kind = match segs[pos] {
            "reels" | "reel" => "reel",
            "tv" => "tv",
            _ => "p",
        };
        return Some(Canonical {
            key: format!("instagram:{code}"),
            url: format!("https://www.instagram.com/{kind}/{code}/"),
            platform: "instagram".into(),
        });
    }

    // X / Twitter
    if host_is(&host, "x.com") || host_is(&host, "twitter.com") {
        let pos = segs.iter().position(|s| *s == "status" || *s == "statuses")?;
        let id = segs.get(pos + 1)?;
        if !id.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let user = if pos >= 1 && segs[pos - 1] != "i" && segs[pos - 1] != "web" {
            segs[pos - 1]
        } else {
            "i"
        };
        return Some(Canonical {
            key: format!("x:{id}"),
            url: format!("https://x.com/{user}/status/{id}"),
            platform: "x".into(),
        });
    }

    // YouTube
    if host_is(&host, "youtube.com") || host == "youtu.be" {
        let id = if host == "youtu.be" {
            segs.first().map(|s| s.to_string())
        } else if matches!(segs.first(), Some(&"shorts") | Some(&"live") | Some(&"embed")) {
            segs.get(1).map(|s| s.to_string())
        } else {
            parsed
                .query_pairs()
                .find(|(k, _)| k == "v")
                .map(|(_, v)| v.into_owned())
        }?;
        return Some(Canonical {
            key: format!("youtube:{id}"),
            url: format!("https://www.youtube.com/watch?v={id}"),
            platform: "youtube".into(),
        });
    }

    let platform = if host_is(&host, "facebook.com") || host == "fb.watch" {
        "facebook"
    } else if host_is(&host, "threads.net") || host_is(&host, "threads.com") {
        "threads"
    } else if host_is(&host, "pinterest.com") || host == "pin.it" {
        "pinterest"
    } else {
        "web"
    };

    // Generic: drop fragment and tracking parameters.
    let mut clean = parsed.clone();
    clean.set_fragment(None);
    let kept: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !(k.starts_with("utm_")
                || matches!(
                    k.as_str(),
                    "igsh" | "igshid" | "si" | "s" | "t" | "ref" | "fbclid" | "gclid" | "_r" | "is_from_webapp" | "sender_device"
                ))
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    clean.set_query(None);
    if !kept.is_empty() {
        let mut q = clean.query_pairs_mut();
        for (k, v) in kept {
            q.append_pair(&k, &v);
        }
    }
    let path = clean.path().trim_end_matches('/').to_string();
    let key_host = host.trim_start_matches("www.").trim_start_matches("m.");
    let key = match clean.query() {
        Some(q) => format!("url:{key_host}{path}?{q}"),
        None => format!("url:{key_host}{path}"),
    };
    Some(Canonical {
        key,
        url: clean.to_string(),
        platform: platform.into(),
    })
}

/// Bookmark source implied by the host of a URL (used by the generic importer).
pub fn source_for_platform(platform: &str) -> Source {
    match platform {
        "tiktok" => Source::TikTok,
        "instagram" => Source::Instagram,
        "x" => Source::X,
        _ => Source::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_urls_and_trims_punctuation() {
        let t = "lihat https://vt.tiktok.com/ZSabc123/, dan (https://x.com/a/status/123). ok https://en.wikipedia.org/wiki/Rust_(programming_language)";
        let urls = extract_urls(t);
        assert_eq!(
            urls,
            vec![
                "https://vt.tiktok.com/ZSabc123/",
                "https://x.com/a/status/123",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)"
            ]
        );
    }

    #[test]
    fn canonicalizes_tiktok_variants_to_one_key() {
        let a = canonicalize("https://www.tiktokv.com/share/video/7234567890123456789/").unwrap();
        let b = canonicalize("https://www.tiktok.com/@someone/video/7234567890123456789?is_from_webapp=1").unwrap();
        assert_eq!(a.key, b.key);
        assert_eq!(a.url, "https://www.tiktok.com/@_/video/7234567890123456789");
        assert_eq!(b.url, "https://www.tiktok.com/@someone/video/7234567890123456789");
        let s = canonicalize("https://vt.tiktok.com/ZSabc123/").unwrap();
        assert_eq!(s.key, "tiktok:short:ZSabc123");
    }

    #[test]
    fn canonicalizes_instagram_x_youtube() {
        assert_eq!(
            canonicalize("https://www.instagram.com/reels/Cx1Ab_2/?igsh=xyz").unwrap().url,
            "https://www.instagram.com/reel/Cx1Ab_2/"
        );
        let x = canonicalize("https://twitter.com/rustlang/status/1790000000000000000?s=20").unwrap();
        assert_eq!(x.key, "x:1790000000000000000");
        assert_eq!(x.url, "https://x.com/rustlang/status/1790000000000000000");
        assert_eq!(
            canonicalize("https://youtube.com/shorts/abcDEF12345?si=q").unwrap().key,
            "youtube:abcDEF12345"
        );
        assert_eq!(canonicalize("https://youtu.be/abcDEF12345").unwrap().key, "youtube:abcDEF12345");
    }

    #[test]
    fn generic_urls_drop_tracking() {
        let c = canonicalize("https://www.example.com/a/b/?utm_source=x&id=5#frag").unwrap();
        assert_eq!(c.key, "url:example.com/a/b?id=5");
        assert_eq!(c.platform, "web");
    }
}
