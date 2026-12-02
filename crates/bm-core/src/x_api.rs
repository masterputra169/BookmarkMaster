//! X (Twitter) API v2 OAuth 2.0 PKCE authentication and `/2/users/:id/bookmarks` sync.
//!
//! Tokens are stored securely in the Windows Credential Manager (`secrets::X_TOKENS`).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::importers::import_json_str;
use crate::model::NewItem;
use crate::secrets;
use crate::settings::Settings;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: i64,
    pub username: Option<String>,
    pub user_id: Option<String>,
}

pub fn load_tokens() -> Option<XTokens> {
    let raw = secrets::get(secrets::X_TOKENS)?;
    serde_json::from_str(&raw).ok()
}

pub fn save_tokens(t: &XTokens) -> Result<()> {
    let raw = serde_json::to_string(t)?;
    secrets::set(secrets::X_TOKENS, &raw).map_err(|e| anyhow::anyhow!(e))
}

pub fn disconnect() {
    secrets::delete(secrets::X_TOKENS);
}

pub(crate) fn pkce_pair() -> (String, String) {
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let hash = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash);
    (verifier, challenge)
}

/// Escapes untrusted strings before interpolating into local OAuth callback HTML.
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Runs OAuth 2.0 PKCE with a local loopback callback (`http://127.0.0.1:{port}/callback`),
/// opens the system browser to X's authorization page, exchanges the code, and saves tokens.
pub async fn authorize_interactive(client_id: &str, port: u16) -> Result<XTokens> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        bail!("X Client ID belum diisi di Pengaturan.");
    }
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let state = uuid::Uuid::new_v4().simple().to_string();
    let (verifier, challenge) = pkce_pair();

    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("gagal membuka port callback 127.0.0.1:{port}"))?;

    let auth_url = build_authorize_url(client_id, &redirect_uri, &state, &challenge)?;

    open_in_browser(&auth_url)?;

    // Wait up to 3 minutes for the browser callback
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(180), listener.accept())
        .await
        .context("OAuth X timeout (3 menit)")??;

    let mut buf = vec![0u8; 8192];
    let n = stream.read(&mut buf).await?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
    let parsed = url::Url::parse(&format!("http://127.0.0.1{path}"))?;
    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();

    let html_resp = |body: &str| {
        let safe = html_escape(body);
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
             <!doctype html><html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#111;color:#eee'>\
             <h2>BookmarkMaster</h2><p>{safe}</p><p>Tab ini boleh ditutup.</p></body></html>"
        )
    };

    if let Some(err) = params.get("error") {
        let _ = stream
            .write_all(html_resp(&format!("Otorisasi dibatalkan: {err}")).as_bytes())
            .await;
        bail!("Otorisasi X gagal: {err}");
    }
    if params.get("state").map(String::as_str) != Some(state.as_str()) {
        let _ = stream
            .write_all(html_resp("State OAuth tidak cocok.").as_bytes())
            .await;
        bail!("State OAuth X tidak cocok.");
    }
    let code = params
        .get("code")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Parameter code tidak ditemukan"))?;

    let _ = stream
        .write_all(html_resp("Login X berhasil! Kembali ke aplikasi BookmarkMaster.").as_bytes())
        .await;
    drop(stream);

    // Exchange authorization code for access + refresh tokens
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let resp = http
        .post("https://api.x.com/2/oauth2/token")
        .form(&[
            ("code", code.as_str()),
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .await?;

    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!("Tukar token X gagal ({status}): {text}");
    }
    let v: Value = serde_json::from_str(&text)?;
    let access_token = v["access_token"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("access_token tidak ada"))?
        .to_string();
    let refresh_token = v["refresh_token"].as_str().map(str::to_string);
    let expires_in = v["expires_in"].as_i64().unwrap_or(7200);

    // Fetch /2/users/me
    let me = fetch_me(&http, &access_token).await?;
    let tokens = XTokens {
        access_token,
        refresh_token,
        expires_at: chrono::Utc::now().timestamp() + expires_in - 60,
        username: me.1,
        user_id: Some(me.0),
    };
    save_tokens(&tokens)?;
    Ok(tokens)
}

async fn fetch_me(http: &reqwest::Client, token: &str) -> Result<(String, Option<String>)> {
    let resp = http
        .get("https://api.x.com/2/users/me")
        .bearer_auth(token)
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!("GET /2/users/me gagal ({status}): {text}");
    }
    let v: Value = serde_json::from_str(&text)?;
    let id = v["data"]["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("user id X tidak ditemukan"))?
        .to_string();
    let username = v["data"]["username"].as_str().map(|u| format!("@{u}"));
    Ok((id, username))
}

async fn ensure_fresh_token(http: &reqwest::Client, client_id: &str) -> Result<XTokens> {
    let mut tokens = load_tokens().ok_or_else(|| anyhow::anyhow!("Belum terhubung ke akun X."))?;
    let now = chrono::Utc::now().timestamp();
    if tokens.expires_at > now {
        return Ok(tokens);
    }
    let Some(rt) = tokens.refresh_token.clone() else {
        bail!("Sesi X kedaluwarsa, silakan hubungkan ulang.");
    };
    let resp = http
        .post("https://api.x.com/2/oauth2/token")
        .form(&[
            ("refresh_token", rt.as_str()),
            ("grant_type", "refresh_token"),
            ("client_id", client_id.trim()),
        ])
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!("Refresh token X gagal ({status}): {text}");
    }
    let v: Value = serde_json::from_str(&text)?;
    tokens.access_token = v["access_token"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("access_token baru tidak ada"))?
        .to_string();
    if let Some(nrt) = v["refresh_token"].as_str() {
        tokens.refresh_token = Some(nrt.to_string());
    }
    tokens.expires_at = now + v["expires_in"].as_i64().unwrap_or(7200) - 60;
    save_tokens(&tokens)?;
    Ok(tokens)
}

#[derive(Debug, Clone)]
pub struct XSyncOutcome {
    pub items: Vec<NewItem>,
    pub pages_fetched: usize,
    pub stopped_early: bool,
    pub seen_existing: usize,
}

/// Downloads bookmarks from X API v2 `/2/users/:id/bookmarks`.
///
/// When `incremental` is true, stops paginating immediately as soon as it encounters bookmarks
/// already present in `known_keys`, avoiding redundant X API charges and avoiding re-fetching
/// older history on every sync.
pub async fn fetch_bookmarks_incremental(
    settings: &Settings,
    max_pages: usize,
    known_keys: &HashSet<String>,
    incremental: bool,
) -> Result<XSyncOutcome> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut tokens = ensure_fresh_token(&http, &settings.x_client_id).await?;
    let user_id = match tokens.user_id.clone() {
        Some(id) => id,
        None => {
            let (id, uname) = fetch_me(&http, &tokens.access_token).await?;
            tokens.user_id = Some(id.clone());
            tokens.username = uname;
            let _ = save_tokens(&tokens);
            id
        }
    };

    let mut all = Vec::new();
    let mut next_token: Option<String> = None;
    let mut pages_fetched = 0usize;
    let mut stopped_early = false;
    let mut seen_existing = 0usize;

    for page_idx in 0..max_pages.max(1) {
        // For incremental sync on an existing library, request a smaller first page (25) to save X API credits.
        let page_size = if incremental && page_idx == 0 && !known_keys.is_empty() {
            "25"
        } else {
            "100"
        };
        let mut url = url::Url::parse(&format!("https://api.x.com/2/users/{user_id}/bookmarks"))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("max_results", page_size);
            q.append_pair("tweet.fields", "created_at,author_id,attachments,entities");
            q.append_pair("expansions", "author_id,attachments.media_keys");
            q.append_pair("user.fields", "username");
            q.append_pair("media.fields", "type,url");
            if let Some(tok) = next_token.as_deref() {
                q.append_pair("pagination_token", tok);
            }
        }
        let resp = http.get(url).bearer_auth(&tokens.access_token).send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("X API bookmarks gagal ({status}): {text}");
        }
        pages_fetched += 1;
        let v: Value = serde_json::from_str(&text)?;
        if let Ok(res) = import_json_str(&text, settings) {
            let mut hit_known_on_page = 0usize;
            for item in res.items {
                if known_keys.contains(&item.source_key) {
                    hit_known_on_page += 1;
                    seen_existing += 1;
                } else {
                    all.push(item);
                }
            }
            if incremental && hit_known_on_page > 0 {
                stopped_early = true;
                break;
            }
        }
        next_token = v
            .pointer("/meta/next_token")
            .and_then(Value::as_str)
            .map(str::to_string);
        if next_token.is_none() {
            break;
        }
    }
    Ok(XSyncOutcome {
        items: all,
        pages_fetched,
        stopped_early,
        seen_existing,
    })
}

pub fn build_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Result<String> {
    let mut auth_url = url::Url::parse("https://x.com/i/oauth2/authorize")?;
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", "bookmark.read tweet.read users.read offline.access")
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    // Use RFC 3986 `%20` for spaces in scope rather than `+`.
    Ok(auth_url.as_str().replace('+', "%20"))
}

/// Opens an external HTTP/HTTPS URL in the default browser via Win32 `ShellExecuteW`.
/// Rejects non-HTTP(S) schemes so untrusted bookmark URLs cannot launch local executables or OS handlers.
pub fn open_in_browser(url: &str) -> Result<()> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        bail!("URL ditolak karena skema bukan http/https: '{trimmed}'");
    }
    shell_execute_open(trimmed)
}

/// Opens an `obsidian://` URI in Obsidian.
pub fn open_obsidian_uri(uri: &str) -> Result<()> {
    let trimmed = uri.trim();
    if !trimmed.to_ascii_lowercase().starts_with("obsidian://") {
        bail!("URI Obsidian tidak valid");
    }
    shell_execute_open(trimmed)
}

/// Opens an existing local file or folder in Windows Explorer / default viewer.
/// Refuses remote UNC paths (`\\server\...`) and non-existent paths.
pub fn open_local_path(path: &str) -> Result<()> {
    let trimmed = path.trim();
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        bail!("Path jaringan (UNC) tidak diizinkan untuk dibuka langsung");
    }
    if !std::path::Path::new(trimmed).exists() {
        bail!("Path lokal tidak ditemukan: {trimmed}");
    }
    shell_execute_open(trimmed)
}

fn shell_execute_open(target_str: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = target_str.encode_utf16().chain(std::iter::once(0)).collect();
        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                5, // SW_SHOW
            )
        };
        if res <= 32 {
            bail!("ShellExecuteW gagal membuka '{target_str}' (kode {res})");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = target_str;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_complete_x_oauth_url_with_percent20_scopes() {
        let u = build_authorize_url(
            "TEST_CLIENT_ID",
            "http://127.0.0.1:8765/callback",
            "st123",
            "ch456",
        )
        .unwrap();
        assert!(u.starts_with("https://x.com/i/oauth2/authorize?"));
        assert!(u.contains("response_type=code"));
        assert!(u.contains("client_id=TEST_CLIENT_ID"));
        assert!(u.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8765%2Fcallback"));
        assert!(u.contains("scope=bookmark.read%20tweet.read%20users.read%20offline.access"));
        assert!(u.contains("code_challenge=ch456"));
        assert!(u.contains("code_challenge_method=S256"));
    }

    #[test]
    fn rejects_non_http_schemes_and_escapes_html() {
        assert!(open_in_browser("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(open_in_browser("javascript:alert(1)").is_err());
        assert!(open_local_path(r"\\attacker\share\evil.exe").is_err());
        assert_eq!(
            html_escape("<script>alert('x\"&')</script>"),
            "&lt;script&gt;alert(&#39;x&quot;&amp;&#39;)&lt;/script&gt;"
        );
    }
}
