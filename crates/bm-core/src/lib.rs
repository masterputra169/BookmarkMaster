//! BookmarkMaster core library.
//!
//! Flow: **import** (TikTok / Instagram / X / WhatsApp exports, X API) → **fetch** (download the
//! media with the vendored MediaVault engine) → **classify** (multimodal AI via OpenRouter or the
//! official Antigravity CLI) → **cluster** (embeddings + spherical k-means++, AI-named categories).
//! Everything is persisted in SQLite and observable through [`core::Core`] for the GUI monitor.

pub mod agent_setup;
pub mod ai;
pub mod antigravity;
pub mod classifier;
pub mod cluster;
pub mod core;
pub mod db;
pub mod factcheck;
pub mod fetcher;
pub mod importers;
pub mod links;
pub mod metrics;
pub mod model;
pub mod obsidian;
pub mod openrouter;
pub mod secrets;
pub mod settings;
pub mod watcher;
pub mod x_api;

pub use crate::core::Core;
