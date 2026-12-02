//! MediaVault engine, vendored from <https://github.com/masterputra169/MediaVault> (v0.7.0, MIT).
//!
//! Only the headless parts are kept (extractors, download queue, MP4 engine, URL/SSRF policy,
//! SQLite job store). The GUI, players and Windows Media Foundation code stay in MediaVault.
//! Local changes are limited to:
//! * `tiktok-waf` cargo feature gating the BoringSSL-based TikTok tier,
//! * two `#[ignore]` live tests that depended on the GUI video player are compiled out.
#![allow(dead_code)]
#![allow(clippy::all)]

pub mod db;
pub mod engine;
pub mod errors;
pub mod extractors;
pub mod mp4_engine;
pub mod tiktok;
pub mod url_policy;

pub use db::Database;
pub use engine::{AppEngine, CreateDownloadRequest, MediaMetadata};
pub use errors::AppError;
pub use extractors::PreviewCache;
