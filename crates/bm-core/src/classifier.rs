//! Multimodal AI classifier backed by OpenRouter or the official Antigravity CLI
//! (video + audio + image + PDF + text).
//! Supports both standard concise indexing and **Deep Second Brain** extraction
//! (`key_points`, `actionable_steps`, `entities`, `ocr_text`, `when_useful`, detailed transcript).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::ai::{ApiError, AiClient, ContentPart, ErrorKind, Usage};
use crate::db::Db;
use crate::model::{mime_for_path, Classification, Item};
use crate::settings::Settings;

/// Cooperative RPM pacer shared across all classify workers.
pub struct RateLimiter {
    next_slot: Mutex<Instant>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimiter {
    pub fn new() -> Self {
        Self {
            next_slot: Mutex::new(Instant::now()),
        }
    }

    pub async fn acquire(&self, rpm: u32) {
        let interval = Duration::from_secs_f64(60.0 / rpm.max(1) as f64);
        let wait_until = {
            let mut guard = self.next_slot.lock().await;
            let now = Instant::now();
            let slot = if *guard > now { *guard } else { now };
            *guard = slot + interval;
            slot
        };
        let now = Instant::now();
        if wait_until > now {
            tokio::time::sleep(wait_until - now).await;
        }
    }
}

pub fn classification_schema(deep: bool) -> Value {
    let mut schema = base_classification_schema(deep);
    if let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        props.insert(
            "credibility".into(),
            json!({
                "type": "string",
                "enum": crate::model::CREDIBILITY_VALUES,
                "description": "Penilaian red-flag misinformasi. 'bukan_klaim' = hiburan/tutorial/opini/catatan pribadi tanpa klaim fakta. 'wajar' = klaim faktual yang masuk akal dan menyebut sumber jelas. 'belum_terverifikasi' = klaim berita/kesehatan/keuangan/politik/sains tanpa sumber resmi. 'curiga_hoaks' = ada ciri kuat hoaks/penipuan (klaim sensasional, clickbait ekstrem, iming-iming hadiah/cuan instan, catut nama instansi, 'sebarkan sebelum dihapus', kemungkinan deepfake/AI-generated, bertentangan dengan konsensus ilmiah)."
            }),
        );
        props.insert(
            "credibility_reason".into(),
            json!({
                "type": "string",
                "description": "1 kalimat alasan penilaian credibility (sebutkan red-flag spesifik yang terlihat). Kosongkan jika 'bukan_klaim'."
            }),
        );
    }
    if let Some(req) = schema.get_mut("required").and_then(Value::as_array_mut) {
        req.push(json!("credibility"));
        req.push(json!("credibility_reason"));
    }
    schema
}

fn base_classification_schema(deep: bool) -> Value {
    if deep {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "category": {
                    "type": "string",
                    "description": "Nama kategori utama yang singkat (1-3 kata). Pakai kategori yang sudah ada jika cocok, atau buat kategori baru yang rapi jika benar-benar topik berbeda."
                },
                "is_new_category": { "type": "boolean" },
                "category_description": {
                    "type": "string",
                    "description": "Deskripsi singkat 1 kalimat tentang cakupan kategori."
                },
                "subcategory": {
                    "type": "string",
                    "description": "Sub-topik spesifik dari konten."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "4 sampai 8 kata kunci relevan (huruf kecil)."
                },
                "summary": {
                    "type": "string",
                    "description": "Ringkasan padat namun komprehensif (2-4 kalimat) yang mencakup inti pengetahuan dari visual, audio/ucapan, dan teks."
                },
                "content_type": {
                    "type": "string",
                    "description": "Jenis konten, misal: tutorial, panduan, alat/tool, berita, review, resep, tips, kutipan, hiburan, referensi, catatan, promosi."
                },
                "language": {
                    "type": "string",
                    "description": "Kode bahasa utama konten, misal: id, en, zh, ja, ko, mixed."
                },
                "visual_description": {
                    "type": "string",
                    "description": "Penjelasan detail elemen visual penting (adegan video, UI, diagram, objek, screenshot). Kosongkan jika hanya teks."
                },
                "audio_description": {
                    "type": "string",
                    "description": "Penjelasan suara/narasi/musik/penjelasan lisan dalam video atau audio. Kosongkan jika tidak ada audio."
                },
                "transcript_excerpt": {
                    "type": "string",
                    "description": "Transkrip atau rangkuman lengkap inti ucapan penting dalam video/audio (hingga 1200 karakter)."
                },
                "key_points": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "3 sampai 8 poin pengetahuan inti, fakta penting, angka, atau insight yang layak diingat di Second Brain."
                },
                "actionable_steps": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Langkah-langkah konkret, perintah CLI, kode, resep, atau cara pakai yang disebut di konten. Kosongkan array jika konten tidak bersifat prosedural."
                },
                "entities": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Daftar entitas penting: nama aplikasi/tool, repo GitHub, library, model AI, produk, brand, atau tokoh yang disebut/tampil di layar."
                },
                "ocr_text": {
                    "type": "string",
                    "description": "Teks penting yang terbaca di gambar/screenshot/layar video (perintah terminal, kode, URL, daftar fitur, harga, prompt). Kosongkan jika tidak ada teks visual."
                },
                "when_useful": {
                    "type": "string",
                    "description": "1 kalimat menjelaskan kapan atau untuk masalah apa pengetahuan dari bookmark ini berguna bagi pengguna atau AI Agent."
                },
                "confidence": {
                    "type": "number",
                    "description": "Tingkat keyakinan klasifikasi antara 0.0 dan 1.0."
                },
                "sensitive": {
                    "type": "boolean",
                    "description": "True jika konten sensitif/NSFW."
                }
            },
            "required": [
                "category",
                "is_new_category",
                "category_description",
                "subcategory",
                "tags",
                "summary",
                "content_type",
                "language",
                "visual_description",
                "audio_description",
                "transcript_excerpt",
                "key_points",
                "actionable_steps",
                "entities",
                "ocr_text",
                "when_useful",
                "confidence",
                "sensitive"
            ]
        })
    } else {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "category": { "type": "string" },
                "is_new_category": { "type": "boolean" },
                "category_description": { "type": "string" },
                "subcategory": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "summary": { "type": "string" },
                "content_type": { "type": "string" },
                "language": { "type": "string" },
                "visual_description": { "type": "string" },
                "audio_description": { "type": "string" },
                "transcript_excerpt": { "type": "string" },
                "confidence": { "type": "number" },
                "sensitive": { "type": "boolean" }
            },
            "required": [
                "category", "is_new_category", "category_description", "subcategory",
                "tags", "summary", "content_type", "language", "visual_description",
                "audio_description", "transcript_excerpt", "confidence", "sensitive"
            ]
        })
    }
}

pub struct ClassifyOutcome {
    pub classification: Classification,
    pub raw_json: String,
    pub deep: bool,
    pub model_used: String,
    pub escalated_reason: Option<String>,
    pub prompt_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
}

fn parse_classification(val: Value) -> Result<Classification, ApiError> {
    let mut cl: Classification = serde_json::from_value(val).map_err(|e| {
        ApiError::new(
            "AI",
            ErrorKind::Invalid,
            None,
            format!("struktur JSON klasifikasi tidak cocok: {e}"),
        )
    })?;
    cl.confidence = cl.confidence.clamp(0.0, 1.0);
    cl.tags = cl
        .tags
        .into_iter()
        .map(|t| t.trim().trim_start_matches('#').to_lowercase())
        .filter(|t| !t.is_empty())
        .take(10)
        .collect();
    cl.key_points.retain(|s| !s.trim().is_empty());
    cl.actionable_steps.retain(|s| !s.trim().is_empty());
    cl.entities.retain(|s| !s.trim().is_empty());
    let cred = cl.credibility.trim().to_lowercase();
    cl.credibility = if crate::model::CREDIBILITY_VALUES.contains(&cred.as_str()) {
        cred
    } else {
        "bukan_klaim".into()
    };
    Ok(cl)
}

pub(crate) fn estimate_cost(usage: Usage, settings: &Settings) -> f64 {
    usage.reported_cost_usd.unwrap_or_else(|| {
        (usage.prompt_tokens as f64 / 1_000_000.0) * settings.price_input_per_m
            + (usage.output_tokens as f64 / 1_000_000.0) * settings.price_output_per_m
    })
}

pub async fn classify_item(
    client: &AiClient,
    db: &Arc<Db>,
    limiter: &RateLimiter,
    item: &Item,
    settings: &Settings,
    model_override: Option<&str>,
) -> Result<ClassifyOutcome, ApiError> {
    let existing = db.categories_for_prompt(40);
    let deep = settings.deep_brain_mode;
    let system = build_system_prompt(&settings.output_language, &existing, deep);
    // Effective primary + escalation model ids for the active provider.
    let (primary_model, escalation_model) = client.resolve_models(settings);

    let mut parts: Vec<ContentPart> = Vec::new();
    let max_bytes = settings.max_upload_mb * 1024 * 1024;
    let mut attached_count = 0usize;
    let mut has_document = false;
    let mut media_notes: Vec<String> = Vec::new();

    for path_str in &item.local_media {
        let p = Path::new(path_str);
        if !p.is_file() {
            continue;
        }
        let mime = mime_for_path(path_str);
        if mime == "application/octet-stream" {
            continue;
        }
        let Ok(meta) = std::fs::metadata(p) else {
            continue;
        };
        if meta.len() == 0 {
            continue;
        }
        if mime.starts_with("image/") && attached_count >= settings.max_images_per_item {
            continue;
        }

        if mime.starts_with("video/") && !client.supports_video() {
            media_notes.push("Video tidak didukung oleh provider aktif; klasifikasi dari metadata & teks.".into());
            continue;
        }
        if mime.starts_with("audio/") && !client.supports_audio() {
            media_notes.push("Audio tidak didukung oleh provider aktif; klasifikasi dari metadata & teks.".into());
            continue;
        }
        if meta.len() > max_bytes {
            media_notes.push(format!(
                "File {} melebihi batas {} MB ({:.1} MB), diklasifikasi dari teks/metadata.",
                p.file_name().and_then(|s| s.to_str()).unwrap_or("media"),
                settings.max_upload_mb,
                meta.len() as f64 / (1024.0 * 1024.0),
            ));
            continue;
        }
        if mime == "application/pdf" {
            if !client.supports_pdf() {
                media_notes.push("PDF tidak didukung oleh provider aktif; klasifikasi dari teks/metadata.".into());
                continue;
            }
            has_document = true;
        }
        match client.media_part(p, mime).await {
            Ok(part) => {
                parts.push(part);
                attached_count += 1;
            }
            Err(e) => {
                media_notes.push(format!("Gagal membaca media: {}", e.message));
            }
        }
    }

    let mut ctx = String::new();
    ctx.push_str(&format!("Sumber bookmark: {}\n", item.source));
    ctx.push_str(&format!("Jenis media: {}\n", item.media_kind));
    if let Some(cp) = item.content_platform.as_deref() {
        ctx.push_str(&format!("Platform konten: {cp}\n"));
    }
    if let Some(col) = item.collection.as_deref() {
        ctx.push_str(&format!("Koleksi/Chat asal: {col}\n"));
    }
    if let Some(author) = item.uploader.as_deref().or(item.author.as_deref()) {
        ctx.push_str(&format!("Pembuat/Pengirim: {author}\n"));
    }
    if let Some(url) = item.url.as_deref() {
        ctx.push_str(&format!("URL: {url}\n"));
    }
    if let Some(title) = item.title.as_deref() {
        ctx.push_str(&format!("Judul/Metadata: {title}\n"));
    }
    if let Some(dur) = item.duration_secs {
        ctx.push_str(&format!("Durasi: {:.0} detik\n", dur));
    }
    if let Some(text) = item.text.as_deref() {
        let trimmed: String = text.chars().take(4500).collect();
        ctx.push_str(&format!("Teks/Caption/Pesan:\n{trimmed}\n"));
    }
    if !media_notes.is_empty() {
        ctx.push_str(&format!("Catatan media: {}\n", media_notes.join("; ")));
    }
    if attached_count > 0 {
        ctx.push_str(&format!(
            "\nTerdapat {attached_count} file media terlampir. Analisis secara mendalam gambar/frame video, seluruh teks penting di layar (OCR), suara/narasi/ucapan, dan konteks teks di atas, lalu keluarkan JSON terstruktur."
        ));
    } else {
        ctx.push_str("\nTidak ada file media terlampir. Ekstrak seluruh pengetahuan penting dari teks, judul, dan URL di atas.");
    }
    parts.insert(0, ContentPart::Text(ctx));

    let schema = classification_schema(deep);
    let schema_name = if deep {
        "bookmark_deep_brain"
    } else {
        "bookmark_classification"
    };

    // Direct model override (e.g. user clicked "Cek Ulang dgn Gemini 3.8 Flash" for low-confidence items)
    if let Some(forced) = model_override.map(str::trim).filter(|m| !m.is_empty()) {
        let forced_model = client.resolve_model(forced);
        limiter.acquire(settings.requests_per_minute).await;
        let (val, raw_json, usage) = client
            .chat_json(&forced_model, &system, &parts, schema_name, &schema)
            .await?;
        let cl = parse_classification(val)?;
        return Ok(ClassifyOutcome {
            classification: cl,
            raw_json,
            deep,
            model_used: client.label_model(&forced_model),
            escalated_reason: Some(format!("Verifikasi langsung dengan {forced_model}")),
            prompt_tokens: usage.prompt_tokens,
            output_tokens: usage.output_tokens,
            cost_usd: estimate_cost(usage, settings),
        });
    }

    let can_escalate = settings.auto_escalate
        && !escalation_model.trim().is_empty()
        && escalation_model.trim() != primary_model.trim();

    // If a PDF document is attached and primary model isn't Gemini/Muse/Antigravity, route directly to escalation model if enabled
    let primary_is_pdf_capable =
        matches!(client, AiClient::Antigravity(_)) || primary_model.contains("gemini") || primary_model.contains("muse");
    if has_document && !primary_is_pdf_capable && can_escalate {
        limiter.acquire(settings.requests_per_minute).await;
        let (val, raw_json, usage) = client
            .chat_json(&escalation_model, &system, &parts, schema_name, &schema)
            .await?;
        let cl = parse_classification(val)?;
        return Ok(ClassifyOutcome {
            classification: cl,
            raw_json,
            deep,
            model_used: client.label_model(&escalation_model),
            escalated_reason: Some("Dokumen PDF diarahkan otomatis ke model eskalasi".into()),
            prompt_tokens: usage.prompt_tokens,
            output_tokens: usage.output_tokens,
            cost_usd: estimate_cost(usage, settings),
        });
    }

    limiter.acquire(settings.requests_per_minute).await;
    let first_call = client
        .chat_json(&primary_model, &system, &parts, schema_name, &schema)
        .await;

    let (val, raw_json, usage) = match first_call {
        Ok(ok) => ok,
        Err(e) if can_escalate && matches!(e.status, Some(400 | 404 | 422)) => {
            // Capability mismatch or provider error on primary model -> escalate automatically
            limiter.acquire(settings.requests_per_minute).await;
            let (v2, raw2, u2) = client
                .chat_json(&escalation_model, &system, &parts, schema_name, &schema)
                .await?;
            let cl2 = parse_classification(v2)?;
            return Ok(ClassifyOutcome {
                classification: cl2,
                raw_json: raw2,
                deep,
                model_used: client.label_model(&escalation_model),
                escalated_reason: Some(format!(
                    "Fallback otomatis karena {} menolak permintaan ({})",
                    primary_model,
                    e.status.unwrap_or(0)
                )),
                prompt_tokens: u2.prompt_tokens,
                output_tokens: u2.output_tokens,
                cost_usd: estimate_cost(u2, settings),
            });
        }
        Err(e) => return Err(e),
    };

    let cl = parse_classification(val)?;
    let mut total_prompt = usage.prompt_tokens;
    let mut total_output = usage.output_tokens;
    let mut total_cost = estimate_cost(usage, settings);

    // Auto-Escalation check: low confidence or empty visual/audio despite attached media
    let missing_media_analysis = attached_count > 0
        && cl.visual_description.trim().is_empty()
        && cl.audio_description.trim().is_empty();
    let needs_escalation =
        can_escalate && (cl.confidence < settings.escalation_threshold || missing_media_analysis);

    if needs_escalation {
        let reason = if cl.confidence < settings.escalation_threshold {
            format!(
                "confidence {:.0}% < ambang {:.0}%",
                cl.confidence * 100.0,
                settings.escalation_threshold * 100.0
            )
        } else {
            "media terlampir tetapi deskripsi visual/audio kosong".into()
        };

        limiter.acquire(settings.requests_per_minute).await;
        if let Ok((v2, raw2, u2)) = client
            .chat_json(&escalation_model, &system, &parts, schema_name, &schema)
            .await
        {
            total_prompt += u2.prompt_tokens;
            total_output += u2.output_tokens;
            total_cost += estimate_cost(u2, settings);
            if let Ok(cl2) = parse_classification(v2) {
                if cl2.confidence >= cl.confidence || missing_media_analysis {
                    return Ok(ClassifyOutcome {
                        classification: cl2,
                        raw_json: raw2,
                        deep,
                        model_used: client.label_model(&escalation_model),
                        escalated_reason: Some(format!(
                            "Auto-eskalasi ke {} ({reason})",
                            escalation_model
                        )),
                        prompt_tokens: total_prompt,
                        output_tokens: total_output,
                        cost_usd: total_cost,
                    });
                }
            }
        }
    }

    Ok(ClassifyOutcome {
        classification: cl,
        raw_json,
        deep,
        model_used: client.label_model(&primary_model),
        escalated_reason: None,
        prompt_tokens: total_prompt,
        output_tokens: total_output,
        cost_usd: total_cost,
    })
}

fn build_system_prompt(lang: &str, existing: &[(String, String)], deep: bool) -> String {
    let mut s = format!(
        "Anda adalah mesin ekstraksi pengetahuan multimodal (*Second Brain*) yang sangat akurat dan jujur terhadap fakta. \
Anda menganalisis bookmark dari TikTok, Instagram, X (Twitter), dan WhatsApp — termasuk VIDEO (visual & adegan), GAMBAR/SCREENSHOT, SUARA/AUDIO (ucapan, narasi, musik), dan TEKS.\n\
Gunakan bahasa {lang} untuk kategori, ringkasan, poin inti, langkah, dan penjelasan.\n\
\nAturan ANTI-HALUSINASI (Strict Grounding — WAJIB dipatuhi):\n\
1. HANYA tulis fakta, angka, URL, perintah CLI, kode, nama produk/tool, atau kutipan yang BENAR-BENAR terlihat di gambar/video, terdengar di audio, atau tertulis di teks sumber.\n\
2. DILARANG mengarang, menebak, atau melengkapi detail yang tidak ada di sumber.\n\
3. Jika teks di gambar/video buram, terlalu cepat, atau konteks sumber sangat minim sehingga Anda tidak yakin, nyatakan secara jujur dan WAJIB berikan `confidence` di bawah 0.70 agar sistem dapat memverifikasi ulang otomatis.\n\
\nAturan kategori:\n\
1. Jaga agar daftar kategori tetap rapi, jelas, dan umum (1-3 kata).\n\
2. Jika konten cocok dengan kategori yang sudah ada di bawah ini, WAJIB gunakan nama kategori yang sama persis (`is_new_category = false`).\n\
3. Jika benar-benar topik baru, buat kategori baru yang ringkas (`is_new_category = true`).\n\
\nAturan DETEKSI HOAKS (Red-Flag Misinformasi):\n\
- Ringkasan WAJIB membedakan klaim dari fakta: tulis 'Postingan ini mengklaim ...' untuk klaim berita/kesehatan/keuangan/politik yang tidak menyebut sumber resmi.\n\
- Nilai `credibility` dengan jujur. Jangan memberi label 'curiga_hoaks' hanya karena topiknya tidak Anda sukai; harus ada red-flag yang nyata di konten.\n\
- Waspadai: catut nama instansi/tokoh, link hadiah/bansos/lowongan palsu, investasi cuan pasti, obat ajaib, potongan video tanpa konteks, suara/wajah hasil AI, dan ajakan 'sebarkan segera'.\n"
    );
    if deep {
        s.push_str(
            "\nAturan Deep Second Brain (WAJIB dipenuhi):\n\
- Ekstrak pengetahuan secara mendalam agar dapat dipakai ulang oleh pengguna maupun AI Agent tanpa harus membuka video/gambar aslinya.\n\
- Isi `key_points` dengan fakta, angka, argumen, atau wawasan spesifik (bukan kalimat umum).\n\
- Jika ada tutorial, perintah CLI, kode, prompt, atau resep, tuliskan urutannya secara jelas di `actionable_steps`.\n\
- Catat semua nama tool, library, repo GitHub, model AI, produk, atau situs yang disebut/tampil di layar ke `entities`.\n\
- Salin teks penting yang terbaca di gambar/screenshot/layar video ke `ocr_text`.\n\
- Jelaskan di `when_useful` kapan pengetahuan ini paling berguna untuk diingat/dipanggil AI Agent.\n",
        );
    }
    if existing.is_empty() {
        s.push_str("\nBelum ada kategori tersimpan. Buat kategori awal yang rapi dan mudah dipahami.\n");
    } else {
        s.push_str("\nKategori yang sudah ada saat ini:\n");
        for (name, desc) in existing {
            if desc.is_empty() {
                s.push_str(&format!("- {name}\n"));
            } else {
                s.push_str(&format!("- {name}: {desc}\n"));
            }
        }
    }
    s
}
