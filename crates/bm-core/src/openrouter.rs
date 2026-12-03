//! OpenRouter REST client (`/api/v1/chat/completions`, `/api/v1/embeddings`, `/api/v1/models`,
//! `/api/v1/auth/key`) with full multimodal support: Video (`video_url`), Image (`image_url`),
//! Audio (`input_audio`), PDF (`file`), and Text.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};

pub const BASE: &str = "https://openrouter.ai/api/v1";
const APP_REFERER: &str = "https://github.com/masterputra169/BookmarkMaster";
const APP_TITLE: &str = "BookmarkMaster";

static SHARED_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn shared_http_client() -> reqwest::Client {
    SHARED_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .pool_max_idle_per_host(16)
                .pool_idle_timeout(Duration::from_secs(90))
                .tcp_nodelay(true)
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(300))
                .user_agent(concat!("BookmarkMaster/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("reqwest client")
        })
        .clone()
}

pub use crate::ai::{ApiError, ContentPart, ErrorKind, Usage};

fn err(kind: ErrorKind, status: Option<u16>, message: impl Into<String>) -> ApiError {
    ApiError::new("OpenRouter", kind, status, message)
}

#[derive(Debug, Clone)]
pub struct KeyInfo {
    pub label: Option<String>,
    pub usage_usd: f64,
    pub limit_usd: Option<f64>,
    pub is_free_tier: bool,
    pub model_count: usize,
    pub sample_models: Vec<String>,
}



#[derive(Clone)]
pub struct OpenRouter {
    http: reqwest::Client,
    key: String,
    base: String,
}

impl OpenRouter {
    pub fn new(api_key: &str) -> Self {
        Self::with_base(api_key, BASE)
    }

    pub fn with_base(api_key: &str, base: &str) -> Self {
        Self {
            http: shared_http_client(),
            key: api_key.trim().to_string(),
            base: base.trim_end_matches('/').to_string(),
        }
    }

    async fn send_json<F>(&self, build: F) -> Result<Value, ApiError>
    where
        F: Fn() -> reqwest::RequestBuilder,
    {
        let mut delay = Duration::from_secs(2);
        let mut last: Option<ApiError> = None;
        for attempt in 0..4 {
            if attempt > 0 {
                let wait = last.as_ref().and_then(|e| e.retry_after).unwrap_or(delay);
                tokio::time::sleep(wait).await;
                delay = (delay * 2).min(Duration::from_secs(45));
            }
            let resp = match build()
                .bearer_auth(&self.key)
                .header("HTTP-Referer", APP_REFERER)
                .header("X-Title", APP_TITLE)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    last = Some(err(ErrorKind::Transient, None, format!("jaringan: {e}")));
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let retry_after_hdr = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|s| Duration::from_secs_f64(s.clamp(1.0, 120.0)));
            let text = resp.text().await.unwrap_or_default();
            let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if (200..300).contains(&status) {
                if let Some(eobj) = body.get("error") {
                    let msg = eobj["message"].as_str().unwrap_or("error OpenRouter").to_string();
                    let code = eobj["code"].as_u64().map(|n| n as u16);
                    return Err(err(ErrorKind::Invalid, code, msg));
                }
                return Ok(body);
            }
            let msg = body
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| text.chars().take(320).collect());
            match status {
                429 => {
                    let mut e = err(ErrorKind::RateLimit, Some(status), msg);
                    e.retry_after = retry_after_hdr;
                    last = Some(e);
                }
                500 | 502 | 503 | 504 => last = Some(err(ErrorKind::Transient, Some(status), msg)),
                401 | 402 | 403 => return Err(err(ErrorKind::Auth, Some(status), msg)),
                _ => return Err(err(ErrorKind::Invalid, Some(status), msg)),
            }
        }
        Err(last.unwrap_or_else(|| err(ErrorKind::Transient, None, "gagal setelah beberapa percobaan")))
    }

    /// Tests the OpenRouter API key (`/auth/key`) and fetches sample multimodal models (`/models`).
    pub async fn test_connection(&self) -> Result<KeyInfo, ApiError> {
        let key_url = format!("{}/auth/key", self.base);
        let key_body = self.send_json(|| self.http.get(&key_url)).await?;
        let data = &key_body["data"];
        let label = data["label"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let usage_usd = data["usage"].as_f64().unwrap_or(0.0);
        let limit_usd = data["limit"].as_f64();
        let is_free_tier = data["is_free_tier"].as_bool().unwrap_or(false);

        let models_url = format!("{}/models", self.base);
        let models_body = self.send_json(|| self.http.get(&models_url)).await.unwrap_or(Value::Null);
        let all_models: Vec<String> = models_body["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| m["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let sample_models = all_models
            .iter()
            .filter(|id| {
                id.starts_with("google/gemini")
                    || id.starts_with("openai/gpt-4o")
                    || id.starts_with("qwen/qwen2.5-vl")
            })
            .take(5)
            .cloned()
            .collect();

        Ok(KeyInfo {
            label,
            usage_usd,
            limit_usd,
            is_free_tier,
            model_count: all_models.len(),
            sample_models,
        })
    }

    /// Encodes a local media file into the right OpenRouter multimodal `ContentPart`.
    pub async fn media_part(&self, path: &Path, mime: &str) -> Result<ContentPart, ApiError> {
        crate::ai::encode_media(path, mime).await
    }

    /// Calls `/chat/completions` requesting strict JSON schema; automatically falls back to
    /// `json_object` mode if the chosen OpenRouter model does not support `json_schema`.
    pub async fn chat_json(
        &self,
        model: &str,
        system: &str,
        parts: &[ContentPart],
        schema_name: &str,
        schema: &Value,
    ) -> Result<(Value, String, Usage), ApiError> {
        let (v, raw, usage, _) = self
            .chat_json_ext(model, system, parts, schema_name, schema, None)
            .await?;
        Ok((v, raw, usage))
    }

    /// Same as [`chat_json`] but enables OpenRouter's real-time **Web Search plugin**
    /// (`plugins: [{ id: "web" }]`) and returns the cited source URLs (`url_citation` annotations).
    pub async fn chat_json_web(
        &self,
        model: &str,
        system: &str,
        parts: &[ContentPart],
        schema_name: &str,
        schema: &Value,
        max_results: u32,
    ) -> Result<(Value, String, Usage, Vec<String>), ApiError> {
        let plugins = json!([{ "id": "web", "max_results": max_results.clamp(1, 10) }]);
        self.chat_json_ext(model, system, parts, schema_name, schema, Some(plugins))
            .await
    }

    async fn chat_json_ext(
        &self,
        model: &str,
        system: &str,
        parts: &[ContentPart],
        schema_name: &str,
        schema: &Value,
        plugins: Option<Value>,
    ) -> Result<(Value, String, Usage, Vec<String>), ApiError> {
        let url = format!("{}/chat/completions", self.base);
        let content_arr: Vec<Value> = parts.iter().map(ContentPart::to_json).collect();

        let mut body_strict = json!({
            "model": model.trim(),
            "temperature": 0.2,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": content_arr }
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": schema_name,
                    "strict": true,
                    "schema": schema
                }
            }
        });
        if let Some(p) = &plugins {
            body_strict["plugins"] = p.clone();
        }

        let resp = match self.send_json(|| self.http.post(&url).json(&body_strict)).await {
            Ok(v) => v,
            Err(e)
                if e.status == Some(400)
                    && (e.message.contains("response_format")
                        || e.message.contains("json_schema")
                        || e.message.contains("strict")) =>
            {
                let fallback_sys = format!(
                    "{system}\n\nWAJIB keluarkan HANYA objek JSON valid sesuai skema berikut (tanpa markdown/penjelasan):\n{}",
                    serde_json::to_string(schema).unwrap_or_default()
                );
                let mut body_obj = json!({
                    "model": model.trim(),
                    "temperature": 0.2,
                    "messages": [
                        { "role": "system", "content": fallback_sys },
                        { "role": "user", "content": content_arr }
                    ],
                    "response_format": { "type": "json_object" }
                });
                if let Some(p) = &plugins {
                    body_obj["plugins"] = p.clone();
                }
                self.send_json(|| self.http.post(&url).json(&body_obj)).await?
            }
            Err(e) => return Err(e),
        };

        let usage = Usage {
            prompt_tokens: resp.pointer("/usage/prompt_tokens").and_then(Value::as_i64).unwrap_or(0),
            output_tokens: resp.pointer("/usage/completion_tokens").and_then(Value::as_i64).unwrap_or(0),
            reported_cost_usd: resp.pointer("/usage/cost").and_then(Value::as_f64),
        };

        let choice = &resp["choices"][0];
        let finish = choice["finish_reason"].as_str().unwrap_or("");
        let text = extract_assistant_text(&choice["message"]["content"]);
        if text.trim().is_empty() {
            let kind = if finish == "content_filter" {
                ErrorKind::Blocked
            } else {
                ErrorKind::Invalid
            };
            return Err(err(kind, None, format!("respon kosong (finish_reason={finish})")));
        }

        let cleaned = strip_fences(&text);
        let value: Value = serde_json::from_str(cleaned)
            .map_err(|e| err(ErrorKind::Invalid, None, format!("JSON tidak valid dari model: {e}")))?;
        let mut citations: Vec<String> = Vec::new();
        if let Some(anns) = choice["message"]["annotations"].as_array() {
            for a in anns {
                if let Some(u) = a
                    .pointer("/url_citation/url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|u| u.starts_with("http"))
                {
                    if !citations.iter().any(|c| c == u) {
                        citations.push(u.to_string());
                    }
                }
            }
        }
        Ok((value, cleaned.to_string(), usage, citations))
    }

    /// Batch embeddings via OpenRouter `POST /api/v1/embeddings`.
    pub async fn embed_batch(&self, model: &str, texts: &[String], dims: u32) -> Result<(Vec<Vec<f32>>, Usage), ApiError> {
        let url = format!("{}/embeddings", self.base);
        let mut out = Vec::with_capacity(texts.len());
        let mut total_usage = Usage::default();
        let mut total_cost = 0.0f64;
        let mut has_cost = false;

        for chunk in texts.chunks(64) {
            let inputs: Vec<String> = chunk
                .iter()
                .map(|t| t.chars().take(6000).collect())
                .collect();
            let mut body = json!({
                "model": model.trim(),
                "input": inputs,
                "dimensions": dims
            });
            let resp = match self.send_json(|| self.http.post(&url).json(&body)).await {
                Ok(v) => v,
                Err(e) if e.status == Some(400) && e.message.to_lowercase().contains("dimensions") => {
                    body.as_object_mut().map(|m| m.remove("dimensions"));
                    self.send_json(|| self.http.post(&url).json(&body)).await?
                }
                Err(e) => return Err(e),
            };
            total_usage.prompt_tokens += resp.pointer("/usage/prompt_tokens").and_then(Value::as_i64).unwrap_or(0);
            if let Some(c) = resp.pointer("/usage/cost").and_then(Value::as_f64) {
                total_cost += c;
                has_cost = true;
            }
            let data = resp["data"]
                .as_array()
                .ok_or_else(|| err(ErrorKind::Invalid, None, "respon embedding tidak valid"))?;
            let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
            for (pos, item) in data.iter().enumerate() {
                let idx = item["index"].as_u64().map(|n| n as usize).unwrap_or(pos);
                let vec: Vec<f32> = item["embedding"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect())
                    .unwrap_or_default();
                indexed.push((idx, vec));
            }
            indexed.sort_by_key(|(i, _)| *i);
            if indexed.len() != chunk.len() {
                return Err(err(ErrorKind::Invalid, None, "jumlah embedding tidak cocok"));
            }
            for (_, v) in indexed {
                out.push(v);
            }
        }
        if has_cost {
            total_usage.reported_cost_usd = Some(total_cost);
        }
        Ok((out, total_usage))
    }
}

fn extract_assistant_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        return arr
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

pub fn strip_fences(s: &str) -> &str {
    crate::ai::extract_json_text(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_multimodal_parts_in_openrouter_format() {
        let img = ContentPart::ImageDataUrl("data:image/jpeg;base64,AA==".into());
        assert_eq!(img.to_json()["type"], "image_url");
        assert_eq!(img.to_json()["image_url"]["url"], "data:image/jpeg;base64,AA==");

        let vid = ContentPart::VideoDataUrl("data:video/mp4;base64,BB==".into());
        assert_eq!(vid.to_json()["type"], "video_url");
        assert_eq!(vid.to_json()["video_url"]["url"], "data:video/mp4;base64,BB==");

        let aud = ContentPart::Audio {
            data_b64: "CC==".into(),
            format: "ogg".into(),
        };
        assert_eq!(aud.to_json()["type"], "input_audio");
        assert_eq!(aud.to_json()["input_audio"]["format"], "ogg");
    }

    #[test]
    fn strips_json_code_fences() {
        assert_eq!(strip_fences("```json\n{\"ok\":true}\n```"), "{\"ok\":true}");
        assert_eq!(strip_fences("{\"ok\":true}"), "{\"ok\":true}");
    }
}
