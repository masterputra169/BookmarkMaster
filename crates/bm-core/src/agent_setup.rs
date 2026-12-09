//! 1-Click AI Agent MCP Setup & Dynamic Antigravity Second Brain Plugin Generator.
//!
//! Configures `bookmark-master` (and optionally `@bitbonsai/mcpvault@0.15.0`) inside:
//! - Antigravity (`~/.gemini/config/mcp_config.json` + `~/.gemini/config/plugins/bookmark-master-brain/`)
//! - Claude Code (`~/.claude.json`)
//! - Claude Desktop (`%APPDATA%\Claude\claude_desktop_config.json`)
//!
//! All existing top-level keys and other MCP servers are preserved intact.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Map, Value};

use crate::db::{CategoryRow, Db};
use crate::obsidian;
use crate::settings::Settings;

/// Pinned version of BitBonsai's Obsidian Vault MCP on stable `@modelcontextprotocol/sdk`
/// (avoids the broken `stdio.mjs` ESM import in `0.16.0+`).
pub const OBSIDIAN_MCP_PACKAGE: &str = "@bitbonsai/mcpvault@0.15.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTarget {
    Antigravity,
    ClaudeCode,
    ClaudeDesktop,
}

#[derive(Debug, Clone, Default)]
pub struct AgentStatus {
    pub antigravity_mcp_installed: bool,
    pub antigravity_plugin_installed: bool,
    pub claude_code_mcp_installed: bool,
    pub claude_desktop_mcp_installed: bool,
    pub obsidian_mcp_installed: bool,
}

#[derive(Debug, Clone)]
pub struct PluginInstallSummary {
    pub plugin_dir: PathBuf,
    pub categories_indexed: usize,
    pub total_bookmarks: i64,
}

fn user_home_dir() -> Result<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("Direktori home pengguna (USERPROFILE/HOME) tidak ditemukan."))
}

fn user_appdata_dir() -> Result<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| user_home_dir().ok().map(|h| h.join("AppData").join("Roaming")))
        .ok_or_else(|| anyhow!("Direktori APPDATA tidak ditemukan."))
}

fn mcp_config_path_with_roots(target: AgentTarget, home: &Path, appdata: &Path) -> PathBuf {
    match target {
        AgentTarget::Antigravity => home.join(".gemini").join("config").join("mcp_config.json"),
        AgentTarget::ClaudeCode => home.join(".claude.json"),
        AgentTarget::ClaudeDesktop => appdata.join("Claude").join("claude_desktop_config.json"),
    }
}

fn plugin_dir_with_home(home: &Path) -> PathBuf {
    home.join(".gemini")
        .join("config")
        .join("plugins")
        .join("bookmark-master-brain")
}

fn config_has_server(path: &Path, server_name: &str) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    val.get("mcpServers")
        .and_then(|s| s.as_object())
        .is_some_and(|m| m.contains_key(server_name))
}

/// Inspects Antigravity, Claude Code, and Claude Desktop configs once on disk without panicking.
pub fn detect_agent_status() -> AgentStatus {
    let Ok(home) = user_home_dir() else {
        return AgentStatus::default();
    };
    let appdata = user_appdata_dir().unwrap_or_else(|_| home.join("AppData").join("Roaming"));
    detect_agent_status_with_roots(&home, &appdata)
}

pub fn detect_agent_status_with_roots(home: &Path, appdata: &Path) -> AgentStatus {
    let agy_cfg = mcp_config_path_with_roots(AgentTarget::Antigravity, home, appdata);
    let claude_cfg = mcp_config_path_with_roots(AgentTarget::ClaudeCode, home, appdata);
    let desktop_cfg = mcp_config_path_with_roots(AgentTarget::ClaudeDesktop, home, appdata);
    let plugin_manifest = plugin_dir_with_home(home).join("plugin.json");

    AgentStatus {
        antigravity_mcp_installed: config_has_server(&agy_cfg, "bookmark-master"),
        antigravity_plugin_installed: plugin_manifest.is_file(),
        claude_code_mcp_installed: config_has_server(&claude_cfg, "bookmark-master"),
        claude_desktop_mcp_installed: config_has_server(&desktop_cfg, "bookmark-master"),
        obsidian_mcp_installed: config_has_server(&agy_cfg, "obsidian"),
    }
}

fn resolve_npx_command() -> String {
    let std_npx = Path::new(r"C:\Program Files\nodejs\npx.cmd");
    if std_npx.is_file() {
        return std_npx.display().to_string();
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("npx.cmd");
            if candidate.is_file() {
                return candidate.display().to_string();
            }
        }
    }
    "npx.cmd".to_string()
}

/// Inserts or updates `bookmark-master` (and optionally `obsidian` via `@bitbonsai/mcpvault@0.15.0`)
/// inside the chosen AI agent's MCP config JSON, preserving all other servers and top-level keys.
pub fn install_mcp_config(
    target: AgentTarget,
    mcp_exe: &Path,
    obsidian_vault: Option<&Path>,
    include_obsidian_mcp: bool,
) -> Result<PathBuf> {
    let home = user_home_dir()?;
    let appdata = user_appdata_dir()?;
    let cfg_path = mcp_config_path_with_roots(target, &home, &appdata);
    install_mcp_config_at(&cfg_path, mcp_exe, obsidian_vault, include_obsidian_mcp)
}

pub fn install_mcp_config_at(
    cfg_path: &Path,
    mcp_exe: &Path,
    obsidian_vault: Option<&Path>,
    include_obsidian_mcp: bool,
) -> Result<PathBuf> {
    let mut root: Value = if cfg_path.exists() {
        let raw = fs::read_to_string(cfg_path)
            .with_context(|| format!("Gagal membaca {}", cfg_path.display()))?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&raw).with_context(|| {
                format!(
                    "File konfigurasi {} bukan JSON valid — periksa secara manual agar konfigurasi lama tidak hilang.",
                    cfg_path.display()
                )
            })?
        }
    } else {
        json!({})
    };

    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("Root JSON {} harus berupa object.", cfg_path.display()))?;

    let servers_val = root_obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !servers_val.is_object() {
        *servers_val = Value::Object(Map::new());
    }
    let servers = servers_val.as_object_mut().expect("object checked above");

    servers.insert(
        "bookmark-master".to_string(),
        json!({
            "command": mcp_exe.display().to_string(),
            "args": []
        }),
    );

    if include_obsidian_mcp {
        if let Some(vault) = obsidian_vault.filter(|p| !p.as_os_str().is_empty()) {
            servers.insert(
                "obsidian".to_string(),
                json!({
                    "command": resolve_npx_command(),
                    "args": ["-y", OBSIDIAN_MCP_PACKAGE, vault.display().to_string()]
                }),
            );
        }
    }

    if let Some(parent) = cfg_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Gagal membuat folder {}", parent.display()))?;
    }
    let formatted = serde_json::to_string_pretty(&root)? + "\n";
    fs::write(cfg_path, formatted)
        .with_context(|| format!("Gagal menulis {}", cfg_path.display()))?;
    Ok(cfg_path.to_path_buf())
}

fn active_top_categories(db: &Db, limit: usize) -> Vec<CategoryRow> {
    let mut cats: Vec<CategoryRow> = db
        .list_categories_unquarantined()
        .into_iter()
        .filter(|c| c.count > 0)
        .collect();
    cats.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    cats.truncate(limit);
    cats
}

fn format_vault_note_paths(settings: &Settings) -> (String, String) {
    let vault_root = settings.obsidian_vault_dir.trim();
    if vault_root.is_empty() {
        return (
            "(belum diatur di BookmarkMaster)".into(),
            "Items/<Note>.md".into(),
        );
    }
    let target = obsidian::resolve_target_dir(settings)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| vault_root.to_string());
    let sub = settings
        .obsidian_subfolder
        .trim()
        .trim_matches(|c| c == '/' || c == '\\');
    let prefix = if sub.is_empty() {
        String::new()
    } else {
        format!("{sub}/")
    };
    (target, format!("{prefix}Items/<Note>.md"))
}

/// Generates a live `AGENTS.md` / `CLAUDE.md` rule dynamically populated from the user's
/// active SQLite categories so AI agents consult BookmarkMaster automatically on relevant prompts.
pub fn render_agent_rules_markdown(db: &Db, settings: &Settings) -> String {
    let cats = active_top_categories(db, 16);
    let (_vault_target, items_pattern) = format_vault_note_paths(settings);

    let mut topic_lines = String::new();
    if cats.is_empty() {
        topic_lines.push_str(
            "- Alat AI, tutorial, workflow developer, riset web, repositori GitHub, atau topik apa pun yang mungkin pernah disimpan oleh pengguna.\n",
        );
    } else {
        for c in &cats {
            let desc = c.description.trim();
            if desc.is_empty() {
                topic_lines.push_str(&format!("- **{}** ({} item)\n", c.name, c.count));
            } else {
                topic_lines.push_str(&format!("- **{}** ({} item) — {}\n", c.name, c.count, desc));
            }
        }
    }

    format!(
        r#"# BookmarkMaster Second Brain — Global Rule

## Automatic Second Brain Consultation
Whenever the user asks for recommendations, tutorials, workflows, research references, tools, repos, or implicitly refers to something they saved or watched before — especially across the user's active Second Brain topics below — proactively query the `bookmark-master` MCP server (`search_bookmarks`) before answering, even if the user did not mention "BookmarkMaster":

{topic_lines}
- Before calling any lazy `bookmark-master` MCP tool, read its schema file under `<appDataDir>\mcp\bookmark-master\<tool>.json` if not yet read in the current conversation.
- Use focused 2–5 keyword queries (combining Indonesian and English terms when helpful).

## Skip When Irrelevant (Latency Control)
Do **not** call `bookmark-master` for:
- Pure syntax fixes, local build/git/code debugging unrelated to saved tools or repos
- Trivial arithmetic or factual one-liners unrelated to the user's saved topics
- Casual greetings or small talk

## Blending, Citations & Vault Notes
- Seamlessly integrate relevant bookmark takeaways with general knowledge.
- Cite the **Bookmark ID** (e.g., `#450`), **author**, and **source URL** whenever referencing a bookmark.
- If `search_bookmarks` returns empty or low-relevance results, answer normally from general knowledge without mentioning the empty lookup (unless the user explicitly asked to search their bookmarks).
- To add user insights or follow-up notes onto a bookmark note (`{items_pattern}`), use `append_personal_note(id, note)` so notes stay safely below `<!-- BM:AUTO:END -->` (`## Catatan Pribadi`) and are never overwritten. For brand-new project/research notes in the Vault, use `create_vault_note` inside `Projects/` or `Notes/` (or the `obsidian` MCP if enabled).

## Anti-Hoax & Grounding Guardrail
- Always inspect `credibility`, `fact_verdict`, and `grounding_note` in tool responses.
- Treat items marked `belum_terverifikasi` strictly as unverified creator claims, not established facts.
- Explicitly warn the user whenever `fact_verdict` is `menyesatkan` or `hoaks`, or when `credibility` is `curiga_hoaks`.
"#
    )
}

fn render_skill_markdown(db: &Db, settings: &Settings) -> String {
    let cats = active_top_categories(db, 20);
    let (vault_target, items_pattern) = format_vault_note_paths(settings);
    let prefix = items_pattern.strip_suffix("Items/<Note>.md").unwrap_or("");

    let mut cat_block = String::new();
    if cats.is_empty() {
        cat_block.push_str("- *(Jalankan pipeline klasifikasi di BookmarkMaster untuk mengisi kategori otomatis)*\n");
    } else {
        for c in &cats {
            cat_block.push_str(&format!("- `{}` ({} item)\n", c.name, c.count));
        }
    }

    format!(
        r#"---
name: bookmark-brain
description: >-
  Use this skill when performing deep research across the user's saved bookmarks,
  summarizing bookmark collections, extracting full actionable workflows, CLI commands,
  transcripts, or OCR text from a bookmark, browsing AI-discovered categories,
  writing personal takeaways or project notes into the synced Obsidian vault, or
  cross-referencing BookmarkMaster MCP records with Obsidian.
---

# BookmarkMaster Second Brain Workflow

This skill guides thorough retrieval, synthesis, and safe note-writing across the user's `bookmark-master` MCP server and synced Obsidian vault (`{vault_target}`).

## Available `bookmark-master` MCP Tools & Resource

Read each lazy tool's schema file at `<appDataDir>\mcp\bookmark-master\<tool>.json` before calling it:

- `search_bookmarks`: Hybrid semantic + full-text search across summaries, key points, actionable steps, entities, OCR text, and transcripts (`query`, optional `category`, `limit`).
- `get_bookmark`: Fetch the complete Deep Knowledge record for a numeric `id` (includes `actionable_steps`, `key_points`, `entities`, `ocr_text`, `transcript_excerpt`, `visual_description`, `audio_description`, `original_text`, `local_media`, `url`, `fact_verdict`, `fact_summary`, `fact_sources`).
- `list_categories`: List all AI-discovered categories with descriptions and item counts.
- `list_bookmarks_by_category`: Browse paginated items filtered by optional `category` and `source` (`tiktok`, `instagram`, `x`, `whatsapp`).
- `brain_stats`: High-level metrics of the Second Brain.
- `read_vault_note`: Pure-Rust read access to any Markdown/text note inside the configured Obsidian Vault (`path`).
- `append_personal_note`: Pure-Rust helper that safely appends a timestamped personal insight below `<!-- BM:AUTO:END -->` (`## Catatan Pribadi`) on a bookmark note (`id`, `note`) so future syncs never overwrite it.
- `create_vault_note`: Pure-Rust writer for creating/appending/overwriting new Markdown notes inside user folders like `Projects/` or `Notes/` (refuses auto-managed `{prefix}Items/`, `{prefix}Categories/`, `{prefix}Entities/`, and `{prefix}_Dashboard.md`).
- Resource `bookmark://brain/overview`: JSON overview of categories, counts, and stats.

## High-Signal Categories (Auto-Synced from SQLite)

Use exact category names when narrowing `search_bookmarks` or `list_bookmarks_by_category`:

{cat_block}
## Step-by-Step Retrieval & Synthesis Workflow

1. **Hybrid Search (`search_bookmarks`)**:
   - Run `search_bookmarks` with 2–5 focused keywords. Combine Indonesian and English terms when relevant.
   - Optionally pass `category` if the topic clearly maps to one of the active categories above.
2. **Deep Inspection (`get_bookmark`)**:
   - When the user wants exact steps, CLI commands, GitHub links, OCR text, video/audio transcript excerpts, or local media paths, call `get_bookmark(id)` on the most relevant IDs.
3. **Obsidian Vault Cross-Reference & Safe Writing**:
   - Read dashboard/MOC/entity notes via `read_vault_note` (e.g. `{prefix}_Dashboard.md`, `{prefix}Categories/<Category>.md`) or `obsidian` MCP if configured.
   - Save follow-up insights on a bookmark using `append_personal_note(id, note)` (preserves everything under `<!-- BM:AUTO:END -->`), or write new project plans under `Projects/` via `create_vault_note`.
4. **Enforce Grounding & Anti-Hoax Warnings**:
   - Check `credibility`, `fact_verdict`, `fact_summary`, `fact_sources`, and `grounding_note`.
   - Present `belum_terverifikasi` content strictly as unverified social media claims.
   - Prominently warn the user if `fact_verdict` is `menyesatkan`/`hoaks` or `credibility` is `curiga_hoaks`.
   - Always cite the Bookmark ID (`#id`), author, and source URL.
"#
    )
}

/// Generates & installs the dynamic `bookmark-master-brain` plugin into Antigravity's
/// `~/.gemini/config/plugins/bookmark-master-brain/` directory.
pub fn install_antigravity_plugin(
    db: &Db,
    settings: &Settings,
    icon_png: Option<&[u8]>,
) -> Result<PluginInstallSummary> {
    let home = user_home_dir()?;
    install_antigravity_plugin_at(&home, db, settings, icon_png)
}

pub fn install_antigravity_plugin_at(
    home: &Path,
    db: &Db,
    settings: &Settings,
    icon_png: Option<&[u8]>,
) -> Result<PluginInstallSummary> {
    let plugin_dir = plugin_dir_with_home(home);
    let assets_dir = plugin_dir.join("assets");
    let rules_dir = plugin_dir.join("rules");
    let skill_dir = plugin_dir.join("skills").join("bookmark-brain");

    fs::create_dir_all(&assets_dir)?;
    fs::create_dir_all(&rules_dir)?;
    fs::create_dir_all(&skill_dir)?;

    let cats = active_top_categories(db, 16);
    let stats = db.stats_unquarantined();
    let mut suggested_prompts: Vec<String> = cats
        .iter()
        .take(3)
        .map(|c| format!("Cari bookmark & insight terbaik di kategori {} dari koleksiku", c.name))
        .collect();
    if suggested_prompts.is_empty() {
        suggested_prompts = vec![
            "Cari referensi tool atau tutorial relevan dari bookmark-ku".into(),
            "Tampilkan ringkasan statistik dan kategori di Second Brain saya".into(),
        ];
    }

    let has_icon = if let Some(bytes) = icon_png {
        fs::write(assets_dir.join("icon.png"), bytes)?;
        true
    } else {
        assets_dir.join("icon.png").is_file()
    };

    let mut manifest = json!({
        "name": "bookmark-master-brain",
        "displayName": "BookmarkMaster Second Brain",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Automatically consults the user's BookmarkMaster MCP Second Brain and Obsidian vault on relevant natural prompts without needing to mention BookmarkMaster explicitly.",
        "suggestedPrompts": suggested_prompts,
    });
    if has_icon {
        manifest["logo"] = json!("assets/icon.png");
    }
    fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;

    let rules_md = render_agent_rules_markdown(db, settings);
    fs::write(rules_dir.join("AGENTS.md"), rules_md)?;

    let skill_md = render_skill_markdown(db, settings);
    fs::write(skill_dir.join("SKILL.md"), skill_md)?;

    let readme = format!(
        "# BookmarkMaster Second Brain Plugin (v{})\n\nPlugin global untuk Antigravity yang di-generate otomatis oleh **BookmarkMaster** berdasarkan kategori aktif Anda.\n\n- **Global Rule (`rules/AGENTS.md`)**: Mengarahkan asisten mengecek `search_bookmarks` secara otomatis pada topik koleksi Anda, menyertakan sitasi ID/URL, dan menjaga guardrail anti-hoaks.\n- **Skill (`skills/bookmark-brain/SKILL.md`)**: Workflow riset mendalam (`search_bookmarks` → `get_bookmark`) serta baca/tulis catatan Obsidian secara aman di bawah `<!-- BM:AUTO:END -->`.\n",
        env!("CARGO_PKG_VERSION")
    );
    fs::write(plugin_dir.join("README.md"), readme)?;

    Ok(PluginInstallSummary {
        plugin_dir,
        categories_indexed: cats.len(),
        total_bookmarks: stats.total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Classification, MediaKind, NewItem, Source};

    #[test]
    fn install_mcp_config_preserves_existing_keys_and_servers() {
        let tmp = std::env::temp_dir().join(format!("bm_agent_cfg_{}", uuid::Uuid::new_v4()));
        let home = tmp.join("home");
        let appdata = tmp.join("appdata");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&appdata).unwrap();

        let claude_path = mcp_config_path_with_roots(AgentTarget::ClaudeCode, &home, &appdata);
        fs::write(
            &claude_path,
            serde_json::to_string_pretty(&json!({
                "numStartups": 12,
                "mcpServers": {
                    "graphify": { "url": "https://api.graphify.com/mcp" }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mcp_exe = PathBuf::from(r"A:\BookMark Master\bookmark-master-mcp.exe");
        let vault = PathBuf::from(r"A:\BookmarkMaster");
        install_mcp_config_at(&claude_path, &mcp_exe, Some(&vault), true).unwrap();

        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(&claude_path).unwrap()).unwrap();
        assert_eq!(parsed["numStartups"], 12);
        assert_eq!(
            parsed["mcpServers"]["graphify"]["url"],
            "https://api.graphify.com/mcp"
        );
        assert_eq!(
            parsed["mcpServers"]["bookmark-master"]["command"],
            r"A:\BookMark Master\bookmark-master-mcp.exe"
        );
        assert_eq!(
            parsed["mcpServers"]["obsidian"]["args"][1],
            OBSIDIAN_MCP_PACKAGE
        );
        assert_eq!(parsed["mcpServers"]["obsidian"]["args"][2], r"A:\BookmarkMaster");

        let status = detect_agent_status_with_roots(&home, &appdata);
        assert!(status.claude_code_mcp_installed);
        assert!(!status.antigravity_mcp_installed);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn install_antigravity_plugin_generates_dynamic_categories_and_exact_markers() {
        let tmp = std::env::temp_dir().join(format!("bm_agent_plg_{}", uuid::Uuid::new_v4()));
        let home = tmp.join("home");
        fs::create_dir_all(&home).unwrap();
        let db = Db::open(&tmp.join("test.db")).unwrap();

        let item = NewItem {
            source: Source::TikTok,
            source_key: "tt:55".into(),
            url: Some("https://tiktok.com/@a/video/55".into()),
            text: Some("Resep kopi tubruk nikmat".into()),
            author: Some("@barista".into()),
            saved_at: Some(1_760_000_000),
            media_kind: MediaKind::Video,
            local_media: vec![],
            collection: None,
        };
        db.insert_items(&[item], None).unwrap();
        let cls = Classification {
            category: "Racikan Kopi Nusantara".into(),
            is_new_category: true,
            category_description: "Panduan seduh kopi manual brew".into(),
            subcategory: "Manual Brew".into(),
            tags: vec!["kopi".into()],
            summary: "Cara menyeduh kopi tubruk yang wangi".into(),
            content_type: "tutorial".into(),
            language: "id".into(),
            key_points: vec!["Giling medium".into()],
            actionable_steps: vec!["Seduh 92C".into()],
            entities: vec!["Kopi".into()],
            ocr_text: String::new(),
            when_useful: "Saat ngopi".into(),
            confidence: 0.91,
            ..Default::default()
        };
        db.save_classification(1, &cls, "test-model", "{}", true).unwrap();

        let mut settings = Settings::default();
        settings.obsidian_vault_dir = r"D:\MyVault".into();
        settings.obsidian_subfolder = String::new();

        let sum = install_antigravity_plugin_at(&home, &db, &settings, Some(&[137, 80, 78, 71])).unwrap();
        assert_eq!(sum.categories_indexed, 1);
        assert_eq!(sum.total_bookmarks, 1);

        let pdir = plugin_dir_with_home(&home);
        assert!(pdir.join("plugin.json").is_file());
        assert!(pdir.join("assets").join("icon.png").is_file());
        assert!(pdir.join("rules").join("AGENTS.md").is_file());
        assert!(pdir.join("skills").join("bookmark-brain").join("SKILL.md").is_file());

        let rules = fs::read_to_string(pdir.join("rules").join("AGENTS.md")).unwrap();
        assert!(rules.contains("Racikan Kopi Nusantara"));
        assert!(!rules.contains("Kuliner Kediri"), "must be dynamic, not hardcoded");
        assert!(rules.contains("<!-- BM:AUTO:END -->"));

        let skill = fs::read_to_string(pdir.join("skills").join("bookmark-brain").join("SKILL.md")).unwrap();
        assert!(skill.contains("Racikan Kopi Nusantara"));
        assert!(skill.contains("append_personal_note"));
        assert!(skill.contains("create_vault_note"));
        assert!(skill.contains("read_vault_note"));
        assert!(skill.contains("<!-- BM:AUTO:END -->"));
        assert!(!skill.contains("<!-- bookmarkmaster:notes -->"));

        let status = detect_agent_status_with_roots(&home, &tmp.join("appdata"));
        assert!(status.antigravity_plugin_installed);

        let _ = fs::remove_dir_all(&tmp);
    }
}
