# Privacy Policy — BookmarkMaster & BookmarkMaster MCP Server

**Effective Date:** December 2026  
**Repository:** https://github.com/masterputra169/BookmarkMaster

BookmarkMaster (including the desktop application `bookmark-master.exe` and the local Model Context Protocol server `bookmark-master-mcp.exe`) is designed as a **100% local-first** application. We do not operate any cloud backend, analytics server, or telemetry service.

---

## 1. Data We Collect
**None.** BookmarkMaster does not collect, transmit, sell, or store any personal data, usage analytics, crash telemetry, or bookmark contents on any developer-controlled server.

## 2. Local Data Storage
All user data remains exclusively on your local Windows machine:
- **SQLite Database:** `%LOCALAPPDATA%\BookmarkMaster\bookmarks.db` (bookmarks, AI summaries, tags, entities, embeddings, and local app settings).
- **Downloaded Media & Inbox:** `%LOCALAPPDATA%\BookmarkMaster\media` and `%USERPROFILE%\Documents\BookmarkMaster\Inbox` (configurable by the user).
- **Obsidian Vault Notes:** Written strictly inside the user-configured Obsidian Vault folder.
- **Credentials & API Keys:** OpenRouter API keys and X (Twitter) OAuth 2.0 tokens are stored exclusively in the **Windows Credential Manager** (`BookmarkMaster`) and are never written to SQLite or plaintext files.
- **Crash Logs:** Local panics are logged only to `%LOCALAPPDATA%\BookmarkMaster\crash.log` (bounded to 256 KB) and are never uploaded automatically.

## 3. Third-Party Services (User-Initiated Only)
BookmarkMaster only makes outbound network requests when explicitly configured and triggered by you:
- **AI Providers (OpenRouter or Google Antigravity CLI `agy`):** Bookmark text, metadata, or attached local media are sent directly from your machine to the AI provider you select for classification, embeddings, or web fact-checking, subject to that provider's own privacy policy.
- **Social Media Platforms (TikTok, Instagram, X, YouTube, etc.):** Accessed directly from your device only when fetching media/metadata for URLs you import or when syncing your X bookmarks via OAuth 2.0 PKCE.

## 4. Local MCP Server (`bookmark-master-mcp.exe`)
- Communicates exclusively over **local standard I/O (`stdio`)** JSON-RPC 2.0 — it opens **no network listening ports**.
- Quarantined/hoax bookmarks are excluded from MCP responses automatically.
- Vault read/write tools (`read_vault_note`, `append_personal_note`, `create_vault_note`) enforce a strict path jail inside your configured Obsidian Vault, blocking path traversal (`..`), hidden/system directories (`.obsidian`, `.git`), and symlink escapes.
- If OpenRouter semantic embeddings are configured, `search_bookmarks` may send only your search query string to OpenRouter's Embeddings API to compute a query vector; otherwise, local offline hashing (`local-hash-v1`) is used with zero network calls.

## 5. Data Retention & Deletion
You have full control over your data at all times. You can delete individual bookmarks inside the app or permanently erase all stored data by deleting `%LOCALAPPDATA%\BookmarkMaster\` and removing the `BookmarkMaster` entries from Windows Credential Manager.

## 6. Contact
For privacy or security questions, please open an issue or review [`SECURITY.md`](SECURITY.md) at https://github.com/masterputra169/BookmarkMaster.
