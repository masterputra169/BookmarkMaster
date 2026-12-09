//! 100% Pure-Rust Obsidian Vault exporter & incremental sync engine.
//!
//! Exports BookmarkMaster's Second Brain into clean, Obsidian-native Markdown notes:
//! - YAML frontmatter (Properties) compatible with Obsidian Properties, Bases, and Dataview.
//! - Automatic `[[Wikilinks]]` for Categories (MOCs) and extracted Entities so Obsidian Graph View
//!   visually connects bookmarks across TikTok, Instagram, X, and WhatsApp.
//! - Non-destructive updates: anything the user writes below `<!-- BM:AUTO:END -->` is preserved
//!   verbatim whenever a bookmark is re-classified or re-synced.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Local, Utc};

use crate::db::{CategoryRow, Db, ItemFilter};
use crate::model::{Item, MediaKind, Source};
use crate::settings::Settings;

const AUTO_START: &str = "<!-- BM:AUTO:START -->";
const AUTO_END: &str = "<!-- BM:AUTO:END -->";
const INDEX_MARKER: &str = "<!-- BM:INDEX -->";
const DEFAULT_USER_NOTES: &str = "\n## Catatan Pribadi\n\n";
const MIN_ENTITY_MENTIONS: usize = 2;

#[derive(Debug, Clone, Default)]
pub struct ObsidianSyncSummary {
    pub notes_written: usize,
    pub notes_updated: usize,
    pub categories_written: usize,
    pub entities_written: usize,
    pub media_copied: usize,
    pub target_dir: PathBuf,
}

/// Resolves the root folder inside the user's Obsidian Vault where BookmarkMaster writes notes.
pub fn resolve_target_dir(settings: &Settings) -> Result<PathBuf> {
    let vault = settings.obsidian_vault_dir.trim();
    if vault.is_empty() {
        return Err(anyhow!(
            "Folder Obsidian Vault belum dipilih. Pilih lokasi Vault terlebih dahulu."
        ));
    }
    let vault_path = PathBuf::from(vault);
    let sub = settings
        .obsidian_subfolder
        .trim()
        .trim_matches(|c| c == '/' || c == '\\');
    if sub.is_empty() {
        Ok(vault_path)
    } else {
        Ok(vault_path.join(sub))
    }
}

/// Builds an `obsidian://open?path=...` URI pointing to `_Dashboard.md` (or the target folder).
pub fn obsidian_open_uri(settings: &Settings) -> Option<String> {
    let target = resolve_target_dir(settings).ok()?;
    let dash = target.join("_Dashboard.md");
    let open_target = if dash.exists() { dash } else { target };
    let path_str = open_target.to_string_lossy().replace('\\', "/");
    let encoded: String = url::form_urlencoded::byte_serialize(path_str.as_bytes()).collect();
    Some(format!("obsidian://open?path={encoded}"))
}

/// Performs a full sync of all classified bookmarks (`status = 'done'`) plus Category MOCs,
/// optional Entity hub pages, and `_Dashboard.md`.
pub fn sync_vault_all(db: &Db, settings: &Settings) -> Result<ObsidianSyncSummary> {
    let target = resolve_target_dir(settings)?;
    let items_dir = target.join("Items");
    let cats_dir = target.join("Categories");
    let entities_dir = target.join("Entities");
    let media_dir = target.join("_Media");

    fs::create_dir_all(&items_dir)
        .with_context(|| format!("Gagal membuat folder {}", items_dir.display()))?;
    fs::create_dir_all(&cats_dir)
        .with_context(|| format!("Gagal membuat folder {}", cats_dir.display()))?;
    if settings.obsidian_create_entity_notes {
        fs::create_dir_all(&entities_dir)
            .with_context(|| format!("Gagal membuat folder {}", entities_dir.display()))?;
    }
    if settings.obsidian_copy_media {
        fs::create_dir_all(&media_dir)
            .with_context(|| format!("Gagal membuat folder {}", media_dir.display()))?;
    }

    let (items, _) = db.list_items(&ItemFilter {
        status: Some("done".into()),
        exclude_quarantined: true,
        limit: 100_000,
        ..Default::default()
    });
    let categories = db.list_categories();

    // Restore any previously-quarantined notes that have been released, then quarantine any newly flagged ones.
    for it in &items {
        restore_from_quarantine(&target, it.id, &items_dir);
    }
    let existing_by_id = index_existing_item_files(&items_dir);
    move_quarantined_notes(db, &target, &existing_by_id);

    let mut summary = ObsidianSyncSummary {
        target_dir: target.clone(),
        ..Default::default()
    };

    // Maps for building Category MOCs and Entity hub notes.
    // item_note_stem stores the filename stem without `.md` for exact Obsidian `[[Items/...|Title]]` links.
    // Pass 1: index all items, categories, and raw entity frequencies so singleton entities (< MIN_ENTITY_MENTIONS)
    // are filtered out before rendering item wikilinks.
    let mut item_links: HashMap<i64, (String, String)> = HashMap::with_capacity(items.len());
    let mut by_category: BTreeMap<String, Vec<&Item>> = BTreeMap::new();
    let mut raw_entities: BTreeMap<String, Vec<&Item>> = BTreeMap::new();

    for it in &items {
        let (stem, display_title) = note_stem_and_title(it);
        item_links.insert(it.id, (stem, display_title));
        let cat = it
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Tanpa Kategori")
            .to_string();
        by_category.entry(cat).or_default().push(it);

        if settings.obsidian_create_entity_notes {
            for ent in &it.entities {
                let clean = sanitize_note_name(ent, 60);
                if !clean.is_empty() {
                    raw_entities.entry(clean).or_default().push(it);
                }
            }
        }
    }

    let by_entity: BTreeMap<String, Vec<&Item>> = raw_entities
        .into_iter()
        .filter(|(_, v)| v.len() >= MIN_ENTITY_MENTIONS)
        .collect();
    let qualifying_entities: HashSet<String> = by_entity.keys().cloned().collect();

    // Pass 2: write individual item notes using qualifying entity wikilinks.
    for it in &items {
        let (stem, display_title) = item_links
            .get(&it.id)
            .cloned()
            .unwrap_or_else(|| note_stem_and_title(it));
        let target_file = items_dir.join(format!("{stem}.md"));
        let prev_file = existing_by_id.get(&it.id).cloned();

        let copied = if settings.obsidian_copy_media {
            copy_item_media(it, &media_dir)
        } else {
            Vec::new()
        };
        summary.media_copied += copied.len();

        let rendered = render_item_markdown(
            it,
            &display_title,
            settings,
            &copied,
            &qualifying_entities,
        );
        let existed = write_non_destructive(&target_file, prev_file.as_deref(), &rendered)?;
        if existed {
            summary.notes_updated += 1;
        } else {
            summary.notes_written += 1;
        }
    }

    // Write Category MOCs and prune stale auto-generated MOCs
    let cat_desc: HashMap<String, String> = categories
        .iter()
        .map(|c| (c.name.to_lowercase(), c.description.clone()))
        .collect();
    let mut active_cats: HashSet<String> = HashSet::with_capacity(by_category.len());
    for (cat_name, cat_items) in &by_category {
        let safe = sanitize_note_name(cat_name, 64);
        if safe.is_empty() {
            continue;
        }
        active_cats.insert(safe.clone());
        let desc = cat_desc
            .get(&cat_name.to_lowercase())
            .map(String::as_str)
            .unwrap_or("");
        let md = render_category_moc(cat_name, desc, cat_items, &item_links);
        fs::write(cats_dir.join(format!("{safe}.md")), md)?;
        summary.categories_written += 1;
    }
    prune_stale_index_notes(&cats_dir, &active_cats);

    // Write qualifying Entity hub notes and prune stale/singleton auto-generated Entity notes
    if settings.obsidian_create_entity_notes {
        for (ent_name, ent_items) in &by_entity {
            let md = render_entity_note(ent_name, ent_items, &item_links);
            fs::write(entities_dir.join(format!("{ent_name}.md")), md)?;
            summary.entities_written += 1;
        }
        prune_stale_index_notes(&entities_dir, &qualifying_entities);
    } else if entities_dir.is_dir() {
        prune_stale_index_notes(&entities_dir, &HashSet::new());
    }

    // Write Dashboard index & default Graph View preset
    let dash_md = render_dashboard(
        &items,
        &categories,
        &by_category,
        &by_entity,
        &item_links,
        settings,
    );
    fs::write(target.join("_Dashboard.md"), dash_md)?;
    ensure_obsidian_graph_preset(settings);

    Ok(summary)
}

/// Fast incremental sync for a single bookmark (called automatically after classification
/// or manual category reassignment). Also refreshes the item's Category MOC and `_Dashboard.md`.
pub fn sync_single_item(db: &Db, item_id: i64, settings: &Settings) -> Result<bool> {
    if settings.obsidian_vault_dir.trim().is_empty() {
        return Ok(false);
    }
    let Some(it) = db.get_item(item_id) else {
        return Ok(false);
    };
    if it.status != "done" {
        return Ok(false);
    }

    let target = resolve_target_dir(settings)?;
    let items_dir = target.join("Items");
    let cats_dir = target.join("Categories");
    let entities_dir = target.join("Entities");
    let media_dir = target.join("_Media");

    fs::create_dir_all(&items_dir)?;
    fs::create_dir_all(&cats_dir)?;
    if settings.obsidian_create_entity_notes {
        fs::create_dir_all(&entities_dir)?;
    }
    if settings.obsidian_copy_media {
        fs::create_dir_all(&media_dir)?;
    }

    let existing_by_id = index_existing_item_files(&items_dir);
    if it.quarantined {
        move_quarantined_notes(db, &target, &existing_by_id);
    } else {
        // Released from quarantine: bring the note (with user notes) back into Items/.
        restore_from_quarantine(&target, it.id, &items_dir);
    }
    let existing_by_id = index_existing_item_files(&items_dir);
    let prev_file = existing_by_id.get(&it.id).cloned();

    // Build index before writing item note so qualifying_entities is accurate
    let (all_done, _) = db.list_items(&ItemFilter {
        status: Some("done".into()),
        exclude_quarantined: true,
        limit: 100_000,
        ..Default::default()
    });
    let categories = db.list_categories();
    let mut item_links: HashMap<i64, (String, String)> = HashMap::with_capacity(all_done.len());
    let mut by_category: BTreeMap<String, Vec<&Item>> = BTreeMap::new();
    let mut raw_entities: BTreeMap<String, Vec<&Item>> = BTreeMap::new();

    for row in &all_done {
        let (st, dt) = note_stem_and_title(row);
        item_links.insert(row.id, (st, dt));
        let cat = row
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Tanpa Kategori")
            .to_string();
        by_category.entry(cat).or_default().push(row);
        if settings.obsidian_create_entity_notes {
            for ent in &row.entities {
                let clean = sanitize_note_name(ent, 60);
                if !clean.is_empty() {
                    raw_entities.entry(clean).or_default().push(row);
                }
            }
        }
    }

    let by_entity: BTreeMap<String, Vec<&Item>> = raw_entities
        .into_iter()
        .filter(|(_, v)| v.len() >= MIN_ENTITY_MENTIONS)
        .collect();
    let qualifying_entities: HashSet<String> = by_entity.keys().cloned().collect();

    if !it.quarantined {
        let copied = if settings.obsidian_copy_media {
            copy_item_media(&it, &media_dir)
        } else {
            Vec::new()
        };

        let (stem, display_title) = note_stem_and_title(&it);
        let target_file = items_dir.join(format!("{stem}.md"));
        let rendered = render_item_markdown(
            &it,
            &display_title,
            settings,
            &copied,
            &qualifying_entities,
        );
        write_non_destructive(&target_file, prev_file.as_deref(), &rendered)?;
    }

    // Update this item's category MOC + entity notes + dashboard
    let cat_desc: HashMap<String, String> = categories
        .iter()
        .map(|c| (c.name.to_lowercase(), c.description.clone()))
        .collect();
    if let Some(cat_name) = it.category.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(cat_items) = by_category.get(cat_name) {
            let safe = sanitize_note_name(cat_name, 64);
            if !safe.is_empty() {
                let desc = cat_desc
                    .get(&cat_name.to_lowercase())
                    .map(String::as_str)
                    .unwrap_or("");
                let md = render_category_moc(cat_name, desc, cat_items, &item_links);
                let _ = fs::write(cats_dir.join(format!("{safe}.md")), md);
            }
        }
    }
    if settings.obsidian_create_entity_notes {
        for ent in &it.entities {
            let clean = sanitize_note_name(ent, 60);
            if clean.is_empty() {
                continue;
            }
            let ent_path = entities_dir.join(format!("{clean}.md"));
            if let Some(ent_items) = by_entity.get(&clean) {
                let md = render_entity_note(&clean, ent_items, &item_links);
                let _ = fs::write(ent_path, md);
            } else if ent_path.is_file() {
                if fs::read_to_string(&ent_path)
                    .map(|c| c.contains(INDEX_MARKER))
                    .unwrap_or(false)
                {
                    let _ = fs::remove_file(ent_path);
                }
            }
        }
    }
    let dash_md = render_dashboard(
        &all_done,
        &categories,
        &by_category,
        &by_entity,
        &item_links,
        settings,
    );
    let _ = fs::write(target.join("_Dashboard.md"), dash_md);

    Ok(true)
}

// -----------------------------------------------------------------------------
// Rendering helpers
// -----------------------------------------------------------------------------

fn render_item_markdown(
    it: &Item,
    display_title: &str,
    settings: &Settings,
    copied_media: &[String],
    qualifying_entities: &HashSet<String>,
) -> String {
    let mut out = String::with_capacity(2048);

    let cat_raw = it
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Tanpa Kategori");
    let cat_safe = sanitize_note_name(cat_raw, 64);
    let cat_link = format!("[[Categories/{cat_safe}|{cat_raw}]]");

    let multimodal = it
        .visual_description
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || it
            .audio_description
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || it
            .transcript_excerpt
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || it.ocr_text.as_deref().is_some_and(|s| !s.trim().is_empty());
    let conf = it.confidence.unwrap_or(0.0);
    let needs_review = conf < settings.escalation_threshold;

    // 1. YAML Frontmatter (Obsidian Properties / Bases / Dataview)
    out.push_str("---\n");
    out.push_str(&format!("bm_id: {}\n", it.id));
    out.push_str(&format!("platform: {}\n", yaml_str(&it.source)));
    out.push_str(&format!("media_kind: {}\n", yaml_str(&it.media_kind)));
    out.push_str(&format!("category: {}\n", yaml_str(&cat_link)));
    if let Some(sub) = it.subcategory.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("subcategory: {}\n", yaml_str(sub)));
    }
    if let Some(ct) = it.content_type.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("content_type: {}\n", yaml_str(ct)));
    }
    if let Some(lang) = it.language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("language: {}\n", yaml_str(lang)));
    }
    out.push_str(&format!("confidence: {:.2}\n", conf));
    out.push_str(&format!("needs_review: {}\n", needs_review));
    out.push_str(&format!("multimodal: {}\n", multimodal));
    out.push_str(&format!("deep_brain: {}\n", it.deep_extracted));
    if let Some(cr) = it.credibility.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("credibility: {}\n", yaml_str(cr)));
    }
    if let Some(fv) = it.fact_verdict.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("fact_verdict: {}\n", yaml_str(fv)));
    }
    if let Some(m) = it.classified_model.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("model: {}\n", yaml_str(m)));
    }
    if let Some(a) = it
        .uploader
        .as_deref()
        .or(it.author.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("author: {}\n", yaml_str(a)));
    }
    if let Some(c) = it.collection.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("collection: {}\n", yaml_str(c)));
    }
    if let Some(u) = it.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("source_url: {}\n", yaml_str(u)));
    }
    if let Some(saved) = it.saved_at {
        out.push_str(&format!("saved_at: {}\n", fmt_iso_date(saved)));
    }
    out.push_str(&format!("imported_at: {}\n", fmt_iso_date(it.imported_at)));
    out.push_str(&format!(
        "synced_at: {}\n",
        yaml_str(&Local::now().to_rfc3339())
    ));

    // Tags
    let mut tags = vec![
        "bookmarkmaster".to_string(),
        format!("platform/{}", sanitize_tag(&it.source)),
    ];
    if needs_review {
        tags.push("perlu-cek".into());
    }
    if let Some(fv) = it.fact_verdict.as_deref() {
        match fv {
            "hoaks" => tags.push("hoaks".into()),
            "menyesatkan" => tags.push("menyesatkan".into()),
            "valid" => tags.push("fakta-valid".into()),
            _ => {}
        }
    } else if it.credibility.as_deref() == Some("curiga_hoaks") {
        tags.push("curiga-hoaks".into());
    }
    for t in &it.tags {
        let st = sanitize_tag(t);
        if !st.is_empty() && !tags.contains(&st) {
            tags.push(st);
        }
    }
    out.push_str("tags:\n");
    for t in &tags {
        out.push_str(&format!("  - {t}\n"));
    }

    // Entities as Wikilinks in Properties
    let entity_links: Vec<(String, String)> = it
        .entities
        .iter()
        .filter_map(|e| {
            let safe = sanitize_note_name(e, 60);
            if safe.is_empty() {
                None
            } else {
                Some((safe, e.trim().to_string()))
            }
        })
        .collect();
    if !entity_links.is_empty() {
        out.push_str("entities:\n");
        for (safe, raw) in &entity_links {
            if settings.obsidian_create_entity_notes && qualifying_entities.contains(safe) {
                let wl = format!("[[Entities/{safe}|{raw}]]");
                out.push_str(&format!("  - {}\n", yaml_str(&wl)));
            } else {
                out.push_str(&format!("  - {}\n", yaml_str(raw)));
            }
        }
    }
    out.push_str("---\n");

    // 2. Managed auto-generated body
    out.push_str(AUTO_START);
    out.push('\n');
    out.push_str(&format!("# {display_title}\n\n"));

    // Callout metadata
    let callout_kind = if needs_review { "warning" } else { "info" };
    let mode_lbl = if multimodal { "Multimodal" } else { "Teks saja" };
    out.push_str(&format!("> [!{callout_kind}] Bookmark #{}\n", it.id));
    out.push_str(&format!(
        "> **Platform:** {} • **Media:** {} • **Kategori:** {cat_link} • **Keyakinan AI:** {:.0}% ({mode_lbl})\n",
        Source::parse(&it.source).label(),
        MediaKind::parse(&it.media_kind).label(),
        conf * 100.0
    ));
    if let Some(u) = it.url.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("> **Sumber Asli:** [Buka Tautan]({u})\n"));
    }
    if needs_review {
        out.push_str("> **Catatan Verifikasi:** Keyakinan AI di bawah ambang batas — periksa tautan atau media asli jika dibutuhkan.\n");
    }
    out.push('\n');

    if let Some(fv) = it.fact_verdict.as_deref().filter(|s| !s.is_empty()) {
        let box_kind = match fv {
            "hoaks" => "danger",
            "menyesatkan" => "warning",
            "valid" => "success",
            _ => "note",
        };
        let lbl = crate::model::fact_verdict_label(fv);
        out.push_str(&format!("> [!{box_kind}] Hasil Cek Fakta Web: {lbl}\n"));
        if let Some(fs) = it.fact_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("> {fs}\n"));
        }
        if !it.fact_sources.is_empty() {
            let links: Vec<String> = it
                .fact_sources
                .iter()
                .enumerate()
                .map(|(i, u)| format!("[Sumber {}]({u})", i + 1))
                .collect();
            out.push_str(&format!("> **Rujukan:** {}\n", links.join(" · ")));
        }
        out.push('\n');
    } else if matches!(
        it.credibility.as_deref(),
        Some("curiga_hoaks" | "belum_terverifikasi")
    ) {
        let cr = it.credibility.as_deref().unwrap_or("");
        let kind = if cr == "curiga_hoaks" { "warning" } else { "note" };
        let lbl = crate::model::credibility_label(cr);
        out.push_str(&format!("> [!{kind}] Kredibilitas: {lbl}\n"));
        if let Some(r) = it.credibility_reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("> {r}\n"));
        }
        out.push_str("> *Klaim dari media sosial — belum diverifikasi lewat cek fakta web.*\n\n");
    }

    if let Some(sum) = it.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("## Ringkasan\n\n");
        out.push_str(sum);
        out.push_str("\n\n");
    }

    if !it.key_points.is_empty() {
        out.push_str("## Poin Kunci\n\n");
        for kp in &it.key_points {
            let k = kp.trim();
            if !k.is_empty() {
                out.push_str(&format!("- {k}\n"));
            }
        }
        out.push('\n');
    }

    if !it.actionable_steps.is_empty() {
        out.push_str("## Langkah Praktis\n\n");
        for (idx, step) in it.actionable_steps.iter().enumerate() {
            let st = step.trim();
            if !st.is_empty() {
                out.push_str(&format!("{}. {st}\n", idx + 1));
            }
        }
        out.push('\n');
    }

    if let Some(wu) = it.when_useful.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("## Kapan Pengetahuan Ini Berguna\n\n");
        out.push_str(wu);
        out.push_str("\n\n");
    }

    if !entity_links.is_empty() {
        out.push_str("## Entitas & Topik Terkait\n\n");
        let joined: Vec<String> = entity_links
            .iter()
            .map(|(safe, raw)| {
                if settings.obsidian_create_entity_notes && qualifying_entities.contains(safe) {
                    format!("[[Entities/{safe}|{raw}]]")
                } else {
                    raw.clone()
                }
            })
            .collect();
        out.push_str(&joined.join(" · "));
        out.push_str("\n\n");
    }

    if let Some(ocr) = it.ocr_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("## Teks Layar / OCR\n\n");
        for line in ocr.lines() {
            out.push_str(&format!("> {line}\n"));
        }
        out.push('\n');
    }

    let has_media_notes = it
        .visual_description
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || it
            .audio_description
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || it
            .transcript_excerpt
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
    if has_media_notes {
        out.push_str("## Analisis Media\n\n");
        if let Some(v) = it.visual_description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("- **Visual:** {v}\n"));
        }
        if let Some(a) = it.audio_description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("- **Audio:** {a}\n"));
        }
        if let Some(t) = it.transcript_excerpt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("- **Cuplikan Transkrip:** {t}\n"));
        }
        out.push('\n');
    }

    // Media embeds or links
    if !copied_media.is_empty() {
        out.push_str("## Media\n\n");
        for fname in copied_media {
            out.push_str(&format!("![[_Media/{fname}]]\n"));
        }
        out.push('\n');
    } else if !it.local_media.is_empty() {
        out.push_str("## Media Lokal\n\n");
        for path in &it.local_media {
            let fname = Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(path);
            let uri = file_uri(path);
            out.push_str(&format!("- [{fname}]({uri})\n"));
        }
        out.push('\n');
    }

    if let Some(raw_txt) = it.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("## Teks Asli (Grounding)\n\n");
        for line in raw_txt.lines() {
            out.push_str(&format!("> {line}\n"));
        }
        out.push('\n');
    }

    out.push_str(AUTO_END);
    out.push('\n');
    out
}

fn render_category_moc(
    cat_name: &str,
    description: &str,
    items: &[&Item],
    item_links: &HashMap<i64, (String, String)>,
) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("---\n");
    out.push_str("type: category-moc\n");
    out.push_str(&format!("category: {}\n", yaml_str(cat_name)));
    out.push_str(&format!("item_count: {}\n", items.len()));
    out.push_str("tags:\n  - bookmarkmaster/moc\n");
    out.push_str("---\n");
    out.push_str(INDEX_MARKER);
    out.push('\n');
    out.push_str(&format!("# {cat_name}\n\n"));
    out.push_str("← Kembali ke [[_Dashboard|Dashboard Second Brain]]\n\n");
    if !description.trim().is_empty() {
        out.push_str(&format!("> {}\n\n", description.trim()));
    }
    out.push_str(&format!("Total bookmark: **{}**\n\n", items.len()));
    out.push_str("| Tanggal | Platform | Bookmark | Keyakinan |\n");
    out.push_str("| :--- | :--- | :--- | ---: |\n");
    for it in items {
        let dt = fmt_iso_date(it.saved_at.unwrap_or(it.imported_at));
        let plat = Source::parse(&it.source).label();
        let link = item_links
            .get(&it.id)
            .map(|(stem, title)| format!("[[Items/{stem}|{}]]", escape_table_cell(title)))
            .unwrap_or_else(|| format!("Bookmark #{}", it.id));
        let conf = it
            .confidence
            .map(|c| format!("{:.0}%", c * 100.0))
            .unwrap_or_else(|| "-".into());
        out.push_str(&format!("| {dt} | {plat} | {link} | {conf} |\n"));
    }
    out
}

fn render_entity_note(
    entity_name: &str,
    items: &[&Item],
    item_links: &HashMap<i64, (String, String)>,
) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("---\n");
    out.push_str("type: entity\n");
    out.push_str(&format!("entity: {}\n", yaml_str(entity_name)));
    out.push_str(&format!("mentions: {}\n", items.len()));
    out.push_str("tags:\n  - bookmarkmaster/entity\n");
    out.push_str("---\n");
    out.push_str(INDEX_MARKER);
    out.push('\n');
    out.push_str(&format!("# {entity_name}\n\n"));
    out.push_str(&format!("Disebut di **{}** bookmark:\n\n", items.len()));
    for it in items {
        let plat = Source::parse(&it.source).label();
        let cat = it.category.as_deref().unwrap_or("Tanpa Kategori");
        let cat_safe = sanitize_note_name(cat, 64);
        let link = item_links
            .get(&it.id)
            .map(|(stem, title)| format!("[[Items/{stem}|{title}]]"))
            .unwrap_or_else(|| format!("Bookmark #{}", it.id));
        out.push_str(&format!(
            "- {link} — *{plat}* · [[Categories/{cat_safe}|{cat}]]\n"
        ));
    }
    out
}

fn render_dashboard(
    items: &[Item],
    categories: &[CategoryRow],
    by_category: &BTreeMap<String, Vec<&Item>>,
    by_entity: &BTreeMap<String, Vec<&Item>>,
    item_links: &HashMap<i64, (String, String)>,
    settings: &Settings,
) -> String {
    let mut out = String::with_capacity(2048);
    let deep_n = items.iter().filter(|i| i.deep_extracted).count();
    let review_items: Vec<&Item> = items
        .iter()
        .filter(|i| i.confidence.unwrap_or(0.0) < settings.escalation_threshold)
        .collect();

    out.push_str("---\n");
    out.push_str("type: dashboard\n");
    out.push_str(&format!("total_bookmarks: {}\n", items.len()));
    out.push_str(&format!("deep_brain_count: {deep_n}\n"));
    out.push_str(&format!("categories_count: {}\n", by_category.len()));
    out.push_str(&format!("entities_count: {}\n", by_entity.len()));
    out.push_str(&format!(
        "synced_at: {}\n",
        yaml_str(&Local::now().to_rfc3339())
    ));
    out.push_str("tags:\n  - bookmarkmaster/dashboard\n");
    out.push_str("---\n");
    out.push_str(INDEX_MARKER);
    out.push('\n');
    out.push_str("# BookmarkMaster — Second Brain\n\n");
    out.push_str(&format!(
        "> [!summary] Ringkasan Vault\n> **Total Bookmark:** {} • **Deep Brain:** {} • **Kategori:** {} • **Entitas:** {} • **Perlu Cek:** {}\n> *Terakhir disinkronkan: {}*\n\n",
        items.len(),
        deep_n,
        by_category.len(),
        by_entity.len(),
        review_items.len(),
        Local::now().format("%d %b %Y, %H:%M")
    ));

    // Categories sorted by item count desc
    out.push_str("## Kategori (Map of Content)\n\n");
    let desc_map: HashMap<String, &str> = categories
        .iter()
        .map(|c| (c.name.to_lowercase(), c.description.as_str()))
        .collect();
    let mut cat_vec: Vec<(&String, usize)> = by_category
        .iter()
        .map(|(k, v)| (k, v.len()))
        .collect();
    cat_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    for (cat_name, count) in cat_vec {
        let safe = sanitize_note_name(cat_name, 64);
        let desc = desc_map
            .get(&cat_name.to_lowercase())
            .copied()
            .unwrap_or("");
        if desc.trim().is_empty() {
            out.push_str(&format!("- [[Categories/{safe}|{cat_name}]] (**{count}**)\n"));
        } else {
            out.push_str(&format!(
                "- [[Categories/{safe}|{cat_name}]] (**{count}**) — {}\n",
                desc.trim()
            ));
        }
    }
    out.push('\n');

    // Top entities for Graph View discovery
    if !by_entity.is_empty() {
        out.push_str("## Top Entitas & Tool (Graph Hubs)\n\n");
        let mut ent_vec: Vec<(&String, usize)> = by_entity
            .iter()
            .map(|(k, v)| (k, v.len()))
            .collect();
        ent_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let top: Vec<String> = ent_vec
            .into_iter()
            .take(30)
            .map(|(e, n)| format!("[[Entities/{e}|{e}]] ({n})"))
            .collect();
        out.push_str(&top.join(" · "));
        out.push_str("\n\n");
    }

    // Items needing review
    if !review_items.is_empty() {
        out.push_str(&format!(
            "## Perlu Dicek (Keyakinan < {:.0}%)\n\n",
            settings.escalation_threshold * 100.0
        ));
        for it in review_items.iter().take(25) {
            let conf = it.confidence.unwrap_or(0.0) * 100.0;
            if let Some((stem, title)) = item_links.get(&it.id) {
                out.push_str(&format!("- [[Items/{stem}|{title}]] ({conf:.0}%)\n"));
            }
        }
        out.push('\n');
    }

    // Recent items
    out.push_str("## Bookmark Terbaru\n\n");
    for it in items.iter().take(20) {
        let dt = fmt_iso_date(it.saved_at.unwrap_or(it.imported_at));
        let plat = Source::parse(&it.source).label();
        if let Some((stem, title)) = item_links.get(&it.id) {
            out.push_str(&format!("- `{dt}` · *{plat}* · [[Items/{stem}|{title}]]\n"));
        }
    }

    out
}

// -----------------------------------------------------------------------------
// Filesystem & preservation helpers
// -----------------------------------------------------------------------------

/// Writes a generated note to `target_file`, preserving any user content written after
/// `<!-- BM:AUTO:END -->` in either `target_file` or a previously-named file (`prev_file`).
/// Returns `true` if an existing note was updated.
fn write_non_destructive(
    target_file: &Path,
    prev_file: Option<&Path>,
    generated_content: &str,
) -> Result<bool> {
    let existing_source = if target_file.exists() {
        Some(target_file)
    } else {
        prev_file.filter(|p| p.exists())
    };

    let user_tail = if let Some(src) = existing_source {
        fs::read_to_string(src)
            .ok()
            .and_then(|old| extract_user_tail(&old))
            .unwrap_or_else(|| DEFAULT_USER_NOTES.to_string())
    } else {
        DEFAULT_USER_NOTES.to_string()
    };

    let mut final_md = String::with_capacity(generated_content.len() + user_tail.len());
    final_md.push_str(generated_content);
    final_md.push_str(&user_tail);

    fs::write(target_file, final_md)
        .with_context(|| format!("Gagal menulis catatan {}", target_file.display()))?;

    // If the title changed and created a new filename, remove the obsolete file safely.
    if let Some(prev) = prev_file {
        if prev != target_file && prev.exists() {
            let _ = fs::remove_file(prev);
        }
    }

    Ok(existing_source.is_some())
}

fn extract_user_tail(existing: &str) -> Option<String> {
    let idx = existing.find(AUTO_END)?;
    let after = &existing[idx + AUTO_END.len()..];
    // Skip a single leading newline immediately after AUTO_END so we don't accumulate blank lines
    let trimmed = after
        .strip_prefix("\r\n")
        .or_else(|| after.strip_prefix('\n'))
        .unwrap_or(after);
    Some(trimmed.to_string())
}

/// Scans `Items/` for files named `BM-<id>...md` so updates stay bound to the same bookmark ID.
fn index_existing_item_files(items_dir: &Path) -> HashMap<i64, PathBuf> {
    let mut map = HashMap::new();
    let Ok(rd) = fs::read_dir(items_dir) else {
        return map;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(rest) = name.strip_prefix("BM-") {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(id) = digits.parse::<i64>() {
                map.insert(id, path);
            }
        }
    }
    map
}

/// Moves any existing Obsidian notes in `Items/` whose bookmark is now quarantined into
/// `_Quarantine/` so personal user notes are never deleted while keeping the Second Brain clean.
fn move_quarantined_notes(db: &Db, target: &Path, existing_by_id: &HashMap<i64, PathBuf>) {
    let qdir = target.join("_Quarantine");
    for (&id, path) in existing_by_id {
        if let Some(it) = db.get_item(id) {
            if it.quarantined && path.exists() {
                let _ = fs::create_dir_all(&qdir);
                if let Some(fname) = path.file_name() {
                    let dest = qdir.join(fname);
                    if fs::rename(path, &dest).is_err() {
                        if fs::copy(path, &dest).is_ok() {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
            }
        }
    }
}

/// If a bookmark was previously moved into `_Quarantine/` and is now un-quarantined,
/// moves its Markdown file back into `Items/` so any user notes inside it are preserved.
fn restore_from_quarantine(target: &Path, item_id: i64, items_dir: &Path) {
    let qdir = target.join("_Quarantine");
    if !qdir.is_dir() {
        return;
    }
    let existing = index_existing_item_files(&qdir);
    if let Some(src) = existing.get(&item_id) {
        if let Some(fname) = src.file_name() {
            let dest = items_dir.join(fname);
            if !dest.exists() {
                if fs::rename(src, &dest).is_err() {
                    if fs::copy(src, &dest).is_ok() {
                        let _ = fs::remove_file(src);
                    }
                }
            } else {
                let _ = fs::remove_file(src);
            }
        }
    }
}

fn copy_item_media(it: &Item, media_dir: &Path) -> Vec<String> {
    let mut copied = Vec::new();
    for (idx, src_str) in it.local_media.iter().enumerate() {
        let src = Path::new(src_str);
        if !src.is_file() {
            continue;
        }
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .to_ascii_lowercase();
        let dest_name = format!("BM-{:04}-{}.{}", it.id, idx + 1, ext);
        let dest = media_dir.join(&dest_name);
        if !dest.exists() {
            if fs::copy(src, &dest).is_err() {
                continue;
            }
        }
        copied.push(dest_name);
    }
    copied
}

fn note_stem_and_title(it: &Item) -> (String, String) {
    let raw_title = it
        .summary
        .as_deref()
        .or(it.title.as_deref())
        .or(it.text.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Bookmark");

    let first_sentence = raw_title
        .split(['\n', '\r'])
        .next()
        .unwrap_or(raw_title)
        .trim();
    let display = truncate_clean(first_sentence, 85);
    let slug = sanitize_note_name(first_sentence, 52);
    let stem = if slug.is_empty() {
        format!("BM-{:04}", it.id)
    } else {
        format!("BM-{:04} - {slug}", it.id)
    };
    (stem, display)
}

fn sanitize_note_name(s: &str, max_chars: usize) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']' => ' ',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated = truncate_clean(&collapsed, max_chars);
    truncated.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string()
}

fn sanitize_tag(s: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for c in s.trim().trim_start_matches('#').chars() {
        if c.is_alphanumeric() || c == '_' || c == '/' {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
            prev_dash = false;
        } else if (c.is_whitespace() || c == '-') && !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches(['-', '/']).to_string()
}

fn truncate_clean(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let slice: String = s.chars().take(max_chars).collect();
    if let Some(pos) = slice.rfind(' ') {
        if pos > max_chars / 2 {
            return slice[..pos].trim_end_matches([',', '.', ';', ':']).to_string();
        }
    }
    slice
}

fn yaml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn escape_table_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn fmt_iso_date(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".into())
}

fn file_uri(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let encoded = normalized.replace(' ', "%20");
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// Removes stale auto-generated `.md` files (containing `INDEX_MARKER`) in `dir`
/// whose filename stem is no longer in `keep_stems`. Never touches user-authored notes.
fn prune_stale_index_notes(dir: &Path, keep_stems: &HashSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if keep_stems.contains(stem) {
            continue;
        }
        if fs::read_to_string(&path)
            .map(|c| c.contains(INDEX_MARKER))
            .unwrap_or(false)
        {
            let _ = fs::remove_file(&path);
        }
    }
}

fn folder_query(sub: &str, folder: &str) -> String {
    if sub.is_empty() {
        format!("path:{folder}")
    } else if sub.contains(' ') {
        format!("path:\"{sub}/{folder}\"")
    } else {
        format!("path:{sub}/{folder}")
    }
}

/// Writes `.obsidian/graph.json` with a clean, color-coded galaxy preset if none exists yet
/// or if the existing `graph.json` is still at Obsidian's empty default (`search == ""` and
/// `colorGroups == []`). Never overwrites user customizations.
fn ensure_obsidian_graph_preset(settings: &Settings) {
    let vault = settings.obsidian_vault_dir.trim();
    if vault.is_empty() {
        return;
    }
    let vault_root = PathBuf::from(vault);
    if !vault_root.is_dir() {
        return;
    }
    let obsidian_dir = vault_root.join(".obsidian");
    let graph_path = obsidian_dir.join("graph.json");

    let should_write = if !graph_path.exists() {
        true
    } else if let Ok(raw) = fs::read_to_string(&graph_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            let empty_search = v
                .get("search")
                .and_then(|s| s.as_str())
                .map(|s| s.trim().is_empty())
                .unwrap_or(true);
            let empty_groups = v
                .get("colorGroups")
                .and_then(|g| g.as_array())
                .map(|a| a.is_empty())
                .unwrap_or(true);
            empty_search && empty_groups
        } else {
            false
        }
    } else {
        false
    };

    if !should_write {
        return;
    }

    if fs::create_dir_all(&obsidian_dir).is_err() {
        return;
    }

    let sub = settings
        .obsidian_subfolder
        .trim()
        .trim_matches(|c| c == '/' || c == '\\');

    let preset = serde_json::json!({
        "collapse-filter": true,
        "search": "-file:_Dashboard",
        "showTags": false,
        "showAttachments": false,
        "hideUnresolved": true,
        "showOrphans": true,
        "collapse-color-groups": false,
        "colorGroups": [
            {
                "query": folder_query(sub, "Categories"),
                "color": { "a": 1, "rgb": 11032055 }
            },
            {
                "query": folder_query(sub, "Entities"),
                "color": { "a": 1, "rgb": 3462041 }
            },
            {
                "query": folder_query(sub, "Items"),
                "color": { "a": 1, "rgb": 6333946 }
            }
        ],
        "collapse-display": true,
        "showArrow": false,
        "textFadeMultiplier": 0,
        "nodeSizeMultiplier": 1.15,
        "lineSizeMultiplier": 0.85,
        "collapse-forces": true,
        "centerStrength": 0.15,
        "repelStrength": 15,
        "linkStrength": 0.8,
        "linkDistance": 110,
        "scale": 0.35,
        "close": true
    });

    if let Ok(json_str) = serde_json::to_string_pretty(&preset) {
        let _ = fs::write(graph_path, json_str);
    }
}

// -----------------------------------------------------------------------------
// Pure-Rust Vault Read / Write Tools (exposed via bookmark-master-mcp.exe)
// -----------------------------------------------------------------------------

const MAX_VAULT_READ_BYTES: usize = 200_000;

/// Resolves a relative path strictly inside the configured Obsidian Vault root,
/// blocking traversal (`..`), absolute/drive paths, dotfiles/dirs (`.obsidian`, `.git`),
/// `node_modules`, and non-allowed extensions.
fn resolve_safe_vault_path(
    settings: &Settings,
    rel_path: &str,
    allowed_exts: &[&str],
) -> Result<(PathBuf, PathBuf, String)> {
    let vault = settings.obsidian_vault_dir.trim();
    if vault.is_empty() {
        return Err(anyhow!(
            "Folder Obsidian Vault belum dikonfigurasi di BookmarkMaster."
        ));
    }
    let vault_root = PathBuf::from(vault);
    if !vault_root.is_dir() {
        return Err(anyhow!(
            "Folder Obsidian Vault tidak ditemukan: {}",
            vault_root.display()
        ));
    }
    let canon_root = fs::canonicalize(&vault_root)
        .with_context(|| format!("Gagal mengakses root Vault {}", vault_root.display()))?;

    let normalized = rel_path.trim().replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if normalized.is_empty() || normalized.starts_with('/') {
        return Err(anyhow!("Path harus berupa path relatif di dalam Vault (bukan absolut)."));
    }

    let mut clean_segments: Vec<String> = Vec::new();
    let mut rel_buf = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            std::path::Component::Normal(os) => {
                let seg = os
                    .to_str()
                    .ok_or_else(|| anyhow!("Path mengandung karakter tidak valid."))?;
                if seg.starts_with('.') || seg.eq_ignore_ascii_case("node_modules") {
                    return Err(anyhow!(
                        "Akses ditolak ke folder/file tersembunyi atau sistem: {seg}"
                    ));
                }
                clean_segments.push(seg.to_string());
                rel_buf.push(seg);
            }
            _ => {
                return Err(anyhow!(
                    "Path tidak valid (path traversal atau prefix drive dilarang): {rel_path}"
                ));
            }
        }
    }
    if clean_segments.is_empty() {
        return Err(anyhow!("Path file tidak boleh kosong."));
    }

    let ext = rel_buf
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !allowed_exts.iter().any(|a| *a == ext) {
        return Err(anyhow!(
            "Ekstensi '.{ext}' tidak diizinkan (hanya: {}).",
            allowed_exts.join(", ")
        ));
    }

    let full_target = canon_root.join(&rel_buf);
    let clean_rel = clean_segments.join("/");
    Ok((canon_root, full_target, clean_rel))
}

/// True if `clean_rel_posix` points inside BookmarkMaster's auto-managed folders/files
/// (`_Dashboard.md`, `Items/`, `Categories/`, `Entities/`, `_Quarantine/`, `_Media/`).
fn is_managed_bm_path(settings: &Settings, clean_rel_posix: &str) -> bool {
    let sub = settings
        .obsidian_subfolder
        .trim()
        .trim_matches(|c| c == '/' || c == '\\')
        .replace('\\', "/");
    let inner = if sub.is_empty() {
        clean_rel_posix
    } else {
        let prefix = format!("{sub}/");
        if clean_rel_posix.len() >= prefix.len()
            && clean_rel_posix[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            &clean_rel_posix[prefix.len()..]
        } else {
            return false;
        }
    };

    let lower = inner.to_ascii_lowercase();
    lower == "_dashboard.md"
        || lower.starts_with("items/")
        || lower.starts_with("categories/")
        || lower.starts_with("entities/")
        || lower.starts_with("_quarantine/")
        || lower.starts_with("_media/")
}

/// Reads a Markdown or text note safely inside the user's Obsidian Vault (UTF-8, capped at 200 KB).
pub fn read_vault_note(settings: &Settings, rel_path: &str) -> Result<serde_json::Value> {
    let (canon_root, full_target, clean_rel) =
        resolve_safe_vault_path(settings, rel_path, &["md", "markdown", "txt"])?;
    if !full_target.exists() {
        return Err(anyhow!("Catatan tidak ditemukan di Vault: {clean_rel}"));
    }
    let canon_file = fs::canonicalize(&full_target)
        .with_context(|| format!("Gagal membuka catatan: {clean_rel}"))?;
    if !canon_file.starts_with(&canon_root) {
        return Err(anyhow!("Akses ditolak: target keluar dari folder Vault."));
    }
    if !canon_file.is_file() {
        return Err(anyhow!("Path bukan file biasa: {clean_rel}"));
    }

    let bytes = fs::read(&canon_file)
        .with_context(|| format!("Gagal membaca file {clean_rel}"))?;
    let total_bytes = bytes.len();
    let truncated = total_bytes > MAX_VAULT_READ_BYTES;
    let slice = if truncated {
        &bytes[..MAX_VAULT_READ_BYTES]
    } else {
        &bytes[..]
    };
    let content = String::from_utf8_lossy(slice).into_owned();

    Ok(serde_json::json!({
        "path": clean_rel,
        "bytes": total_bytes,
        "truncated": truncated,
        "content": content,
    }))
}

/// Safely appends a timestamped personal note below `<!-- BM:AUTO:END -->` on a bookmark's
/// Obsidian note so it is never overwritten by subsequent BookmarkMaster syncs.
pub fn append_personal_note(
    db: &Db,
    settings: &Settings,
    item_id: i64,
    note_text: &str,
) -> Result<serde_json::Value> {
    let clean_note = note_text.trim();
    if clean_note.is_empty() {
        return Err(anyhow!("Parameter 'note' tidak boleh kosong."));
    }
    let it = db
        .get_item(item_id)
        .ok_or_else(|| anyhow!("Bookmark #{item_id} tidak ditemukan di database."))?;
    if it.quarantined {
        return Err(anyhow!(
            "Bookmark #{item_id} sedang dikarantina (hoaks) dan tidak dapat diubah lewat MCP."
        ));
    }
    if it.status != "done" {
        return Err(anyhow!(
            "Bookmark #{item_id} belum selesai diklasifikasi (status: {}).",
            it.status
        ));
    }

    let target = resolve_target_dir(settings)?;
    let items_dir = target.join("Items");
    fs::create_dir_all(&items_dir)?;

    let mut existing = index_existing_item_files(&items_dir);
    let file_path = match existing.remove(&item_id) {
        Some(p) => p,
        None => {
            sync_single_item(db, item_id, settings)?;
            index_existing_item_files(&items_dir)
                .remove(&item_id)
                .ok_or_else(|| {
                    anyhow!("Gagal membuat/menemukan catatan Obsidian untuk Bookmark #{item_id}.")
                })?
        }
    };

    let old = fs::read_to_string(&file_path)
        .with_context(|| format!("Gagal membaca {}", file_path.display()))?;
    let stamp = Local::now().format("%Y-%m-%d %H:%M");
    let entry = format!("- [{stamp}] {clean_note}");

    let mut updated = if let Some(idx) = old.find(AUTO_END) {
        let head = &old[..idx + AUTO_END.len()];
        let tail = old[idx + AUTO_END.len()..].trim_end();
        if tail.is_empty() {
            format!("{head}\n{DEFAULT_USER_NOTES}{entry}\n")
        } else if tail.contains("## Catatan Pribadi") {
            format!("{head}\n{tail}\n{entry}\n")
        } else {
            format!("{head}\n{tail}\n{DEFAULT_USER_NOTES}{entry}\n")
        }
    } else {
        let trimmed = old.trim_end();
        if trimmed.contains("## Catatan Pribadi") {
            format!("{trimmed}\n{entry}\n")
        } else {
            format!("{trimmed}\n\n{AUTO_END}\n{DEFAULT_USER_NOTES}{entry}\n")
        }
    };

    if !updated.ends_with('\n') {
        updated.push('\n');
    }
    fs::write(&file_path, &updated)
        .with_context(|| format!("Gagal menulis {}", file_path.display()))?;

    let rel_display = resolve_safe_root_rel(settings, &file_path)
        .unwrap_or_else(|| file_path.display().to_string());

    Ok(serde_json::json!({
        "bookmark_id": item_id,
        "path": rel_display,
        "appended": true,
    }))
}

fn resolve_safe_root_rel(settings: &Settings, full_path: &Path) -> Option<String> {
    let vault_root = fs::canonicalize(settings.obsidian_vault_dir.trim()).ok()?;
    let canon_file = fs::canonicalize(full_path).ok()?;
    canon_file
        .strip_prefix(&vault_root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
}

/// Creates, appends, or overwrites a user Markdown note inside non-managed folders of the Vault
/// (e.g., `Projects/`, `Notes/`, `Research/`). Blocks auto-managed BookmarkMaster directories.
pub fn create_vault_note(
    settings: &Settings,
    rel_path: &str,
    content: &str,
    mode: &str,
) -> Result<serde_json::Value> {
    let mode_norm = match mode.trim() {
        "" | "create" => "create",
        "append" => "append",
        "overwrite" => "overwrite",
        other => {
            return Err(anyhow!(
                "Parameter 'mode' tidak valid: '{other}' (gunakan: create, append, atau overwrite)."
            ));
        }
    };

    let (canon_root, full_target, clean_rel) =
        resolve_safe_vault_path(settings, rel_path, &["md"])?;
    if is_managed_bm_path(settings, &clean_rel) {
        return Err(anyhow!(
            "Folder/file '{clean_rel}' dikelola otomatis oleh BookmarkMaster. Gunakan 'append_personal_note' untuk menambah catatan pada bookmark, atau simpan catatan baru di folder pribadi seperti 'Projects/' atau 'Notes/'."
        ));
    }

    let parent = full_target
        .parent()
        .ok_or_else(|| anyhow!("Parent directory tidak valid."))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("Gagal membuat folder {}", parent.display()))?;
    let canon_parent = fs::canonicalize(parent)
        .with_context(|| format!("Gagal memverifikasi folder {}", parent.display()))?;
    if !canon_parent.starts_with(&canon_root) {
        return Err(anyhow!(
            "Akses ditolak: folder tujuan berada di luar batas Vault."
        ));
    }

    if mode_norm == "create" && full_target.exists() {
        return Err(anyhow!(
            "Catatan sudah ada: {clean_rel}. Gunakan mode 'append' atau 'overwrite' bila ingin mengubahnya."
        ));
    }

    let final_bytes = if mode_norm == "append" && full_target.exists() {
        let prev = fs::read_to_string(&full_target)
            .with_context(|| format!("Gagal membaca {clean_rel}"))?;
        let mut combined = prev.trim_end_matches(['\r', '\n']).to_string();
        if !combined.is_empty() && !content.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(content);
        if !combined.ends_with('\n') {
            combined.push('\n');
        }
        fs::write(&full_target, combined.as_bytes())
            .with_context(|| format!("Gagal menulis {clean_rel}"))?;
        combined.len()
    } else {
        fs::write(&full_target, content.as_bytes())
            .with_context(|| format!("Gagal menulis {clean_rel}"))?;
        content.len()
    };

    Ok(serde_json::json!({
        "path": clean_rel,
        "mode": mode_norm,
        "bytes": final_bytes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Classification, MediaKind, NewItem, Source};

    #[test]
    fn non_destructive_sync_preserves_user_notes_and_creates_graph_links() {
        let tmp = std::env::temp_dir().join(format!("bm_obs_test_{}", uuid::Uuid::new_v4()));
        let db_path = tmp.join("test.db");
        let vault_path = tmp.join("Vault");
        fs::create_dir_all(&vault_path).unwrap();

        let db = Db::open(&db_path).unwrap();
        let item1 = NewItem {
            source: Source::X,
            source_key: "x:12345".into(),
            url: Some("https://x.com/user/status/12345".into()),
            text: Some("Cara membangun AI Agent dengan Rust dan MCP".into()),
            author: Some("@dev".into()),
            saved_at: Some(1_760_000_000),
            media_kind: MediaKind::Text,
            local_media: vec![],
            collection: None,
        };
        let item2 = NewItem {
            source: Source::TikTok,
            source_key: "tt:67890".into(),
            url: Some("https://tiktok.com/@dev/video/67890".into()),
            text: Some("Optimasi async runtime di Rust".into()),
            author: Some("@rustacean".into()),
            saved_at: Some(1_760_000_100),
            media_kind: MediaKind::Video,
            local_media: vec![],
            collection: None,
        };
        db.insert_items(&[item1, item2], None).unwrap();
        let cls1 = Classification {
            category: "Teknologi & AI".into(),
            is_new_category: true,
            category_description: "Catatan AI dan pemrograman".into(),
            subcategory: "AI Agent".into(),
            tags: vec!["rust".into(), "mcp server".into()],
            summary: "Panduan membangun MCP server lokal dengan Rust".into(),
            content_type: "tutorial".into(),
            language: "id".into(),
            key_points: vec!["Gunakan stdio JSON-RPC".into()],
            actionable_steps: vec!["Buat crate bm-mcp".into()],
            entities: vec!["Rust".into(), "SoloEntity".into()],
            ocr_text: String::new(),
            when_useful: "Saat integrasi AI Agent lokal".into(),
            confidence: 0.92,
            ..Default::default()
        };
        let cls2 = Classification {
            category: "Teknologi & AI".into(),
            is_new_category: false,
            category_description: "Catatan AI dan pemrograman".into(),
            subcategory: "Rust".into(),
            tags: vec!["rust".into()],
            summary: "Optimasi performa aplikasi desktop Rust".into(),
            content_type: "tutorial".into(),
            language: "id".into(),
            key_points: vec!["Zero-copy parsing".into()],
            actionable_steps: vec!["Pakai rayon".into()],
            entities: vec!["Rust".into()],
            ocr_text: String::new(),
            when_useful: "Saat tuning throughput".into(),
            confidence: 0.90,
            ..Default::default()
        };
        db.save_classification(1, &cls1, "xiaomi/mimo-v2.6-pro", "{}", true)
            .unwrap();
        db.save_classification(2, &cls2, "xiaomi/mimo-v2.6-pro", "{}", true)
            .unwrap();

        let mut settings = Settings::default();
        settings.obsidian_vault_dir = vault_path.display().to_string();
        settings.obsidian_subfolder = "BookmarkMaster".into();
        settings.obsidian_create_entity_notes = true;

        let res1 = sync_vault_all(&db, &settings).unwrap();
        assert_eq!(res1.notes_written, 2);
        assert_eq!(res1.categories_written, 1);
        assert_eq!(
            res1.entities_written, 1,
            "only entities with >= MIN_ENTITY_MENTIONS should become hub pages"
        );

        // Verify Dashboard, Category MOC, qualifying Entity note, and Graph preset exist
        let root = vault_path.join("BookmarkMaster");
        assert!(root.join("_Dashboard.md").exists());
        assert!(root.join("Categories").join("Teknologi & AI.md").exists());
        assert!(root.join("Entities").join("Rust.md").exists());
        assert!(
            !root.join("Entities").join("SoloEntity.md").exists(),
            "singleton entities must not generate Entity pages"
        );
        let rust_entity_md = fs::read_to_string(root.join("Entities").join("Rust.md")).unwrap();
        assert!(
            !rust_entity_md.contains("[[_Dashboard"),
            "entity notes must not link back to _Dashboard"
        );

        let graph_path = vault_path.join(".obsidian").join("graph.json");
        assert!(graph_path.exists());
        let graph_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&graph_path).unwrap()).unwrap();
        assert_eq!(graph_val["search"], "-file:_Dashboard");
        assert_eq!(graph_val["hideUnresolved"], true);
        assert_eq!(graph_val["colorGroups"].as_array().unwrap().len(), 3);

        // Create stale auto-generated notes & a user-authored note, plus customize graph.json
        fs::write(
            root.join("Entities").join("OldSingleton.md"),
            "<!-- BM:INDEX -->\nstale entity",
        )
        .unwrap();
        fs::write(
            root.join("Categories").join("OldCluster.md"),
            "<!-- BM:INDEX -->\nstale cat",
        )
        .unwrap();
        fs::write(
            root.join("Entities").join("MyCustomNote.md"),
            "# Catatan User\nJangan hapus!",
        )
        .unwrap();
        let mut custom_graph = graph_val.clone();
        custom_graph["search"] = serde_json::json!("path:BookmarkMaster/Categories");
        fs::write(
            &graph_path,
            serde_json::to_string_pretty(&custom_graph).unwrap(),
        )
        .unwrap();

        // Append personal note to item 1
        let items_dir = root.join("Items");
        let item_file = fs::read_dir(&items_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("BM-0001"))
            })
            .unwrap();
        let mut content = fs::read_to_string(&item_file).unwrap();
        assert!(content.contains("[[Entities/Rust|Rust]]"));
        assert!(!content.contains("[[Entities/SoloEntity"));
        assert!(content.contains("SoloEntity"));
        assert!(content.contains("[[Categories/Teknologi & AI|Teknologi & AI]]"));
        content.push_str("Ini catatan pribadiku yang penting banget!\n");
        fs::write(&item_file, content).unwrap();

        // Re-sync with an updated summary (which changes the filename slug!)
        let mut cls1_updated = cls1.clone();
        cls1_updated.summary = "Judul Baru Setelah Klasifikasi Ulang".into();
        db.save_classification(1, &cls1_updated, "xiaomi/mimo-v2.6-pro", "{}", true)
            .unwrap();

        let res2 = sync_vault_all(&db, &settings).unwrap();
        assert_eq!(res2.notes_updated, 2);
        assert!(!root.join("Entities").join("OldSingleton.md").exists());
        assert!(!root.join("Categories").join("OldCluster.md").exists());
        assert!(
            root.join("Entities").join("MyCustomNote.md").exists(),
            "user-authored notes without INDEX_MARKER must never be pruned"
        );
        let graph_after: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&graph_path).unwrap()).unwrap();
        assert_eq!(
            graph_after["search"],
            "path:BookmarkMaster/Categories",
            "customized graph.json must not be overwritten"
        );

        let files: Vec<PathBuf> = fs::read_dir(&items_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(files.len(), 2, "old renamed file must be cleaned up");
        let item1_after = files
            .iter()
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("BM-0001"))
            })
            .unwrap();
        let updated = fs::read_to_string(item1_after).unwrap();
        assert!(updated.contains("Judul Baru Setelah Klasifikasi Ulang"));
        assert!(
            updated.contains("Ini catatan pribadiku yang penting banget!"),
            "user notes below BM:AUTO:END must be preserved across rename/re-sync"
        );

        // Quarantining item 1 must exclude it from hybrid_search & move note into _Quarantine/
        db.set_quarantined(1, true);
        assert!(db.hybrid_search(None, "Judul Baru", None, 10).is_empty());
        assert_eq!(db.count_suspicious(), 1);
        sync_single_item(&db, 1, &settings).unwrap();
        assert_eq!(fs::read_dir(&items_dir).unwrap().flatten().count(), 1);
        assert_eq!(fs::read_dir(root.join("_Quarantine")).unwrap().flatten().count(), 1);

        // Releasing quarantine must restore note & keep user notes intact
        db.set_quarantined(1, false);
        sync_single_item(&db, 1, &settings).unwrap();
        let restored_item1 = fs::read_dir(&items_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("BM-0001"))
            })
            .unwrap();
        assert_eq!(fs::read_dir(&items_dir).unwrap().flatten().count(), 2);
        assert!(fs::read_to_string(&restored_item1)
            .unwrap()
            .contains("Ini catatan pribadiku yang penting banget!"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn vault_note_tools_enforce_path_jail_and_preserve_personal_notes() {
        let tmp = std::env::temp_dir().join(format!("bm_obs_tools_{}", uuid::Uuid::new_v4()));
        let db_path = tmp.join("test.db");
        let vault_path = tmp.join("Vault");
        fs::create_dir_all(&vault_path).unwrap();

        let db = Db::open(&db_path).unwrap();
        let item = NewItem {
            source: Source::X,
            source_key: "x:999".into(),
            url: Some("https://x.com/dev/status/999".into()),
            text: Some("Rust MCP tutorial".into()),
            author: Some("@dev".into()),
            saved_at: Some(1_760_000_000),
            media_kind: MediaKind::Text,
            local_media: vec![],
            collection: None,
        };
        db.insert_items(&[item], None).unwrap();
        let cls = Classification {
            category: "Alat AI Coding".into(),
            is_new_category: true,
            category_description: "Tools coding".into(),
            subcategory: "MCP".into(),
            tags: vec!["rust".into()],
            summary: "Tutorial Rust MCP Server".into(),
            content_type: "tutorial".into(),
            language: "id".into(),
            key_points: vec!["Pure Rust".into()],
            actionable_steps: vec!["Compile".into()],
            entities: vec!["Rust".into()],
            ocr_text: String::new(),
            when_useful: "Saat buat MCP".into(),
            confidence: 0.95,
            ..Default::default()
        };
        db.save_classification(1, &cls, "test-model", "{}", true).unwrap();

        let mut settings = Settings::default();
        settings.obsidian_vault_dir = vault_path.display().to_string();
        settings.obsidian_subfolder = String::new();
        settings.obsidian_create_entity_notes = true;

        sync_vault_all(&db, &settings).unwrap();

        // 1. append_personal_note writes below BM:AUTO:END and survives re-sync
        let app_res = append_personal_note(&db, &settings, 1, "Coba pakai ini di proyek v0.4.0").unwrap();
        assert_eq!(app_res["appended"], true);
        let rel_note_path = app_res["path"].as_str().unwrap().to_string();

        sync_vault_all(&db, &settings).unwrap();
        let read_res = read_vault_note(&settings, &rel_note_path).unwrap();
        let note_txt = read_res["content"].as_str().unwrap();
        assert!(note_txt.contains("Coba pakai ini di proyek v0.4.0"));
        assert!(note_txt.contains(AUTO_END));

        // 2. read_vault_note blocks traversal & dotfiles
        assert!(read_vault_note(&settings, "../secret.md").is_err());
        assert!(read_vault_note(&settings, ".obsidian/graph.json").is_err());

        // 3. create_vault_note allows user folders and blocks managed folders
        let cr = create_vault_note(&settings, "Projects/Plan.md", "# Project Plan\nLangkah 1", "create").unwrap();
        assert_eq!(cr["mode"], "create");
        assert!(create_vault_note(&settings, "Projects/Plan.md", "duplicate", "create").is_err());
        let ap = create_vault_note(&settings, "Projects/Plan.md", "Langkah 2", "append").unwrap();
        assert_eq!(ap["mode"], "append");
        let plan_read = read_vault_note(&settings, "Projects/Plan.md").unwrap();
        assert!(plan_read["content"].as_str().unwrap().contains("Langkah 1\n\nLangkah 2"));

        assert!(create_vault_note(&settings, "Items/hack.md", "x", "create").is_err());
        assert!(create_vault_note(&settings, "Categories/hack.md", "x", "create").is_err());
        assert!(create_vault_note(&settings, "_Dashboard.md", "x", "overwrite").is_err());

        let _ = fs::remove_dir_all(&tmp);
    }
}
