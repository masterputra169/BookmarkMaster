//! Secrets live in the Windows Credential Manager (never in the SQLite file),
//! with a short-TTL process-local cache so UI frames and AI workers avoid repeated OS IPC calls
//! while cross-process credential changes propagate within seconds.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SERVICE: &str = "BookmarkMaster";
pub const OPENROUTER_KEY: &str = "openrouter_api_key";
pub const X_TOKENS: &str = "x_oauth_tokens";

const CACHE_TTL_PRESENT: Duration = Duration::from_secs(15);
const CACHE_TTL_MISSING: Duration = Duration::from_secs(3);

static SECRET_CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<String>)>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, (Instant, Option<String>)>> {
    SECRET_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn entry(name: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, name).ok()
}

pub fn get(name: &str) -> Option<String> {
    if let Ok(guard) = cache().lock() {
        if let Some((ts, cached)) = guard.get(name) {
            let ttl = if cached.is_some() {
                CACHE_TTL_PRESENT
            } else {
                CACHE_TTL_MISSING
            };
            if ts.elapsed() < ttl {
                return cached.clone();
            }
        }
    }
    let e = entry(name)?;
    match e.get_password() {
        Ok(raw) => {
            let val = Some(raw).filter(|s| !s.trim().is_empty());
            if let Ok(mut guard) = cache().lock() {
                guard.insert(name.to_string(), (Instant::now(), val.clone()));
            }
            val
        }
        Err(keyring::Error::NoEntry) => {
            if let Ok(mut guard) = cache().lock() {
                guard.insert(name.to_string(), (Instant::now(), None));
            }
            None
        }
        // Transient Credential Manager errors must NOT be cached as None.
        Err(_) => None,
    }
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    let e = entry(name).ok_or_else(|| "Credential Manager tidak tersedia".to_string())?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        let _ = e.delete_credential();
        if let Ok(mut guard) = cache().lock() {
            guard.insert(name.to_string(), (Instant::now(), None));
        }
        return Ok(());
    }
    e.set_password(trimmed).map_err(|err| err.to_string())?;
    if let Ok(mut guard) = cache().lock() {
        guard.insert(name.to_string(), (Instant::now(), Some(trimmed.to_string())));
    }
    Ok(())
}

pub fn delete(name: &str) {
    if let Some(e) = entry(name) {
        let _ = e.delete_credential();
    }
    if let Ok(mut guard) = cache().lock() {
        guard.insert(name.to_string(), (Instant::now(), None));
    }
}

/// OpenRouter API key from Windows Credential Manager, falling back to `OPENROUTER_API_KEY`.
pub fn openrouter_key() -> Option<String> {
    get(OPENROUTER_KEY)
        .or_else(|| std::env::var("OPENROUTER_API_KEY").ok())
        .filter(|s| !s.trim().is_empty())
}
