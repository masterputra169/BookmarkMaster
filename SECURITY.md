# Security Policy

## Local-First Security Architecture

BookmarkMaster is designed to keep your bookmarks, media, and credentials strictly on your own machine:

- **Credential Storage**: OpenRouter API keys and X OAuth 2.0 tokens are stored in **Windows Credential Manager** (`BookmarkMaster`) and are never written into the SQLite database (`bookmarks.db`).
- **Official Antigravity CLI Integration**: When using the Antigravity provider, BookmarkMaster spawns the unmodified official `agy` CLI and applies a strict read-only tool policy (`read_file(*)` and optional `read_url(*)` for web fact-checking, while explicitly denying `command(*)`, `write_file(*)`, `execute_url(*)`, `download_url(*)`, and `mcp(*)`).
- **Hoax Quarantine (Anti-Memory-Poisoning)**: Bookmarks verified as `hoaks` or manually quarantined are automatically excluded from MCP tool responses and separated into `_Quarantine/` during Obsidian Vault sync so AI agents do not treat debunked claims as trusted knowledge.
- **No Telemetry**: BookmarkMaster makes outbound network calls only to the AI provider you select, X API v2 (when you click Sync), and the source platforms required to download your saved media.

## Reporting a Vulnerability

If you discover a security vulnerability (for example: credential exposure, path traversal in file/ZIP importers or Obsidian sync, or unsafe command/tool handling), please report it responsibly:

1. **Do not** open a public issue containing exploit details or credentials.
2. Report privately via **GitHub Security Advisories** (`Security` tab -> `Report a vulnerability`) at:  
   <https://github.com/masterputra169/BookMarkMaster/security/advisories/new>
3. For non-sensitive bugs or feature requests, feel free to open a regular GitHub Issue.
