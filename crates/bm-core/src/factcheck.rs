//! Web-grounded hoax / misinformation fact-checking via AI web search (OpenRouter's `web`
//! plugin or the Antigravity CLI web search tool).
//!
//! The classifier only flags red-flags from the content itself. This module goes one step further:
//! it extracts the bookmark's core claims and asks a web-enabled model to compare them against
//! current reporting and official sources, returning a verdict plus citation URLs.

use serde_json::{json, Value};

use crate::ai::{ApiError, AiClient, ContentPart, ErrorKind};
use crate::classifier::{estimate_cost, RateLimiter};
use crate::model::{FactCheck, Item};
use crate::settings::Settings;

pub const VERDICTS: [&str; 4] = ["valid", "menyesatkan", "hoaks", "tidak_dapat_diverifikasi"];

pub struct FactCheckOutcome {
    pub fact: FactCheck,
    pub model_used: String,
    pub prompt_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "verdict": {
                "type": "string",
                "enum": VERDICTS,
                "description": "valid = klaim utama didukung sumber kredibel; menyesatkan = sebagian benar tetapi dipelintir/tanpa konteks/clickbait/kedaluwarsa; hoaks = klaim utama terbukti salah, fabrikasi, penipuan, atau sudah dibantah sumber resmi/cek fakta; tidak_dapat_diverifikasi = tidak ada sumber kredibel yang cukup untuk memastikan."
            },
            "summary": {
                "type": "string",
                "description": "2-4 kalimat penjelasan: klaim apa yang dicek, apa kata sumber kredibel, dan kesimpulannya."
            },
            "sources": {
                "type": "array",
                "items": { "type": "string" },
                "description": "URL sumber kredibel yang dipakai (media arus utama, situs resmi pemerintah/instansi, jurnal, atau situs cek fakta seperti turnbackhoax.id, cekfakta.com, komdigi.go.id)."
            }
        },
        "required": ["verdict", "summary", "sources"]
    })
}

fn system_prompt(lang: &str) -> String {
    format!(
        "Anda adalah pemeriksa fakta (fact-checker) profesional yang netral. Gunakan hasil pencarian web untuk memverifikasi klaim utama dari sebuah bookmark media sosial.\n\
Gunakan bahasa {lang}.\n\
Aturan:\n\
1. Identifikasi 1-3 klaim faktual utama, lalu bandingkan dengan sumber kredibel terbaru (media arus utama, situs resmi, jurnal ilmiah, dan situs cek fakta).\n\
2. Jangan memvonis 'hoaks' tanpa bukti bantahan yang jelas dari sumber kredibel. Jika bukti kurang, pilih 'tidak_dapat_diverifikasi'.\n\
3. Konten hiburan, opini pribadi, atau tutorial tanpa klaim fakta yang dipertanyakan boleh dinilai 'valid' dengan penjelasan singkat.\n\
4. Sertakan URL sumber yang benar-benar Anda gunakan. Jangan mengarang URL."
    )
}

fn context_for(item: &Item) -> String {
    let mut ctx = String::from("Bookmark yang perlu dicek faktanya:\n");
    let push = |ctx: &mut String, label: &str, val: Option<&str>| {
        if let Some(v) = val.map(str::trim).filter(|s| !s.is_empty()) {
            let short: String = v.chars().take(1800).collect();
            ctx.push_str(&format!("\n{label}: {short}"));
        }
    };
    push(&mut ctx, "Platform", Some(item.source.as_str()));
    push(&mut ctx, "URL", item.url.as_deref());
    push(&mut ctx, "Pembuat", item.uploader.as_deref().or(item.author.as_deref()));
    if let Some(ts) = item.saved_at {
        if let Some(dt) = chrono::DateTime::from_timestamp(ts, 0) {
            ctx.push_str(&format!("\nDisimpan pada: {}", dt.format("%Y-%m-%d")));
        }
    }
    push(&mut ctx, "Judul", item.title.as_deref());
    push(&mut ctx, "Ringkasan AI", item.summary.as_deref());
    if !item.key_points.is_empty() {
        ctx.push_str(&format!("\nPoin klaim: {}", item.key_points.join(" | ")));
    }
    push(&mut ctx, "Teks di layar (OCR)", item.ocr_text.as_deref());
    push(&mut ctx, "Transkrip", item.transcript_excerpt.as_deref());
    push(&mut ctx, "Teks asli postingan", item.text.as_deref());
    push(&mut ctx, "Red-flag dari klasifikasi awal", item.credibility_reason.as_deref());
    ctx
}

pub async fn fact_check_item(
    client: &AiClient,
    limiter: &RateLimiter,
    item: &Item,
    settings: &Settings,
) -> Result<FactCheckOutcome, ApiError> {
    let requested = if settings.fact_check_model.trim().is_empty() {
        settings.escalation_model.trim()
    } else {
        settings.fact_check_model.trim()
    };
    let model = client.resolve_model(requested);
    let system = system_prompt(&settings.output_language);
    let parts = vec![ContentPart::Text(context_for(item))];

    limiter.acquire(settings.requests_per_minute).await;
    let (val, _raw, usage, citations) = client
        .chat_json_web(
            &model,
            &system,
            &parts,
            "bookmark_fact_check",
            &schema(),
            settings.fact_check_max_results,
        )
        .await?;

    let mut fact: FactCheck = serde_json::from_value(val).map_err(|e| {
        ApiError::new(
            "AI",
            ErrorKind::Invalid,
            None,
            format!("struktur JSON cek fakta tidak cocok: {e}"),
        )
    })?;
    let v = fact.verdict.trim().to_lowercase();
    fact.verdict = if VERDICTS.contains(&v.as_str()) {
        v
    } else {
        "tidak_dapat_diverifikasi".into()
    };
    // Prefer real citations returned by the web plugin, then model-listed URLs.
    let mut sources: Vec<String> = Vec::new();
    for u in citations.into_iter().chain(fact.sources.drain(..)) {
        let u = u.trim().to_string();
        if u.starts_with("http") && !sources.contains(&u) {
            sources.push(u);
        }
    }
    sources.truncate(8);
    fact.sources = sources;

    Ok(FactCheckOutcome {
        fact,
        model_used: format!("{} + web", client.label_model(&model)),
        prompt_tokens: usage.prompt_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: estimate_cost(usage, settings),
    })
}

// -----------------------------------------------------------------------------
// Fast, ultra-cheap text-only batch hoax screening for legacy bookmarks
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Deserialize)]
pub struct CredibilityHit {
    pub id: i64,
    pub credibility: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct BatchCredibilityResponse {
    results: Vec<CredibilityHit>,
}

pub struct BatchScreenOutcome {
    pub hits: Vec<CredibilityHit>,
    pub model_used: String,
    pub prompt_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

fn batch_screen_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "results": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "id": { "type": "integer" },
                        "credibility": {
                            "type": "string",
                            "enum": crate::model::CREDIBILITY_VALUES
                        },
                        "reason": {
                            "type": "string",
                            "description": "1 kalimat singkat alasan penilaian jika ada red-flag; kosongkan jika bukan_klaim."
                        }
                    },
                    "required": ["id", "credibility", "reason"]
                }
            }
        },
        "required": ["results"]
    })
}

fn parse_batch_credibility(val: Value) -> Result<Vec<CredibilityHit>, ApiError> {
    let parsed: BatchCredibilityResponse = serde_json::from_value(val).map_err(|e| {
        ApiError::new(
            "AI",
            ErrorKind::Invalid,
            None,
            format!("struktur JSON pemindaian hoaks batch tidak cocok: {e}"),
        )
    })?;
    Ok(parsed
        .results
        .into_iter()
        .map(|mut h| {
            let c = h.credibility.trim().to_lowercase();
            h.credibility = if crate::model::CREDIBILITY_VALUES.contains(&c.as_str()) {
                c
            } else {
                "bukan_klaim".into()
            };
            h.reason = h.reason.trim().to_string();
            h
        })
        .collect())
}

/// Screens a batch of already-classified bookmarks (text/summary/key_points/OCR only — zero media
/// upload) to populate `credibility` & `credibility_reason` cheaply and fast.
pub async fn screen_credibility_batch(
    client: &AiClient,
    limiter: &RateLimiter,
    items: &[Item],
    settings: &Settings,
) -> Result<BatchScreenOutcome, ApiError> {
    let model = client.resolve_model(&settings.model);
    let system = format!(
        "Anda adalah penyaring red-flag misinformasi/hoaks untuk arsip bookmark media sosial.\n\
Gunakan bahasa {} untuk field `reason`.\n\
Untuk SETIAP bookmark dalam daftar JSON berikut, tentukan `credibility`:\n\
- `bukan_klaim`: hiburan, meme, tutorial teknis, kode, resep, desain, opini, catatan pribadi tanpa klaim berita/fakta meragukan.\n\
- `wajar`: klaim faktual normal yang masuk akal atau jelas berasal dari sumber resmi/kredibel.\n\
- `belum_terverifikasi`: klaim berita, politik, kesehatan, keuangan, atau sains tanpa sumber resmi jelas.\n\
- `curiga_hoaks`: ada ciri kuat hoaks/penipuan (catut nama instansi/tokoh, link hadiah/bansos/lowongan palsu, investasi cuan pasti, obat ajaib, clickbait ekstrem, deepfake/AI palsu, ajakan 'sebarkan segera').\n\
Wajib kembalikan hasil untuk setiap `id` yang diberikan.",
        settings.output_language
    );

    let payload: Vec<Value> = items
        .iter()
        .map(|it| {
            let clip = |opt: Option<&str>, max: usize| -> String {
                opt.map(str::trim)
                    .unwrap_or("")
                    .chars()
                    .take(max)
                    .collect()
            };
            json!({
                "id": it.id,
                "platform": it.source,
                "category": it.category.as_deref().unwrap_or(""),
                "content_type": it.content_type.as_deref().unwrap_or(""),
                "title": clip(it.title.as_deref(), 160),
                "summary": clip(it.summary.as_deref(), 450),
                "key_points": it.key_points.iter().take(4).cloned().collect::<Vec<_>>(),
                "ocr_text": clip(it.ocr_text.as_deref(), 260),
                "original_text": clip(it.text.as_deref(), 320),
            })
        })
        .collect();

    let prompt = format!(
        "Pindai daftar bookmark berikut dan keluarkan JSON sesuai skema:\n{}",
        serde_json::to_string(&payload).unwrap_or_else(|_| "[]".into())
    );
    let parts = vec![ContentPart::Text(prompt)];

    limiter.acquire(settings.requests_per_minute).await;
    let (val, _raw, usage) = client
        .chat_json(&model, &system, &parts, "bookmark_hoax_batch_screen", &batch_screen_schema())
        .await?;

    let hits = parse_batch_credibility(val)?;
    Ok(BatchScreenOutcome {
        hits,
        model_used: client.label_model(&model),
        prompt_tokens: usage.prompt_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: estimate_cost(usage, settings),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::model::{Classification, MediaKind, NewItem, Source};

    #[test]
    fn legacy_unscreened_query_and_save_credibility_preserve_classification() {
        let db = Db::open_in_memory().unwrap();
        let item = NewItem {
            source: Source::WhatsApp,
            source_key: "wa:legacy-1".into(),
            url: None,
            text: Some("Bansos tunai 5 juta klik link ini segera sebelum ditutup!".into()),
            author: Some("Grup Keluarga".into()),
            saved_at: Some(1_760_000_000),
            media_kind: MediaKind::Text,
            local_media: vec![],
            collection: Some("Keluarga".into()),
        };
        db.insert_items(&[item], None).unwrap();

        // Simulate legacy classification before hoax screening existed (credibility = "")
        let cls = Classification {
            category: "Berita".into(),
            summary: "Pesan berantai menawarkan bansos 5 juta lewat tautan.".into(),
            confidence: 0.88,
            ..Default::default()
        };
        db.save_classification(1, &cls, "xiaomi/mimo-v2.6-pro", "{}", true)
            .unwrap();

        assert_eq!(db.count_unscreened_credibility(None), 1);
        assert_eq!(db.count_unscreened_credibility(Some("Berita")), 1);
        assert_eq!(db.count_unscreened_credibility(Some("Teknologi & AI")), 0);
        assert_eq!(db.unscreened_credibility_items(None).len(), 1);

        // Save credibility via lightweight scan
        db.save_credibility(1, "curiga_hoaks", "Iming-iming bansos tunai lewat link tidak resmi.")
            .unwrap();

        assert_eq!(db.count_unscreened_credibility(None), 0);
        assert_eq!(db.count_suspicious(), 1);
        let loaded = db.get_item(1).unwrap();
        assert_eq!(loaded.summary.as_deref(), Some("Pesan berantai menawarkan bansos 5 juta lewat tautan."));
        assert_eq!(loaded.category.as_deref(), Some("Berita"));
        assert_eq!(loaded.credibility.as_deref(), Some("curiga_hoaks"));
    }

    #[test]
    fn parses_batch_credibility_and_normalizes_unknown_values() {
        let raw = json!({
            "results": [
                { "id": 10, "credibility": "CURIGA_HOAKS", "reason": "Catut nama bank" },
                { "id": 11, "credibility": "invalid_label", "reason": "" }
            ]
        });
        let hits = parse_batch_credibility(raw).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].credibility, "curiga_hoaks");
        assert_eq!(hits[1].credibility, "bukan_klaim");
    }
}

