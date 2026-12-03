//! Official Google Antigravity integration via the sanctioned Antigravity CLI (`agy`) headless mode.
//!
//! Uses the user's existing official Antigravity OAuth session managed by `agy` in the OS keyring
//! (never touches or spoofs internal OAuth credentials). Invokes `agy -p ... --output-format json
//! --json-schema <file>` to produce verified structured JSON output, with native multimodal
//! media inspection (`read_file` over images/video/audio/PDF) and web search for fact-checking.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::ai::{extract_json_text, ApiError, ContentPart, ErrorKind, Usage};

pub const DEFAULT_MODEL: &str = "gemini-3.8-flash-medium";
pub const DEFAULT_ESCALATION_MODEL: &str = "gemini-4-hydrogen-medium";

#[derive(Debug, Clone)]
pub struct AntigravityStatus {
    pub agy_path: String,
    pub model: String,
    pub available_models: Vec<String>,
}

static AGY_BIN_CACHE: OnceLock<Mutex<Option<(Instant, Option<PathBuf>)>>> = OnceLock::new();
const AGY_BIN_TTL: Duration = Duration::from_secs(30);

pub fn invalidate_binary_cache() {
    if let Some(m) = AGY_BIN_CACHE.get() {
        if let Ok(mut g) = m.lock() {
            *g = None;
        }
    }
}

fn find_agy_binary_uncached() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("BOOKMARKMASTER_AGY") {
        let p = PathBuf::from(raw.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = if cfg!(windows) { "agy.exe" } else { "agy" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(local) = dirs::data_local_dir() {
        candidates.push(local.join("agy").join("bin").join(exe));
    }
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(dir) = exe_path.parent() {
            candidates.push(dir.join(exe));
        }
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Locates the official `agy` CLI binary (`BOOKMARKMASTER_AGY`, `%LOCALAPPDATA%\agy\bin\agy.exe`,
/// app folder, or `PATH`), cached for 30s so UI frames never scan `PATH`.
pub fn agy_binary() -> Option<PathBuf> {
    let cache = AGY_BIN_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cache.lock() {
        if let Some((ts, path)) = g.as_ref() {
            if ts.elapsed() < AGY_BIN_TTL {
                return path.clone();
            }
        }
    }
    let found = find_agy_binary_uncached();
    if let Ok(mut g) = cache.lock() {
        *g = Some((Instant::now(), found.clone()));
    }
    found
}

pub fn is_available() -> bool {
    agy_binary().is_some()
}

/// Opens an interactive terminal running `agy` so the user can complete or manage their
/// official Google Antigravity OAuth login in the browser.
pub fn launch_login_terminal() -> Result<(), String> {
    let bin = agy_binary().ok_or_else(|| {
        "Antigravity CLI (agy) tidak ditemukan. Pasang Antigravity CLI terlebih dahulu dari antigravity.google."
            .to_string()
    })?;
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args([
                "/C",
                "start",
                "Login Google Antigravity (OAuth)",
                &bin.display().to_string(),
            ])
            .spawn()
            .map_err(|e| format!("Gagal membuka terminal Antigravity: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = bin;
        Err("Peluncuran terminal login otomatis hanya tersedia di Windows; jalankan `agy` di terminal Anda.".into())
    }
}

/// Fetches the available model slugs reported by `agy models`.
pub async fn list_models() -> Result<Vec<String>, String> {
    let bin = agy_binary().ok_or_else(|| "Antigravity CLI (agy) tidak ditemukan.".to_string())?;
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let child = cmd
        .spawn()
        .map_err(|e| format!("Gagal menjalankan agy models: {e}"))?;
    let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .map_err(|_| "agy models timeout (20 detik)".to_string())?
        .map_err(|e| format!("agy models error: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let models = parse_models_output(&stdout);
    if models.is_empty() && !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("agy models gagal: {}", stderr.trim()));
    }
    Ok(models)
}

fn parse_models_output(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("Fetching") {
                return None;
            }
            let slug = trimmed.split('\t').next()?.trim();
            if slug.is_empty() || slug.contains(' ') {
                None
            } else {
                Some(slug.to_string())
            }
        })
        .collect()
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
pub struct AntigravityClient {
    bin: PathBuf,
    model: String,
}

impl AntigravityClient {
    pub fn new(model: &str) -> Result<Self, ApiError> {
        let bin = agy_binary().ok_or_else(|| {
            ApiError::new(
                "Antigravity",
                ErrorKind::Auth,
                None,
                "Antigravity CLI (agy) tidak ditemukan. Pasang dari antigravity.google lalu login dengan `agy`.",
            )
        })?;
        let m = model.trim();
        let model = if m.is_empty() {
            DEFAULT_MODEL.to_string()
        } else {
            m.to_string()
        };
        Ok(Self { bin, model })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub async fn test_connection(&self) -> Result<AntigravityStatus, ApiError> {
        invalidate_binary_cache();
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "ok": { "type": "boolean" } },
            "required": ["ok"]
        });
        let parts = vec![ContentPart::Text(
            "Reply ONLY with {\"ok\": true} to verify connection.".into(),
        )];
        let (v, _, _, _) = self
            .chat_json(
                "",
                "You are a concise helper. Return strictly valid JSON matching the schema.",
                &parts,
                "connectivity_check",
                &schema,
                false,
                0,
            )
            .await?;
        if !v["ok"].as_bool().unwrap_or(false) {
            return Err(ApiError::new(
                "Antigravity",
                ErrorKind::Invalid,
                None,
                "Model Antigravity membalas tetapi format JSON tidak sesuai.",
            ));
        }
        let available_models = list_models().await.unwrap_or_default();
        Ok(AntigravityStatus {
            agy_path: self.bin.display().to_string(),
            model: self.model.clone(),
            available_models,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn chat_json(
        &self,
        model: &str,
        system: &str,
        parts: &[ContentPart],
        _schema_name: &str,
        schema: &Value,
        web: bool,
        _max_results: u32,
    ) -> Result<(Value, String, Usage, Vec<String>), ApiError> {
        let eff_model = if model.trim().is_empty() {
            self.model.as_str()
        } else {
            model.trim()
        };

        let tmp_dir = std::env::temp_dir().join(format!("bm_agy_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp_dir).map_err(|e| {
            ApiError::new("Antigravity", ErrorKind::Transient, None, format!("buat dir temp: {e}"))
        })?;
        let _guard = TempDirGuard(tmp_dir.clone());

        let schema_path = tmp_dir.join("schema.json");
        let schema_bytes = serde_json::to_vec(schema).map_err(|e| {
            ApiError::new("Antigravity", ErrorKind::Invalid, None, format!("serialisasi skema: {e}"))
        })?;
        std::fs::write(&schema_path, schema_bytes).map_err(|e| {
            ApiError::new("Antigravity", ErrorKind::Transient, None, format!("tulis skema: {e}"))
        })?;

        // Gather prompt text and local media paths (read via agy's multimodal `read_file`)
        let mut text_blocks: Vec<String> = Vec::new();
        let mut media_paths: Vec<PathBuf> = Vec::new();
        let mut add_dirs: BTreeSet<PathBuf> = BTreeSet::new();

        for part in parts {
            match part {
                ContentPart::Text(t) => text_blocks.push(t.clone()),
                ContentPart::LocalMedia { path, .. } => {
                    let p = PathBuf::from(path);
                    if p.is_file() {
                        if let Some(parent) = p.parent() {
                            add_dirs.insert(parent.to_path_buf());
                        }
                        media_paths.push(p);
                    }
                }
                ContentPart::ImageDataUrl(_)
                | ContentPart::VideoDataUrl(_)
                | ContentPart::Audio { .. }
                | ContentPart::File { .. } => {}
            }
        }

        let mut full_prompt = String::new();
        full_prompt.push_str(system.trim());
        full_prompt.push_str("\n\n");
        if !media_paths.is_empty() {
            full_prompt.push_str(
                "FILE MEDIA LOKAL TERLAMPIR (WAJIB baca memakai tool `read_file` untuk menganalisis gambar/video/audio/PDF & teks OCR):\n",
            );
            for p in &media_paths {
                full_prompt.push_str(&format!("- {}\n", p.display()));
            }
            full_prompt.push('\n');
        }
        if web {
            full_prompt.push_str(
                "WAJIB gunakan tool `search_web` untuk mencari sumber pembanding terbaru sebelum menentukan verdict dan sertakan URL sumber asli di field `sources`.\n\n",
            );
        } else if media_paths.is_empty() {
            full_prompt.push_str(
                "Tidak perlu memanggil tool apa pun; langsung keluarkan JSON terstruktur sesuai skema.\n\n",
            );
        }
        full_prompt.push_str(
            "PENTING: Isi seluruh hasil analisis langsung pada JSON terstruktur sesuai skema. Jangan tulis teks naratif terpisah atau meta-komentar seperti 'telah membaca file'.\n\n",
        );
        full_prompt.push_str(&text_blocks.join("\n\n"));

        // Keep Windows argv well within 32KB CreateProcessW limits by spilling huge prompts to a temp file
        let prompt_arg = if full_prompt.len() > 14_000 {
            let prompt_file = tmp_dir.join("prompt.txt");
            std::fs::write(&prompt_file, &full_prompt).map_err(|e| {
                ApiError::new("Antigravity", ErrorKind::Transient, None, format!("tulis prompt: {e}"))
            })?;
            add_dirs.insert(tmp_dir.clone());
            format!(
                "Baca seluruh instruksi dan konten di {} menggunakan tool read_file, lalu isi seluruh JSON terstruktur sesuai skema tanpa meta-komentar.",
                prompt_file.display()
            )
        } else {
            full_prompt
        };

        // Scoped read-only permissions for this headless turn:
        // Note: `toolPermission: "strict"` prompts on EVERY tool including `read_file` even if
        // allowed, causing headless mode to auto-deny media reads. Use `"request-review"` with
        // `read_file(*)` for attached media/prompt reads (reliable across Windows drive letters
        // and paths with spaces) and explicit `deny` for all mutating / shell / browser / MCP tools.
        let mut allowed_rules: Vec<&str> = Vec::new();
        if !media_paths.is_empty() || !add_dirs.is_empty() {
            allowed_rules.push("read_file(*)");
        }
        let mut denied_rules: Vec<&str> = vec![
            "command(*)",
            "write_file(*)",
            "execute_url(*)",
            "download_url(*)",
            "mcp(*)",
        ];
        if web {
            allowed_rules.push("read_url(*)");
        } else {
            denied_rules.push("read_url(*)");
        }
        let settings_path = tmp_dir.join("settings.json");
        let settings_json = json!({
            "toolPermission": "request-review",
            "allowNonWorkspaceAccess": false,
            "disableSlashCommands": true,
            "permissions": {
                "allow": allowed_rules,
                "deny": denied_rules
            }
        });
        let _ = std::fs::write(
            &settings_path,
            serde_json::to_vec(&settings_json).unwrap_or_default(),
        );

        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.current_dir(&tmp_dir)
            .arg("--model")
            .arg(eff_model)
            .arg("--output-format")
            .arg("json")
            .arg("--json-schema")
            .arg(&schema_path)
            .arg("--settings")
            .arg(&settings_path)
            .arg("--disable-slash-commands")
            .arg("--print-timeout")
            .arg("180s");

        for dir in &add_dirs {
            cmd.arg("--add-dir").arg(dir);
        }
        cmd.arg("-p")
            .arg(&prompt_arg)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let child = cmd.spawn().map_err(|e| {
            ApiError::new("Antigravity", ErrorKind::Transient, None, format!("jalankan agy: {e}"))
        })?;
        let out = tokio::time::timeout(Duration::from_secs(210), child.wait_with_output())
            .await
            .map_err(|_| {
                ApiError::new(
                    "Antigravity",
                    ErrorKind::Transient,
                    None,
                    "Antigravity CLI timeout (210 detik).",
                )
            })?
            .map_err(|e| {
                ApiError::new("Antigravity", ErrorKind::Transient, None, format!("agy error: {e}"))
            })?;

        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();

        parse_agy_envelope(&stdout, &stderr, out.status.success())
    }
}

fn parse_agy_envelope(
    stdout: &str,
    stderr: &str,
    exit_ok: bool,
) -> Result<(Value, String, Usage, Vec<String>), ApiError> {
    let trimmed = stdout.trim();
    let envelope: Value = serde_json::from_str(trimmed).unwrap_or_else(|_| {
        // Sometimes diagnostics appear on preceding lines; try the last JSON object line
        trimmed
            .lines()
            .rev()
            .find_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .unwrap_or(Value::Null)
    });

    if envelope.is_null() {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().chars().take(320).collect::<String>()
        } else if !trimmed.is_empty() {
            trimmed.chars().take(320).collect::<String>()
        } else {
            "Antigravity CLI tidak mengembalikan output JSON.".into()
        };
        let kind = classify_agy_error(&msg);
        return Err(ApiError::new("Antigravity", kind, None, msg));
    }

    let status = envelope["status"].as_str().unwrap_or("");
    if !exit_ok || status != "SUCCESS" {
        let msg = envelope["error"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                let s = stderr.trim();
                (!s.is_empty()).then(|| s.chars().take(320).collect())
            })
            .unwrap_or_else(|| format!("Antigravity gagal (status={status})"));
        let kind = classify_agy_error(&msg);
        return Err(ApiError::new("Antigravity", kind, None, msg));
    }

    let usage = Usage {
        prompt_tokens: envelope
            .pointer("/usage/input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        output_tokens: envelope
            .pointer("/usage/output_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        // Covered by the user's Antigravity plan/credits (no separate per-token OpenRouter bill).
        reported_cost_usd: Some(0.0),
    };

    let response_str = envelope["response"].as_str().unwrap_or("");
    let value = if !envelope["structured_output"].is_null() {
        envelope["structured_output"].clone()
    } else if response_str.trim().is_empty() {
        let denied: Vec<&str> = envelope["denied_actions"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x["action"].as_str().or_else(|| x["display_name"].as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let detail = if !denied.is_empty() {
            format!(
                "Izin tool Antigravity ditolak di mode headless ({}).",
                denied.join(", ")
            )
        } else if !stderr.trim().is_empty() {
            stderr.trim().chars().take(280).collect::<String>()
        } else {
            "Antigravity mengembalikan respons kosong.".to_string()
        };
        return Err(ApiError::new("Antigravity", ErrorKind::Invalid, None, detail));
    } else {
        let cleaned = extract_json_text(response_str);
        serde_json::from_str::<Value>(cleaned).map_err(|e| {
            ApiError::new(
                "Antigravity",
                ErrorKind::Invalid,
                None,
                format!("JSON tidak valid dari Antigravity: {e}"),
            )
        })?
    };

    let raw_json = serde_json::to_string(&value).unwrap_or_else(|_| response_str.to_string());
    let citations = extract_http_urls(&value);
    Ok((value, raw_json, usage, citations))
}

fn classify_agy_error(msg: &str) -> ErrorKind {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("authentication required")
        || lower.contains("not authenticated")
        || lower.contains("unauthenticated")
        || lower.contains("sign in")
        || lower.contains("login")
    {
        ErrorKind::Auth
    } else if lower.contains("quota") || lower.contains("rate limit") || lower.contains("429") {
        ErrorKind::RateLimit
    } else if lower.contains("timeout") || lower.contains("connection") || lower.contains("network") {
        ErrorKind::Transient
    } else {
        ErrorKind::Invalid
    }
}

fn extract_http_urls(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = v.get("sources").and_then(Value::as_array) {
        for item in arr {
            if let Some(u) = item.as_str().map(str::trim) {
                if u.starts_with("http://") || u.starts_with("https://") {
                    if !out.iter().any(|x| x == u) {
                        out.push(u.to_string());
                    }
                }
            }
        }
    }
    out
}

pub fn format_path_short(path: &Path) -> String {
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_models_table() {
        let raw = "Fetching available models...\ngemini-3.8-flash-medium\tGemini 3.8 Flash (Medium)\nclaude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)\n";
        let list = parse_models_output(raw);
        assert_eq!(
            list,
            vec![
                "gemini-3.8-flash-medium".to_string(),
                "claude-sonnet-5-5-high".to_string()
            ]
        );
    }

    #[test]
    fn parses_agy_success_envelope_with_structured_output() {
        let env = json!({
            "conversation_id": "abc",
            "status": "SUCCESS",
            "response": "{\"ok\":true}\n",
            "structured_output": { "ok": true, "sources": ["https://example.com/fact"] },
            "usage": { "input_tokens": 1200, "output_tokens": 45 }
        })
        .to_string();
        let (v, _, usage, cites) = parse_agy_envelope(&env, "", true).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(usage.prompt_tokens, 1200);
        assert_eq!(usage.output_tokens, 45);
        assert_eq!(usage.reported_cost_usd, Some(0.0));
        assert_eq!(cites, vec!["https://example.com/fact".to_string()]);
    }

    #[test]
    fn maps_authentication_required_error_to_auth_kind() {
        let env = json!({
            "status": "ERROR",
            "error": "authentication required: run agy interactively first"
        })
        .to_string();
        let err = parse_agy_envelope(&env, "", false).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Auth);
        assert_eq!(err.provider, "Antigravity");
    }

    #[test]
    fn reports_denied_actions_cleanly() {
        let env = json!({
            "status": "SUCCESS",
            "response": "",
            "denied_actions": [{ "action": "read_file", "display_name": "ReadFile" }]
        })
        .to_string();
        let err = parse_agy_envelope(&env, "", true).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Invalid);
        assert!(err.message.contains("read_file"));
    }
}
