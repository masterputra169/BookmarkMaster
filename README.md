<div align="center">

<img src="crates/bm-app/assets/icon_256.png" alt="BookmarkMaster Logo" width="96" height="96" />

# BookmarkMaster

**Local-first, 100% Pure-Rust Windows desktop app & stdio MCP server that turns TikTok, Instagram, X, and WhatsApp bookmarks into a multimodal AI Second Brain — with real-time hoax fact-checking and Obsidian Graph View sync.**

[![GitHub Release](https://img.shields.io/github/v/release/masterputra169/BookmarkMaster?label=Release&color=5e6ad2)](https://github.com/masterputra169/BookmarkMaster/releases/latest)
[![GitHub Downloads](https://img.shields.io/github/downloads/masterputra169/BookmarkMaster/total?label=Downloads&color=22c55e)](https://github.com/masterputra169/BookmarkMaster/releases)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B_Pure_Rust-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows_x64-0078D6?logo=windows)](https://github.com/masterputra169/BookmarkMaster/releases)
[![MCP](https://img.shields.io/badge/MCP-JSON--RPC_2.0-5e6ad2)](#local-mcp-server-bookmark-master-mcpexe)
[![M8ven Score](https://m8ven.ai/badge/mcp/masterputra169/bookmarkmaster)](https://m8ven.ai/mcp/masterputra169/bookmarkmaster?s=readme)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

[**Download Release v0.4.0**](https://github.com/masterputra169/BookMarkMaster/releases/latest) • [Screenshots](#screenshots) • [Features](#key-features) • [Quick Start](#quick-start-prebuilt-windows-release) • [AI Providers](#two-official-multimodal-ai-providers) • [MCP Setup](#local-mcp-server-bookmark-master-mcpexe) • [Build from Source](#building-from-source-windows)

<br />

<img src="docs/screenshots/dashboard.png" alt="BookmarkMaster Dashboard Overview" width="100%" />

</div>

---

## Why BookmarkMaster?

Most saved social bookmarks end up forgotten in giant platform silos—broken links, unsearchable screenshots, and 60-second reels whose actual takeaways, CLI commands, or recipes are buried inside video and audio.

**BookmarkMaster** pulls all of your saved content into one **local-first SQLite library**, downloads media using an embedded pure-Rust extractor engine (`mv-engine`), runs **multimodal AI classification** over the actual video, audio, images, PDFs, and captions, verifies suspicious claims with **real-time web fact-checking**, groups topics with **Spherical K-Means++**, syncs non-destructively into **Obsidian**, and exposes everything to AI coding agents via a **local stdio MCP server**.

- **Zero runtime bloat**: No `Python`, no `Node.js`, no `yt-dlp`, no `WebView2`, no background cloud sync server.
- **Two standalone native Windows executables**:
  - `bookmark-master.exe` — Native GPU-accelerated desktop UI (`egui` / `eframe` with Windows 11 DWM integration).
  - `bookmark-master-mcp.exe` — Ultra-fast local stdio JSON-RPC 2.0 MCP server for Antigravity, Claude Desktop, Cursor, Windsurf, and Codex.
- **Bilingual Desktop UI**: Instant live toggle between **English** and **Bahasa Indonesia** (`ID / EN`), plus eye-comfortable **Deep Carbon Dark Mode** and layered **Cool Mist Light Mode** ([`DESIGN.md`](DESIGN.md)).

---

## Screenshots

| Dashboard Overview | Bookmarks Explorer & Fact-Checking |
| :---: | :---: |
| ![Dashboard Overview](docs/screenshots/dashboard.png) | ![Bookmarks Explorer](docs/screenshots/bookmarks.png) |
| **Second Brain, Hybrid Search & MCP** | **Categories & Adaptive Auto-Clustering** |
| ![Second Brain & MCP](docs/screenshots/second-brain.png) | ![Categories & Auto-Clustering](docs/screenshots/categories.png) |

---

## Quick Start (Prebuilt Windows Release)

1. Download **`BookmarkMaster-v0.4.0-windows-x64.zip`** from the [Releases page](https://github.com/masterputra169/BookMarkMaster/releases/latest) and extract it to a folder (e.g., `D:\Apps\BookmarkMaster`).
2. Launch **`bookmark-master.exe`**.
3. Open **Settings → AI & Models** and configure one of the two official AI backends:
   - **OpenRouter (API Key)** — paste your `sk-or-v1-...` key (saved securely in Windows Credential Manager) and click **Test connection**, *or*
   - **Antigravity (OAuth Login)** — select **Antigravity (OAuth Login)**, sign in via the official `agy` CLI terminal if needed, and click **Test connection & load models**.
4. Go to **Import & X Sync** (or drag & drop export files/ZIPs anywhere onto the window) to import your TikTok, Instagram, X, WhatsApp, or pasted links.
5. Click **Start Pipeline** on the **Dashboard** (or enable **Auto-start AI after import**) and watch workers download media and build your Deep Second Brain.

---

## Key Features

### 1. Multi-Platform Official Importers
- **TikTok**: Official *Download your data* exports (`.json` / `.zip`) — Favorites, Collections, and optional Like List.
- **Instagram**: Official Meta export `saved_posts.json`, `saved_collections.json`, or full `.zip` archive (with automatic UTF-8 mojibake repair).
- **WhatsApp Personal Chat**: `Export chat` (`.txt` + media folder or `.zip` with media) supporting Android & iOS timestamp formats (Indonesian & English), attaching videos, images, voice notes (`.mp4`, `.jpg`, `.opus`, `.m4a`, `.pdf`), extracting embedded social URLs, and keeping personal notes.
- **X (Twitter)**:
  - File import: `bookmarks.js`, `bookmarks.json`, or `like.js`.
  - Direct **X API v2 Sync** (`/2/users/:id/bookmarks`) via **OAuth 2.0 + PKCE** (`127.0.0.1:8765/callback`), supporting both incremental *Fetch latest* (stops cleanly when hitting already-indexed items) and *Fetch all*.
- **Drag & Drop, Manual Paste & Auto-Watched Inbox**: Drop files anywhere on the app window, paste raw URLs/text, or drop new exports into `%USERPROFILE%\Documents\BookmarkMaster\Inbox` for automatic SHA-256 deduplicated import.

### 2. Pure-Rust Media Downloader (`mv-engine`)
- Vendored from [MediaVault v0.7.0](https://github.com/masterputra169/MediaVault) (`crates/mv-engine`).
- Extracts and downloads videos/albums/media from **TikTok, Instagram, X, YouTube, Facebook, Threads, and Pinterest** without external binaries.
- Automatically falls back to page metadata & caption text when a post has no downloadable media or requires login.

### 3. Two Official Multimodal AI Providers

| Capability | OpenRouter (Default) | Google Antigravity CLI (`agy`) |
|---|---|---|
| **Authentication** | API Key (`sk-or-v1-...`) stored in Windows Credential Manager | Official `agy` CLI headless mode (`agy -p`) using your OS keyring session |
| **Multimodal Input** | Direct base64 inline for Video, Image, Audio, PDF, Text | Native read-only `read_file(*)` inspection on local Video, Image, Audio, PDF, Text (zero base64 size overhead) |
| **Default Primary Model** | `xiaomi/mimo-v2.6-pro` | `gemini-3.8-flash-medium` |
| **Auto-Escalation Model** | `google/gemini-3.8-flash` (when confidence `< 72%` or unsupported modality) | `gemini-4-hydrogen-medium` (optional & configurable) |
| **Web Fact-Checking** | OpenRouter `web` plugin | `agy` `read_url(*)` / `search_web` |
| **Embeddings** | OpenRouter Embeddings API (e.g., `openai/text-embedding-3-small`, `nvidia/nemotron-3.5-embed-8b:free`) | Uses OpenRouter Embeddings if an API key is also present, otherwise deterministic offline `local-hash-v1` (256-d) |
| **Tool Safety** | HTTP API only | Strict `--permission` policy allowing only `read_file(*)` (+ `read_url(*)` for fact-checks) while explicitly denying `command(*)`, `write_file(*)`, `execute_url(*)`, `download_url(*)`, and `mcp(*)` |

Switching providers in **Settings → AI & Models** preserves each provider's configuration cleanly.

### 4. Deep Second Brain Extraction & Anti-Hoax Verification
- **Deep Second Brain Mode**: Extracts structured JSON fields including `category`, `subcategory`, `tags`, `summary`, `content_type`, `language`, `visual_description`, `audio_description`, `transcript_excerpt`, `key_points`, `actionable_steps` (CLI commands, recipes, step-by-step workflows), `entities` (tools, GitHub repos, models, people, brands), `ocr_text`, `when_useful`, and `confidence` score.
- **Auto-Escalation**: Bookmarks below your confidence threshold are marked **Needs review** and can be auto-escalated or manually re-verified with a stronger model in one click.
- **Misinformation Red-Flagging & Real-Time Web Fact-Checking**:
  - Classifies `credibility` (`bukan_klaim`, `wajar`, `belum_terverifikasi`, `curiga_hoaks`).
  - Automatically (or on demand) verifies claims against live web sources, producing verdicts (`valid`, `menyesatkan`, `hoaks`, `tidak_dapat_diverifikasi`) with clickable reference URLs.
  - **Batch Legacy Hoax Screening**: Screens older bookmarks in batches of 15 using existing SQLite summaries/OCR without re-downloading media.
  - **Hoax Quarantine (Anti-Memory-Poisoning)**: Debunked or manually quarantined bookmarks are automatically excluded from MCP tool results and segregated in Obsidian so AI agents never cite false information.

### 5. Auto-Clustering & Hybrid Semantic Search
- **Spherical K-Means++** in pure Rust with automatic cluster-count discovery via **Silhouette Score** (or manual target *k* from 2 to 20), plus AI cluster naming and category rename/merge tools.
- **Hybrid Search (Second Brain tab & MCP)**: Combines L2-normalized semantic embeddings with full-text keyword matching over summaries, takeaways, steps, entities, OCR text, and transcripts.

### 6. Non-Destructive Obsidian Vault Sync
- Writes rich Markdown notes to `<Vault>/<Subfolder>/`:
  - `_Dashboard.md` overview
  - `Categories/<Category>.md` Map of Content (MOC) notes
  - `Entities/<Entity>.md` hub pages so Obsidian **Graph View** automatically links related bookmarks via `[[Wikilinks]]`
  - `Items/<Bookmark>.md` with full YAML frontmatter, structured takeaways, optional copied `_Media/` embeds (`![[...]]`), and a protected `<!-- BM:AUTO:END -->` (**Personal Notes**) section that is never overwritten on re-sync.
  - `_Quarantine/` segregation for quarantined bookmarks.

### 7. Smart Failure Triage & Recovery
- Deterministic classification of failed jobs into retryable vs. permanent categories:
  - `NETWORK_ERROR`, `RATE_LIMIT`, `AI_ERROR` → **Retryable**
  - `UNAVAILABLE_MEDIA`, `GEO_RESTRICTED`, `LOGIN_REQUIRED` → **Permanent / Environment-gated**
- **Smart Retry**: Retries all transient failures while automatically skipping deleted/geo-blocked items.
- **Auto-Archive & Rollback**: Automatically (or per-group/per-item) move `UNAVAILABLE_MEDIA` or `GEO_RESTRICTED` items to **Archived (`skipped`)**, roll back individual items or entire groups to **Failed** anytime, or run **Retry Geo/Login (VPN)** after switching networks/enabling a VPN.
- **Grouped Repeated Alerts**: Collapses repetitive log spam (`×N`) in **Logs & Failure Triage**.

### 8. Responsive Native UI (`DESIGN.md`)
- Native Windows 11 DWM styled frame with **Deep Carbon Dark Mode** and **Cool Mist Light Mode**.
- Quick-View Segmented Strip (`All` | `Needs review` | `Suspected hoax` | `Failed` | `Archived`), local image thumbnails on cards, seamless infinite load-more scrolling (`+100` increments), live pipeline KPIs & charts, and one-click **CSV / JSON** export.

---

## Local MCP Server (`bookmark-master-mcp.exe`)

`bookmark-master-mcp.exe` implements **Model Context Protocol (stdio JSON-RPC 2.0, `protocolVersion: 2024-11-05`)** over your local SQLite database (`%LOCALAPPDATA%\BookmarkMaster\bookmarks.db` by default, or pass `--db <path>`). Quarantined/hoax items are excluded automatically.

### Exposed MCP Tools & Resources

| Type | Name | Description |
|---|---|---|
| Tool | `search_bookmarks` | Hybrid semantic + keyword search (`query`, optional `category`, `limit`) |
| Tool | `get_bookmark` | Full Deep Second Brain record for a bookmark `id` (takeaways, steps, entities, OCR, transcript, media paths) |
| Tool | `list_categories` | All AI categories with descriptions and counts |
| Tool | `list_bookmarks_by_category` | Paginated listing filtered by optional `category` and `source` (`tiktok`, `instagram`, `x`, `whatsapp`) |
| Tool | `brain_stats` | Summary metrics of your Second Brain (totals, deep-extracted items, categories, sources) |
| Tool | `read_vault_note` | Pure-Rust safe read of any Markdown/text note inside your configured Obsidian Vault |
| Tool | `append_personal_note` | Safely appends a timestamped takeaway below `<!-- BM:AUTO:END -->` (`## Catatan Pribadi`) so syncs never overwrite it |
| Tool | `create_vault_note` | Pure-Rust writer for new notes in user folders (`Projects/`, `Notes/`) with path-jail & managed-folder protection |
| Resource | `bookmark://brain/overview` | JSON overview of categories, counts, and stats |

### 1-Click AI Agent & Antigravity Auto-Setup

Inside **Second Brain & MCP**, you can connect your AI agents without manually editing JSON files:

- **Install to Antigravity (MCP + Plugin)** — merges `bookmark-master` (and optionally `@bitbonsai/mcpvault@0.15.0`) into `~/.gemini/config/mcp_config.json` without touching existing servers, and generates a live **`bookmark-master-brain`** plugin (`~/.gemini/config/plugins/bookmark-master-brain/`) dynamically populated from your active SQLite categories so Antigravity consults your bookmarks automatically on everyday prompts.
- **Claude Code & Claude Desktop** — 1-click install into `~/.claude.json` and `%APPDATA%\Claude\claude_desktop_config.json`, plus **Copy AGENTS.md Rule** for custom workspaces.
- **Headless CLI flags**:
  - `bookmark-master.exe --sync-obsidian` — run a full non-destructive Obsidian Vault sync & graph preset refresh from CLI.
  - `bookmark-master.exe --install-antigravity` — install/refresh Antigravity MCP config and the dynamic Second Brain plugin from CLI.

### Client Configuration (Antigravity, Claude Desktop, Cursor, Windsurf, Codex)

You can also copy this exact snippet straight from **Second Brain & MCP** inside the app:

```json
{
  "mcpServers": {
    "bookmark-master": {
      "command": "C:\\Path\\To\\BookmarkMaster\\bookmark-master-mcp.exe"
    }
  }
}
```

Optional custom database path:

```json
{
  "mcpServers": {
    "bookmark-master": {
      "command": "C:\\Path\\To\\BookmarkMaster\\bookmark-master-mcp.exe",
      "args": ["--db", "D:\\Data\\bookmarks.db"]
    }
  }
}
```

---

## Workspace Architecture

```text
BookMark Master/
├── Cargo.toml                 # Rust workspace manifest (MIT)
├── build-env.bat              # Windows MSVC / CMake build helper
├── DESIGN.md                  # Precision Software Craft UI design system tokens
├── SECURITY.md                # Local-first security architecture & disclosure policy
├── PRIVACY.md                 # Local-first privacy policy (MCP directory compliant)
├── LICENSE                    # MIT License
└── crates/
    ├── mv-engine/             # Pure-Rust media extraction & download engine (vendored MediaVault v0.7.0)
    ├── bm-core/               # SQLite DB, importers, fetcher, AI backends (OpenRouter + agy CLI),
    │                          # Deep Second Brain classifier, fact-checker, clustering, Obsidian sync, watcher, X OAuth
    ├── bm-app/                # Native Windows desktop GUI (eframe / egui + DWM chrome + ID/EN i18n + icons)
    └── bm-mcp/                # Pure-Rust stdio JSON-RPC 2.0 MCP server (with embedded Windows icon)
```

---

## Building from Source (Windows)

### Prerequisites
- **Rust** stable MSVC toolchain (`1.85+`) — <https://rustup.rs/>
- **Visual Studio Build Tools** (*Desktop development with C++* workload)

### Standard Build & Tests

`build-env.bat` locates your Visual Studio MSVC environment automatically and prevents Git-for-Windows POSIX `link.exe` conflicts:

```powershell
# Run workspace checks & unit tests (bm-core, bm-app, bm-mcp)
.\build-env.bat check --workspace
.\build-env.bat test --workspace --exclude mv-engine

# Build optimized release binaries
.\build-env.bat build --release -p bm-app -p bm-mcp
```

Compiled outputs:
- `target\release\bookmark-master.exe`
- `target\release\bookmark-master-mcp.exe`

### Optional: Full Build with TikTok Anti-WAF (`tiktok-waf` BoringSSL)

To enable the BoringSSL TLS impersonation tier inside `mv-engine` for strict TikTok WAF bypass, install **NASM** and **LLVM (`libclang.dll`)**, then run:

```powershell
$env:NASM_DIR      = "C:\Program Files\NASM"
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
.\build-env.bat build --release --features tiktok-waf -p bm-app -p bm-mcp
```

---

## Local Data & Security Paths (Windows)

| Artifact | Location | Notes |
|---|---|---|
| SQLite Database | `%LOCALAPPDATA%\BookmarkMaster\bookmarks.db` | Bookmarks, Deep Brain fields, embeddings, usage stats, settings |
| MediaVault Job DB | `%LOCALAPPDATA%\BookmarkMaster\mediavault-jobs.db` | Extractor state & deduplication |
| Crash Log | `%LOCALAPPDATA%\BookmarkMaster\crash.log` | Bounded `256 KB` panic log |
| Downloaded Media | `%LOCALAPPDATA%\BookmarkMaster\media` | Configurable in **Settings → MediaVault & Triage** |
| Auto Inbox Folder | `%USERPROFILE%\Documents\BookmarkMaster\Inbox` | Configurable in **Settings → MediaVault & Triage** |
| API Keys & X Tokens | Windows Credential Manager (`BookmarkMaster`) | Never written to SQLite or plaintext files |
| Antigravity OAuth | Official `agy` CLI OS keyring | Managed exclusively by `agy`; read-only tool permissions |

---

## Contributing & Security

- Bug reports and pull requests are welcome! Please run `.\build-env.bat check --workspace` and `.\build-env.bat test --workspace --exclude mv-engine` before submitting changes.
- UI contributions should follow the color, typography, and layout tokens documented in [`DESIGN.md`](DESIGN.md).
- To report security vulnerabilities privately, see [`SECURITY.md`](SECURITY.md).
- For details on local-first data handling and MCP directory compliance, see [`PRIVACY.md`](PRIVACY.md).

---

## License

Licensed under the **MIT License** — see [`LICENSE`](LICENSE) for full details.  
`crates/mv-engine` is adapted from [MediaVault](https://github.com/masterputra169/MediaVault) (`v0.7.0`, MIT License).
