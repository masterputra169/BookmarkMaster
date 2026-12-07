#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod i18n;
mod theme;

use std::sync::Arc;

use bm_core::settings::Paths;
use bm_core::Core;

const MAX_CRASH_LOG_BYTES: u64 = 256 * 1024;

fn main() -> eframe::Result<()> {
    let paths = Paths::default_windows();
    let _ = std::fs::create_dir_all(&paths.data_dir);

    if std::env::args().any(|a| a == "--sync-obsidian") {
        let db = bm_core::db::Db::open(&paths.db)
            .expect("gagal membuka database BookmarkMaster");
        let settings = db.load_settings();
        if let Err(e) = bm_core::obsidian::sync_vault_all(&db, &settings) {
            eprintln!("Obsidian sync gagal: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }

    // Bounded crash log in %LOCALAPPDATA%\BookmarkMaster\crash.log
    let log_dir = paths.data_dir.clone();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let log_path = log_dir.join("crash.log");
        let too_big = std::fs::metadata(&log_path)
            .map(|m| m.len() >= MAX_CRASH_LOG_BYTES)
            .unwrap_or(false);
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let msg = format!(
            "[{}] PANIC at {loc}: {info}\n",
            chrono::Utc::now().to_rfc3339()
        );
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(too_big)
            .append(!too_big)
            .open(log_path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, msg.as_bytes()));
        prev(info);
    }));

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("gagal menginisialisasi Tokio runtime"),
    );

    let core = Core::open(paths, rt.handle().clone()).expect("gagal membuka database BookmarkMaster");

    let icon = egui::IconData {
        rgba: include_bytes!("../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    };

    let viewport = egui::ViewportBuilder::default()
        .with_title("BookmarkMaster")
        .with_icon(icon)
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([780.0, 560.0]);

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let rt_for_app = Arc::clone(&rt);
    eframe::run_native(
        "BookmarkMaster",
        native_options,
        Box::new(move |cc| Ok(Box::new(app::BookmarkMasterApp::new(cc, core, rt_for_app)))),
    )
}
