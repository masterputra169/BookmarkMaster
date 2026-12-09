//! BookmarkMaster — Modern, Responsive, Non-Blocking Native Windows GUI.
//!
//! All SQLite queries, file/ZIP imports, exports, and OpenRouter tests run off the UI thread so
//! every frame stays silky-smooth. Layouts adapt seamlessly from compact split-screen windows to 4K.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bm_core::agent_setup::{self, AgentStatus, AgentTarget};
use bm_core::antigravity::{self, AntigravityStatus};
use bm_core::core::UiSnapshot;
use bm_core::db::ItemFilter;
use bm_core::model::{FailureKind, Item, MediaKind, Source, Status};
use bm_core::obsidian;
use bm_core::openrouter::KeyInfo;
use bm_core::secrets;
use bm_core::settings::Settings;
use bm_core::x_api;
use bm_core::Core;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, RichText, ScrollArea, Stroke, StrokeKind, TextEdit, Ui, Vec2};

use crate::i18n::Lang;
use crate::theme::{self, BtnVariant, Icon, Palette};

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon_256.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Bookmarks,
    Brain,
    Categories,
    Import,
    Logs,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Ai,
    Pipeline,
    Integrations,
}

#[derive(Clone)]
struct Toast {
    is_error: bool,
    message: String,
    created: Instant,
}

enum PreviewState {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

pub struct BookmarkMasterApp {
    core: Arc<Core>,
    _rt_guard: Arc<tokio::runtime::Runtime>,
    tab: Tab,
    lang: Lang,
    dark_mode: bool,
    theme_applied: bool,
    sidebar_manual_collapse: bool,

    // Non-blocking background snapshot state
    snapshot: Arc<UiSnapshot>,
    pending_snapshot: Arc<Mutex<Option<Arc<UiSnapshot>>>>,
    refresh_in_flight: Arc<std::sync::atomic::AtomicBool>,
    last_refresh_trigger: Instant,
    dirty: bool,
    last_snapshot_filter: ItemFilter,
    last_snapshot_log_level: Option<String>,
    search_debounce_at: Option<Instant>,
    card_heights: HashMap<i64, f32>,
    card_heights_width: f32,
    card_heights_lang: Lang,
    card_heights_db_version: u64,

    // Async image preview cache (decoded off-thread with concurrency cap, bounded LRU GPU upload)
    preview_cache: HashMap<String, (u64, PreviewState)>,
    preview_tick: u64,
    pending_previews: Arc<Mutex<Vec<(String, Option<egui::ColorImage>)>>>,
    decode_semaphore: Arc<tokio::sync::Semaphore>,

    // Async import/export/test states
    busy_import: Arc<std::sync::atomic::AtomicBool>,
    pending_toast: Arc<Mutex<Option<Toast>>>,
    active_toast: Option<Toast>,

    // Bookmarks view
    filter: ItemFilter,
    selected_item_id: Option<i64>,
    reassign_category: String,

    // Categories / Clustering view
    rename_from: Option<String>,
    rename_to: String,
    cluster_auto_k: bool,
    cluster_k: usize,

    // Second Brain & MCP view
    brain_category_scope: Option<String>,
    brain_query: String,
    brain_searching: Arc<std::sync::atomic::AtomicBool>,
    brain_results: Arc<Mutex<Option<(Vec<(Item, f32)>, bool)>>>,
    last_brain_results: Vec<(Item, f32)>,
    last_brain_semantic: bool,

    // Import view
    paste_box: String,

    // Logs view
    log_level_filter: Option<String>,
    group_log_alerts: bool,

    // Settings editor draft + cached active copy (avoid per-frame Mutex clones)
    settings_tab: SettingsTab,
    active_settings: Settings,
    draft_settings: Settings,
    draft_openrouter_key: String,
    key_has_saved: bool,
    openrouter_test_result: Arc<Mutex<Option<Result<KeyInfo, String>>>>,
    openrouter_testing: bool,
    antigravity_testing: bool,
    antigravity_test_result: Arc<Mutex<Option<Result<AntigravityStatus, String>>>>,
    antigravity_models: Vec<String>,

    // One-click AI agent MCP & plugin setup (cached; refreshed only on install click)
    agent_status: AgentStatus,
    include_obsidian_mcp: bool,
}

impl BookmarkMasterApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        core: Arc<Core>,
        rt_guard: Arc<tokio::runtime::Runtime>,
    ) -> Self {
        theme::install_modern_fonts(&cc.egui_ctx);
        let settings = core.settings();
        let lang = Lang::from_code(&settings.ui_language);
        let dark_mode = settings.dark_mode;
        let palette = Palette::for_mode(dark_mode);
        theme::apply_theme(&cc.egui_ctx, &palette);

        let filter = ItemFilter {
            limit: 100,
            ..Default::default()
        };
        let initial = Arc::new(core.build_ui_snapshot(&filter, None));
        let key_has_saved = secrets::openrouter_key().is_some();
        let agent_status = agent_setup::detect_agent_status();

            let initial_ver = initial.db_version;
            Self {
            core,
            _rt_guard: rt_guard,
            tab: Tab::Dashboard,
            lang,
            dark_mode,
            theme_applied: true,
            sidebar_manual_collapse: false,
            snapshot: initial,
            pending_snapshot: Arc::new(Mutex::new(None)),
            refresh_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            last_refresh_trigger: Instant::now(),
            dirty: false,
            last_snapshot_filter: filter.clone(),
            last_snapshot_log_level: None,
            search_debounce_at: None,
            card_heights: HashMap::new(),
            card_heights_width: 0.0,
            card_heights_lang: lang,
            card_heights_db_version: initial_ver,
            preview_cache: HashMap::new(),
            preview_tick: 0,
            pending_previews: Arc::new(Mutex::new(Vec::new())),
            decode_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            busy_import: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_toast: Arc::new(Mutex::new(None)),
            active_toast: None,
            filter,
            selected_item_id: None,
            reassign_category: String::new(),
            rename_from: None,
            rename_to: String::new(),
            cluster_auto_k: true,
            cluster_k: 12,
            brain_category_scope: None,
            brain_query: String::new(),
            brain_searching: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            brain_results: Arc::new(Mutex::new(None)),
            last_brain_results: Vec::new(),
            last_brain_semantic: false,
            paste_box: String::new(),
            log_level_filter: None,
            group_log_alerts: true,
            settings_tab: SettingsTab::Ai,
            active_settings: settings.clone(),
            draft_settings: settings,
            draft_openrouter_key: String::new(),
            key_has_saved,
            openrouter_test_result: Arc::new(Mutex::new(None)),
            openrouter_testing: false,
            antigravity_testing: false,
            antigravity_test_result: Arc::new(Mutex::new(None)),
            antigravity_models: Vec::new(),
            agent_status,
            include_obsidian_mcp: true,
        }
    }

    fn push_toast(&mut self, is_error: bool, msg: impl Into<String>) {
        self.active_toast = Some(Toast {
            is_error,
            message: msg.into(),
            created: Instant::now(),
        });
    }

    /// Triggers an off-thread SQLite snapshot refresh only when DB version or filters change;
    /// otherwise refreshes only lightweight in-memory monitor telemetry with zero SQLite queries.
    fn pump_background_state(&mut self, ctx: &egui::Context) {
        if let Some(snap) = self.pending_snapshot.lock().unwrap().take() {
            self.snapshot = snap;
        }
        // Drain decoded image previews and upload to GPU textures (bounded LRU cache)
        {
            let mut decoded = self.pending_previews.lock().unwrap();
            if !decoded.is_empty() {
                if self.preview_cache.len() > 256 {
                    let mut keys: Vec<(u64, String)> = self
                        .preview_cache
                        .iter()
                        .filter(|(_, (_, st))| !matches!(st, PreviewState::Loading))
                        .map(|(k, (tick, _))| (*tick, k.clone()))
                        .collect();
                    keys.sort_unstable_by_key(|(t, _)| *t);
                    for (_, k) in keys.into_iter().take(64) {
                        self.preview_cache.remove(&k);
                    }
                }
                for (key, maybe_img) in decoded.drain(..) {
                    self.preview_tick = self.preview_tick.wrapping_add(1);
                    let tick = self.preview_tick;
                    match maybe_img {
                        Some(img) => {
                            let tex = ctx.load_texture(
                                format!("preview:{key}"),
                                img,
                                egui::TextureOptions::LINEAR,
                            );
                            self.preview_cache.insert(key, (tick, PreviewState::Ready(tex)));
                        }
                        None => {
                            self.preview_cache.insert(key, (tick, PreviewState::Failed));
                        }
                    }
                }
            }
        }
        if let Some((rows, sem)) = self.brain_results.lock().unwrap().take() {
            self.last_brain_results = rows;
            self.last_brain_semantic = sem;
        }
        if let Some(t) = self.pending_toast.lock().unwrap().take() {
            self.active_toast = Some(t);
            self.dirty = true;
        }
        if let Some(t) = &self.active_toast {
            if t.created.elapsed() > Duration::from_secs(5) {
                self.active_toast = None;
            }
        }
        if let Some(deadline) = self.search_debounce_at {
            if Instant::now() >= deadline {
                self.search_debounce_at = None;
                self.dirty = true;
            } else {
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }

        let active = self.snapshot.monitor.pipeline_running
            || self.snapshot.monitor.cluster.running
            || self.snapshot.monitor.x_sync.running
            || self.snapshot.monitor.obsidian_sync.running
            || self.snapshot.monitor.hoax_scan.running
            || self.snapshot.fact_checks_running > 0
            || self.busy_import.load(std::sync::atomic::Ordering::Relaxed);
        let interval = if active {
            Duration::from_millis(450)
        } else {
            Duration::from_millis(1600)
        };

        if (self.dirty || self.last_refresh_trigger.elapsed() >= interval)
            && !self
                .refresh_in_flight
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            if !self.dirty
                && self.core.db_version() == self.snapshot.db_version
                && self.core.external_data_version() == self.snapshot.external_data_version
                && chrono::Local::now().date_naive() == self.snapshot.snapshot_day
                && self.filter == self.last_snapshot_filter
                && self.log_level_filter == self.last_snapshot_log_level
            {
                let (mon, fc_run) = self.core.live_monitor();
                let snap_mut = Arc::make_mut(&mut self.snapshot);
                snap_mut.monitor = mon;
                snap_mut.fact_checks_running = fc_run;
                self.last_refresh_trigger = Instant::now();
                return;
            }

            if self
                .refresh_in_flight
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }

            self.dirty = false;
            self.last_refresh_trigger = Instant::now();
            self.last_snapshot_filter = self.filter.clone();
            self.last_snapshot_log_level = self.log_level_filter.clone();
            let core = Arc::clone(&self.core);
            let filter = self.filter.clone();
            let log_lvl = self.log_level_filter.clone();
            let slot = Arc::clone(&self.pending_snapshot);
            let flag = Arc::clone(&self.refresh_in_flight);
            let egui_ctx = ctx.clone();

            self.core.runtime().spawn_blocking(move || {
                let snap = Arc::new(core.build_ui_snapshot(&filter, log_lvl.as_deref()));
                *slot.lock().unwrap() = Some(snap);
                flag.store(false, std::sync::atomic::Ordering::SeqCst);
                egui_ctx.request_repaint();
            });
        }
    }

    /// Drains background AI provider test results and keeps the UI in sync.
    fn pump_provider_state(&mut self, _ctx: &egui::Context) {
        let agy_res = self.antigravity_test_result.lock().unwrap().take();
        if let Some(res) = agy_res {
            self.antigravity_testing = false;
            match res {
                Ok(st) => {
                    let count = st.available_models.len();
                    if !st.available_models.is_empty() {
                        self.antigravity_models = st.available_models;
                    }
                    self.push_toast(
                        false,
                        match self.lang {
                            Lang::Id => format!(
                                "Koneksi Antigravity OAuth OK! Model {} aktif ({count} model tersedia).",
                                st.model
                            ),
                            Lang::En => format!(
                                "Antigravity OAuth OK! Model {} active ({count} models available).",
                                st.model
                            ),
                        },
                    );
                }
                Err(e) => self.push_toast(
                    true,
                    format!("{}: {e}", self.lang.t("Tes Antigravity gagal", "Antigravity test failed")),
                ),
            }
        }
    }

    fn set_lang(&mut self, next: Lang) {
        if self.lang == next {
            return;
        }
        self.lang = next;
        let mut s = self.core.settings();
        s.ui_language = next.code().into();
        let _ = self.core.update_settings(s.clone());
        self.active_settings = s;
        self.draft_settings.ui_language = next.code().into();
    }

    /// Persists the current settings draft and refreshes it from the core (source of truth).
    /// Returns `true` on success so callers never overwrite an error toast with a success toast.
    fn apply_settings_draft(&mut self) -> bool {
        match self.core.update_settings(self.draft_settings.clone()) {
            Ok(()) => {
                let saved = self.core.settings();
                self.active_settings = saved.clone();
                self.draft_settings = saved;
                self.lang = Lang::from_code(&self.draft_settings.ui_language);
                self.key_has_saved = secrets::openrouter_key().is_some();
                self.dirty = true;
                true
            }
            Err(e) => {
                self.push_toast(
                    true,
                    format!("{}: {e}", self.lang.t("Gagal simpan pengaturan", "Failed to save settings")),
                );
                false
            }
        }
    }

    fn spawn_async_import(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.busy_import
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let busy = Arc::clone(&self.busy_import);
        let toast_slot = Arc::clone(&self.pending_toast);
        let egui_ctx = ctx.clone();
        self.core.import_paths_async(paths, move |res| {
            busy.store(false, std::sync::atomic::Ordering::SeqCst);
            let t = match res {
                Ok((new_n, dup_n, det)) => Toast {
                    is_error: false,
                    message: format!("Impor ({det}) selesai: +{new_n} baru, {dup_n} duplikat."),
                    created: Instant::now(),
                },
                Err(e) => Toast {
                    is_error: true,
                    message: format!("Impor gagal: {e}"),
                    created: Instant::now(),
                },
            };
            *toast_slot.lock().unwrap() = Some(t);
            egui_ctx.request_repaint();
        });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.spawn_async_import(ctx, dropped);
        }
    }
}

impl eframe::App for BookmarkMasterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_dropped_files(ctx);
        self.pump_background_state(ctx);
        self.pump_provider_state(ctx);

        let p = Palette::for_mode(self.dark_mode);
        if !self.theme_applied {
            theme::apply_theme(ctx, &p);
            self.theme_applied = true;
        }

        let win_w = ctx.screen_rect().width();
        let compact_sidebar = self.sidebar_manual_collapse || win_w < 960.0;
        let sidebar_w = if compact_sidebar { 64.0 } else { 240.0 };

        // Smooth repaint cadence without pegging CPU when idle
        if self.snapshot.monitor.pipeline_running
            || self.snapshot.monitor.cluster.running
            || self.snapshot.monitor.x_sync.running
            || self.snapshot.monitor.obsidian_sync.running
            || self.snapshot.monitor.hoax_scan.running
            || self.snapshot.fact_checks_running > 0
            || self.openrouter_testing
            || self.antigravity_testing
            || self.busy_import.load(std::sync::atomic::Ordering::Relaxed)
            || self.active_toast.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            ctx.request_repaint_after(Duration::from_secs(2));
        }

        // Responsive Left Sidebar (240px expanded / 64px rail, 4px rhythm)
        egui::SidePanel::left("sidebar")
            .exact_width(sidebar_w)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(if compact_sidebar { 12 } else { 16 }, 16)),
            )
            .show(ctx, |ui| {
                self.render_sidebar(ui, &p, compact_sidebar);
            });

        // Clean Neutral Graphite Canvas (responsive padding across desktop & split-screen sizes)
        let pad_x: i8 = if win_w < 920.0 { 14 } else { 22 };
        let pad_y: i8 = if win_w < 920.0 { 14 } else { 18 };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::symmetric(pad_x, pad_y)))
            .show(ctx, |ui| {
                let bg_rect = ui.max_rect();
                theme::draw_ambient_glow(ui.painter(), bg_rect, &p);

                // Persistent alert banner from Core (e.g. API key missing/auth error)
                if let Some((is_err, msg)) = self.snapshot.monitor.last_banner.clone() {
                    let (fg, bg) = if is_err {
                        (p.err, p.err_soft)
                    } else {
                        (p.ok, p.ok_soft)
                    };
                    egui::Frame::new()
                        .fill(bg)
                        .stroke(Stroke::new(1.0, theme::with_alpha(fg, 85)))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                                theme::draw_icon(ui.painter(), ir, if is_err { Icon::Alert } else { Icon::Check }, fg);
                                ui.add(egui::Label::new(RichText::new(&msg).font(theme::font_semibold(12.5)).color(p.text)).wrap());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if theme::anim_button(ui, "dismiss_banner", self.lang.t("Tutup", "Dismiss"), None, BtnVariant::Ghost, 24.0, true, false, &p).clicked() {
                                        self.core.metrics.clear_banner();
                                        self.dirty = true;
                                    }
                                });
                            });
                        });
                    ui.add_space(12.0);
                }

                match self.tab {
                    Tab::Dashboard => self.render_dashboard(ui, &p),
                    Tab::Bookmarks => self.render_bookmarks(ui, &p),
                    Tab::Brain => self.render_brain(ctx, ui, &p),
                    Tab::Categories => self.render_categories(ui, &p),
                    Tab::Import => self.render_import(ctx, ui, &p),
                    Tab::Logs => self.render_logs(ui, &p),
                    Tab::Settings => self.render_settings(ui, &p),
                }
            });

        // Floating Drag-and-Drop Overlay
        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("dnd")));
            painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(15, 15, 16, 195));
            let card_r = Rect::from_center_size(screen.center(), Vec2::new(420.0, 160.0));
            painter.rect_filled(card_r, CornerRadius::same(12), p.surface_elevated);
            painter.rect_stroke(card_r, CornerRadius::same(12), Stroke::new(1.5, p.accent), StrokeKind::Inside);
            let icon_r = Rect::from_center_size(Pos2::new(card_r.center().x, card_r.top() + 52.0), Vec2::splat(32.0));
            theme::draw_icon(&painter, icon_r, Icon::Upload, p.accent);
            painter.text(
                Pos2::new(card_r.center().x, card_r.top() + 96.0),
                Align2::CENTER_CENTER,
                self.lang.t("Lepas file atau ZIP ekspor untuk diimpor", "Drop export files or ZIP archives to import"),
                theme::font_semibold(14.5),
                p.text,
            );
            painter.text(
                Pos2::new(card_r.center().x, card_r.top() + 120.0),
                Align2::CENTER_CENTER,
                "TikTok JSON • Instagram JSON/ZIP • WhatsApp TXT/ZIP • X Bookmarks",
                theme::font_regular(12.0),
                p.muted,
            );
        }

        // Floating Bottom-Right Toast Notification (responsive width)
        if let Some(toast) = &self.active_toast {
            let screen = ctx.screen_rect();
            let toast_w = (screen.width() - 32.0).clamp(220.0, 360.0);
            let fg = if toast.is_error { p.err } else { p.ok };
            egui::Area::new(egui::Id::new("toast_area"))
                .fixed_pos(Pos2::new((screen.right() - toast_w - 20.0).max(16.0), (screen.bottom() - 72.0).max(16.0)))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_elevated)
                        .stroke(Stroke::new(1.2, theme::with_alpha(fg, 140)))
                        .corner_radius(CornerRadius::same(11))
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 8],
                            blur: 24,
                            spread: 0,
                            color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
                        })
                        .show(ui, |ui| {
                            ui.set_max_width(toast_w);
                            ui.horizontal_wrapped(|ui| {
                                let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                                theme::draw_icon(ui.painter(), ir, if toast.is_error { Icon::Alert } else { Icon::Check }, fg);
                                ui.add(egui::Label::new(RichText::new(&toast.message).font(theme::font_semibold(12.0)).color(p.text)).wrap());
                            });
                        });
                });
        }
    }
}

impl BookmarkMasterApp {
    fn render_sidebar(&mut self, ui: &mut Ui, p: &Palette, compact: bool) {
        let lang = self.lang;
        // Brand Header (flat archival mark + clean wordmark)
        ui.horizontal(|ui| {
            theme::draw_brand_mark(ui, p);
            if !compact {
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("BookmarkMaster").font(theme::font_semibold(15.0)).color(p.text));
                    ui.label(
                        RichText::new(if self.draft_settings.use_antigravity() {
                            "Antigravity OAuth"
                        } else {
                            "OpenRouter API"
                        })
                        .font(theme::font_mono(10.5))
                        .color(p.muted),
                    );
                });
            }
        });
        ui.add_space(20.0);

        let st = &self.snapshot.stats;
        let failed = st.count(Status::Failed);

        let nav: &[(Tab, Icon, &str, Option<(String, Color32)>)] = &[
            (Tab::Dashboard, Icon::Dashboard, lang.t("Dashboard", "Dashboard"), None),
            (
                Tab::Bookmarks,
                Icon::Bookmark,
                lang.t("Bookmark", "Bookmarks"),
                (st.total > 0).then(|| (st.total.to_string(), p.text_secondary)),
            ),
            (
                Tab::Brain,
                Icon::Search,
                "Second Brain",
                (st.deep_count > 0).then(|| (st.deep_count.to_string(), p.ok)),
            ),
            (
                Tab::Categories,
                Icon::Folder,
                lang.t("Kategori", "Categories"),
                (!self.snapshot.categories.is_empty())
                    .then(|| (self.snapshot.categories.len().to_string(), p.text_secondary)),
            ),
            (Tab::Import, Icon::Upload, lang.t("Impor & X Sync", "Import & X Sync"), None),
            (
                Tab::Logs,
                Icon::Activity,
                lang.t("Log & Triage", "Logs & Triage"),
                (failed > 0).then(|| (failed.to_string(), p.err)),
            ),
            (Tab::Settings, Icon::Settings, lang.t("Pengaturan", "Settings"), None),
        ];

        for (tab, icon, label, badge) in nav {
            if theme::sidebar_nav_item(
                ui,
                ("nav", *tab as u8),
                *icon,
                label,
                badge.clone(),
                self.tab == *tab,
                compact,
                p,
            )
            .clicked()
            {
                self.tab = *tab;
                self.dirty = true;
            }
            ui.add_space(4.0);
        }

        // Bottom controls: theme, ID/EN language switcher, collapse toggle, and quiet status
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.horizontal(|ui| {
                let theme_icon = if self.dark_mode { Icon::Sun } else { Icon::Moon };
                let lbl = if compact {
                    ""
                } else if self.dark_mode {
                    lang.t("Terang", "Light")
                } else {
                    lang.t("Gelap", "Dark")
                };
                if theme::anim_button(ui, "toggle_theme", lbl, Some(theme_icon), BtnVariant::Secondary, 32.0, true, false, p)
                    .on_hover_text(lang.t("Ganti tema terang/gelap", "Toggle light/dark theme"))
                    .clicked()
                {
                    self.dark_mode = !self.dark_mode;
                    self.theme_applied = false;
                    let mut s = self.core.settings();
                    s.dark_mode = self.dark_mode;
                    let _ = self.core.update_settings(s.clone());
                    self.active_settings = s;
                    self.draft_settings.dark_mode = self.dark_mode;
                }
                if !compact {
                    if theme::anim_button(
                        ui,
                        "toggle_lang_sb",
                        lang.short_label(),
                        Some(Icon::Globe),
                        BtnVariant::Secondary,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .on_hover_text(lang.t("Ganti bahasa antarmuka (ID / EN)", "Switch UI language (ID / EN)"))
                    .clicked()
                    {
                        self.set_lang(lang.toggle());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::anim_button(ui, "collapse_sb", "", Some(Icon::SidebarToggle), BtnVariant::Ghost, 32.0, true, false, p)
                            .on_hover_text(lang.t("Ciutkan sidebar", "Collapse sidebar"))
                            .clicked()
                        {
                            self.sidebar_manual_collapse = !self.sidebar_manual_collapse;
                        }
                    });
                }
            });
            if compact {
                ui.add_space(4.0);
                if theme::anim_button(ui, "toggle_lang_compact", lang.short_label(), None, BtnVariant::Ghost, 28.0, true, false, p)
                    .on_hover_text(lang.t("Ganti bahasa (ID / EN)", "Switch language (ID / EN)"))
                    .clicked()
                {
                    self.set_lang(lang.toggle());
                }
                ui.add_space(4.0);
                if theme::anim_button(ui, "expand_sb", "", Some(Icon::SidebarToggle), BtnVariant::Ghost, 28.0, true, false, p)
                    .on_hover_text(lang.t("Lebarkan sidebar", "Expand sidebar"))
                    .clicked()
                {
                    self.sidebar_manual_collapse = !self.sidebar_manual_collapse;
                }
            }

            if !compact {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                let running = self.snapshot.monitor.pipeline_running;
                let watching = self.snapshot.monitor.watcher_active;
                theme::status_pill(
                    ui,
                    if running {
                        lang.t("Pipeline aktif", "Pipeline active")
                    } else {
                        lang.t("Pipeline jeda", "Pipeline paused")
                    },
                    if running { p.ok } else { p.muted },
                    if running { p.ok_soft } else { p.inset },
                    running,
                );
                ui.add_space(4.0);
                theme::status_pill(
                    ui,
                    if watching {
                        lang.t("Inbox aktif", "Inbox watch on")
                    } else {
                        lang.t("Inbox nonaktif", "Inbox watch off")
                    },
                    if watching { p.info } else { p.muted },
                    if watching { p.info_soft } else { p.inset },
                    false,
                );
                let provider_ready = if self.draft_settings.use_antigravity() {
                    antigravity::is_available()
                } else {
                    self.key_has_saved
                };
                if !provider_ready {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(if self.draft_settings.use_antigravity() {
                            lang.t("Antigravity CLI (agy) belum ditemukan", "Antigravity CLI (agy) not found")
                        } else {
                            lang.t("API Key OpenRouter belum diisi", "OpenRouter API key missing")
                        })
                        .font(theme::font_regular(11.0))
                        .color(p.warn),
                    );
                }
            }
        });
    }

    // =========================================================================
    // 1. DASHBOARD MONITORING (Unslop Graphite Layout + Smart Retry)
    // =========================================================================

    fn render_dashboard(&mut self, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;
        let snap = Arc::clone(&self.snapshot);
        let mon = &snap.monitor;
        let st = &snap.stats;

        // Top Header Bar
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(lang.t("Ringkasan", "Overview")).font(theme::font_semibold(24.0)).color(p.text));
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        lang.t("Model aktif", "Active model"),
                        if self.draft_settings.use_antigravity() {
                            format!("{} (Antigravity)", self.draft_settings.antigravity_model)
                        } else {
                            self.draft_settings.model.clone()
                        }
                    ))
                    .font(theme::font_mono(12.0))
                    .color(p.muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if mon.pipeline_running {
                    if theme::anim_button(ui, "pause_pipe", lang.t("Jeda Pipeline", "Pause Pipeline"), Some(Icon::Pause), BtnVariant::WarnSolid, 36.0, true, false, p).clicked() {
                        self.core.pause_pipeline();
                        self.dirty = true;
                    }
                } else if theme::anim_button(ui, "start_pipe", lang.t("Mulai Pipeline", "Start Pipeline"), Some(Icon::Play), BtnVariant::Primary, 36.0, true, false, p).clicked() {
                    self.core.start_pipeline();
                    self.dirty = true;
                }
                let retryable_n: i64 = snap
                    .failure_breakdown
                    .iter()
                    .filter(|(k, _)| k.is_retryable())
                    .map(|(_, c)| *c)
                    .sum();
                let failed = st.count(Status::Failed);
                if retryable_n > 0 {
                    if theme::anim_button(
                        ui,
                        "retry_dash_smart",
                        &format!("{} ({retryable_n})", lang.t("Coba Ulang Pintar", "Smart Retry")),
                        Some(Icon::Refresh),
                        BtnVariant::Secondary,
                        36.0,
                        true,
                        false,
                        p,
                    )
                    .on_hover_text(lang.t(
                        "Ulangi hanya error sementara (jaringan, rate-limit, AI). Otomatis lewati geo-blocked, private, dan dihapus",
                        "Retry only transient errors (network, rate-limit, AI). Skips geo-blocked, private, and deleted posts",
                    ))
                    .clicked()
                    {
                        let (retried, skipped) = self.core.retry_transient_failed();
                        self.push_toast(
                            false,
                            match lang {
                                Lang::Id => format!("Coba ulang pintar: {retried} dijadwalkan, {skipped} permanen dilewati"),
                                Lang::En => format!("Smart retry: {retried} queued, {skipped} permanent skipped"),
                            },
                        );
                        self.dirty = true;
                    }
                } else if failed > 0
                    && theme::anim_button(
                        ui,
                        "triage_dash",
                        &format!("{} ({failed})", lang.t("Triage Gagal", "Triage Failures")),
                        Some(Icon::Alert),
                        BtnVariant::Secondary,
                        36.0,
                        true,
                        false,
                        p,
                    )
                    .clicked()
                {
                    self.tab = Tab::Logs;
                    self.dirty = true;
                }
            });
        });
        ui.add_space(16.0);

        ScrollArea::vertical().id_salt("dash_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let queued = st.count(Status::Pending)
                + st.count(Status::Fetching)
                + st.count(Status::Ready)
                + st.count(Status::Classifying);
            let done = st.count(Status::Done);
            let failed = st.count(Status::Failed);
            let skipped = st.count(Status::Skipped);
            let pct = if st.total > 0 { (done as f64 / st.total as f64) * 100.0 } else { 0.0 };

            let avail = ui.available_width();
            let kpi_cols = if avail >= 1180.0 { 6 } else if avail >= 660.0 { 3 } else { 2 };
            let kpis = [
                (
                    Icon::Bookmark,
                    lang.t("Total bookmark", "Total bookmarks"),
                    st.total.to_string(),
                    format!("{} {}", snap.categories.len(), lang.t("kategori", "categories")),
                    p.accent,
                ),
                (
                    Icon::Download,
                    lang.t("Antrean aktif", "Active queue"),
                    queued.to_string(),
                    format!(
                        "{} {} • {} AI",
                        st.count(Status::Pending) + st.count(Status::Fetching),
                        lang.t("unduh", "fetch"),
                        st.count(Status::Ready) + st.count(Status::Classifying)
                    ),
                    p.info,
                ),
                (
                    Icon::Check,
                    lang.t("Selesai", "Indexed"),
                    done.to_string(),
                    format!("{pct:.1}% {}", lang.t("dari total", "of total")),
                    p.ok,
                ),
                (
                    Icon::Alert,
                    lang.t("Gagal", "Failed"),
                    failed.to_string(),
                    format!("{skipped} {}", lang.t("diarsipkan", "archived")),
                    if failed > 0 { p.err } else { p.muted },
                ),
                (
                    Icon::Activity,
                    lang.t("Kecepatan", "Throughput"),
                    format!("{:.1}/m", mon.items_per_minute),
                    format!("{} {}", mon.active_tasks.len(), lang.t("worker aktif", "active workers")),
                    p.text_secondary,
                ),
                (
                    Icon::Key,
                    lang.t("Biaya AI", "AI spend"),
                    format!("${:.4}", snap.usage_all.cost_usd),
                    format!(
                        "{}: ${:.4} ({})",
                        lang.t("Hari ini", "Today"),
                        snap.usage_today.cost_usd,
                        snap.usage_today.requests
                    ),
                    p.warn,
                ),
            ];

            for row in kpis.chunks(kpi_cols) {
                ui.columns(row.len(), |cols| {
                    for (ci, (ic, lbl, val, sub, col)) in row.iter().enumerate() {
                        theme::kpi_tile(&mut cols[ci], p, *ic, lbl, val, sub, *col);
                    }
                });
                ui.add_space(12.0);
            }

            // Live Progress & Active Workers Card
            theme::full_width_card(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(lang.t("Progres pipeline", "Pipeline progress")).font(theme::font_semibold(14.5)).color(p.text));
                    ui.add_space(8.0);
                    theme::status_pill(
                        ui,
                        if mon.pipeline_running {
                            lang.t("Memproses", "Running")
                        } else if queued > 0 {
                            lang.t("Menunggu mulai", "Paused")
                        } else {
                            lang.t("Siaga", "Idle")
                        },
                        if mon.pipeline_running { p.ok } else { p.muted },
                        if mon.pipeline_running { p.ok_soft } else { p.inset },
                        mon.pipeline_running,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let eta = if mon.items_per_minute > 0.05 && queued > 0 {
                            format!("~{:.1} {}", queued as f64 / mon.items_per_minute, lang.t("menit tersisa", "min left"))
                        } else if queued == 0 && st.total > 0 {
                            lang.t("100% selesai", "100% complete").into()
                        } else {
                            format!("{pct:.0}%")
                        };
                        ui.label(RichText::new(eta).font(theme::font_mono(12.0)).color(p.text_secondary));
                    });
                });
                ui.add_space(8.0);
                let frac = if st.total > 0 { done as f32 / st.total as f32 } else { 0.0 };
                theme::animated_progress_bar(ui, "main_pipe_bar", frac, false, p);
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{}: {} in • {} out ({} req)  |  {}: {} tok (${:.4})",
                            lang.t("Total token", "Total tokens"),
                            fmt_num(snap.usage_all.prompt_tokens),
                            fmt_num(snap.usage_all.output_tokens),
                            snap.usage_all.requests,
                            lang.t("Sesi", "Session"),
                            fmt_num((mon.session_prompt_tokens + mon.session_output_tokens) as i64),
                            mon.session_cost_usd
                        ))
                        .font(theme::font_mono(11.5))
                        .color(p.muted),
                    )
                    .wrap(),
                );

                if !mon.active_tasks.is_empty() {
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label(RichText::new(lang.t("Worker aktif", "Active workers")).font(theme::font_semibold(12.5)).color(p.text_secondary));
                    ui.add_space(4.0);
                    let max_chars = ((ui.available_width() / 7.5) as usize).clamp(28, 74);
                    for task in &mon.active_tasks {
                        ui.horizontal_wrapped(|ui| {
                            let (stage_lbl, stage_fg, stage_bg) = match task.stage.as_str() {
                                "fetch" => (lang.t("Unduh", "Fetch"), p.info, p.info_soft),
                                "factcheck" => (lang.t("Cek fakta", "Fact-check"), p.warn, p.warn_soft),
                                _ if self.draft_settings.use_antigravity() => ("Antigravity", p.accent, p.accent_soft),
                                _ => ("OpenRouter", p.accent, p.accent_soft),
                            };
                            theme::status_pill(ui, stage_lbl, stage_fg, stage_bg, true);
                            ui.label(RichText::new(format!("#{}", task.item_id)).font(theme::font_mono(12.0)).color(p.muted));
                            let short = truncate_words(&task.label, max_chars);
                            ui.label(RichText::new(short).font(theme::font_regular(12.5)).color(p.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{:.0}s", task.started_at.elapsed().as_secs_f64()))
                                        .font(theme::font_mono(11.5))
                                        .color(p.muted),
                                );
                            });
                        });
                    }
                }
            });

            // Compact Grouped Failure Triage Strip on Dashboard when failures exist
            if !snap.failure_breakdown.is_empty() {
                ui.add_space(12.0);
                theme::full_width_card_margin(ui, p, egui::Margin::symmetric(16, 12), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(lang.t("Ringkasan error terkelompok", "Grouped failure summary"))
                                .font(theme::font_semibold(13.0))
                                .color(p.text),
                        );
                        ui.add_space(8.0);
                        for (kind, count) in &snap.failure_breakdown {
                            let fg = if kind.is_permanent() { p.warn } else { p.err };
                            let bg = if kind.is_permanent() { p.warn_soft } else { p.err_soft };
                            if theme::anim_button(
                                ui,
                                ("dash_fk", kind.as_str()),
                                &format!("{} ({count})", lang.failure_kind_label(*kind)),
                                None,
                                BtnVariant::Ghost,
                                24.0,
                                true,
                                false,
                                p,
                            )
                            .on_hover_text(lang.failure_kind_hint(*kind))
                            .clicked()
                            {
                                self.filter = ItemFilter {
                                    status: Some("failed".into()),
                                    failure_kind: Some(kind.as_str().into()),
                                    limit: 100,
                                    ..Default::default()
                                };
                                self.tab = Tab::Bookmarks;
                                self.dirty = true;
                            }
                            theme::status_pill(ui, lang.failure_policy_tag(*kind), fg, bg, false);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::anim_button(
                                ui,
                                "dash_open_triage",
                                lang.t("Kelola di Triage", "Manage in Triage"),
                                Some(Icon::Activity),
                                BtnVariant::Secondary,
                                26.0,
                                true,
                                false,
                                p,
                            )
                            .clicked()
                            {
                                self.tab = Tab::Logs;
                                self.dirty = true;
                            }
                        });
                    });
                });
            }

            ui.add_space(12.0);

            // Responsive 2-column analytics section (single accent leads, muted neutrals follow)
            let wide = avail >= 820.0;
            let mut clicked_cat: Option<String> = None;
            let mut clicked_src: Option<String> = None;
            let empty_data = lang.t("Belum ada data", "No data yet");
            let click_filter = lang.t("klik untuk filter", "click to filter");

            if wide {
                ui.columns(2, |cols| {
                    theme::section_card(p).show(&mut cols[0], |ui| {
                        ui.label(RichText::new(lang.t("Distribusi kategori", "Category distribution")).font(theme::font_semibold(14.5)).color(p.text));
                        ui.label(RichText::new(lang.t("Klik baris untuk memfilter bookmark", "Click any row to filter bookmarks")).font(theme::font_regular(11.5)).color(p.muted));
                        ui.add_space(8.0);
                        clicked_cat = theme::interactive_bar_chart(ui, "cat_bars", p, &st.by_category, 9, false, empty_data, click_filter);
                    });
                    theme::section_card(p).show(&mut cols[1], |ui| {
                        ui.label(RichText::new(lang.t("Platform sumber & media", "Sources & media types")).font(theme::font_semibold(14.5)).color(p.text));
                        ui.label(RichText::new(lang.t("Klik platform untuk membuka daftarnya", "Click a platform to view its bookmarks")).font(theme::font_regular(11.5)).color(p.muted));
                        ui.add_space(8.0);
                        clicked_src = theme::interactive_bar_chart(ui, "src_bars", p, &st.by_source, 6, true, empty_data, click_filter);
                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(8.0);
                        ui.label(RichText::new(lang.t("Jenis media", "Media types")).font(theme::font_semibold(13.0)).color(p.text_secondary));
                        ui.add_space(4.0);
                        let _ = theme::interactive_bar_chart(ui, "media_bars", p, &st.by_media_kind, 5, false, empty_data, click_filter);
                    });
                });
            } else {
                theme::section_card(p).show(ui, |ui| {
                    ui.label(RichText::new(lang.t("Distribusi kategori", "Category distribution")).font(theme::font_semibold(14.5)).color(p.text));
                    ui.add_space(8.0);
                    clicked_cat = theme::interactive_bar_chart(ui, "cat_bars", p, &st.by_category, 9, false, empty_data, click_filter);
                });
                ui.add_space(12.0);
                theme::section_card(p).show(ui, |ui| {
                    ui.label(RichText::new(lang.t("Platform sumber", "Sources")).font(theme::font_semibold(14.5)).color(p.text));
                    ui.add_space(8.0);
                    clicked_src = theme::interactive_bar_chart(ui, "src_bars", p, &st.by_source, 6, true, empty_data, click_filter);
                });
            }

            if let Some(cat) = clicked_cat {
                self.filter.category = Some(cat);
                self.filter.offset = 0;
                self.tab = Tab::Bookmarks;
                self.dirty = true;
            }
            if let Some(src) = clicked_src {
                self.filter.source = Some(src);
                self.filter.offset = 0;
                self.tab = Tab::Bookmarks;
                self.dirty = true;
            }

            ui.add_space(12.0);

            let empty_month = lang.t("Belum ada data bulanan", "No monthly data yet");
            let empty_speed = lang.t("Menunggu sampel kecepatan klasifikasi AI", "Waiting for classification throughput samples");
            let render_timeline = |ui: &mut Ui| {
                theme::section_card(p).show(ui, |ui| {
                    ui.label(RichText::new(lang.t("Tren bookmark per bulan", "Monthly bookmark trend")).font(theme::font_semibold(14.5)).color(p.text));
                    ui.add_space(8.0);
                    theme::interactive_column_chart(ui, p, &st.by_month, 152.0, empty_month);
                });
            };
            let render_throughput = |ui: &mut Ui| {
                theme::section_card(p).show(ui, |ui| {
                    ui.label(RichText::new(lang.t("Kecepatan klasifikasi (item/menit)", "Classification throughput (items/min)")).font(theme::font_semibold(14.5)).color(p.text));
                    ui.add_space(8.0);
                    theme::area_sparkline(ui, p, &mon.throughput_history, 92.0, empty_speed);
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(lang.t("Pantau folder Inbox:", "Inbox watcher:")).font(theme::font_semibold(12.5)).color(p.text));
                        theme::status_pill(
                            ui,
                            if mon.watcher_active { lang.t("Aktif", "Active") } else { lang.t("Nonaktif", "Inactive") },
                            if mon.watcher_active { p.ok } else { p.muted },
                            if mon.watcher_active { p.ok_soft } else { p.inset },
                            false,
                        );
                        if let Some(dir) = mon.watcher_path.clone() {
                            if theme::anim_button(ui, "open_inbox_dash", lang.t("Buka folder", "Open folder"), Some(Icon::Folder), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                                open_path_in_explorer(&dir);
                            }
                        }
                    });
                    if let Some(dir) = &mon.watcher_path {
                        ui.label(RichText::new(dir).font(theme::font_mono(11.0)).color(p.muted));
                    }
                });
            };

            if wide {
                ui.columns(2, |cols| {
                    render_timeline(&mut cols[0]);
                    render_throughput(&mut cols[1]);
                });
            } else {
                render_timeline(ui);
                ui.add_space(12.0);
                render_throughput(ui);
            }
        });
    }

    // =========================================================================
    // 2. BOOKMARKS & AI RESULTS (Responsive Split / Drawer Inspector)
    // =========================================================================

    fn render_bookmarks(&mut self, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;
        let snap = Arc::clone(&self.snapshot);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("{} ({})", lang.t("Bookmark", "Bookmarks"), snap.items_total))
                    .font(theme::font_semibold(24.0))
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::anim_button(ui, "exp_csv", lang.t("Ekspor CSV", "Export CSV"), Some(Icon::Download), BtnVariant::Secondary, 32.0, true, false, p).clicked() {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_file_name("bookmark_master_export.csv")
                        .add_filter("CSV", &["csv"])
                        .save_file()
                    {
                        let core = Arc::clone(&self.core);
                        let slot = Arc::clone(&self.pending_toast);
                        self.core.runtime().spawn_blocking(move || {
                            let t = match core.export_csv(&dest) {
                                Ok(n) => Toast {
                                    is_error: false,
                                    message: match lang {
                                        Lang::Id => format!("Ekspor {n} item ke {}", dest.display()),
                                        Lang::En => format!("Exported {n} items to {}", dest.display()),
                                    },
                                    created: Instant::now(),
                                },
                                Err(e) => Toast {
                                    is_error: true,
                                    message: format!("{}: {e}", lang.t("Ekspor CSV gagal", "CSV export failed")),
                                    created: Instant::now(),
                                },
                            };
                            *slot.lock().unwrap() = Some(t);
                        });
                    }
                }
                if theme::anim_button(ui, "exp_json", lang.t("Ekspor JSON", "Export JSON"), Some(Icon::Download), BtnVariant::Secondary, 32.0, true, false, p).clicked() {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_file_name("bookmark_master_export.json")
                        .add_filter("JSON", &["json"])
                        .save_file()
                    {
                        let core = Arc::clone(&self.core);
                        let slot = Arc::clone(&self.pending_toast);
                        self.core.runtime().spawn_blocking(move || {
                            let t = match core.export_json(&dest) {
                                Ok(n) => Toast {
                                    is_error: false,
                                    message: match lang {
                                        Lang::Id => format!("Ekspor {n} item ke {}", dest.display()),
                                        Lang::En => format!("Exported {n} items to {}", dest.display()),
                                    },
                                    created: Instant::now(),
                                },
                                Err(e) => Toast {
                                    is_error: true,
                                    message: format!("{}: {e}", lang.t("Ekspor JSON gagal", "JSON export failed")),
                                    created: Instant::now(),
                                },
                            };
                            *slot.lock().unwrap() = Some(t);
                        });
                    }
                }
            });
        });
        ui.add_space(12.0);

        // Quick-View Segmented Strip (Linear-style) + Contextual Batch Actions
        let mut changed = false;
        let cur_set = self.active_settings.clone();
        let esc_model = active_escalation_model(&cur_set);
        let esc_short = short_model_label(&esc_model);
        let low_n = snap.low_confidence_count;
        let susp_n = snap.suspicious_count;
        let bar_w = ui.available_width();
        let has_quick_actions = low_n > 0
            || susp_n > 0
            || snap.fact_checks_running > 0
            || snap.unscreened_hoax_count > 0
            || snap.monitor.hoax_scan.running;

        if bar_w >= 980.0 && has_quick_actions {
            ui.horizontal(|ui| {
                self.render_bookmarks_quick_strip(ui, p, &snap, &cur_set, &mut changed);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.render_bookmarks_quick_actions(ui, p, &snap, &esc_short, &esc_model);
                });
            });
        } else {
            self.render_bookmarks_quick_strip(ui, p, &snap, &cur_set, &mut changed);
            if has_quick_actions {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    self.render_bookmarks_quick_actions(ui, p, &snap, &esc_short, &esc_model);
                });
            }
        }

        ui.add_space(10.0);

        // Clean Filter Toolbar Card (full edge-to-edge width)
        theme::full_width_card_margin(ui, p, egui::Margin::symmetric(14, 10), |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut q = self.filter.search.clone().unwrap_or_default();
                let search_w = (ui.available_width() * 0.30).clamp(150.0, 300.0);
                if ui
                    .add(
                        TextEdit::singleline(&mut q)
                            .hint_text(lang.t("Cari ringkasan, judul, tag, URL", "Search summaries, titles, tags, URLs"))
                            .desired_width(search_w),
                    )
                    .changed()
                {
                    self.filter.search = if q.is_empty() { None } else { Some(q) };
                    self.filter.offset = 0;
                    self.filter.limit = 100;
                    self.search_debounce_at = Some(Instant::now() + Duration::from_millis(120));
                }

                let cur_src = self.filter.source.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt("flt_src")
                    .selected_text(if cur_src.is_empty() { lang.t("Semua platform", "All platforms") } else { lang.source_label(&cur_src) })
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(cur_src.is_empty(), lang.t("Semua platform", "All platforms")).clicked() {
                            self.filter.source = None;
                            changed = true;
                        }
                        for s in Source::ALL {
                            if ui.selectable_label(cur_src == s.as_str(), lang.source_label(s.as_str())).clicked() {
                                self.filter.source = Some(s.as_str().into());
                                changed = true;
                            }
                        }
                    });

                let cur_cat = self.filter.category.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt("flt_cat")
                    .selected_text(if cur_cat.is_empty() { lang.t("Semua kategori", "All categories") } else { &cur_cat })
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(cur_cat.is_empty(), lang.t("Semua kategori", "All categories")).clicked() {
                            self.filter.category = None;
                            changed = true;
                        }
                        for c in &snap.categories {
                            let lbl = format!("{} ({})", c.name, c.count);
                            if ui.selectable_label(cur_cat == c.name, lbl).clicked() {
                                self.filter.category = Some(c.name.clone());
                                changed = true;
                            }
                        }
                    });

                let cur_kind = self.filter.media_kind.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt("flt_kind")
                    .selected_text(if cur_kind.is_empty() {
                        lang.t("Semua media", "All media")
                    } else {
                        lang.media_kind_label(&cur_kind)
                    })
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(cur_kind.is_empty(), lang.t("Semua media", "All media")).clicked() {
                            self.filter.media_kind = None;
                            changed = true;
                        }
                        for k in [
                            MediaKind::Video,
                            MediaKind::Image,
                            MediaKind::Audio,
                            MediaKind::Document,
                            MediaKind::Text,
                            MediaKind::Link,
                        ] {
                            if ui.selectable_label(cur_kind == k.as_str(), lang.media_kind_label(k.as_str())).clicked() {
                                self.filter.media_kind = Some(k.as_str().into());
                                changed = true;
                            }
                        }
                    });

                let cur_st = self.filter.status.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt("flt_st")
                    .selected_text(if cur_st.is_empty() { lang.t("Semua status", "All statuses") } else { lang.status_label(&cur_st) })
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(cur_st.is_empty(), lang.t("Semua status", "All statuses")).clicked() {
                            self.filter.status = None;
                            self.filter.failure_kind = None;
                            changed = true;
                        }
                        for s in Status::ALL {
                            if ui.selectable_label(cur_st == s.as_str(), lang.status_label(s.as_str())).clicked() {
                                self.filter.status = Some(s.as_str().into());
                                if s != Status::Failed && s != Status::Skipped {
                                    self.filter.failure_kind = None;
                                }
                                changed = true;
                            }
                        }
                    });

                let has_active_filter = self.filter.search.is_some()
                    || self.filter.source.is_some()
                    || self.filter.category.is_some()
                    || self.filter.media_kind.is_some()
                    || self.filter.status.is_some()
                    || self.filter.failure_kind.is_some()
                    || self.filter.max_confidence.is_some()
                    || self.filter.suspicious_only;
                if has_active_filter
                    && theme::anim_button(ui, "flt_reset", lang.t("Reset", "Reset"), Some(Icon::Refresh), BtnVariant::Ghost, 28.0, true, false, p).clicked()
                {
                    self.filter = ItemFilter { limit: 100, ..Default::default() };
                    self.search_debounce_at = None;
                    changed = true;
                }
            });

            // Failure group sub-bar whenever viewing failed or archived items (or an active failure filter)
            let viewing_archived = self.filter.status.as_deref() == Some("skipped");
            let active_breakdown = if viewing_archived {
                &snap.archived_breakdown
            } else {
                &snap.failure_breakdown
            };
            let show_fail_bar = !active_breakdown.is_empty()
                && (self.filter.status.as_deref() == Some("failed")
                    || viewing_archived
                    || self.filter.failure_kind.is_some());
            if show_fail_bar {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(if viewing_archived {
                            lang.t("Kelompok arsip:", "Archived group:")
                        } else {
                            lang.t("Kelompok error:", "Failure group:")
                        })
                        .font(theme::font_semibold(11.5))
                        .color(p.text_secondary),
                    );
                    let cur_fk = self.filter.failure_kind.clone().unwrap_or_default();
                    if theme::anim_button(
                        ui,
                        "fk_all",
                        if viewing_archived {
                            lang.t("Semua arsip", "All archived")
                        } else {
                            lang.t("Semua gagal", "All failed")
                        },
                        None,
                        if cur_fk.is_empty() { BtnVariant::Primary } else { BtnVariant::Ghost },
                        24.0,
                        true,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        self.filter.failure_kind = None;
                        changed = true;
                    }
                    for (kind, count) in active_breakdown {
                        let active = cur_fk == kind.as_str();
                        if theme::anim_button(
                            ui,
                            ("fk_chip", viewing_archived, kind.as_str()),
                            &format!("{} ({count})", lang.failure_kind_label(*kind)),
                            None,
                            if active { BtnVariant::Primary } else { BtnVariant::Secondary },
                            24.0,
                            true,
                            false,
                            p,
                        )
                        .on_hover_text(lang.failure_kind_hint(*kind))
                        .clicked()
                        {
                            self.filter.status = Some(if viewing_archived { "skipped" } else { "failed" }.into());
                            self.filter.failure_kind = Some(kind.as_str().into());
                            changed = true;
                        }
                    }
                });
            }
        });
        if changed {
            self.filter.offset = 0;
            self.filter.limit = 100;
            self.dirty = true;
        }

        ui.add_space(12.0);

        let total_w = ui.available_width().max(300.0);
        let avail_h = ui.available_height().max(260.0);
        let side_by_side = total_w >= 800.0;
        let selected_item = self
            .selected_item_id
            .and_then(|id| snap.items.iter().find(|it| it.id == id).cloned())
            .or_else(|| snap.items.first().cloned());

        if side_by_side {
            let gap = 12.0;
            let left_w = ((total_w - gap) * 0.52)
                .clamp(320.0, 680.0)
                .min((total_w - gap - 320.0).max(280.0));
            let right_w = (total_w - gap - left_w).max(280.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, avail_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_min_width(left_w);
                        ui.set_max_width(left_w);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        self.render_bookmark_list(ui, p, &snap.items, snap.items_total, selected_item.as_ref().map(|s| s.id));
                    },
                );
                ui.add_space(gap);
                ui.allocate_ui_with_layout(
                    Vec2::new(right_w, avail_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_min_width(right_w);
                        ui.set_max_width(right_w);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        self.render_bookmark_detail(ui, p, selected_item.as_ref());
                    },
                );
            });
        } else {
            let gap = 10.0;
            let top_h = ((avail_h - gap) * 0.48).clamp(180.0, 380.0);
            let bot_h = (avail_h - gap - top_h).max(180.0);
            ui.allocate_ui_with_layout(
                Vec2::new(total_w, top_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_min_width(total_w);
                    ui.set_max_width(total_w);
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    self.render_bookmark_list(ui, p, &snap.items, snap.items_total, selected_item.as_ref().map(|s| s.id));
                },
            );
            ui.add_space(gap);
            ui.allocate_ui_with_layout(
                Vec2::new(total_w, bot_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_min_width(total_w);
                    ui.set_max_width(total_w);
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    self.render_bookmark_detail(ui, p, selected_item.as_ref());
                },
            );
        }
    }

    fn render_bookmarks_quick_strip(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        snap: &UiSnapshot,
        cur_set: &Settings,
        changed: &mut bool,
    ) {
        let lang = self.lang;
        let threshold = cur_set.escalation_threshold;
        let low_n = snap.low_confidence_count;
        let susp_n = snap.suspicious_count;
        let failed_n = snap.stats.count(Status::Failed);
        let archived_n = snap.stats.count(Status::Skipped);

        let is_review_view = self.filter.max_confidence.is_some();
        let is_susp_view = self.filter.suspicious_only;
        let is_failed_view = self.filter.status.as_deref() == Some("failed");
        let is_archived_view = self.filter.status.as_deref() == Some("skipped");
        let is_all_view = !is_review_view && !is_susp_view && !is_failed_view && !is_archived_view;

        theme::segmented_strip(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if theme::segmented_tab(
                    ui,
                    "qv_all",
                    lang.t("Semua", "All"),
                    (snap.stats.total > 0).then_some((snap.stats.total, p.text_secondary)),
                    is_all_view,
                    p,
                )
                .clicked()
                    && !is_all_view
                {
                    self.filter.status = None;
                    self.filter.failure_kind = None;
                    self.filter.max_confidence = None;
                    self.filter.suspicious_only = false;
                    *changed = true;
                }
                if theme::segmented_tab(
                    ui,
                    "qv_review",
                    lang.t("Perlu cek", "Needs review"),
                    (low_n > 0).then_some((low_n, p.warn)),
                    is_review_view,
                    p,
                )
                .on_hover_text(format!(
                    "{} < {:.0}%",
                    lang.t("Bookmark dengan confidence AI", "Bookmarks with AI confidence"),
                    threshold * 100.0
                ))
                .clicked()
                {
                    if is_review_view {
                        self.filter.max_confidence = None;
                    } else {
                        self.filter.max_confidence = Some(threshold);
                        self.filter.suspicious_only = false;
                        self.filter.status = None;
                        self.filter.failure_kind = None;
                    }
                    *changed = true;
                }
                if theme::segmented_tab(
                    ui,
                    "qv_hoax",
                    lang.t("Curiga hoaks", "Suspected hoax"),
                    (susp_n > 0).then_some((susp_n, p.err)),
                    is_susp_view,
                    p,
                )
                .on_hover_text(lang.t(
                    "Tampilkan bookmark curiga hoaks, menyesatkan, atau dikarantina",
                    "Show suspected hoax, misleading, or quarantined bookmarks",
                ))
                .clicked()
                {
                    self.filter.suspicious_only = !is_susp_view;
                    if self.filter.suspicious_only {
                        self.filter.max_confidence = None;
                        self.filter.status = None;
                        self.filter.failure_kind = None;
                    }
                    *changed = true;
                }
                if theme::segmented_tab(
                    ui,
                    "qv_failed",
                    lang.t("Gagal", "Failed"),
                    (failed_n > 0).then_some((failed_n, p.err)),
                    is_failed_view,
                    p,
                )
                .clicked()
                {
                    if is_failed_view {
                        self.filter.status = None;
                        self.filter.failure_kind = None;
                    } else {
                        self.filter.status = Some("failed".into());
                        self.filter.failure_kind = None;
                        self.filter.max_confidence = None;
                        self.filter.suspicious_only = false;
                    }
                    *changed = true;
                }
                if theme::segmented_tab(
                    ui,
                    "qv_archived",
                    lang.t("Diarsipkan", "Archived"),
                    (archived_n > 0).then_some((archived_n, p.muted)),
                    is_archived_view,
                    p,
                )
                .clicked()
                {
                    if is_archived_view {
                        self.filter.status = None;
                        self.filter.failure_kind = None;
                    } else {
                        self.filter.status = Some("skipped".into());
                        self.filter.failure_kind = None;
                        self.filter.max_confidence = None;
                        self.filter.suspicious_only = false;
                    }
                    *changed = true;
                }
            });
        });
    }

    fn render_bookmarks_quick_actions(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        snap: &UiSnapshot,
        esc_short: &str,
        esc_model: &str,
    ) {
        let lang = self.lang;
        let low_n = snap.low_confidence_count;
        let susp_n = snap.suspicious_count;
        let hs = &snap.monitor.hoax_scan;
        let unsc_n = snap.unscreened_hoax_count;
        let fc_running = snap.fact_checks_running > 0;
        if low_n > 0
            && theme::anim_button(
                ui,
                "recheck_low_gemini",
                &format!("{} {esc_short} ({low_n})", lang.t("Ulang dgn", "Recheck with")),
                Some(Icon::Refresh),
                BtnVariant::AccentGhost,
                30.0,
                true,
                false,
                p,
            )
            .on_hover_text(format!(
                "{} ({esc_model})",
                lang.t("Klasifikasi ulang item Perlu Cek langsung dengan model eskalasi", "Re-classify low-confidence items directly with the escalation model")
            ))
            .clicked()
        {
            let (n, m) = self.core.reclassify_low_confidence_with_escalation();
            self.push_toast(
                false,
                match lang {
                    Lang::Id => format!("{n} bookmark Perlu Cek dijadwalkan untuk dicek ulang dengan {m}"),
                    Lang::En => format!("{n} low-confidence bookmarks queued for re-check with {m}"),
                },
            );
            self.dirty = true;
        }
        if (susp_n > 0 || fc_running)
            && theme::anim_button(
                ui,
                "batch_fact_check",
                if fc_running {
                    lang.t("Mengecek fakta web...", "Fact-checking...")
                } else {
                    lang.t("Cek fakta web", "Web fact-check")
                },
                Some(Icon::Search),
                BtnVariant::AccentGhost,
                30.0,
                !fc_running,
                fc_running,
                p,
            )
            .on_hover_text(lang.t("Verifikasi klaim curiga hoaks dengan pencarian web real-time", "Verify suspected hoax claims with real-time web search"))
            .clicked()
        {
            let n = self.core.trigger_fact_check_unchecked(false);
            if n > 0 {
                self.push_toast(
                    false,
                    match lang {
                        Lang::Id => format!("Menjalankan cek fakta web untuk {n} bookmark"),
                        Lang::En => format!("Running web fact-check for {n} bookmarks"),
                    },
                );
            } else {
                self.push_toast(
                    false,
                    lang.t("Semua bookmark curiga hoaks sudah pernah dicek", "All suspected hoax bookmarks have already been checked"),
                );
            }
            self.dirty = true;
        }
        if (unsc_n > 0 || hs.running)
            && theme::anim_button(
                ui,
                "scan_legacy_hoax_bm",
                &if hs.running {
                    format!("{} ({}/{})...", lang.t("Memindai", "Scanning"), hs.done, hs.total)
                } else {
                    format!("{} ({unsc_n})", lang.t("Pindai hoaks lama", "Scan legacy hoax"))
                },
                Some(Icon::Search),
                BtnVariant::Secondary,
                30.0,
                !hs.running,
                hs.running,
                p,
            )
            .on_hover_text(lang.t("Pindai bookmark lama dengan teks ringkasan saja (batch 15 item/request)", "Screen legacy bookmarks using text summaries only (15 items/request)"))
            .clicked()
        {
            let n = self.core.trigger_hoax_scan_legacy(None);
            if n > 0 {
                self.push_toast(
                    false,
                    match lang {
                        Lang::Id => format!("Memulai pemindaian hoaks teks-saja untuk {n} bookmark lama"),
                        Lang::En => format!("Started text-only hoax scan for {n} legacy bookmarks"),
                    },
                );
            } else {
                self.push_toast(false, lang.t("Semua bookmark sudah pernah dipindai hoaks", "All bookmarks have already been screened"));
            }
            self.dirty = true;
        }
    }

    fn render_bookmark_list(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        items: &[Item],
        total: i64,
        selected_id: Option<i64>,
    ) {
        let lang = self.lang;
        let snap_ver = self.snapshot.db_version;
        let threshold = self.active_settings.escalation_threshold;
        let scroll_out = ScrollArea::vertical()
            .id_salt("bm_list")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let list_w = (ui.available_width() - 8.0).max(200.0);
                ui.set_min_width(list_w);
                ui.set_max_width(list_w);
                if (list_w - self.card_heights_width).abs() > 6.0
                    || lang != self.card_heights_lang
                    || snap_ver != self.card_heights_db_version
                {
                    self.card_heights.clear();
                    self.card_heights_width = list_w;
                    self.card_heights_lang = lang;
                    self.card_heights_db_version = snap_ver;
                }
                if items.is_empty() {
                    theme::full_width_card(ui, p, |ui| {
                        ui.label(RichText::new(lang.t("Tidak ada bookmark yang cocok dengan filter", "No bookmarks match the current filter")).font(theme::font_semibold(14.0)).color(p.text));
                        ui.add_space(4.0);
                        ui.label(RichText::new(lang.t("Seret file ekspor TikTok/Instagram/WhatsApp/X ke jendela ini, atau buka tab Impor & X Sync.", "Drop TikTok/Instagram/WhatsApp/X export files onto this window, or open Import & X Sync.")).font(theme::font_regular(12.0)).color(p.muted));
                    });
                    return;
                }
                let origin_y = ui.cursor().top();
                for it in items {
                    let local_y = ui.cursor().top() - origin_y;
                    let est_h = self.card_heights.get(&it.id).copied().unwrap_or(108.0);
                    if local_y + est_h < viewport.min.y - 260.0 || local_y > viewport.max.y + 260.0 {
                        ui.allocate_space(Vec2::new(list_w, est_h));
                        ui.add_space(8.0);
                        continue;
                    }

                    let is_sel = selected_id == Some(it.id);
                    let fill = if is_sel {
                        if p.dark { p.surface_hover } else { theme::with_alpha(p.accent, 14) }
                    } else {
                        p.surface
                    };
                    let stroke = if is_sel {
                        Stroke::new(1.5, p.accent)
                    } else {
                        Stroke::new(1.0, p.border)
                    };
                    let shadow = if p.dark {
                        egui::epaint::Shadow::NONE
                    } else {
                        egui::epaint::Shadow {
                            offset: [0, 1],
                            blur: 5,
                            spread: 0,
                            color: Color32::from_rgba_unmultiplied(15, 23, 42, if is_sel { 22 } else { 12 }),
                        }
                    };
                    let thumb_path = first_local_image(it)
                        .filter(|path| !self.is_preview_failed(path, 128));
                    let thumb_tex = thumb_path
                        .as_deref()
                        .and_then(|path| self.ensure_image_preview(ui.ctx(), path, 128));

                    let resp = egui::Frame::new()
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::symmetric(14, 11))
                        .shadow(shadow)
                        .show(ui, |ui| {
                            let inner_w = (list_w - 28.0).max(160.0);
                            ui.set_min_width(inner_w);
                            ui.set_max_width(inner_w);
                            let thumb_sz = 52.0;
                            let thumb_gap = 10.0;
                            let has_thumb = thumb_path.is_some() && inner_w > 250.0;
                            let text_w = if has_thumb {
                                (inner_w - thumb_sz - thumb_gap).max(140.0)
                            } else {
                                inner_w
                            };

                            let render_card_text = |ui: &mut Ui| {
                                // Top meta line: source + category + single priority badge + right status
                                ui.horizontal_wrapped(|ui| {
                                    theme::source_chip(ui, lang.source_label(&it.source), &it.source, p);
                                    if let Some(cat) = it.category.as_deref() {
                                        theme::status_pill(ui, cat, p.accent, p.accent_soft, false);
                                    }
                                    if it.status == "failed" {
                                        if let Some(err) = it.last_error.as_deref() {
                                            let fk = FailureKind::classify(err);
                                            let (fg, bg) = if fk.is_permanent() { (p.warn, p.warn_soft) } else { (p.err, p.err_soft) };
                                            theme::status_pill(ui, lang.failure_kind_label(fk), fg, bg, false);
                                        }
                                    } else if it.quarantined {
                                        theme::status_pill(ui, lang.t("Karantina hoaks", "Quarantined"), p.err, p.err_soft, false);
                                    } else if let Some(fv) = it.fact_verdict.as_deref() {
                                        let (fg, bg) = match fv {
                                            "valid" => (p.ok, p.ok_soft),
                                            "menyesatkan" => (p.warn, p.warn_soft),
                                            "hoaks" => (p.err, p.err_soft),
                                            _ => (p.muted, p.inset),
                                        };
                                        theme::status_pill(ui, lang.fact_verdict_label(fv), fg, bg, false);
                                    } else if it.credibility.as_deref() == Some("curiga_hoaks") {
                                        theme::status_pill(ui, lang.t("Curiga hoaks", "Suspected hoax"), p.err, p.err_soft, false);
                                    } else if it.confidence.is_some_and(|c| c < threshold) {
                                        theme::status_pill(ui, lang.t("Perlu cek", "Review"), p.warn, p.warn_soft, false);
                                    }
                                    if it.sensitive {
                                        theme::status_pill(ui, lang.t("Sensitif", "Sensitive"), p.err, p.err_soft, false);
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let (fg, bg) = p.status_colors(&it.status);
                                        let pulsing = matches!(it.status.as_str(), "fetching" | "classifying");
                                        theme::status_pill(ui, lang.status_label(&it.status), fg, bg, pulsing);
                                    });
                                });

                                ui.add_space(7.0);
                                let headline = it
                                    .summary
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .or(it.title.as_deref())
                                    .or(it.text.as_deref())
                                    .or(it.url.as_deref())
                                    .unwrap_or(lang.t("(tanpa teks)", "(no text)"));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(truncate_words(headline, if has_thumb { 118 } else { 145 }))
                                            .font(theme::font_semibold(13.0))
                                            .color(p.text),
                                    )
                                    .wrap(),
                                );

                                ui.add_space(5.0);
                                ui.horizontal_wrapped(|ui| {
                                    let kind_lbl = lang.media_kind_label(&it.media_kind);
                                    ui.label(
                                        RichText::new(kind_lbl)
                                            .font(theme::font_mono(10.5))
                                            .color(p.muted),
                                    );
                                    if !it.tags.is_empty() {
                                        ui.label(
                                            RichText::new("•")
                                                .font(theme::font_regular(10.5))
                                                .color(p.border_hover),
                                        );
                                        ui.label(
                                            RichText::new(it.tags.iter().take(4).map(|t| format!("#{t}")).collect::<Vec<_>>().join("  "))
                                                .font(theme::font_regular(11.0))
                                                .color(p.muted),
                                        );
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let ts = it.saved_at.unwrap_or(it.imported_at);
                                        ui.label(
                                            RichText::new(fmt_date_short(ts))
                                                .font(theme::font_mono(10.5))
                                                .color(p.muted),
                                        );
                                    });
                                });
                            };

                            if has_thumb {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(text_w, 0.0),
                                        egui::Layout::top_down(egui::Align::LEFT),
                                        |ui| {
                                            ui.set_min_width(text_w);
                                            ui.set_max_width(text_w);
                                            render_card_text(ui);
                                        },
                                    );
                                    ui.add_space(thumb_gap);
                                    let (trect, _) = ui.allocate_exact_size(Vec2::splat(thumb_sz), egui::Sense::hover());
                                    let painter = ui.painter();
                                    painter.rect_filled(trect, CornerRadius::same(8), p.input_bg);
                                    if let Some(tid) = thumb_tex {
                                        painter.image(
                                            tid,
                                            trect.shrink(1.0),
                                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                            Color32::WHITE,
                                        );
                                    }
                                    painter.rect_stroke(
                                        trect,
                                        CornerRadius::same(8),
                                        Stroke::new(1.0, p.border),
                                        StrokeKind::Inside,
                                    );
                                });
                            } else {
                                render_card_text(ui);
                            }
                        })
                        .response
                        .interact(egui::Sense::click());
                    self.card_heights.insert(it.id, resp.rect.height());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        self.selected_item_id = Some(it.id);
                        self.reassign_category = it.category.clone().unwrap_or_default();
                    }
                    ui.add_space(8.0);
                }

                // Quiet Infinite Load-More Footer (replaces manual Prev/Next pagination)
                let shown = items.len() as i64;
                if total > shown {
                    ui.add_space(4.0);
                    let loading_more = self.refresh_in_flight.load(std::sync::atomic::Ordering::Relaxed);
                    theme::section_card(p).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                        let inner_w = (list_w - 28.0).max(160.0);
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(match lang {
                                    Lang::Id => format!("Menampilkan {shown} / {total} bookmark"),
                                    Lang::En => format!("Showing {shown} / {total} bookmarks"),
                                })
                                .font(theme::font_mono(11.5))
                                .color(p.muted),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if theme::anim_button(
                                    ui,
                                    "inf_more",
                                    lang.t("Muat 100 lagi", "Load 100 more"),
                                    None,
                                    BtnVariant::Secondary,
                                    28.0,
                                    !loading_more,
                                    loading_more,
                                    p,
                                )
                                .clicked()
                                {
                                    self.filter.limit = (self.filter.limit + 100).min(total.min(5000));
                                    self.dirty = true;
                                }
                                if total <= 5000
                                    && total - shown > 100
                                    && theme::anim_button(
                                        ui,
                                        "inf_all",
                                        &format!("{} ({total})", lang.t("Muat semua", "Load all")),
                                        None,
                                        BtnVariant::Ghost,
                                        28.0,
                                        !loading_more,
                                        false,
                                        p,
                                    )
                                    .clicked()
                                {
                                    self.filter.limit = total.min(5000);
                                    self.dirty = true;
                                }
                            });
                        });
                    });
                } else if total > 0 {
                    ui.add_space(2.0);
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(match lang {
                                Lang::Id => format!("Semua {total} bookmark ditampilkan"),
                                Lang::En => format!("All {total} bookmarks shown"),
                            })
                            .font(theme::font_mono(11.0))
                            .color(p.muted),
                        );
                    });
                }
            });

        // Seamless auto-load when user scrolls near the bottom
        let max_scroll = (scroll_out.content_size.y - scroll_out.inner_rect.height()).max(0.0);
        if (items.len() as i64) < total
            && max_scroll > 20.0
            && scroll_out.state.offset.y >= max_scroll - 220.0
            && !self.dirty
            && !self.refresh_in_flight.load(std::sync::atomic::Ordering::Relaxed)
        {
            self.filter.limit = (self.filter.limit + 100).min(total.min(5000));
            self.dirty = true;
        }
    }

    fn preview_key(path: &str, max_dim: u32) -> String {
        format!("{max_dim}:{path}")
    }

    fn is_preview_failed(&self, path: &str, max_dim: u32) -> bool {
        let key = Self::preview_key(path, max_dim);
        matches!(self.preview_cache.get(&key), Some((_, PreviewState::Failed)))
    }

    fn ensure_image_preview(&mut self, ctx: &egui::Context, path: &str, max_dim: u32) -> Option<egui::TextureId> {
        let key = Self::preview_key(path, max_dim);
        self.preview_tick = self.preview_tick.wrapping_add(1);
        let tick = self.preview_tick;
        if let Some((entry_tick, state)) = self.preview_cache.get_mut(&key) {
            *entry_tick = tick;
            return match state {
                PreviewState::Ready(tex) => Some(tex.id()),
                PreviewState::Loading | PreviewState::Failed => None,
            };
        }
        self.preview_cache.insert(key.clone(), (tick, PreviewState::Loading));
        let p_str = path.to_string();
        let slot = Arc::clone(&self.pending_previews);
        let sem = Arc::clone(&self.decode_semaphore);
        let egui_ctx = ctx.clone();
        self.core.runtime().spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            let decoded = tokio::task::spawn_blocking(move || load_preview_color_image(&p_str, max_dim))
                .await
                .ok()
                .flatten();
            slot.lock().unwrap().push((key, decoded));
            egui_ctx.request_repaint();
        });
        None
    }

    fn render_bookmark_detail(&mut self, ui: &mut Ui, p: &Palette, selected: Option<&Item>) {
        let lang = self.lang;
        let outer_w = ui.available_width().max(240.0);
        let outer_h = ui.available_height().max(180.0);
        theme::section_card(p).show(ui, |ui| {
            let card_inner_w = (outer_w - 32.0).max(200.0);
            ui.set_min_width(card_inner_w);
            ui.set_max_width(card_inner_w);
            ui.set_min_height((outer_h - 32.0).max(140.0));
            ScrollArea::vertical()
                .id_salt("bm_detail")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let content_w = (ui.available_width() - 8.0).max(180.0);
                    ui.set_min_width(content_w);
                    ui.set_max_width(content_w);
                    let Some(it) = selected else {
                        ui.label(RichText::new(lang.t("Pilih bookmark untuk melihat analisis lengkap", "Select a bookmark to inspect full analysis")).font(theme::font_regular(12.5)).color(p.muted));
                        return;
                    };
                    let analyzed_multimodal = !it.local_media.is_empty()
                        || it.visual_description.as_deref().is_some_and(|s| !s.is_empty())
                        || it.audio_description.as_deref().is_some_and(|s| !s.is_empty());

                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("#{}", it.id)).font(theme::font_mono(15.0)).color(p.text));
                        let (fg, bg) = p.status_colors(&it.status);
                        theme::status_pill(ui, lang.status_label(&it.status), fg, bg, matches!(it.status.as_str(), "fetching" | "classifying"));
                        if it.category.is_some() {
                            if it.deep_extracted {
                                theme::status_pill(ui, "Deep Brain", p.ok, p.ok_soft, false);
                            }
                            if analyzed_multimodal {
                                theme::status_pill(ui, lang.t("Multimodal", "Multimodal"), p.info, p.info_soft, false);
                            } else {
                                theme::status_pill(ui, lang.t("Teks saja", "Text only"), p.warn, p.warn_soft, false);
                            }
                        }
                        if it.sensitive {
                            theme::status_pill(ui, lang.t("Sensitif", "Sensitive"), p.err, p.err_soft, false);
                        }
                        if it.quarantined {
                            theme::status_pill(ui, lang.t("Karantina hoaks", "Quarantined"), p.err, p.err_soft, false);
                        } else if let Some(fv) = it.fact_verdict.as_deref() {
                            let (fg, bg) = match fv {
                                "valid" => (p.ok, p.ok_soft),
                                "menyesatkan" => (p.warn, p.warn_soft),
                                "hoaks" => (p.err, p.err_soft),
                                _ => (p.muted, p.inset),
                            };
                            theme::status_pill(ui, lang.fact_verdict_label(fv), fg, bg, false);
                        } else if it.credibility.as_deref() == Some("curiga_hoaks") {
                            theme::status_pill(ui, lang.t("Curiga hoaks", "Suspected hoax"), p.err, p.err_soft, false);
                        }
                    });
                    ui.add_space(8.0);

                    ui.horizontal_wrapped(|ui| {
                        if let Some(url) = it.url.as_deref() {
                            if theme::anim_button(ui, ("open_url", it.id), lang.t("Buka URL", "Open URL"), Some(Icon::ExternalLink), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                                if let Err(e) = x_api::open_in_browser(url) {
                                    self.push_toast(true, format!("{}: {e}", lang.t("URL tidak dapat dibuka", "Cannot open URL")));
                                }
                            }
                        }
                        if let Some(first) = it.local_media.first() {
                            if theme::anim_button(ui, ("open_media", it.id), lang.t("Buka media", "Open media"), Some(Icon::Play), BtnVariant::AccentGhost, 28.0, true, false, p).clicked() {
                                open_path_in_explorer(first);
                            }
                        }
                        if theme::anim_button(ui, ("reclassify", it.id), lang.t("Ulangi", "Retry"), Some(Icon::Refresh), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                            self.core.retry_item(it.id);
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("Bookmark #{} dimasukkan kembali ke antrean", it.id),
                                    Lang::En => format!("Bookmark #{} re-queued", it.id),
                                },
                            );
                            self.dirty = true;
                        }
                        if it.status == "failed" {
                            if theme::anim_button(ui, ("archive_one", it.id), lang.t("Arsipkan", "Archive"), Some(Icon::Archive), BtnVariant::Secondary, 28.0, true, false, p)
                                .on_hover_text(lang.t("Pindahkan ke Arsip (Skipped) agar tidak masuk antrean gagal lagi", "Move to Archived (Skipped) to remove from active failures"))
                                .clicked()
                            {
                                let reason = it.last_error.clone().unwrap_or_default();
                                self.core.archive_item(it.id, &reason);
                                self.push_toast(false, lang.t("Bookmark dipindahkan ke Arsip", "Bookmark archived"));
                                self.dirty = true;
                            }
                        }
                        if it.status == "skipped" {
                            if theme::anim_button(ui, ("rollback_one", it.id), lang.t("Kembalikan ke gagal", "Rollback to failed"), Some(Icon::Refresh), BtnVariant::Secondary, 28.0, true, false, p)
                                .on_hover_text(lang.t("Kembalikan status item ini dari Arsip ke daftar Gagal tanpa langsung mengunduh ulang", "Restore this item from Archived back to Failed without retrying immediately"))
                                .clicked()
                            {
                                if self.core.rollback_archived_item(it.id) {
                                    self.push_toast(false, lang.t("Bookmark dikembalikan ke daftar Gagal", "Bookmark restored to Failed"));
                                    self.dirty = true;
                                }
                            }
                        }
                        let cur_set = &self.active_settings;
                        let esc_model = active_escalation_model(cur_set);
                        let esc_short = short_model_label(&esc_model);
                        if theme::anim_button(
                            ui,
                            ("reclassify_esc", it.id),
                            &format!("{} {esc_short}", lang.t("Cek dgn", "Check with")),
                            Some(Icon::Refresh),
                            BtnVariant::AccentGhost,
                            28.0,
                            true,
                            false,
                            p,
                        )
                        .on_hover_text(format!(
                            "{} ({esc_model})",
                            lang.t("Verifikasi ulang langsung dengan model eskalasi", "Verify directly with escalation model")
                        ))
                        .clicked()
                        {
                            let m = self.core.reclassify_item_with_escalation(it.id);
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("Bookmark #{} dijadwalkan untuk dicek dengan {m}", it.id),
                                    Lang::En => format!("Bookmark #{} queued for check with {m}", it.id),
                                },
                            );
                            self.dirty = true;
                        }
                        if theme::anim_button(
                            ui,
                            ("fact_check_one", it.id),
                            lang.t("Cek fakta web", "Fact-check"),
                            Some(Icon::Search),
                            BtnVariant::Secondary,
                            28.0,
                            true,
                            false,
                            p,
                        )
                        .on_hover_text(lang.t("Verifikasi klaim bookmark ini dengan pencarian web real-time", "Verify claims with real-time web search"))
                        .clicked()
                        {
                            self.core.trigger_fact_check(it.id);
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("Mengecek fakta web untuk #{}", it.id),
                                    Lang::En => format!("Running web fact-check for #{}", it.id),
                                },
                            );
                            self.dirty = true;
                        }
                        let q_lbl = if it.quarantined {
                            lang.t("Batal karantina", "Unquarantine")
                        } else {
                            lang.t("Tandai hoaks", "Mark hoax")
                        };
                        let q_var = if it.quarantined {
                            BtnVariant::Secondary
                        } else {
                            BtnVariant::DangerGhost
                        };
                        if theme::anim_button(ui, ("quar_item", it.id), q_lbl, Some(Icon::Alert), q_var, 28.0, true, false, p)
                            .on_hover_text(if it.quarantined {
                                lang.t("Kembalikan ke Second Brain, MCP, dan Obsidian", "Restore to Second Brain, MCP, and Obsidian")
                            } else {
                                lang.t("Karantina agar dikecualikan dari MCP & Obsidian", "Quarantine to exclude from MCP & Obsidian")
                            })
                            .clicked()
                        {
                            let next = !it.quarantined;
                            self.core.set_quarantine(it.id, next);
                            self.push_toast(
                                false,
                                if next {
                                    lang.t("Bookmark dikarantina dari MCP & Obsidian", "Bookmark quarantined from MCP & Obsidian")
                                } else {
                                    lang.t("Karantina bookmark dibatalkan", "Bookmark unquarantined")
                                },
                            );
                            self.dirty = true;
                        }
                        if theme::anim_button(ui, ("del_item", it.id), lang.t("Hapus", "Delete"), Some(Icon::Trash), BtnVariant::DangerGhost, 28.0, true, false, p).clicked() {
                            self.core.db.delete_item(it.id);
                            self.selected_item_id = None;
                            self.push_toast(false, lang.t("Bookmark dihapus", "Bookmark deleted"));
                            self.dirty = true;
                        }
                    });

                    // In-app Image Thumbnail Preview Gallery
                    let image_paths: Vec<String> = it
                        .local_media
                        .iter()
                        .filter(|m| matches!(MediaKind::from_path(m), Some(MediaKind::Image)))
                        .take(4)
                        .cloned()
                        .collect();
                    if !image_paths.is_empty() {
                        ui.add_space(8.0);
                        let max_w = content_w.clamp(140.0, 420.0);
                        let ctx = ui.ctx().clone();
                        ui.horizontal_wrapped(|ui| {
                            let thumb_w = if image_paths.len() == 1 {
                                max_w
                            } else {
                                ((max_w - 8.0) * 0.5).max(100.0)
                            };
                            for path in &image_paths {
                                let tid = self.ensure_image_preview(&ctx, path, 520);
                                let cache_key = Self::preview_key(path, 520);
                                if let Some(tid) = tid {
                                    let sz = match self.preview_cache.get(&cache_key) {
                                        Some((_, PreviewState::Ready(tex))) => tex.size_vec2(),
                                        _ => Vec2::splat(200.0),
                                    };
                                    let aspect = (sz.y / sz.x.max(1.0)).clamp(0.45, 1.45);
                                    let disp = Vec2::new(thumb_w, (thumb_w * aspect).min(240.0));
                                    let resp = ui
                                        .add(
                                            egui::Image::new((tid, disp))
                                                .corner_radius(CornerRadius::same(8))
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_text(lang.t("Klik untuk membuka gambar penuh", "Click to open full image"));
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() {
                                        open_path_in_explorer(path);
                                    }
                                } else if matches!(self.preview_cache.get(&cache_key), Some((_, PreviewState::Loading))) {
                                    let (r, _) = ui.allocate_exact_size(Vec2::new(thumb_w, 90.0), egui::Sense::hover());
                                    ui.painter().rect_filled(r, CornerRadius::same(8), p.input_bg);
                                    theme::draw_spinner(ui.painter(), r.center(), 10.0, p.accent, ui.input(|i| i.time));
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);

                    let box_w = (content_w - 20.0).max(140.0);
                    if let Some(err) = it.last_error.as_deref().filter(|s| !s.is_empty()) {
                        let fk = FailureKind::classify(err);
                        let (fg, bg) = if fk.is_permanent() { (p.warn, p.warn_soft) } else { (p.err, p.err_soft) };
                        egui::Frame::new()
                            .fill(bg)
                            .stroke(Stroke::new(1.0, theme::with_alpha(fg, 70)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_min_width(box_w);
                                ui.set_max_width(box_w);
                                ui.horizontal_wrapped(|ui| {
                                    theme::status_pill(ui, lang.failure_kind_label(fk), fg, bg, false);
                                    theme::status_pill(ui, lang.failure_policy_tag(fk), p.muted, p.inset, false);
                                });
                                ui.add_space(4.0);
                                ui.add(egui::Label::new(RichText::new(err).font(theme::font_mono(11.5)).color(fg)).wrap());
                                ui.add_space(2.0);
                                ui.add(egui::Label::new(RichText::new(lang.failure_kind_hint(fk)).font(theme::font_regular(11.5)).color(p.text_secondary)).wrap());
                            });
                        ui.add_space(8.0);
                    }

                    // Fact-Check / Hoax Credibility Box
                    if it.fact_verdict.is_some()
                        || it.quarantined
                        || matches!(
                            it.credibility.as_deref(),
                            Some("curiga_hoaks" | "belum_terverifikasi")
                        )
                    {
                        let (fg, bg, title_txt) = if let Some(fv) = it.fact_verdict.as_deref() {
                            let lbl = lang.fact_verdict_label(fv);
                            let pref = lang.t("Hasil cek fakta web", "Web fact-check");
                            match fv {
                                "valid" => (p.ok, p.ok_soft, format!("{pref}: {lbl}")),
                                "menyesatkan" => (p.warn, p.warn_soft, format!("{pref}: {lbl}")),
                                "hoaks" => (p.err, p.err_soft, format!("{pref}: {lbl}")),
                                _ => (p.info, p.info_soft, format!("{pref}: {lbl}")),
                            }
                        } else if it.quarantined {
                            (p.err, p.err_soft, lang.t("Dikarantina sebagai hoaks (dikecualikan dari MCP & Obsidian)", "Quarantined as hoax (excluded from MCP & Obsidian)").into())
                        } else if it.credibility.as_deref() == Some("curiga_hoaks") {
                            (p.err, p.err_soft, lang.t("Red-flag hoaks terdeteksi (belum dicek web)", "Hoax red-flag detected (not web-checked yet)").into())
                        } else {
                            (p.warn, p.warn_soft, lang.t("Klaim media sosial — belum terverifikasi", "Social media claim — unverified").into())
                        };
                        egui::Frame::new()
                            .fill(bg)
                            .stroke(Stroke::new(1.0, theme::with_alpha(fg, 80)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_min_width(box_w);
                                ui.set_max_width(box_w);
                                ui.add(egui::Label::new(RichText::new(title_txt).font(theme::font_semibold(12.5)).color(fg)).wrap());
                                if let Some(fs) = it.fact_summary.as_deref().filter(|s| !s.is_empty()) {
                                    ui.add_space(4.0);
                                    ui.add(egui::Label::new(RichText::new(fs).font(theme::font_regular(12.0)).color(p.text)).wrap());
                                } else if let Some(r) = it.credibility_reason.as_deref().filter(|s| !s.is_empty()) {
                                    ui.add_space(4.0);
                                    ui.add(egui::Label::new(RichText::new(r).font(theme::font_regular(12.0)).color(p.text)).wrap());
                                }
                                if let Some(m) = it.fact_model.as_deref().filter(|s| !s.is_empty()) {
                                    ui.add_space(4.0);
                                    ui.add(egui::Label::new(RichText::new(format!("{}: {m}", lang.t("Model cek fakta", "Fact-check model"))).font(theme::font_mono(11.0)).color(p.muted)).wrap());
                                }
                                if !it.fact_sources.is_empty() {
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(lang.t("Sumber:", "Sources:")).font(theme::font_semibold(11.5)).color(p.muted));
                                        for (idx, src) in it.fact_sources.iter().enumerate() {
                                            if theme::anim_button(
                                                ui,
                                                ("fc_src", it.id, idx),
                                                &format!("{} {}", lang.t("Rujukan", "Source"), idx + 1),
                                                Some(Icon::ExternalLink),
                                                BtnVariant::Ghost,
                                                22.0,
                                                true,
                                                false,
                                                p,
                                            )
                                            .on_hover_text(src)
                                            .clicked()
                                            {
                                                let _ = x_api::open_in_browser(src);
                                            }
                                        }
                                    });
                                }
                                if it.quarantined {
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(lang.t(
                                                "Status karantina aktif: AI Agent (MCP) & Obsidian Vault mengecualikan klaim bookmark ini.",
                                                "Quarantine active: AI Agents (MCP) and Obsidian Vault exclude this bookmark.",
                                            ))
                                            .font(theme::font_regular(11.5))
                                            .color(p.err),
                                        )
                                        .wrap(),
                                    );
                                }
                            });
                        ui.add_space(8.0);
                    }

                    if let Some(cat) = it.category.as_deref() {
                        ui.label(RichText::new(lang.t("Analisis AI", "AI analysis")).font(theme::font_semibold(13.5)).color(p.text));
                        ui.add_space(4.0);
                        detail_row(ui, p, lang.t("Kategori", "Category"), cat);
                        if let Some(sub) = it.subcategory.as_deref().filter(|s| !s.is_empty()) {
                            detail_row(ui, p, lang.t("Subkategori", "Subcategory"), sub);
                        }
                        if let Some(ct) = it.content_type.as_deref().filter(|s| !s.is_empty()) {
                            detail_row(ui, p, lang.t("Jenis konten", "Content type"), ct);
                        }
                        if let Some(l) = it.language.as_deref().filter(|s| !s.is_empty()) {
                            detail_row(ui, p, lang.t("Bahasa", "Language"), l);
                        }
                        if let Some(conf) = it.confidence {
                            detail_row(ui, p, lang.t("Keyakinan", "Confidence"), &format!("{:.0}%", conf * 100.0));
                        }
                        if let Some(model) = it.classified_model.as_deref().filter(|s| !s.is_empty()) {
                            detail_row(ui, p, lang.t("Model AI", "AI model"), model);
                        }
                        if let Some(cat_ts) = it.classified_at {
                            detail_row(ui, p, lang.t("Diklasifikasi", "Classified"), &fmt_datetime(cat_ts));
                        }
                        if !it.tags.is_empty() {
                            detail_row(ui, p, lang.t("Tag", "Tags"), &it.tags.join(", "));
                        }
                        if let Some(sum) = it.summary.as_deref().filter(|s| !s.is_empty()) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Ringkasan", "Summary")).font(theme::font_semibold(12.0)).color(p.muted));
                            ui.add(egui::Label::new(RichText::new(sum).font(theme::font_regular(12.5)).color(p.text)).wrap());
                        }
                        if let Some(vis) = it.visual_description.as_deref().filter(|s| !s.is_empty()) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Visual (video / gambar)", "Visual (video / image)")).font(theme::font_semibold(12.0)).color(p.muted));
                            ui.add(egui::Label::new(RichText::new(vis).font(theme::font_regular(12.5)).color(p.text_secondary)).wrap());
                        }
                        if let Some(aud) = it.audio_description.as_deref().filter(|s| !s.is_empty()) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Suara / audio", "Audio / speech")).font(theme::font_semibold(12.0)).color(p.muted));
                            ui.add(egui::Label::new(RichText::new(aud).font(theme::font_regular(12.5)).color(p.text_secondary)).wrap());
                        }
                        if let Some(tr) = it.transcript_excerpt.as_deref().filter(|s| !s.is_empty()) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Transkrip inti", "Transcript excerpt")).font(theme::font_semibold(12.0)).color(p.muted));
                            egui::Frame::new()
                                .fill(p.input_bg)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(box_w);
                                    ui.set_max_width(box_w);
                                    ui.add(egui::Label::new(RichText::new(format!("“{tr}”")).font(theme::font_regular(12.0)).color(p.text_secondary)).wrap());
                                });
                        }
                        if !it.key_points.is_empty() {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Poin pengetahuan inti", "Key takeaways")).font(theme::font_semibold(12.0)).color(p.ok));
                            for kp in &it.key_points {
                                ui.add(egui::Label::new(RichText::new(format!("•  {kp}")).font(theme::font_regular(12.2)).color(p.text)).wrap());
                            }
                        }
                        if !it.actionable_steps.is_empty() {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Langkah praktis / perintah", "Actionable steps / commands")).font(theme::font_semibold(12.0)).color(p.info));
                            for (idx, step) in it.actionable_steps.iter().enumerate() {
                                ui.add(egui::Label::new(RichText::new(format!("{}.  {step}", idx + 1)).font(theme::font_regular(12.2)).color(p.text)).wrap());
                            }
                        }
                        if !it.entities.is_empty() {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Entitas / tools / repo", "Entities / tools / repos")).font(theme::font_semibold(12.0)).color(p.muted));
                            ui.horizontal_wrapped(|ui| {
                                for ent in &it.entities {
                                    if theme::anim_button(ui, ("ent", it.id, ent), ent, None, BtnVariant::AccentGhost, 24.0, true, false, p).clicked() {
                                        self.filter.search = Some(ent.clone());
                                        self.filter.offset = 0;
                                        self.filter.limit = 100;
                                        self.dirty = true;
                                    }
                                }
                            });
                        }
                        if let Some(wu) = it.when_useful.as_deref().filter(|s| !s.is_empty()) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Kapan berguna", "When useful")).font(theme::font_semibold(12.0)).color(p.muted));
                            ui.add(egui::Label::new(RichText::new(wu).font(theme::font_regular(12.2)).color(p.text_secondary)).wrap());
                        }
                        if let Some(ocr) = it.ocr_text.as_deref().filter(|s| !s.is_empty()) {
                            ui.add_space(8.0);
                            ui.label(RichText::new(lang.t("Teks layar / OCR", "On-screen text / OCR")).font(theme::font_semibold(12.0)).color(p.muted));
                            egui::Frame::new()
                                .fill(p.input_bg)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(box_w);
                                    ui.set_max_width(box_w);
                                    ui.add(egui::Label::new(RichText::new(ocr).font(theme::font_mono(11.5)).color(p.text_secondary)).wrap());
                                });
                        }

                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(lang.t("Pindah kategori:", "Move category:")).font(theme::font_regular(12.0)).color(p.muted));
                            let cat_w = (content_w - 160.0).clamp(110.0, 200.0);
                            ui.add(TextEdit::singleline(&mut self.reassign_category).desired_width(cat_w));
                            if theme::anim_button(ui, ("mv_cat", it.id), lang.t("Simpan", "Save"), Some(Icon::Check), BtnVariant::AccentGhost, 28.0, true, false, p).clicked()
                                && !self.reassign_category.trim().is_empty()
                            {
                                let _ = self.core.db.set_item_category(it.id, &self.reassign_category);
                                self.core.sync_item_to_obsidian_async(it.id);
                                self.push_toast(false, lang.t("Kategori bookmark diperbarui", "Bookmark category updated"));
                                self.dirty = true;
                            }
                        });
                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(8.0);
                    }

                    ui.label(RichText::new(lang.t("Metadata sumber", "Source metadata")).font(theme::font_semibold(13.0)).color(p.text_secondary));
                    if let Some(a) = it.uploader.as_deref().or(it.author.as_deref()) {
                        detail_row(ui, p, lang.t("Pembuat", "Author"), a);
                    }
                    if let Some(c) = it.collection.as_deref() {
                        detail_row(ui, p, lang.t("Koleksi / chat", "Collection / chat"), c);
                    }
                    if let Some(saved) = it.saved_at {
                        detail_row(ui, p, lang.t("Disimpan pada", "Saved at"), &fmt_datetime(saved));
                    }
                    detail_row(ui, p, lang.t("Diimpor pada", "Imported at"), &fmt_datetime(it.imported_at));
                    if let Some(d) = it.duration_secs {
                        detail_row(ui, p, lang.t("Durasi", "Duration"), &format!("{:.0}s", d));
                    }
                    if let Some(u) = it.url.as_deref() {
                        detail_row(ui, p, "URL", u);
                    }
                    if let Some(t) = it.title.as_deref() {
                        detail_row(ui, p, lang.t("Judul", "Title"), t);
                    }
                    if let Some(txt) = it.text.as_deref() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(lang.t("Teks asli", "Original text")).font(theme::font_semibold(12.0)).color(p.muted));
                        ui.add(egui::Label::new(RichText::new(txt).font(theme::font_regular(12.0)).color(p.text_secondary)).wrap());
                    }
                    if !it.local_media.is_empty() {
                        ui.add_space(8.0);
                        ui.label(RichText::new(format!("{} ({})", lang.t("File media lokal", "Local media files"), it.local_media.len())).font(theme::font_semibold(12.0)).color(p.muted));
                        ui.horizontal_wrapped(|ui| {
                            for (idx, m) in it.local_media.iter().enumerate() {
                                let fname = std::path::Path::new(m)
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(m);
                                let short_name = truncate_words(fname, 36);
                                if theme::anim_button(ui, ("med_f", it.id, idx), &short_name, Some(Icon::Folder), BtnVariant::Ghost, 24.0, true, false, p)
                                    .on_hover_text(m)
                                    .clicked()
                                {
                                    open_path_in_explorer(m);
                                }
                            }
                        });
                    }
                });
        });
    }

    // =========================================================================
    // 2B. SECOND BRAIN, DEEP RE-CLASSIFY & MCP SERVER FOR AI AGENTS
    // =========================================================================

    fn render_brain(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;
        let snap = Arc::clone(&self.snapshot);
        let st = &snap.stats;
        let done = st.count(Status::Done);
        let pending_deep = (done - st.deep_count).max(0);
        let searching = self.brain_searching.load(std::sync::atomic::Ordering::Relaxed);

        ui.label(RichText::new("Second Brain & MCP").font(theme::font_semibold(24.0)).color(p.text));
        ui.label(
            RichText::new(lang.t(
                "Ekstrak pengetahuan mendalam tanpa unduh ulang media, cari secara semantik, sinkronkan ke Obsidian, dan hubungkan ke AI Agent via MCP.",
                "Extract deep knowledge without re-downloading media, run hybrid semantic search, sync to Obsidian, and connect AI agents via MCP.",
            ))
            .font(theme::font_regular(12.5))
            .color(p.muted),
        );
        ui.add_space(16.0);

        ScrollArea::vertical().id_salt("brain_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let cols = if ui.available_width() >= 760.0 { 4 } else { 2 };
            let kpis = [
                (Icon::Check, lang.t("Terklasifikasi", "Indexed"), done.to_string(), lang.t("siap dicari", "searchable"), p.accent),
                (Icon::Bookmark, "Deep Brain", st.deep_count.to_string(), lang.t("poin kunci + entitas + OCR", "takeaways + entities + OCR"), p.ok),
                (Icon::Refresh, lang.t("Belum Deep Brain", "Pending Deep Brain"), pending_deep.to_string(), lang.t("upgrade tanpa unduh ulang", "upgrade without re-fetch"), if pending_deep > 0 { p.warn } else { p.muted }),
                (Icon::Search, lang.t("Vektor embedding", "Embedding vectors"), st.embedded_count.to_string(), lang.t("siap semantic search", "ready for semantic search"), p.info),
            ];
            for row in kpis.chunks(cols) {
                ui.columns(row.len(), |c| {
                    for (ci, (ic, l, v, s, col)) in row.iter().enumerate() {
                        theme::kpi_tile(&mut c[ci], p, *ic, l, v, s, *col);
                    }
                });
                ui.add_space(12.0);
            }

            // Card 1: Deep Knowledge Re-classification
            theme::full_width_card(ui, p, |ui| {
                ui.label(RichText::new(lang.t("Klasifikasi ulang ke Deep Second Brain", "Re-classify into Deep Second Brain")).font(theme::font_semibold(15.0)).color(p.text));
                ui.label(
                    RichText::new(lang.t(
                        "Media yang sudah tersimpan lokal tidak diunduh ulang. Upgrade hanya item yang belum Deep Brain, pilih satu kategori, atau paksa ulang semua.",
                        "Local media is never re-downloaded. Upgrade only items missing Deep Brain fields, target one category, or force re-classification.",
                    ))
                    .font(theme::font_regular(12.0))
                    .color(p.muted),
                );
                ui.add_space(12.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(lang.t("Cakupan kategori:", "Category scope:")).font(theme::font_semibold(12.5)).color(p.text_secondary));
                    let cur = self.brain_category_scope.clone().unwrap_or_default();
                    egui::ComboBox::from_id_salt("brain_cat_scope")
                        .selected_text(if cur.is_empty() { lang.t("Semua kategori", "All categories") } else { &cur })
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(cur.is_empty(), lang.t("Semua kategori", "All categories")).clicked() {
                                self.brain_category_scope = None;
                            }
                            for c in &snap.categories {
                                if ui.selectable_label(cur == c.name, format!("{} ({})", c.name, c.count)).clicked() {
                                    self.brain_category_scope = Some(c.name.clone());
                                }
                            }
                        });

                    if theme::anim_button(
                        ui,
                        "upgrade_non_deep",
                        lang.t("Upgrade belum Deep Brain", "Upgrade pending Deep Brain"),
                        Some(Icon::Refresh),
                        BtnVariant::Primary,
                        32.0,
                        done > 0,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        let mut s = self.core.settings();
                        if !s.deep_brain_mode {
                            s.deep_brain_mode = true;
                            let _ = self.core.update_settings(s.clone());
                            self.active_settings = s;
                            self.draft_settings.deep_brain_mode = true;
                        }
                        let n = self.core.queue_deep_reclassify(true, self.brain_category_scope.as_deref());
                        if n > 0 {
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("{n} bookmark dijadwalkan untuk Deep Brain"),
                                    Lang::En => format!("{n} bookmarks queued for Deep Brain"),
                                },
                            );
                        } else {
                            self.push_toast(false, lang.t("Semua bookmark pada cakupan ini sudah Deep Brain", "All bookmarks in this scope already have Deep Brain"));
                        }
                        self.dirty = true;
                    }

                    if theme::anim_button(
                        ui,
                        "reclassify_all_force",
                        lang.t("Ulang semua (paksa)", "Force re-classify all"),
                        Some(Icon::Refresh),
                        BtnVariant::Secondary,
                        32.0,
                        done > 0,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        let n = self.core.queue_deep_reclassify(false, self.brain_category_scope.as_deref());
                        self.push_toast(
                            false,
                            match lang {
                                Lang::Id => format!("{n} bookmark dijadwalkan untuk diklasifikasi ulang"),
                                Lang::En => format!("{n} bookmarks queued for re-classification"),
                            },
                        );
                        self.dirty = true;
                    }
                });
            });

            ui.add_space(12.0);

            // Card 1B: Batch Hoax Screening for Legacy Bookmarks
            theme::full_width_card(ui, p, |ui| {
                let hs = &snap.monitor.hoax_scan;
                let unsc_all = snap.unscreened_hoax_count;
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(lang.t("Pindai hoaks data lama (teks saja)", "Legacy hoax screening (text only)"))
                            .font(theme::font_semibold(15.0))
                            .color(p.text),
                    );
                    if unsc_all > 0 {
                        theme::status_pill(
                            ui,
                            &format!("{unsc_all} {}", lang.t("belum dipindai", "unscreened")),
                            p.warn,
                            p.warn_soft,
                            hs.running,
                        );
                    } else {
                        theme::status_pill(ui, lang.t("Semua sudah dipindai", "All screened"), p.ok, p.ok_soft, false);
                    }
                });
                ui.label(
                    RichText::new(lang.t(
                        "Memeriksa bookmark lama dari ringkasan, poin kunci, OCR, dan teks SQLite (batch 15 item/request tanpa kirim ulang media dan tanpa menimpa ringkasan lama).",
                        "Screens older bookmarks using stored SQLite summaries, takeaways, and OCR (15 items/request, zero media re-upload, preserves existing summaries).",
                    ))
                    .font(theme::font_regular(12.0))
                    .color(p.muted),
                );
                ui.add_space(12.0);

                ui.horizontal_wrapped(|ui| {
                    let scope_lbl = self
                        .brain_category_scope
                        .as_deref()
                        .unwrap_or(lang.t("Semua kategori", "All categories"));
                    let btn_txt = if hs.running {
                        format!("{} ({}/{})...", lang.t("Memindai", "Scanning"), hs.done, hs.total)
                    } else if self.brain_category_scope.is_some() {
                        format!("{} '{scope_lbl}'", lang.t("Pindai kategori", "Scan category"))
                    } else {
                        format!("{} ({unsc_all})", lang.t("Pindai semua data lama", "Scan all legacy items"))
                    };
                    if theme::anim_button(
                        ui,
                        "run_legacy_hoax_scan",
                        &btn_txt,
                        Some(Icon::Alert),
                        BtnVariant::Primary,
                        32.0,
                        !hs.running && (unsc_all > 0 || self.brain_category_scope.is_some()),
                        hs.running,
                        p,
                    )
                    .clicked()
                    {
                        let n = self
                            .core
                            .trigger_hoax_scan_legacy(self.brain_category_scope.clone());
                        if n > 0 {
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("Memulai pemindaian hoaks untuk {n} bookmark lama ({scope_lbl})"),
                                    Lang::En => format!("Started hoax screening for {n} legacy bookmarks ({scope_lbl})"),
                                },
                            );
                        } else {
                            self.push_toast(false, lang.t("Semua bookmark pada cakupan ini sudah dipindai", "All bookmarks in this scope are already screened"));
                        }
                        self.dirty = true;
                    }

                    if snap.suspicious_count > 0
                        && theme::anim_button(
                            ui,
                            "goto_suspicious_from_brain",
                            &format!("{} ({})", lang.t("Lihat curiga hoaks", "View suspected hoaxes"), snap.suspicious_count),
                            Some(Icon::Search),
                            BtnVariant::DangerGhost,
                            32.0,
                            true,
                            false,
                            p,
                        )
                        .clicked()
                    {
                        self.filter = ItemFilter {
                            suspicious_only: true,
                            limit: 100,
                            ..Default::default()
                        };
                        self.tab = Tab::Bookmarks;
                        self.dirty = true;
                    }
                });

                if hs.running && hs.total > 0 {
                    ui.add_space(8.0);
                    let frac = (hs.done as f32 / hs.total as f32).clamp(0.0, 1.0);
                    theme::animated_progress_bar(ui, "hoax_scan_bar", frac, false, p);
                }
                if !hs.status.is_empty() {
                    ui.add_space(8.0);
                    let col = if hs.status.contains("gagal") || hs.status.contains("Dihentikan") {
                        p.err
                    } else if hs.running {
                        p.info
                    } else {
                        p.ok
                    };
                    ui.label(RichText::new(&hs.status).font(theme::font_regular(12.0)).color(col));
                }
            });

            ui.add_space(12.0);

            // Card 2: Interactive Semantic Brain Query
            theme::full_width_card(ui, p, |ui| {
                ui.label(RichText::new(lang.t("Pencarian semantik (Hybrid Search)", "Semantic search (Hybrid Search)")).font(theme::font_semibold(15.0)).color(p.text));
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let w = (ui.available_width() - 104.0).clamp(150.0, 640.0);
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.brain_query)
                            .hint_text(lang.t("Cari topik, perintah, atau konsep", "Search topics, commands, or concepts"))
                            .desired_width(w),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let clicked = theme::anim_button(
                        ui,
                        "run_brain_q",
                        lang.t("Cari", "Search"),
                        Some(Icon::Search),
                        BtnVariant::Primary,
                        32.0,
                        !searching && !self.brain_query.trim().is_empty(),
                        searching,
                        p,
                    )
                    .clicked();
                    if (clicked || enter) && !self.brain_query.trim().is_empty() && !searching {
                        self.brain_searching.store(true, std::sync::atomic::Ordering::SeqCst);
                        let flag = Arc::clone(&self.brain_searching);
                        let slot = Arc::clone(&self.brain_results);
                        let egui_ctx = ctx.clone();
                        self.core.search_brain_async(
                            self.brain_query.clone(),
                            self.brain_category_scope.clone(),
                            12,
                            move |rows, sem| {
                                *slot.lock().unwrap() = Some((rows, sem));
                                flag.store(false, std::sync::atomic::Ordering::SeqCst);
                                egui_ctx.request_repaint();
                            },
                        );
                    }
                });

                if !self.last_brain_results.is_empty() {
                    ui.add_space(8.0);
                    let mode_lbl = if self.last_brain_semantic {
                        lang.t("Mode: Hybrid semantic embedding + kata kunci", "Mode: Hybrid semantic embeddings + keywords")
                    } else {
                        lang.t("Mode: Kata kunci (jalankan Auto-Clustering untuk embedding semantik)", "Mode: Keyword search (run Auto-Clustering for semantic embeddings)")
                    };
                    ui.label(RichText::new(mode_lbl).font(theme::font_mono(11.0)).color(p.muted));
                    ui.add_space(8.0);
                    let results = self.last_brain_results.clone();
                    for (it, score) in results {
                        let resp = egui::Frame::new()
                            .fill(p.input_bg)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    theme::status_pill(ui, &format!("{:.0}%", (score * 100.0).clamp(1.0, 100.0)), p.ok, p.ok_soft, false);
                                    if let Some(cat) = it.category.as_deref() {
                                        theme::status_pill(ui, cat, p.accent, p.accent_soft, false);
                                    }
                                    theme::source_chip(ui, lang.source_label(&it.source), &it.source, p);
                                    ui.label(RichText::new(format!("#{}", it.id)).font(theme::font_mono(11.5)).color(p.muted));
                                });
                                ui.add_space(4.0);
                                let sum = it.summary.as_deref().or(it.title.as_deref()).unwrap_or(lang.t("(tanpa ringkasan)", "(no summary)"));
                                ui.label(RichText::new(sum).font(theme::font_semibold(12.5)).color(p.text));
                                if !it.key_points.is_empty() {
                                    ui.label(
                                        RichText::new(format!("• {}", it.key_points.iter().take(2).cloned().collect::<Vec<_>>().join("  •  ")))
                                            .font(theme::font_regular(11.5))
                                            .color(p.muted),
                                    );
                                }
                            })
                            .response
                            .interact(egui::Sense::click());
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            self.selected_item_id = Some(it.id);
                            self.reassign_category = it.category.clone().unwrap_or_default();
                            self.tab = Tab::Bookmarks;
                            self.dirty = true;
                        }
                        ui.add_space(4.0);
                    }
                }
            });

            ui.add_space(12.0);

            // Card 3: Obsidian Vault Second Brain Integration
            theme::full_width_card(ui, p, |ui| {
                let obs = &snap.monitor.obsidian_sync;
                let vault_configured = !self.draft_settings.obsidian_vault_dir.trim().is_empty();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(lang.t("Integrasi Obsidian Vault", "Obsidian Vault sync")).font(theme::font_semibold(15.0)).color(p.text));
                    if vault_configured {
                        theme::status_pill(
                            ui,
                            if self.draft_settings.obsidian_auto_sync {
                                lang.t("Auto-sync aktif", "Auto-sync on")
                            } else {
                                lang.t("Terhubung", "Connected")
                            },
                            p.ok,
                            p.ok_soft,
                            obs.running,
                        );
                    } else {
                        theme::status_pill(ui, lang.t("Belum diatur", "Not configured"), p.muted, p.input_bg, false);
                    }
                });
                ui.label(
                    RichText::new(lang.t(
                        "Sinkronkan ke Obsidian Vault dengan YAML Properties, MOC per kategori, [[Wikilink]] entitas, dan blok Catatan Pribadi yang tidak tertimpa.",
                        "Sync to an Obsidian Vault with YAML properties, category MOCs, entity [[Wikilinks]], and preserved personal notes blocks.",
                    ))
                    .font(theme::font_regular(12.0))
                    .color(p.muted),
                );
                ui.add_space(12.0);

                egui::Grid::new("obs_brain_grid").num_columns(2).min_col_width(185.0).spacing([16.0, 8.0]).show(ui, |ui| {
                    ui.label(RichText::new(lang.t("Folder Obsidian Vault:", "Obsidian Vault folder:")).font(theme::font_semibold(12.0)).color(p.text_secondary));
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 104.0).clamp(140.0, 420.0);
                        ui.add(
                            TextEdit::singleline(&mut self.draft_settings.obsidian_vault_dir)
                                .hint_text(r"D:\Obsidian\SecondBrain")
                                .desired_width(w),
                        );
                        if theme::anim_button(ui, "pick_obs_brain", lang.t("Pilih", "Browse"), Some(Icon::Folder), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                self.draft_settings.obsidian_vault_dir = d.display().to_string();
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(RichText::new(lang.t("Subfolder di Vault:", "Vault subfolder:")).font(theme::font_semibold(12.0)).color(p.text_secondary));
                    ui.horizontal_wrapped(|ui| {
                        let sub_w = ui.available_width().clamp(140.0, 200.0);
                        ui.add(
                            TextEdit::singleline(&mut self.draft_settings.obsidian_subfolder)
                                .hint_text("BookmarkMaster")
                                .desired_width(sub_w),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new("(_Dashboard.md, Categories/, Entities/, Items/)")
                                    .font(theme::font_mono(11.0))
                                    .color(p.muted),
                            )
                            .wrap(),
                        );
                    });
                    ui.end_row();

                    ui.label(RichText::new(lang.t("Opsi sinkronisasi:", "Sync options:")).font(theme::font_semibold(12.0)).color(p.text_secondary));
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut self.draft_settings.obsidian_auto_sync, lang.t("Auto-sync setelah klasifikasi AI", "Auto-sync after AI classification"));
                        ui.checkbox(&mut self.draft_settings.obsidian_create_entity_notes, lang.t("Buat halaman Entitas", "Create Entity pages"));
                        ui.checkbox(&mut self.draft_settings.obsidian_copy_media, lang.t("Salin media (_Media/)", "Copy media (_Media/)"));
                    });
                    ui.end_row();
                });

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::anim_button(
                        ui,
                        "sync_obsidian_now",
                        if obs.running { lang.t("Menyinkronkan...", "Syncing...") } else { lang.t("Simpan & Sync Obsidian", "Save & Sync Obsidian") },
                        Some(Icon::Refresh),
                        BtnVariant::Primary,
                        32.0,
                        vault_configured && !obs.running,
                        obs.running,
                        p,
                    )
                    .clicked()
                    {
                        match self.core.update_settings(self.draft_settings.clone()) {
                            Ok(()) => {
                                let saved = self.core.settings();
                                self.active_settings = saved.clone();
                                self.draft_settings = saved;
                                self.core.trigger_obsidian_sync();
                                self.dirty = true;
                            }
                            Err(e) => self.push_toast(true, format!("{}: {e}", lang.t("Gagal simpan pengaturan Obsidian", "Failed to save Obsidian settings"))),
                        }
                    }

                    if theme::anim_button(
                        ui,
                        "open_in_obsidian",
                        lang.t("Buka di Obsidian", "Open in Obsidian"),
                        Some(Icon::Link),
                        BtnVariant::Secondary,
                        32.0,
                        vault_configured,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        if let Some(uri) = obsidian::obsidian_open_uri(&self.draft_settings) {
                            let _ = x_api::open_obsidian_uri(&uri);
                        }
                    }

                    if theme::anim_button(
                        ui,
                        "open_obsidian_folder",
                        lang.t("Buka folder", "Open folder"),
                        Some(Icon::Folder),
                        BtnVariant::Ghost,
                        32.0,
                        vault_configured,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        if let Ok(dir) = obsidian::resolve_target_dir(&self.draft_settings) {
                            let target = if dir.exists() {
                                dir
                            } else {
                                PathBuf::from(&self.draft_settings.obsidian_vault_dir)
                            };
                            open_path_in_explorer(&target.display().to_string());
                        }
                    }
                });

                if !obs.status.is_empty() {
                    ui.add_space(8.0);
                    let col = if obs.status.to_lowercase().contains("gagal") {
                        p.err
                    } else if obs.running {
                        p.info
                    } else {
                        p.ok
                    };
                    ui.label(RichText::new(&obs.status).font(theme::font_regular(12.0)).color(col));
                }
            });

            ui.add_space(12.0);

            // Card 4: AI Agent & MCP Server 1-Click Integration
            theme::full_width_card(ui, p, |ui| {
                let exe_dir = std::env::current_exe()
                    .ok()
                    .and_then(|d| d.parent().map(|x| x.to_path_buf()))
                    .unwrap_or_else(|| PathBuf::from(r"A:\BookMark Master"));
                let mcp_exe = exe_dir.join("bookmark-master-mcp.exe");
                let vault_opt = {
                    let v = self.draft_settings.obsidian_vault_dir.trim();
                    if v.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(v))
                    }
                };

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(lang.t("Integrasi AI Agent & MCP Server", "AI agent & MCP server integration"))
                            .font(theme::font_semibold(15.0))
                            .color(p.text),
                    );
                    let pill = |ui: &mut Ui, label: &str, ok: bool| {
                        theme::status_pill(
                            ui,
                            label,
                            if ok { p.ok } else { p.muted },
                            if ok { p.ok_soft } else { p.input_bg },
                            false,
                        );
                    };
                    pill(ui, if self.agent_status.antigravity_mcp_installed { "Antigravity MCP ✓" } else { "Antigravity MCP" }, self.agent_status.antigravity_mcp_installed);
                    pill(ui, if self.agent_status.antigravity_plugin_installed { "Plugin Second Brain ✓" } else { "Plugin Second Brain" }, self.agent_status.antigravity_plugin_installed);
                    pill(ui, if self.agent_status.claude_code_mcp_installed { "Claude Code ✓" } else { "Claude Code" }, self.agent_status.claude_code_mcp_installed);
                    pill(ui, if self.agent_status.claude_desktop_mcp_installed { "Claude Desktop ✓" } else { "Claude Desktop" }, self.agent_status.claude_desktop_mcp_installed);
                });
                ui.label(
                    RichText::new(lang.t(
                        "Pasang MCP bookmark-master (+ plugin otomatis Antigravity agar asisten mengecek bookmark Anda pada prompt biasa tanpa perlu menyebut BookmarkMaster) dalam 1 klik.",
                        "Install the bookmark-master MCP (+ Antigravity auto-consultation plugin so assistants check your bookmarks automatically on everyday prompts) in 1 click.",
                    ))
                    .font(theme::font_regular(12.0))
                    .color(p.muted),
                );
                ui.add_space(8.0);

                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(
                        &mut self.include_obsidian_mcp,
                        lang.t(
                            "Sertakan MCP Obsidian (@bitbonsai/mcpvault@0.15.0)",
                            "Include Obsidian MCP (@bitbonsai/mcpvault@0.15.0)",
                        ),
                    );
                    ui.label(
                        RichText::new(lang.t(
                            "· bookmark-master-mcp.exe sudah punya 3 tool Obsidian Pure-Rust (tanpa Node.js)",
                            "· bookmark-master-mcp.exe already includes 3 pure-Rust Obsidian tools (no Node.js required)",
                        ))
                        .font(theme::font_regular(11.0))
                        .color(p.muted),
                    );
                });
                ui.add_space(8.0);

                ui.horizontal_wrapped(|ui| {
                    if theme::anim_button(
                        ui,
                        "install_agy_all",
                        lang.t("Pasang ke Antigravity (MCP + Plugin)", "Install to Antigravity (MCP + Plugin)"),
                        Some(Icon::Sparkles),
                        BtnVariant::Primary,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        match agent_setup::install_mcp_config(
                            AgentTarget::Antigravity,
                            &mcp_exe,
                            vault_opt.as_deref(),
                            self.include_obsidian_mcp,
                        )
                        .and_then(|_| {
                            agent_setup::install_antigravity_plugin(
                                &self.core.db,
                                &self.draft_settings,
                                Some(APP_ICON_PNG),
                            )
                        }) {
                            Ok(sum) => {
                                self.agent_status = agent_setup::detect_agent_status();
                                self.push_toast(
                                    false,
                                    match lang {
                                        Lang::Id => format!(
                                            "Antigravity MCP & Plugin Second Brain terpasang ({} kategori) — refresh MCP di Antigravity",
                                            sum.categories_indexed
                                        ),
                                        Lang::En => format!(
                                            "Antigravity MCP & Second Brain plugin installed ({} categories) — refresh MCP in Antigravity",
                                            sum.categories_indexed
                                        ),
                                    },
                                );
                            }
                            Err(e) => self.push_toast(true, format!("{}: {e:#}", lang.t("Gagal pasang ke Antigravity", "Failed to install to Antigravity"))),
                        }
                    }

                    if theme::anim_button(
                        ui,
                        "refresh_agy_plugin",
                        lang.t("Refresh Plugin Second Brain", "Refresh Second Brain Plugin"),
                        Some(Icon::Refresh),
                        BtnVariant::Secondary,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        match agent_setup::install_antigravity_plugin(
                            &self.core.db,
                            &self.draft_settings,
                            Some(APP_ICON_PNG),
                        ) {
                            Ok(sum) => {
                                self.agent_status = agent_setup::detect_agent_status();
                                self.push_toast(
                                    false,
                                    match lang {
                                        Lang::Id => format!("Plugin Second Brain diperbarui ({} kategori aktif)", sum.categories_indexed),
                                        Lang::En => format!("Second Brain plugin refreshed ({} active categories)", sum.categories_indexed),
                                    },
                                );
                            }
                            Err(e) => self.push_toast(true, format!("{}: {e:#}", lang.t("Gagal refresh plugin", "Failed to refresh plugin"))),
                        }
                    }

                    for (btn_id, target, label_id, label_en) in [
                        ("install_claude_code", AgentTarget::ClaudeCode, "Pasang ke Claude Code", "Install to Claude Code"),
                        ("install_claude_desktop", AgentTarget::ClaudeDesktop, "Pasang ke Claude Desktop", "Install to Claude Desktop"),
                    ] {
                        if theme::anim_button(
                            ui,
                            btn_id,
                            lang.t(label_id, label_en),
                            Some(Icon::Link),
                            BtnVariant::Secondary,
                            32.0,
                            true,
                            false,
                            p,
                        )
                        .clicked()
                        {
                            match agent_setup::install_mcp_config(
                                target,
                                &mcp_exe,
                                vault_opt.as_deref(),
                                self.include_obsidian_mcp,
                            ) {
                                Ok(cfg_p) => {
                                    self.agent_status = agent_setup::detect_agent_status();
                                    self.push_toast(
                                        false,
                                        format!("{}: {}", lang.t("MCP terpasang di", "MCP installed to"), cfg_p.display()),
                                    );
                                }
                                Err(e) => self.push_toast(true, format!("{}: {e:#}", lang.t("Gagal pasang MCP", "Failed to install MCP"))),
                            }
                        }
                    }

                    if theme::anim_button(
                        ui,
                        "copy_agents_rule",
                        lang.t("Salin Rule AGENTS.md", "Copy AGENTS.md Rule"),
                        Some(Icon::Check),
                        BtnVariant::Ghost,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .clicked()
                    {
                        let rule = agent_setup::render_agent_rules_markdown(&self.core.db, &self.draft_settings);
                        ctx.copy_text(rule);
                        self.push_toast(false, lang.t("Rule AGENTS.md dinamis disalin ke clipboard", "Dynamic AGENTS.md rule copied to clipboard"));
                    }
                });

                ui.add_space(10.0);
                let escaped = mcp_exe.display().to_string().replace('\\', "\\\\");
                let cfg_json = format!(
                    "{{\n  \"mcpServers\": {{\n    \"bookmark-master\": {{\n      \"command\": \"{escaped}\"\n    }}\n  }}\n}}"
                );
                let code_w = (ui.available_width() - 24.0).max(160.0);
                egui::Frame::new()
                    .fill(p.input_bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_width(code_w);
                        ui.set_max_width(code_w);
                        ui.add(egui::Label::new(RichText::new(&cfg_json).font(theme::font_mono(11.5)).color(p.text)).wrap());
                    });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::anim_button(ui, "copy_mcp_cfg", lang.t("Salin JSON MCP", "Copy MCP JSON"), Some(Icon::Check), BtnVariant::Secondary, 30.0, true, false, p).clicked() {
                        ctx.copy_text(cfg_json);
                        self.push_toast(false, lang.t("Konfigurasi MCP disalin ke clipboard", "MCP configuration copied to clipboard"));
                    }
                    ui.label(
                        RichText::new("Tools (8): search_bookmarks, get_bookmark, list_categories, list_bookmarks_by_category, brain_stats, read_vault_note, append_personal_note, create_vault_note")
                            .font(theme::font_mono(11.0))
                            .color(p.muted),
                    );
                });
            });
        });
    }

    // =========================================================================
    // 3. CATEGORIES & AUTO-CLUSTERING AI
    // =========================================================================

    fn render_categories(&mut self, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;
        let snap = Arc::clone(&self.snapshot);
        ui.label(RichText::new(lang.t("Kategori & Auto-Clustering", "Categories & Auto-Clustering")).font(theme::font_semibold(24.0)).color(p.text));
        ui.label(
            RichText::new(lang.t(
                "Kategori dibentuk otomatis saat klasifikasi, atau dikelompokkan ulang dengan embeddings (OpenRouter atau lokal offline) + Spherical K-Means++.",
                "Categories are created automatically during classification, or re-clustered using embeddings (OpenRouter or offline local) + Spherical K-Means++.",
            ))
            .font(theme::font_regular(12.5))
            .color(p.muted),
        );
        ui.add_space(16.0);

        let cl = &snap.monitor.cluster;
        theme::full_width_card(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.cluster_auto_k, lang.t("Jumlah kategori otomatis (adaptif + mean-centered)", "Auto cluster count (adaptive + mean-centered)"));
                if !self.cluster_auto_k {
                    ui.label(lang.t("Target klaster:", "Target clusters:"));
                    ui.add(egui::DragValue::new(&mut self.cluster_k).range(2..=24));
                }
                let can_run = !cl.running && snap.stats.count(Status::Done) >= 4;
                if theme::anim_button(
                    ui,
                    "run_cluster",
                    lang.t("Jalankan Auto-Clustering", "Run Auto-Clustering"),
                    Some(Icon::Refresh),
                    BtnVariant::Primary,
                    32.0,
                    can_run,
                    cl.running,
                    p,
                )
                .clicked()
                {
                    let fk = if self.cluster_auto_k { None } else { Some(self.cluster_k) };
                    self.core.trigger_clustering(fk);
                    self.dirty = true;
                }
                if theme::anim_button(
                    ui,
                    "restore_ai_cats",
                    lang.t("Pulihkan kategori asli AI", "Restore AI categories"),
                    Some(Icon::Refresh),
                    BtnVariant::Secondary,
                    32.0,
                    !cl.running && snap.stats.count(Status::Done) > 0,
                    false,
                    p,
                )
                .on_hover_text(lang.t(
                    "Kembalikan kategori awal hasil klasifikasi AI sebelum auto-clustering",
                    "Restore original AI-classified categories before auto-clustering",
                ))
                .clicked()
                {
                    match self.core.restore_original_ai_categories() {
                        Ok((items, cats)) => {
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("Kategori asli AI dipulihkan untuk {items} bookmark ({cats} kategori)"),
                                    Lang::En => format!("Restored original AI categories for {items} bookmarks ({cats} categories)"),
                                },
                            );
                            self.dirty = true;
                        }
                        Err(e) => self.push_toast(true, format!("{}: {e}", lang.t("Gagal memulihkan kategori", "Failed to restore categories"))),
                    }
                }
                if theme::anim_button(ui, "prune_cats", lang.t("Bersihkan kosong", "Prune empty"), Some(Icon::Trash), BtnVariant::Secondary, 32.0, true, false, p).clicked() {
                    let n = self.core.db.prune_empty_categories();
                    self.push_toast(
                        false,
                        match lang {
                            Lang::Id => format!("{n} kategori kosong dibersihkan"),
                            Lang::En => format!("{n} empty categories removed"),
                        },
                    );
                    self.dirty = true;
                }
            });
            if cl.running {
                ui.add_space(10.0);
                let frac = if cl.total > 0 { cl.done as f32 / cl.total as f32 } else { 0.3 };
                ui.label(RichText::new(&cl.phase).font(theme::font_semibold(12.0)).color(p.info));
                ui.add_space(4.0);
                theme::animated_progress_bar(ui, "cluster_bar", frac, false, p);
            } else if let Some(err) = cl.last_error.as_deref() {
                ui.add_space(8.0);
                ui.label(RichText::new(err).font(theme::font_regular(12.0)).color(p.err));
            }
        });

        ui.add_space(12.0);

        ScrollArea::vertical().id_salt("cats_scroll").auto_shrink([false, false]).show(ui, |ui| {
            if snap.categories.is_empty() {
                theme::full_width_card(ui, p, |ui| {
                    ui.label(RichText::new(lang.t("Belum ada kategori. Jalankan pipeline klasifikasi terlebih dahulu.", "No categories yet. Run the classification pipeline first.")).font(theme::font_regular(12.5)).color(p.muted));
                });
                return;
            }
            let avail = ui.available_width();
            let cols_n = if avail >= 860.0 { 2 } else { 1 };
            for row in snap.categories.chunks(cols_n) {
                ui.columns(row.len(), |cols| {
                    for (ci, cat) in row.iter().enumerate() {
                        theme::full_width_card(&mut cols[ci], p, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(&cat.name).font(theme::font_semibold(15.0)).color(p.text));
                                theme::status_pill(ui, &format!("{} {}", cat.count, lang.t("item", "items")), p.accent, p.accent_soft, false);
                                theme::status_pill(ui, &cat.created_by, p.muted, p.inset, false);
                            });
                            if !cat.description.is_empty() {
                                ui.add_space(4.0);
                                ui.label(RichText::new(&cat.description).font(theme::font_regular(12.0)).color(p.muted));
                            }
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if theme::anim_button(ui, ("view_c", &cat.name), lang.t("Lihat bookmark", "View bookmarks"), Some(Icon::Bookmark), BtnVariant::AccentGhost, 28.0, true, false, p).clicked() {
                                    self.filter.category = Some(cat.name.clone());
                                    self.filter.offset = 0;
                                    self.tab = Tab::Bookmarks;
                                    self.dirty = true;
                                }
                                if theme::anim_button(ui, ("ren_c", &cat.name), lang.t("Ubah / gabung", "Rename / merge"), None, BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                                    self.rename_from = Some(cat.name.clone());
                                    self.rename_to = cat.name.clone();
                                }
                                if theme::anim_button(ui, ("del_c", &cat.name), lang.t("Hapus", "Delete"), Some(Icon::Trash), BtnVariant::DangerGhost, 28.0, true, false, p).clicked() {
                                    let _ = self.core.db.delete_category(&cat.name);
                                    self.dirty = true;
                                }
                            });
                            if self.rename_from.as_deref() == Some(cat.name.as_str()) {
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.add(TextEdit::singleline(&mut self.rename_to).desired_width(160.0));
                                    if theme::anim_button(ui, ("apply_r", &cat.name), lang.t("Terapkan", "Apply"), Some(Icon::Check), BtnVariant::Primary, 28.0, true, false, p).clicked()
                                        && !self.rename_to.trim().is_empty()
                                    {
                                        let _ = self.core.db.rename_category(&cat.name, &self.rename_to);
                                        self.rename_from = None;
                                        self.dirty = true;
                                    }
                                    if theme::anim_button(ui, ("cancel_r", &cat.name), lang.t("Batal", "Cancel"), None, BtnVariant::Ghost, 28.0, true, false, p).clicked() {
                                        self.rename_from = None;
                                    }
                                });
                            }
                        });
                    }
                });
                ui.add_space(12.0);
            }
        });
    }

    // =========================================================================
    // 4. IMPORT & X API v2 SYNC (Fully Non-Blocking)
    // =========================================================================

    fn render_import(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;
        let snap = Arc::clone(&self.snapshot);
        let importing = self.busy_import.load(std::sync::atomic::Ordering::Relaxed);

        ui.label(RichText::new(lang.t("Impor & Sinkronisasi X", "Import & X Sync")).font(theme::font_semibold(24.0)).color(p.text));
        ui.label(
            RichText::new(lang.t(
                "Impor file/ZIP ekspor TikTok, Instagram, WhatsApp Chat, X, atau seret file langsung ke jendela aplikasi.",
                "Import TikTok, Instagram, WhatsApp Chat, or X export files/ZIPs, or drop files anywhere onto this window.",
            ))
            .font(theme::font_regular(12.5))
            .color(p.muted),
        );
        ui.add_space(16.0);

        ScrollArea::vertical().id_salt("imp_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let wide = ui.available_width() >= 820.0;
            let mut picked_paths: Vec<PathBuf> = Vec::new();
            let mut x_connect = false;
            let mut x_sync_inc = false;
            let mut x_sync_full = false;
            let mut x_disconnect = false;

            let render_file_card = |ui: &mut Ui, out: &mut Vec<PathBuf>| {
                theme::full_width_card(ui, p, |ui| {
                    ui.label(RichText::new(lang.t("Impor file ekspor", "Import export files")).font(theme::font_semibold(15.0)).color(p.text));
                    ui.add_space(8.0);
                    for line in [
                        "TikTok: Download your data (JSON / ZIP)",
                        "Instagram: saved_posts.json / saved_collections.json / ZIP",
                        "WhatsApp: Export chat (.txt + media / .zip)",
                        "X: bookmarks.js / bookmarks.json / like.js",
                    ] {
                        ui.label(RichText::new(format!("•  {line}")).font(theme::font_regular(12.0)).color(p.muted));
                    }
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        if theme::anim_button(ui, "pick_files", lang.t("Pilih file / ZIP", "Choose files / ZIP"), Some(Icon::Upload), BtnVariant::Primary, 34.0, !importing, importing, p).clicked() {
                            if let Some(files) = rfd::FileDialog::new()
                                .add_filter("Bookmark Exports", &["json", "js", "txt", "zip", "csv"])
                                .pick_files()
                            {
                                out.extend(files);
                            }
                        }
                        if theme::anim_button(ui, "pick_dir", lang.t("Pilih folder", "Choose folder"), Some(Icon::Folder), BtnVariant::Secondary, 34.0, !importing, false, p).clicked() {
                            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                out.push(dir);
                            }
                        }
                    });
                });
            };

            let render_x_card = |ui: &mut Ui, conn: &mut bool, sync_inc: &mut bool, sync_full: &mut bool, disc: &mut bool| {
                theme::full_width_card(ui, p, |ui| {
                    ui.label(RichText::new(lang.t("Sinkronisasi X API v2 (/bookmarks)", "X API v2 Sync (/bookmarks)")).font(theme::font_semibold(15.0)).color(p.text));
                    ui.add_space(8.0);
                    let tok = x_api::load_tokens();
                    if let Some(t) = &tok {
                        ui.horizontal(|ui| {
                            theme::status_pill(ui, lang.t("Terhubung", "Connected"), p.ok, p.ok_soft, false);
                            if let Some(u) = t.username.as_deref() {
                                ui.label(RichText::new(u).font(theme::font_semibold(13.0)).color(p.text));
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(lang.t(
                                "Mode 'Tarik terbaru' berhenti otomatis begitu bertemu bookmark lama untuk menghemat kredit X API.",
                                "'Fetch latest' stops automatically at previously synced bookmarks to save X API credits.",
                            ))
                            .font(theme::font_regular(11.5))
                            .color(p.muted),
                        );
                    } else {
                        ui.label(
                            RichText::new(lang.t(
                                "Masukkan X OAuth 2.0 Client ID di Pengaturan (callback: http://127.0.0.1:8765/callback) lalu hubungkan akun X.",
                                "Enter your X OAuth 2.0 Client ID in Settings (callback: http://127.0.0.1:8765/callback) then connect.",
                            ))
                            .font(theme::font_regular(12.0))
                            .color(p.muted),
                        );
                    }
                    ui.add_space(12.0);
                    let xsync = &snap.monitor.x_sync;
                    ui.horizontal_wrapped(|ui| {
                        if theme::anim_button(ui, "x_conn", lang.t("Hubungkan akun X", "Connect X account"), Some(Icon::Link), BtnVariant::Secondary, 34.0, !xsync.running, xsync.running && tok.is_none(), p).clicked() {
                            *conn = true;
                        }
                        if tok.is_some() {
                            if theme::anim_button(ui, "x_sync_inc", lang.t("Tarik terbaru", "Fetch latest"), Some(Icon::Download), BtnVariant::Primary, 34.0, !xsync.running, xsync.running, p).clicked() {
                                *sync_inc = true;
                            }
                            if theme::anim_button(ui, "x_sync_full", lang.t("Tarik semua", "Fetch all"), Some(Icon::Refresh), BtnVariant::Secondary, 34.0, !xsync.running, false, p).clicked() {
                                *sync_full = true;
                            }
                            if theme::anim_button(ui, "x_disc", lang.t("Putuskan", "Disconnect"), Some(Icon::Trash), BtnVariant::DangerGhost, 34.0, !xsync.running, false, p).clicked() {
                                *disc = true;
                            }
                        }
                    });
                    if !xsync.status.is_empty() {
                        ui.add_space(8.0);
                        ui.label(RichText::new(&xsync.status).font(theme::font_regular(12.0)).color(p.info));
                    }
                });
            };

            if wide {
                ui.columns(2, |cols| {
                    render_file_card(&mut cols[0], &mut picked_paths);
                    render_x_card(&mut cols[1], &mut x_connect, &mut x_sync_inc, &mut x_sync_full, &mut x_disconnect);
                });
            } else {
                render_file_card(ui, &mut picked_paths);
                ui.add_space(12.0);
                render_x_card(ui, &mut x_connect, &mut x_sync_inc, &mut x_sync_full, &mut x_disconnect);
            }

            if !picked_paths.is_empty() {
                self.spawn_async_import(ctx, picked_paths);
            }
            if x_connect {
                self.core.trigger_x_connect();
                self.dirty = true;
            }
            if x_sync_inc {
                self.core.trigger_x_sync(5, true);
                self.dirty = true;
            }
            if x_sync_full {
                self.core.trigger_x_sync(10, false);
                self.dirty = true;
            }
            if x_disconnect {
                x_api::disconnect();
                self.push_toast(false, lang.t("Koneksi akun X diputuskan", "X account disconnected"));
                self.dirty = true;
            }

            ui.add_space(12.0);

            theme::full_width_card(ui, p, |ui| {
                ui.label(RichText::new(lang.t("Tempel URL atau teks manual", "Paste URLs or chat snippets")).font(theme::font_semibold(15.0)).color(p.text));
                ui.add_space(8.0);
                ui.add(
                    TextEdit::multiline(&mut self.paste_box)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text(lang.t("Tempel satu atau banyak URL TikTok, Instagram, X, YouTube, atau catatan WhatsApp", "Paste one or more TikTok, Instagram, X, YouTube links, or WhatsApp snippets")),
                );
                ui.add_space(8.0);
                if theme::anim_button(ui, "imp_paste", lang.t("Impor teks / URL", "Import text / URLs"), Some(Icon::Upload), BtnVariant::Secondary, 32.0, !self.paste_box.trim().is_empty(), false, p).clicked() {
                    match self.core.import_text(&self.paste_box) {
                        Ok(s) => {
                            self.push_toast(
                                false,
                                match lang {
                                    Lang::Id => format!("Impor ({}) selesai: +{} baru, {} duplikat", s.detected, s.inserted, s.duplicates),
                                    Lang::En => format!("Import ({}) done: +{} new, {} duplicates", s.detected, s.inserted, s.duplicates),
                                },
                            );
                            self.paste_box.clear();
                        }
                        Err(e) => self.push_toast(true, format!("{}: {e}", lang.t("Gagal impor", "Import failed"))),
                    }
                    self.dirty = true;
                }
            });

            ui.add_space(12.0);

            theme::full_width_card(ui, p, |ui| {
                ui.label(RichText::new(lang.t("Riwayat impor", "Import history")).font(theme::font_semibold(15.0)).color(p.text));
                ui.add_space(8.0);
                if snap.imports.is_empty() {
                    ui.label(RichText::new(lang.t("Belum ada riwayat impor", "No import history yet")).font(theme::font_regular(12.0)).color(p.muted));
                } else {
                    for imp in &snap.imports {
                        ui.horizontal_wrapped(|ui| {
                            theme::status_pill(ui, &imp.detected, p.accent, p.accent_soft, false);
                            ui.label(
                                RichText::new(format!(
                                    "+{} {} / {} {}",
                                    imp.items_new,
                                    lang.t("baru", "new"),
                                    imp.items_found,
                                    lang.t("total", "total")
                                ))
                                .font(theme::font_mono(11.5))
                                .color(p.text),
                            );
                            let short: String = imp.path.chars().take(65).collect();
                            ui.label(RichText::new(short).font(theme::font_regular(11.5)).color(p.muted));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(fmt_ts(imp.created_at)).font(theme::font_mono(11.0)).color(p.muted));
                            });
                        });
                        ui.add_space(4.0);
                    }
                }
            });
        });
    }

    // =========================================================================
    // 5. LOGS & FAILURE TRIAGE (Grouped Alerts + Smart Retry Skip)
    // =========================================================================

    fn render_logs(&mut self, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;
        let snap = Arc::clone(&self.snapshot);
        let retryable_n: i64 = snap
            .failure_breakdown
            .iter()
            .filter(|(k, _)| k.is_retryable())
            .map(|(_, c)| *c)
            .sum();
        let geo_login_n: i64 = snap
            .failure_breakdown
            .iter()
            .filter(|(k, _)| matches!(k, FailureKind::GeoRestricted | FailureKind::LoginRequired))
            .map(|(_, c)| *c)
            .sum();
        let permanent_n: i64 = snap
            .failure_breakdown
            .iter()
            .filter(|(k, _)| k.is_permanent())
            .map(|(_, c)| *c)
            .sum();

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(lang.t("Log & Triage Error", "Logs & Failure Triage")).font(theme::font_semibold(24.0)).color(p.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::anim_button(ui, "clr_logs", lang.t("Bersihkan log", "Clear log"), Some(Icon::Trash), BtnVariant::Ghost, 32.0, true, false, p).clicked() {
                    self.core.db.clear_events();
                    self.dirty = true;
                }
                if permanent_n > 0
                    && theme::anim_button(
                        ui,
                        "archive_perm_log",
                        &format!("{} ({permanent_n})", lang.t("Arsipkan permanen", "Archive permanent")),
                        Some(Icon::Archive),
                        BtnVariant::Secondary,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .on_hover_text(lang.t(
                        "Pindahkan semua error permanen (Geo-restricted, Dihapus/Unavailable, Private/Login) ke status Diarsipkan agar tidak memenuhi daftar gagal",
                        "Move all permanent errors (Geo-restricted, Unavailable, Login-required) to Archived so they stay out of active failures",
                    ))
                    .clicked()
                {
                    let n = self.core.archive_failed_by_kinds(&[
                        FailureKind::Unavailable,
                        FailureKind::GeoRestricted,
                        FailureKind::LoginRequired,
                    ]);
                    self.push_toast(
                        false,
                        match lang {
                            Lang::Id => format!("{n} item gagal permanen diarsipkan"),
                            Lang::En => format!("{n} permanent failures archived"),
                        },
                    );
                    self.dirty = true;
                }
                if geo_login_n > 0
                    && theme::anim_button(
                        ui,
                        "retry_vpn_log",
                        &format!("{} ({geo_login_n})", lang.t("Ulang Geo/Login (VPN)", "Retry Geo/Login (VPN)")),
                        Some(Icon::Globe),
                        BtnVariant::Secondary,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .on_hover_text(lang.t(
                        "Khusus coba ulang item GEO_RESTRICTED & LOGIN_REQUIRED (gunakan setelah ganti jaringan atau aktifkan VPN)",
                        "Retry only GEO_RESTRICTED & LOGIN_REQUIRED items (use after switching network or enabling VPN)",
                    ))
                    .clicked()
                {
                    let n = self.core.retry_failed_by_kinds(&[
                        FailureKind::GeoRestricted,
                        FailureKind::LoginRequired,
                    ]);
                    self.push_toast(
                        false,
                        match lang {
                            Lang::Id => format!("{n} item Geo/Login dijadwalkan ulang"),
                            Lang::En => format!("{n} Geo/Login items re-queued"),
                        },
                    );
                    self.dirty = true;
                }
                if retryable_n > 0
                    && theme::anim_button(
                        ui,
                        "retry_smart_log",
                        &format!("{} ({retryable_n})", lang.t("Coba Ulang Pintar", "Smart Retry")),
                        Some(Icon::Refresh),
                        BtnVariant::Primary,
                        32.0,
                        true,
                        false,
                        p,
                    )
                    .on_hover_text(lang.t(
                        "Ulangi hanya error sementara (Jaringan, Rate Limit, AI Error). Otomatis melewati Geo-restricted, Dihapus, dan Login-required",
                        "Retry only transient errors (Network, Rate Limit, AI Error). Automatically skips Geo-restricted, Unavailable, and Login-required",
                    ))
                    .clicked()
                {
                    let (retried, skipped) = self.core.retry_transient_failed();
                    self.push_toast(
                        false,
                        match lang {
                            Lang::Id => format!("Coba ulang pintar: {retried} dijadwalkan, {skipped} permanen dilewati"),
                            Lang::En => format!("Smart retry: {retried} queued, {skipped} permanent skipped"),
                        },
                    );
                    self.dirty = true;
                }
            });
        });
        ui.add_space(12.0);

        ScrollArea::vertical().id_salt("logs_page_scroll").auto_shrink([false, false]).show(ui, |ui| {
            // Card 1: Grouped Failure Triage Table
            if !snap.failure_breakdown.is_empty() {
                theme::full_width_card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(lang.t("Klasifikasi & Kelompok Error", "Failure Classification & Triage"))
                                .font(theme::font_semibold(15.0))
                                .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(match lang {
                                    Lang::Id => format!("{retryable_n} bisa diulang • {permanent_n} skip retry"),
                                    Lang::En => format!("{retryable_n} retryable • {permanent_n} skip retry"),
                                })
                                .font(theme::font_mono(11.5))
                                .color(p.muted),
                            );
                        });
                    });
                    ui.add_space(8.0);

                    for (kind, count) in &snap.failure_breakdown {
                        let perm = kind.is_permanent();
                        let (fg, bg) = if perm { (p.warn, p.warn_soft) } else { (p.err, p.err_soft) };
                        egui::Frame::new()
                            .fill(p.input_bg)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    theme::status_pill(ui, &format!("×{count}"), fg, bg, false);
                                    ui.label(
                                        RichText::new(lang.failure_kind_label(*kind))
                                            .font(theme::font_semibold(13.0))
                                            .color(p.text),
                                    );
                                    theme::status_pill(
                                        ui,
                                        lang.failure_policy_tag(*kind),
                                        if perm { p.muted } else { p.ok },
                                        if perm { p.inset } else { p.ok_soft },
                                        false,
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if theme::anim_button(
                                            ui,
                                            ("grp_arc", kind.as_str()),
                                            lang.t("Arsipkan", "Archive"),
                                            Some(Icon::Archive),
                                            BtnVariant::Ghost,
                                            26.0,
                                            true,
                                            false,
                                            p,
                                        )
                                        .clicked()
                                        {
                                            let n = self.core.archive_failed_by_kinds(&[*kind]);
                                            self.push_toast(
                                                false,
                                                match lang {
                                                    Lang::Id => format!("{n} item {} diarsipkan", lang.failure_kind_label(*kind)),
                                                    Lang::En => format!("{n} {} items archived", lang.failure_kind_label(*kind)),
                                                },
                                            );
                                            self.dirty = true;
                                        }
                                        if theme::anim_button(
                                            ui,
                                            ("grp_ret", kind.as_str()),
                                            lang.t("Ulangi grup", "Retry group"),
                                            Some(Icon::Refresh),
                                            BtnVariant::Secondary,
                                            26.0,
                                            true,
                                            false,
                                            p,
                                        )
                                        .clicked()
                                        {
                                            let n = self.core.retry_failed_by_kinds(&[*kind]);
                                            self.push_toast(
                                                false,
                                                match lang {
                                                    Lang::Id => format!("{n} item {} dijadwalkan ulang", lang.failure_kind_label(*kind)),
                                                    Lang::En => format!("{n} {} items re-queued", lang.failure_kind_label(*kind)),
                                                },
                                            );
                                            self.dirty = true;
                                        }
                                        if theme::anim_button(
                                            ui,
                                            ("grp_flt", kind.as_str()),
                                            lang.t("Filter", "Filter"),
                                            Some(Icon::Search),
                                            BtnVariant::Ghost,
                                            26.0,
                                            true,
                                            false,
                                            p,
                                        )
                                        .clicked()
                                        {
                                            self.filter = ItemFilter {
                                                status: Some("failed".into()),
                                                failure_kind: Some(kind.as_str().into()),
                                                limit: 100,
                                                ..Default::default()
                                            };
                                            self.tab = Tab::Bookmarks;
                                            self.dirty = true;
                                        }
                                    });
                                });
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(lang.failure_kind_hint(*kind))
                                        .font(theme::font_regular(11.5))
                                        .color(p.muted),
                                );
                            });
                        ui.add_space(6.0);
                    }
                });
                ui.add_space(12.0);
            }

            // Card 1B: Archived Failures (Diarsipkan) with Rollback & VPN Retry
            if !snap.archived_breakdown.is_empty() {
                let archived_total: i64 = snap.archived_breakdown.iter().map(|(_, c)| *c).sum();
                let archived_geo_login: i64 = snap
                    .archived_breakdown
                    .iter()
                    .filter(|(k, _)| matches!(k, FailureKind::GeoRestricted | FailureKind::LoginRequired))
                    .map(|(_, c)| *c)
                    .sum();

                theme::full_width_card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                        theme::draw_icon(ui.painter(), ir, Icon::Archive, p.text_secondary);
                        ui.label(
                            RichText::new(format!(
                                "{} ({archived_total})",
                                lang.t("Arsip Error (Diarsipkan)", "Archived Failures")
                            ))
                            .font(theme::font_semibold(15.0))
                            .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::anim_button(
                                ui,
                                "rb_all_arc",
                                &format!("{} ({archived_total})", lang.t("Rollback semua ke gagal", "Rollback all to failed")),
                                Some(Icon::Refresh),
                                BtnVariant::Secondary,
                                28.0,
                                true,
                                false,
                                p,
                            )
                            .on_hover_text(lang.t(
                                "Kembalikan seluruh item Arsip ke daftar Gagal (tanpa langsung mengunduh ulang)",
                                "Restore all Archived items back to Failed (without immediately retrying)",
                            ))
                            .clicked()
                            {
                                let n = self.core.rollback_all_archived();
                                self.push_toast(
                                    false,
                                    match lang {
                                        Lang::Id => format!("{n} item arsip dikembalikan ke daftar Gagal"),
                                        Lang::En => format!("{n} archived items rolled back to Failed"),
                                    },
                                );
                                self.dirty = true;
                            }
                            if archived_geo_login > 0
                                && theme::anim_button(
                                    ui,
                                    "retry_arc_vpn",
                                    &format!("{} ({archived_geo_login})", lang.t("Ulangi arsip Geo/Login (VPN)", "Retry archived Geo/Login (VPN)")),
                                    Some(Icon::Globe),
                                    BtnVariant::AccentGhost,
                                    28.0,
                                    true,
                                    false,
                                    p,
                                )
                                .on_hover_text(lang.t(
                                    "Coba ulang langsung semua arsip GEO_RESTRICTED & LOGIN_REQUIRED (gunakan setelah ganti jaringan atau aktifkan VPN)",
                                    "Retry all archived GEO_RESTRICTED & LOGIN_REQUIRED items directly (use after switching network or enabling VPN)",
                                ))
                                .clicked()
                            {
                                let n = self.core.retry_archived_by_kinds(&[
                                    FailureKind::GeoRestricted,
                                    FailureKind::LoginRequired,
                                ]);
                                self.push_toast(
                                    false,
                                    match lang {
                                        Lang::Id => format!("{n} item arsip Geo/Login dijadwalkan ulang"),
                                        Lang::En => format!("{n} archived Geo/Login items re-queued"),
                                    },
                                );
                                self.dirty = true;
                            }
                        });
                    });
                    ui.add_space(8.0);

                    for (kind, count) in &snap.archived_breakdown {
                        egui::Frame::new()
                            .fill(p.input_bg)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    theme::status_pill(ui, &format!("×{count}"), p.muted, p.inset, false);
                                    ui.label(
                                        RichText::new(lang.failure_kind_label(*kind))
                                            .font(theme::font_semibold(13.0))
                                            .color(p.text),
                                    );
                                    theme::status_pill(
                                        ui,
                                        lang.t("Diarsipkan", "Archived"),
                                        p.muted,
                                        p.inset,
                                        false,
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if theme::anim_button(
                                            ui,
                                            ("arc_grp_rb", kind.as_str()),
                                            lang.t("Rollback ke gagal", "Rollback to failed"),
                                            Some(Icon::Refresh),
                                            BtnVariant::Secondary,
                                            26.0,
                                            true,
                                            false,
                                            p,
                                        )
                                        .clicked()
                                        {
                                            let n = self.core.rollback_archived_by_kinds(&[*kind]);
                                            self.push_toast(
                                                false,
                                                match lang {
                                                    Lang::Id => format!("{n} item arsip {} dikembalikan ke Gagal", lang.failure_kind_label(*kind)),
                                                    Lang::En => format!("{n} archived {} items rolled back to Failed", lang.failure_kind_label(*kind)),
                                                },
                                            );
                                            self.dirty = true;
                                        }
                                        if theme::anim_button(
                                            ui,
                                            ("arc_grp_ret", kind.as_str()),
                                            lang.t("Ulangi grup", "Retry group"),
                                            Some(Icon::Play),
                                            BtnVariant::Ghost,
                                            26.0,
                                            true,
                                            false,
                                            p,
                                        )
                                        .clicked()
                                        {
                                            let n = self.core.retry_archived_by_kinds(&[*kind]);
                                            self.push_toast(
                                                false,
                                                match lang {
                                                    Lang::Id => format!("{n} item arsip {} dijadwalkan ulang", lang.failure_kind_label(*kind)),
                                                    Lang::En => format!("{n} archived {} items re-queued", lang.failure_kind_label(*kind)),
                                                },
                                            );
                                            self.dirty = true;
                                        }
                                        if theme::anim_button(
                                            ui,
                                            ("arc_grp_flt", kind.as_str()),
                                            lang.t("Filter", "Filter"),
                                            Some(Icon::Search),
                                            BtnVariant::Ghost,
                                            26.0,
                                            true,
                                            false,
                                            p,
                                        )
                                        .clicked()
                                        {
                                            self.filter = ItemFilter {
                                                status: Some("skipped".into()),
                                                failure_kind: Some(kind.as_str().into()),
                                                limit: 100,
                                                ..Default::default()
                                            };
                                            self.tab = Tab::Bookmarks;
                                            self.dirty = true;
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
                ui.add_space(12.0);
            }

            // Card 2: Recent Failed Items Quick List
            if !snap.failed_items.is_empty() {
                theme::full_width_card(ui, p, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ({})",
                            lang.t("Daftar item gagal terbaru", "Recent failed items"),
                            snap.failed_items.len()
                        ))
                        .font(theme::font_semibold(14.0))
                        .color(p.text),
                    );
                    ui.add_space(8.0);
                    ScrollArea::vertical().max_height(180.0).id_salt("failed_list").show(ui, |ui| {
                        for it in &snap.failed_items {
                            let fk = FailureKind::classify(it.last_error.as_deref().unwrap_or(""));
                            let (fg, bg) = if fk.is_permanent() { (p.warn, p.warn_soft) } else { (p.err, p.err_soft) };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(format!("#{}", it.id)).font(theme::font_mono(11.5)).color(p.muted));
                                theme::source_chip(ui, lang.source_label(&it.source), &it.source, p);
                                theme::status_pill(ui, lang.failure_kind_label(fk), fg, bg, false);
                                let lbl = it.url.as_deref().or(it.title.as_deref()).unwrap_or("-");
                                let short: String = lbl.chars().take(52).collect();
                                ui.label(RichText::new(short).font(theme::font_regular(12.0)).color(p.text));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if theme::anim_button(ui, ("arc_one", it.id), lang.t("Arsip", "Archive"), Some(Icon::Archive), BtnVariant::Ghost, 24.0, true, false, p).clicked() {
                                        self.core.archive_item(it.id, it.last_error.as_deref().unwrap_or(""));
                                        self.dirty = true;
                                    }
                                    if theme::anim_button(ui, ("rt_one", it.id), lang.t("Ulangi", "Retry"), Some(Icon::Refresh), BtnVariant::Secondary, 24.0, true, false, p).clicked() {
                                        self.core.retry_item(it.id);
                                        self.dirty = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                });
                ui.add_space(12.0);
            }

            // Card 3: Activity Log with Smart Alert Grouping
            theme::full_width_card(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(lang.t("Level:", "Level:")).font(theme::font_semibold(12.5)).color(p.text_secondary));
                    for (lbl, val) in [
                        (lang.t("Semua", "All"), None),
                        ("Info", Some("info")),
                        (lang.t("Peringatan", "Warn"), Some("warn")),
                        ("Error", Some("error")),
                    ] {
                        let sel = self.log_level_filter.as_deref() == val;
                        let variant = if sel { BtnVariant::Primary } else { BtnVariant::Ghost };
                        if theme::anim_button(ui, ("logf", lbl), lbl, None, variant, 26.0, true, false, p).clicked() {
                            self.log_level_filter = val.map(str::to_string);
                            self.dirty = true;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(
                            &mut self.group_log_alerts,
                            lang.t("Kelompokkan alert berulang", "Group repeated alerts"),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                ScrollArea::vertical().min_scrolled_height(240.0).id_salt("ev_list").show(ui, |ui| {
                    if snap.events.is_empty() {
                        ui.label(RichText::new(lang.t("Belum ada catatan log", "No log entries yet")).font(theme::font_regular(12.0)).color(p.muted));
                        return;
                    }
                    if self.group_log_alerts {
                        // Collapse repeated identical alert messages (especially GEO_RESTRICTED / UNAVAILABLE_MEDIA walls)
                        struct GroupRow<'a> {
                            level: &'a str,
                            stage: &'a str,
                            message: &'a str,
                            latest_ts: i64,
                            count: usize,
                            sample_ids: Vec<i64>,
                            failure_kind: Option<FailureKind>,
                        }
                        let mut grouped: Vec<GroupRow<'_>> = Vec::new();
                        for ev in &snap.events {
                            let is_alert = ev.level == "error" || ev.level == "warn";
                            let fk = if is_alert {
                                Some(FailureKind::classify(&ev.message))
                            } else {
                                None
                            };
                            if is_alert {
                                if let Some(existing) = grouped.iter_mut().find(|g| {
                                    g.level == ev.level
                                        && g.stage == ev.stage
                                        && (g.message == ev.message
                                            || (fk.is_some()
                                                && fk != Some(FailureKind::Other)
                                                && g.failure_kind == fk))
                                }) {
                                    existing.count += 1;
                                    if let Some(id) = ev.item_id {
                                        if existing.sample_ids.len() < 4 && !existing.sample_ids.contains(&id) {
                                            existing.sample_ids.push(id);
                                        }
                                    }
                                    continue;
                                }
                            }
                            grouped.push(GroupRow {
                                level: &ev.level,
                                stage: &ev.stage,
                                message: &ev.message,
                                latest_ts: ev.ts,
                                count: 1,
                                sample_ids: ev.item_id.into_iter().collect(),
                                failure_kind: fk,
                            });
                        }

                        for g in grouped {
                            let (fg, bg) = match g.level {
                                "error" => (p.err, p.err_soft),
                                "warn" => (p.warn, p.warn_soft),
                                _ => (p.info, p.info_soft),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(fmt_ts(g.latest_ts)).font(theme::font_mono(11.0)).color(p.muted));
                                theme::status_pill(ui, g.stage, fg, bg, false);
                                if g.count > 1 {
                                    theme::status_pill(ui, &format!("×{}", g.count), fg, bg, false);
                                }
                                if let Some(fk) = g.failure_kind.filter(|k| *k != FailureKind::Other) {
                                    theme::status_pill(
                                        ui,
                                        lang.failure_policy_tag(fk),
                                        if fk.is_permanent() { p.warn } else { p.ok },
                                        if fk.is_permanent() { p.warn_soft } else { p.ok_soft },
                                        false,
                                    );
                                }
                                if !g.sample_ids.is_empty() {
                                    let ids_str = g
                                        .sample_ids
                                        .iter()
                                        .map(|id| format!("#{id}"))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    let suffix = if g.count > g.sample_ids.len() { "…" } else { "" };
                                    ui.label(RichText::new(format!("{ids_str}{suffix}")).font(theme::font_mono(11.5)).color(p.muted));
                                }
                                ui.add(egui::Label::new(RichText::new(g.message).font(theme::font_regular(12.0)).color(p.text)).wrap());
                            });
                            ui.add_space(4.0);
                        }
                    } else {
                        for ev in &snap.events {
                            let (fg, bg) = match ev.level.as_str() {
                                "error" => (p.err, p.err_soft),
                                "warn" => (p.warn, p.warn_soft),
                                _ => (p.info, p.info_soft),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(fmt_ts(ev.ts)).font(theme::font_mono(11.0)).color(p.muted));
                                theme::status_pill(ui, &ev.stage, fg, bg, false);
                                if let Some(id) = ev.item_id {
                                    ui.label(RichText::new(format!("#{id}")).font(theme::font_mono(11.5)).color(p.muted));
                                }
                                ui.add(egui::Label::new(RichText::new(&ev.message).font(theme::font_regular(12.0)).color(p.text)).wrap());
                            });
                            ui.add_space(4.0);
                        }
                    }
                });
            });
        });
    }

    // =========================================================================
    // 6. SETTINGS (Language, AI Providers, Models/Embeddings, MediaVault)
    // =========================================================================

    fn render_settings(&mut self, ui: &mut Ui, p: &Palette) {
        let lang = self.lang;

        // Header + Persistent Primary Save CTA
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(lang.t("Pengaturan", "Settings")).font(theme::font_semibold(24.0)).color(p.text));
                ui.label(
                    RichText::new(lang.t(
                        "API Key OpenRouter & token X disimpan aman di Windows Credential Manager. Antigravity memakai sesi OAuth resmi `agy`.",
                        "OpenRouter API key and X tokens live in Windows Credential Manager. Antigravity uses the official `agy` OAuth keyring.",
                    ))
                    .font(theme::font_regular(12.5))
                    .color(p.muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::anim_button(
                    ui,
                    "save_all_set_top",
                    lang.t("Simpan pengaturan", "Save settings"),
                    Some(Icon::Check),
                    BtnVariant::Primary,
                    34.0,
                    true,
                    false,
                    p,
                )
                .clicked()
                {
                    if self.apply_settings_draft() {
                        self.push_toast(false, lang.t("Pengaturan disimpan", "Settings saved"));
                    }
                }
            });
        });

        ui.add_space(12.0);

        // Settings Sub-Tab Segmented Strip (Linear-style)
        theme::segmented_strip(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (st, lbl) in [
                    (SettingsTab::General, lang.t("Umum", "General")),
                    (SettingsTab::Ai, lang.t("AI & Model", "AI & Models")),
                    (SettingsTab::Pipeline, lang.t("MediaVault & Triage", "MediaVault & Triage")),
                    (SettingsTab::Integrations, lang.t("Integrasi", "Integrations")),
                ] {
                    if theme::segmented_tab(ui, ("set_tab", st as u8), lbl, None, self.settings_tab == st, p).clicked() {
                        self.settings_tab = st;
                    }
                }
            });
        });

        ui.add_space(14.0);

        ScrollArea::vertical().id_salt("set_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let set_field_w = (ui.available_width() * 0.48).clamp(160.0, 320.0);
            match self.settings_tab {
                SettingsTab::General => {
                    theme::full_width_card(ui, p, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                            theme::draw_icon(ui.painter(), ir, Icon::Globe, p.accent);
                            ui.label(RichText::new(lang.t("Bahasa & Tampilan", "Language & Appearance")).font(theme::font_semibold(15.0)).color(p.text));
                        });
                        ui.add_space(10.0);
                        egui::Grid::new("lang_theme_grid").num_columns(2).min_col_width(185.0).spacing([16.0, 12.0]).show(ui, |ui| {
                            ui.label(RichText::new(lang.t("Bahasa aplikasi:", "Interface language:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                if theme::anim_button(
                                    ui,
                                    "lang_id",
                                    "Bahasa Indonesia",
                                    None,
                                    if lang == Lang::Id { BtnVariant::Primary } else { BtnVariant::Secondary },
                                    30.0,
                                    true,
                                    false,
                                    p,
                                )
                                .clicked()
                                {
                                    self.set_lang(Lang::Id);
                                    self.push_toast(false, "Bahasa antarmuka: Bahasa Indonesia");
                                }
                                if theme::anim_button(
                                    ui,
                                    "lang_en",
                                    "English",
                                    None,
                                    if lang == Lang::En { BtnVariant::Primary } else { BtnVariant::Secondary },
                                    30.0,
                                    true,
                                    false,
                                    p,
                                )
                                .clicked()
                                {
                                    self.set_lang(Lang::En);
                                    self.push_toast(false, "Interface language: English");
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Tema warna:", "Theme:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                if theme::anim_button(
                                    ui,
                                    "theme_dark_btn",
                                    lang.t("Gelap (Deep Carbon)", "Dark (Deep Carbon)"),
                                    Some(Icon::Moon),
                                    if self.dark_mode { BtnVariant::Primary } else { BtnVariant::Secondary },
                                    30.0,
                                    true,
                                    false,
                                    p,
                                )
                                .clicked()
                                    && !self.dark_mode
                                {
                                    self.dark_mode = true;
                                    self.theme_applied = false;
                                    self.draft_settings.dark_mode = true;
                                    let _ = self.apply_settings_draft();
                                }
                                if theme::anim_button(
                                    ui,
                                    "theme_light_btn",
                                    lang.t("Terang (Cool Mist)", "Light (Cool Mist)"),
                                    Some(Icon::Sun),
                                    if !self.dark_mode { BtnVariant::Primary } else { BtnVariant::Secondary },
                                    30.0,
                                    true,
                                    false,
                                    p,
                                )
                                .clicked()
                                    && self.dark_mode
                                {
                                    self.dark_mode = false;
                                    self.theme_applied = false;
                                    self.draft_settings.dark_mode = false;
                                    let _ = self.apply_settings_draft();
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Bahasa output kategori AI:", "AI output language:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(TextEdit::singleline(&mut self.draft_settings.output_language).desired_width(set_field_w.min(220.0)));
                                for opt in ["Bahasa Indonesia", "English"] {
                                    if theme::anim_button(ui, ("outl", opt), opt, None, BtnVariant::Ghost, 24.0, true, false, p).clicked() {
                                        self.draft_settings.output_language = opt.into();
                                    }
                                }
                            });
                            ui.end_row();
                        });
                    });
                }

                SettingsTab::Ai => {
                    // Card 1: AI provider selection (Official OpenRouter & Antigravity CLI only)
                    theme::full_width_card(ui, p, |ui| {
                        ui.label(RichText::new(lang.t("Penyedia AI", "AI Provider")).font(theme::font_semibold(15.0)).color(p.text));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(lang.t(
                                "Pilih penyedia AI resmi. Pengaturan tiap provider tetap tersimpan saat berpindah.",
                                "Choose an official AI provider. Each provider preserves its own saved configuration.",
                            ))
                            .font(theme::font_regular(12.0))
                            .color(p.muted),
                        );
                        ui.add_space(10.0);

                        let agy_mode = self.draft_settings.use_antigravity();
                        let openrouter_mode = !agy_mode;
                        ui.horizontal_wrapped(|ui| {
                            if theme::anim_button(
                                ui,
                                "prov_openrouter",
                                "OpenRouter (API Key)",
                                Some(Icon::Key),
                                if openrouter_mode { BtnVariant::Primary } else { BtnVariant::Secondary },
                                34.0,
                                true,
                                false,
                                p,
                            )
                            .clicked()
                                && !openrouter_mode
                            {
                                self.draft_settings.ai_provider = "openrouter".into();
                                if self.apply_settings_draft() {
                                    self.push_toast(false, lang.t("Provider aktif: OpenRouter (API Key)", "Active provider: OpenRouter (API Key)"));
                                }
                            }
                            if theme::anim_button(
                                ui,
                                "prov_antigravity",
                                lang.t("Antigravity (Login OAuth)", "Antigravity (OAuth Login)"),
                                Some(Icon::Link),
                                if agy_mode { BtnVariant::Primary } else { BtnVariant::Secondary },
                                34.0,
                                true,
                                false,
                                p,
                            )
                            .clicked()
                                && !agy_mode
                            {
                                self.draft_settings.ai_provider = "antigravity".into();
                                if self.apply_settings_draft() {
                                    self.push_toast(false, lang.t("Provider aktif: Google Antigravity (OAuth via agy CLI)", "Active provider: Google Antigravity (OAuth via agy CLI)"));
                                }
                            }
                            if agy_mode {
                                let avail = antigravity::is_available();
                                theme::status_pill(
                                    ui,
                                    if avail { lang.t("agy CLI siap", "agy CLI ready") } else { lang.t("agy belum terpasang", "agy not installed") },
                                    if avail { p.ok } else { p.warn },
                                    if avail { p.ok_soft } else { p.warn_soft },
                                    false,
                                );
                            } else {
                                let connected = self.key_has_saved;
                                theme::status_pill(
                                    ui,
                                    if connected { lang.t("API Key tersimpan", "API key saved") } else { lang.t("API Key kosong", "API key missing") },
                                    if connected { p.ok } else { p.warn },
                                    if connected { p.ok_soft } else { p.warn_soft },
                                    false,
                                );
                            }
                        });

                        if agy_mode {
                            ui.add_space(12.0);
                            ui.separator();
                            ui.add_space(10.0);
                            if let Some(bin) = antigravity::agy_binary() {
                                ui.label(
                                    RichText::new(format!(
                                        "{}: {}",
                                        lang.t("Antigravity CLI terdeteksi", "Antigravity CLI detected"),
                                        antigravity::format_path_short(&bin)
                                    ))
                                    .font(theme::font_mono(11.5))
                                    .color(p.ok),
                                );
                            } else {
                                ui.label(
                                    RichText::new(lang.t(
                                        "Antigravity CLI (agy.exe) belum ditemukan. Pasang dari antigravity.google lalu login dengan `agy`.",
                                        "Antigravity CLI (agy.exe) not found. Install from antigravity.google and sign in with `agy`.",
                                    ))
                                    .font(theme::font_regular(12.0))
                                    .color(p.warn),
                                );
                            }
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if theme::anim_button(
                                    ui,
                                    "agy_login",
                                    lang.t("Login / Akun Antigravity (OAuth)", "Antigravity Account / Login (OAuth)"),
                                    Some(Icon::ExternalLink),
                                    BtnVariant::Primary,
                                    32.0,
                                    antigravity::is_available(),
                                    false,
                                    p,
                                )
                                .on_hover_text(lang.t("Membuka terminal resmi `agy` untuk login OAuth, cek /usage, atau /logout", "Opens the official `agy` terminal to sign in, check /usage, or /logout"))
                                .clicked()
                                {
                                    match antigravity::launch_login_terminal() {
                                        Ok(()) => self.push_toast(false, lang.t("Terminal Antigravity dibuka. Selesaikan login lalu klik Tes Koneksi", "Antigravity terminal opened. Complete sign-in then click Test Connection")),
                                        Err(e) => self.push_toast(true, e),
                                    }
                                }
                                if theme::anim_button(
                                    ui,
                                    "agy_test",
                                    lang.t("Tes koneksi & muat model", "Test connection & load models"),
                                    Some(Icon::Check),
                                    BtnVariant::Secondary,
                                    32.0,
                                    antigravity::is_available() && !self.antigravity_testing,
                                    self.antigravity_testing,
                                    p,
                                )
                                .clicked()
                                {
                                    self.antigravity_testing = true;
                                    let slot = Arc::clone(&self.antigravity_test_result);
                                    *slot.lock().unwrap() = None;
                                    let model = self.draft_settings.antigravity_model.clone();
                                    self.core.test_antigravity_connection(model, move |res| {
                                        *slot.lock().unwrap() = Some(res);
                                    });
                                }
                                if self.antigravity_testing {
                                    ui.label(RichText::new(lang.t("Menguji sesi OAuth Antigravity...", "Testing Antigravity OAuth session...")).font(theme::font_regular(12.0)).color(p.info));
                                }
                            });

                            ui.add_space(10.0);
                            egui::Grid::new("agy_grid").num_columns(2).min_col_width(185.0).spacing([16.0, 10.0]).show(ui, |ui| {
                                ui.label(RichText::new(lang.t("Model Antigravity:", "Antigravity model:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                                ui.vertical(|ui| {
                                    ui.add(TextEdit::singleline(&mut self.draft_settings.antigravity_model).desired_width(set_field_w));
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        let defaults = [
                                            "gemini-3.8-flash-medium",
                                            "gemini-4-hydrogen-medium",
                                            "gemini-4-argon-medium",
                                            "gemini-4-neon-medium",
                                            "claude-sonnet-5-5-medium",
                                            "claude-opus-5-5-medium",
                                        ];
                                        for preset in defaults {
                                            if theme::anim_button(ui, ("agym", preset), preset, None, BtnVariant::Ghost, 22.0, true, false, p).clicked() {
                                                self.draft_settings.antigravity_model = preset.into();
                                            }
                                        }
                                    });
                                    if !self.antigravity_models.is_empty() {
                                        ui.label(
                                            RichText::new(format!("{} {}", self.antigravity_models.len(), lang.t("model terdeteksi dari `agy models`", "models detected from `agy models`")))
                                                .font(theme::font_mono(11.0))
                                                .color(p.muted),
                                        );
                                    }
                                });
                                ui.end_row();

                                ui.label(RichText::new(lang.t("Model eskalasi (opsional):", "Escalation model (optional):")).font(theme::font_regular(12.5)).color(p.text_secondary));
                                ui.vertical(|ui| {
                                    ui.add(
                                        TextEdit::singleline(&mut self.draft_settings.antigravity_escalation_model)
                                            .desired_width(set_field_w)
                                            .hint_text(lang.t("kosong = tanpa auto-eskalasi", "empty = no auto-escalation")),
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.checkbox(&mut self.draft_settings.auto_escalate, lang.t("Aktif jika confidence <", "Trigger if confidence <"));
                                        ui.add(
                                            egui::DragValue::new(&mut self.draft_settings.escalation_threshold)
                                                .speed(0.02)
                                                .range(0.30..=0.95),
                                        );
                                        for preset in ["gemini-4-hydrogen-medium", "gemini-4-neon-medium", "claude-sonnet-5-5-medium"] {
                                            if theme::anim_button(ui, ("agye", preset), preset, None, BtnVariant::Ghost, 22.0, true, false, p).clicked() {
                                                self.draft_settings.antigravity_escalation_model = preset.into();
                                            }
                                        }
                                    });
                                });
                                ui.end_row();
                            });

                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(lang.t(
                                    "Mendukung teks, gambar, video, audio, PDF (read-only) serta Cek Fakta Web (search_web) memakai kuota akun Antigravity Anda.",
                                    "Supports text, images, video, audio, PDF (read-only), and Web Fact-Checking (search_web) using your Antigravity account quota.",
                                ))
                                .font(theme::font_regular(11.5))
                                .color(p.muted),
                            );
                        }
                    });

                    ui.add_space(12.0);

                    // Card 2: Models, Embeddings, Hoax & Extraction
                    theme::full_width_card(ui, p, |ui| {
                        ui.label(RichText::new(lang.t("Model AI, Embeddings & Ekstraksi", "AI Models, Embeddings & Extraction")).font(theme::font_semibold(15.0)).color(p.text));
                        ui.add_space(10.0);

                        let agy_mode = self.draft_settings.use_antigravity();
                        let or_mode = !agy_mode;

                        if or_mode {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("OpenRouter API Key:").font(theme::font_semibold(12.5)).color(p.text_secondary));
                                let key_w = (ui.available_width() - 250.0).clamp(160.0, 420.0);
                                ui.add(
                                    TextEdit::singleline(&mut self.draft_openrouter_key)
                                        .password(true)
                                        .hint_text(if self.key_has_saved {
                                            lang.t("(tersimpan di Credential Manager — isi untuk mengganti)", "(saved in Credential Manager — type to replace)")
                                        } else {
                                            "sk-or-v1-..."
                                        })
                                        .desired_width(key_w),
                                );
                                if theme::anim_button(ui, "save_or_key", lang.t("Simpan key", "Save key"), Some(Icon::Check), BtnVariant::Primary, 30.0, !self.draft_openrouter_key.trim().is_empty(), false, p).clicked() {
                                    match secrets::set(secrets::OPENROUTER_KEY, &self.draft_openrouter_key) {
                                        Ok(()) => {
                                            self.key_has_saved = true;
                                            self.draft_openrouter_key.clear();
                                            let _ = self.apply_settings_draft();
                                            self.push_toast(false, lang.t("OpenRouter API Key tersimpan", "OpenRouter API key saved"));
                                        }
                                        Err(e) => self.push_toast(true, format!("{}: {e}", lang.t("Gagal simpan key", "Failed to save key"))),
                                    }
                                }
                                if theme::anim_button(ui, "test_or_key", lang.t("Tes koneksi", "Test connection"), Some(Icon::Check), BtnVariant::Secondary, 30.0, !self.openrouter_testing, self.openrouter_testing, p).clicked() {
                                    let key = if !self.draft_openrouter_key.trim().is_empty() {
                                        Some(self.draft_openrouter_key.trim().to_string())
                                    } else {
                                        secrets::openrouter_key()
                                    };
                                    if let Some(k) = key {
                                        self.openrouter_testing = true;
                                        let slot = Arc::clone(&self.openrouter_test_result);
                                        *slot.lock().unwrap() = None;
                                        self.core.test_openrouter_connection(k, move |res| {
                                            *slot.lock().unwrap() = Some(res);
                                        });
                                    } else {
                                        self.push_toast(true, lang.t("Masukkan OpenRouter API Key terlebih dahulu", "Enter an OpenRouter API key first"));
                                    }
                                }
                            });

                            if let Some(res) = self.openrouter_test_result.lock().unwrap().as_ref() {
                                self.openrouter_testing = false;
                                ui.add_space(6.0);
                                match res {
                                    Ok(info) => {
                                        let lim = info
                                            .limit_usd
                                            .map(|l| format!(" / limit ${l:.2}"))
                                            .unwrap_or_else(|| format!(" ({})", lang.t("tanpa limit", "no limit")));
                                        ui.label(
                                            RichText::new(format!(
                                                "OpenRouter OK • ${:.4}{lim} • {} models",
                                                info.usage_usd, info.model_count
                                            ))
                                            .font(theme::font_mono(11.5))
                                            .color(p.ok),
                                        );
                                    }
                                    Err(e) => {
                                        ui.label(RichText::new(format!("OpenRouter error: {e}")).font(theme::font_regular(12.0)).color(p.err));
                                    }
                                }
                            }
                            ui.add_space(10.0);
                        }

                        egui::Grid::new("or_grid").num_columns(2).min_col_width(185.0).spacing([16.0, 12.0]).show(ui, |ui| {
                            if or_mode {
                                ui.label(RichText::new(lang.t("Model klasifikasi:", "Classification model:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                                ui.vertical(|ui| {
                                    ui.add(TextEdit::singleline(&mut self.draft_settings.model).desired_width(set_field_w));
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        for preset in [
                                            "xiaomi/mimo-v2.6-pro",
                                            "qwen/qwen3.8-omni-flash",
                                            "meta/muse-ember",
                                            "xiaomi/mimo-v2.6-flash",
                                            "google/gemini-3.8-flash",
                                            "google/gemini-3.5-flash-lite",
                                        ] {
                                            if theme::anim_button(ui, ("mp", preset), preset, None, BtnVariant::Ghost, 22.0, true, false, p).clicked() {
                                                self.draft_settings.model = preset.into();
                                            }
                                        }
                                    });
                                });
                                ui.end_row();

                                ui.label(RichText::new(lang.t("Auto-eskalasi:", "Auto-escalation:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                                ui.vertical(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.checkbox(
                                            &mut self.draft_settings.auto_escalate,
                                            lang.t("Ulang dengan model eskalasi jika confidence <", "Re-run with escalation model if confidence <"),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut self.draft_settings.escalation_threshold)
                                                .speed(0.02)
                                                .range(0.30..=0.95),
                                        );
                                    });
                                    if self.draft_settings.auto_escalate {
                                        ui.add_space(4.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.add(TextEdit::singleline(&mut self.draft_settings.escalation_model).desired_width(set_field_w.min(260.0)));
                                            for ep in ["google/gemini-3.8-flash", "google/gemini-4-hydrogen", "meta/muse-ember"] {
                                                if theme::anim_button(ui, ("escp", ep), ep, None, BtnVariant::Ghost, 22.0, true, false, p).clicked() {
                                                    self.draft_settings.escalation_model = ep.into();
                                                }
                                            }
                                        });
                                    }
                                });
                                ui.end_row();
                            }

                            ui.label(RichText::new(lang.t("Kedalaman ekstraksi:", "Extraction depth:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.checkbox(
                                &mut self.draft_settings.deep_brain_mode,
                                lang.t(
                                    "Mode Deep Second Brain (ekstrak poin inti, langkah praktis, entitas, OCR & kegunaan)",
                                    "Deep Second Brain mode (extract key takeaways, steps, entities, OCR & usefulness)",
                                ),
                            );
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Deteksi & cek fakta hoaks:", "Hoax detection & fact-check:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.checkbox(
                                        &mut self.draft_settings.auto_fact_check,
                                        lang.t("Otomatis cek fakta web jika Curiga Hoaks", "Auto web fact-check on Suspected Hoax"),
                                    );
                                    ui.checkbox(
                                        &mut self.draft_settings.auto_quarantine_hoax,
                                        lang.t("Otomatis karantina jika Hoaks", "Auto-quarantine confirmed Hoaxes"),
                                    );
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(lang.t("Model cek fakta (+web):", "Fact-check model (+web):")).font(theme::font_regular(12.0)).color(p.muted));
                                    ui.add(TextEdit::singleline(&mut self.draft_settings.fact_check_model).desired_width(set_field_w.min(240.0)));
                                    ui.label(RichText::new(lang.t("Maks sumber:", "Max sources:")).font(theme::font_regular(12.0)).color(p.muted));
                                    ui.add(egui::DragValue::new(&mut self.draft_settings.fact_check_max_results).range(1..=10));
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    let fc_presets: &[&str] = if agy_mode {
                                        &[
                                            "gemini-4-hydrogen-medium",
                                            "gemini-4-neon-medium",
                                            "claude-sonnet-5-5-medium",
                                            "gemini-3.8-flash-medium",
                                        ]
                                    } else {
                                        &["google/gemini-3.8-flash", "x-ai/grok-4.3", "perplexity/sonar-pro"]
                                    };
                                    for preset in fc_presets {
                                        if theme::anim_button(ui, ("fcp", preset), preset, None, BtnVariant::Ghost, 22.0, true, false, p).clicked() {
                                            self.draft_settings.fact_check_model = (*preset).into();
                                        }
                                    }
                                });
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Model embedding (clustering):", "Embedding model (clustering):")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.vertical(|ui| {
                                ui.add(TextEdit::singleline(&mut self.draft_settings.embedding_model).desired_width(set_field_w));
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    for preset in [
                                        "nvidia/nemotron-3.5-embed-8b:free",
                                        "openai/text-embedding-3-small",
                                        "qwen/qwen3-embedding-8b",
                                    ] {
                                        if theme::anim_button(ui, ("ep", preset), preset, None, BtnVariant::Ghost, 22.0, true, false, p).clicked() {
                                            self.draft_settings.embedding_model = preset.into();
                                        }
                                    }
                                });
                                ui.add_space(2.0);
                                let emb_note = if self.key_has_saved {
                                    lang.t(
                                        "Backend embedding: OpenRouter API (nemotron-3.5-embed-8b:free gratis $0)",
                                        "Embedding backend: OpenRouter API (nemotron-3.5-embed-8b:free is $0 free)",
                                    )
                                } else {
                                    lang.t(
                                        "Backend embedding: Lokal offline (local-hash-v1) — isi OpenRouter key opsional untuk embedding neural",
                                        "Embedding backend: Local offline (local-hash-v1) — add an optional OpenRouter key for neural embeddings",
                                    )
                                };
                                ui.label(RichText::new(emb_note).font(theme::font_mono(11.0)).color(p.muted));
                            });
                            ui.end_row();

                            if or_mode {
                                ui.label(RichText::new(lang.t("Harga fallback ($/1M token):", "Fallback cost ($/1M tokens):")).font(theme::font_regular(12.5)).color(p.text_secondary));
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Input $");
                                    ui.add(egui::DragValue::new(&mut self.draft_settings.price_input_per_m).speed(0.05).range(0.0..=50.0));
                                    ui.label("Output $");
                                    ui.add(egui::DragValue::new(&mut self.draft_settings.price_output_per_m).speed(0.05).range(0.0..=100.0));
                                    ui.label(
                                        RichText::new(lang.t("(otomatis pakai biaya asli OpenRouter bila tersedia)", "(uses exact OpenRouter billing when reported)"))
                                            .font(theme::font_regular(11.0))
                                            .color(p.muted),
                                    );
                                });
                                ui.end_row();
                            }
                        });
                    });
                }

                SettingsTab::Pipeline => {
                    theme::full_width_card(ui, p, |ui| {
                        ui.label(RichText::new(lang.t("MediaVault, Pipeline & Triage", "MediaVault, Pipeline & Triage")).font(theme::font_semibold(15.0)).color(p.text));
                        ui.add_space(10.0);
                        egui::Grid::new("pipe_grid").num_columns(2).min_col_width(185.0).spacing([16.0, 12.0]).show(ui, |ui| {
                            ui.label(RichText::new(lang.t("Konkurensi worker & RPM:", "Workers & RPM limit:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(egui::DragValue::new(&mut self.draft_settings.fetch_workers).range(1..=8));
                                ui.label(lang.t("unduh  •", "fetch  •"));
                                ui.add(egui::DragValue::new(&mut self.draft_settings.classify_workers).range(1..=12));
                                ui.label(lang.t("AI  •  Maks RPM:", "AI  •  Max RPM:"));
                                ui.add(egui::DragValue::new(&mut self.draft_settings.requests_per_minute).range(1..=500));
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Kualitas video MediaVault:", "MediaVault video quality:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            egui::ComboBox::from_id_salt("vid_q")
                                .selected_text(&self.draft_settings.video_quality)
                                .show_ui(ui, |ui| {
                                    for q in ["360", "480", "720", "1080", "best"] {
                                        ui.selectable_value(&mut self.draft_settings.video_quality, q.into(), q);
                                    }
                                });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Batas upload media (MB):", "Media upload cap (MB):")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(egui::DragValue::new(&mut self.draft_settings.max_upload_mb).range(5..=100));
                                ui.checkbox(&mut self.draft_settings.keep_media, lang.t("Simpan media lokal setelah klasifikasi", "Keep local media after classification"));
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Folder media:", "Media folder:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                let w = (set_field_w).clamp(150.0, 400.0);
                                ui.add(TextEdit::singleline(&mut self.draft_settings.media_dir).desired_width(w));
                                if theme::anim_button(ui, "pick_mdir", lang.t("Pilih", "Browse"), Some(Icon::Folder), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                        self.draft_settings.media_dir = d.display().to_string();
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Folder Inbox otomatis:", "Auto Inbox folder:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                let w = (set_field_w).clamp(150.0, 400.0);
                                ui.add(TextEdit::singleline(&mut self.draft_settings.inbox_dir).desired_width(w));
                                if theme::anim_button(ui, "pick_idir", lang.t("Pilih", "Browse"), Some(Icon::Folder), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                        self.draft_settings.inbox_dir = d.display().to_string();
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Otomatisasi & triage:", "Automation & triage:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.draft_settings.watch_inbox, lang.t("Pantau folder Inbox", "Watch Inbox folder"));
                                ui.checkbox(&mut self.draft_settings.auto_start, lang.t("Mulai AI otomatis setelah impor", "Auto-start AI after import"));
                                ui.checkbox(
                                    &mut self.draft_settings.auto_skip_unavailable,
                                    lang.t("Otomatis arsipkan tautan dihapus (UNAVAILABLE_MEDIA)", "Auto-archive unavailable/deleted links"),
                                );
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Opsi impor:", "Import options:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.draft_settings.include_tiktok_likes, lang.t("Sertakan TikTok Like List", "Include TikTok Like List"));
                                ui.label(lang.t("Min huruf catatan WA:", "Min WhatsApp note chars:"));
                                ui.add(egui::DragValue::new(&mut self.draft_settings.whatsapp_min_text_len).range(1..=200));
                            });
                            ui.end_row();
                        });
                    });
                }

                SettingsTab::Integrations => {
                    theme::full_width_card(ui, p, |ui| {
                        ui.label(RichText::new(lang.t("Integrasi X API & Obsidian Vault", "X API & Obsidian Vault Integrations")).font(theme::font_semibold(15.0)).color(p.text));
                        ui.add_space(10.0);
                        egui::Grid::new("integ_grid").num_columns(2).min_col_width(185.0).spacing([16.0, 12.0]).show(ui, |ui| {
                            ui.label(RichText::new("X API OAuth 2.0 Client ID:").font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(TextEdit::singleline(&mut self.draft_settings.x_client_id).desired_width(set_field_w.min(260.0)));
                                ui.label(lang.t("Port callback:", "Callback port:"));
                                ui.add(egui::DragValue::new(&mut self.draft_settings.x_redirect_port).range(1024..=65535));
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Folder Obsidian Vault:", "Obsidian Vault folder:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                let w = (set_field_w).clamp(150.0, 400.0);
                                ui.add(
                                    TextEdit::singleline(&mut self.draft_settings.obsidian_vault_dir)
                                        .hint_text(lang.t("Opsional — kosongkan jika belum pakai Obsidian", "Optional — leave blank if not using Obsidian"))
                                        .desired_width(w),
                                );
                                if theme::anim_button(ui, "pick_obs_set", lang.t("Pilih", "Browse"), Some(Icon::Folder), BtnVariant::Secondary, 28.0, true, false, p).clicked() {
                                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                        self.draft_settings.obsidian_vault_dir = d.display().to_string();
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new(lang.t("Opsi Obsidian Sync:", "Obsidian Sync options:")).font(theme::font_regular(12.5)).color(p.text_secondary));
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Subfolder:");
                                ui.add(TextEdit::singleline(&mut self.draft_settings.obsidian_subfolder).desired_width(set_field_w.min(160.0)));
                                ui.checkbox(&mut self.draft_settings.obsidian_auto_sync, "Auto-sync");
                                ui.checkbox(&mut self.draft_settings.obsidian_create_entity_notes, lang.t("Halaman Entitas", "Entity pages"));
                                ui.checkbox(&mut self.draft_settings.obsidian_copy_media, lang.t("Salin media", "Copy media"));
                            });
                            ui.end_row();
                        });
                    });
                }
            }

            ui.add_space(16.0);
            if theme::anim_button(ui, "save_all_set", lang.t("Simpan semua pengaturan", "Save all settings"), Some(Icon::Check), BtnVariant::Primary, 36.0, true, false, p).clicked() {
                if self.apply_settings_draft() {
                    self.push_toast(false, lang.t("Pengaturan disimpan", "Settings saved"));
                }
            }
        });
    }
}

fn detail_row(ui: &mut Ui, p: &Palette, label: &str, val: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{label}:")).font(theme::font_semibold(12.0)).color(p.muted));
        ui.add(egui::Label::new(RichText::new(val).font(theme::font_regular(12.5)).color(p.text)).wrap());
    });
}

fn fmt_num(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_ts(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%d/%m %H:%M:%S").to_string())
        .unwrap_or_else(|| "-".into())
}

fn fmt_date_short(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%d %b %Y").to_string())
        .unwrap_or_else(|| "-".into())
}

fn fmt_datetime(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%d %b %Y, %H:%M").to_string())
        .unwrap_or_else(|| "-".into())
}

/// Truncates text cleanly at a word boundary and appends `…`.
fn truncate_words(s: &str, max_chars: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let slice: String = clean.chars().take(max_chars).collect();
    if let Some(pos) = slice.rfind(' ') {
        if pos > max_chars / 2 {
            return format!("{}…", slice[..pos].trim_end_matches([',', '.', ';', ':']));
        }
    }
    format!("{slice}…")
}

/// Returns the first local image file path for a bookmark without doing per-frame disk `stat()`.
/// Missing files are discovered lazily once off-thread when decoding thumbnails.
fn first_local_image(it: &Item) -> Option<String> {
    it.local_media
        .iter()
        .find(|p| bm_core::model::mime_for_path(p).starts_with("image/"))
        .cloned()
}

/// Decodes and downscales a local image file off the UI thread for instant preview rendering.
fn load_preview_color_image(path: &str, max_dim: u32) -> Option<egui::ColorImage> {
    let img = image::open(path).ok()?;
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.thumbnail(max_dim, max_dim)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    ))
}

fn active_escalation_model(s: &Settings) -> String {
    if s.use_antigravity() {
        if s.antigravity_escalation_model.trim().is_empty() {
            s.antigravity_model.clone()
        } else {
            s.antigravity_escalation_model.clone()
        }
    } else {
        s.escalation_model.clone()
    }
}

fn short_model_label(model: &str) -> String {
    let tail = model.rsplit('/').next().unwrap_or(model).trim();
    let lower = tail.to_ascii_lowercase();
    if lower.starts_with("gemini") {
        "Gemini".into()
    } else if lower.starts_with("gpt-") {
        tail.to_string()
    } else if tail.chars().count() > 18 {
        format!("{}…", tail.chars().take(17).collect::<String>())
    } else if tail.is_empty() {
        "Eskalasi".into()
    } else {
        tail.to_string()
    }
}

fn open_path_in_explorer(target: &str) {
    let _ = x_api::open_local_path(target);
}
