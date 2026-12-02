//! Secrets live in the Windows Credential Manager (never in the SQLite file).

const SERVICE: &str = "BookmarkMaster";
pub const OPENROUTER_KEY: &str = "openrouter_api_key";
pub const X_TOKENS: &str = "x_oauth_tokens";

fn entry(name: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, name).ok()
}

pub fn get(name: &str) -> Option<String> {
    entry(name)?.get_password().ok().filter(|s| !s.trim().is_empty())
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    let e = entry(name).ok_or_else(|| "Credential Manager tidak tersedia".to_string())?;
    if value.trim().is_empty() {
        let _ = e.delete_credential();
        return Ok(());
    }
    e.set_password(value.trim()).map_err(|err| err.to_string())
}

pub fn delete(name: &str) {
    if let Some(e) = entry(name) {
        let _ = e.delete_credential();
    }
}

/// OpenRouter API key from Windows Credential Manager, falling back to `OPENROUTER_API_KEY`.
pub fn openrouter_key() -> Option<String> {
    get(OPENROUTER_KEY)
        .or_else(|| std::env::var("OPENROUTER_API_KEY").ok())
        .filter(|s| !s.trim().is_empty())
}
