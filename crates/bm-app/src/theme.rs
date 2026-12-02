//! Precision Software Craft Design System for BookmarkMaster (Linear-inspired Style B):
//! - Eye-comfortable Deep Carbon Dark Mode (zero harsh pure-black glare)
//! - Layered Cool Mist & Crisp Paper Light Mode (unmistakable card depth, never plain white)
//! - Signature Linear Indigo accent (#5e6ad2 dark / #4f5bd5 light)
//! - Windows 11 seamless DWM titlebar & rounded corners
//! - Crisp Windows Segoe UI Regular + Semibold + Cascadia Mono tabular figures
//! - Uniform 16px 1.5px-stroke pure-vector icon set & segmented controls

use std::time::Duration;

use egui::{
    epaint::Shadow, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Margin, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};

// ============================================================================
// Windows 11 Seamless DWM Titlebar Integration
// ============================================================================

#[cfg(windows)]
mod win_dwm {
    use egui::Color32;
    use std::ffi::c_void;

    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;
    const DWMWCP_ROUND: u32 = 2;

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetActiveWindow() -> *mut c_void;
    }

    fn colorref(c: Color32) -> u32 {
        (c.r() as u32) | ((c.g() as u32) << 8) | ((c.b() as u32) << 16)
    }

    pub fn sync_titlebar(dark: bool, caption: Color32, text: Color32, border: Color32) {
        unsafe {
            let hwnd = GetActiveWindow();
            if hwnd.is_null() {
                return;
            }
            let dark_val: u32 = if dark { 1 } else { 0 };
            let transitions_disabled: u32 = 0;
            let corner_pref: u32 = DWMWCP_ROUND;
            let cap_val = colorref(caption);
            let txt_val = colorref(text);
            let brd_val = colorref(border);

            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, (&transitions_disabled as *const u32).cast(), 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&corner_pref as *const u32).cast(), 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark_val as *const u32).cast(), 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&cap_val as *const u32).cast(), 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, (&txt_val as *const u32).cast(), 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&brd_val as *const u32).cast(), 4);
        }
    }
}

pub fn sync_window_chrome(p: &Palette) {
    #[cfg(windows)]
    win_dwm::sync_titlebar(p.dark, p.sidebar, p.text, p.border);
    #[cfg(not(windows))]
    let _ = p;
}

// ============================================================================
// Typography (Segoe UI Regular + Semibold)
// ============================================================================

pub fn install_modern_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut fallbacks: Vec<String> = Vec::new();
    #[cfg(windows)]
    {
        for path in [
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\SegUIVar.ttf",
        ] {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert("ui_regular".into(), FontData::from_owned(bytes).into());
                if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
                    fam.insert(0, "ui_regular".into());
                }
                break;
            }
        }
        for path in [
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
        ] {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert("ui_semibold".into(), FontData::from_owned(bytes).into());
                fonts.families.insert(
                    FontFamily::Name("semibold".into()),
                    vec!["ui_semibold".into(), "ui_regular".into()],
                );
                break;
            }
        }

        for path in [
            r"C:\Windows\Fonts\CascadiaMono.ttf",
            r"C:\Windows\Fonts\consola.ttf",
        ] {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert("ui_mono".into(), FontData::from_owned(bytes).into());
                if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
                    fam.insert(0, "ui_mono".into());
                }
                break;
            }
        }

        // Load Windows CJK (Mandarin, Japanese, Korean), Symbol, and Emoji fallback fonts
        // so non-Latin bookmarks never render as missing-glyph boxes (□).
        let fallback_groups: &[(&str, &[&str])] = &[
            ("cjk_sc", &[r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simsun.ttc"]),
            ("cjk_jp", &[r"C:\Windows\Fonts\YuGothR.ttc", r"C:\Windows\Fonts\msgothic.ttc"]),
            ("cjk_kr", &[r"C:\Windows\Fonts\malgun.ttf"]),
            ("win_sym", &[r"C:\Windows\Fonts\seguisym.ttf"]),
            ("win_emoji", &[r"C:\Windows\Fonts\seguiemj.ttf"]),
        ];
        for (name, candidates) in fallback_groups {
            for path in *candidates {
                if let Ok(bytes) = std::fs::read(path) {
                    fonts
                        .font_data
                        .insert((*name).into(), FontData::from_owned(bytes).into());
                    fallbacks.push((*name).into());
                    break;
                }
            }
        }
    }

    if !fonts.families.contains_key(&FontFamily::Name("semibold".into())) {
        let fb = fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        fonts.families.insert(FontFamily::Name("semibold".into()), fb);
    }

    for fam_key in [FontFamily::Proportional, FontFamily::Name("semibold".into())] {
        if let Some(list) = fonts.families.get_mut(&fam_key) {
            for fb in &fallbacks {
                if !list.contains(fb) {
                    list.push(fb.clone());
                }
            }
        }
    }

    ctx.set_fonts(fonts);
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

// ============================================================================
// Palette (Eye-Comfortable Deep Carbon Dark + Layered Cool Mist Light)
// ============================================================================

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_elevated: Color32,
    pub input_bg: Color32,
    pub inset: Color32,
    pub border: Color32,
    pub border_hover: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub accent_border: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub err: Color32,
    pub err_soft: Color32,
    pub info: Color32,
    pub info_soft: Color32,
}

impl Palette {
    pub fn for_mode(dark: bool) -> Self {
        if dark {
            // Eye-comfortable Linear Deep Carbon: stepped blue-charcoal neutrals, soft ink, zero harsh glare
            Self {
                dark: true,
                bg: Color32::from_rgb(17, 19, 24),                // #111318
                sidebar: Color32::from_rgb(12, 14, 18),           // #0c0e12
                surface: Color32::from_rgb(23, 26, 34),           // #171a22
                surface_hover: Color32::from_rgb(31, 36, 48),     // #1f2430
                surface_elevated: Color32::from_rgb(34, 40, 54),  // #222836
                input_bg: Color32::from_rgb(14, 16, 21),          // #0e1015
                inset: Color32::from_rgb(29, 34, 45),             // #1d222d
                border: Color32::from_rgb(38, 43, 54),            // #262b36
                border_hover: Color32::from_rgb(54, 61, 77),      // #363d4d
                text: Color32::from_rgb(237, 240, 245),           // #edf0f5
                text_secondary: Color32::from_rgb(161, 170, 185), // #a1aab9
                muted: Color32::from_rgb(111, 120, 138),          // #6f788a
                accent: Color32::from_rgb(94, 106, 210),          // #5e6ad2 Linear Indigo
                accent_hover: Color32::from_rgb(117, 130, 234),   // #7582ea
                accent_soft: Color32::from_rgba_unmultiplied(94, 106, 210, 34),
                accent_border: Color32::from_rgba_unmultiplied(117, 130, 234, 105),
                ok: Color32::from_rgb(61, 214, 140),              // #3dd68c
                ok_soft: Color32::from_rgba_unmultiplied(61, 214, 140, 26),
                warn: Color32::from_rgb(232, 179, 73),            // #e8b349
                warn_soft: Color32::from_rgba_unmultiplied(232, 179, 73, 26),
                err: Color32::from_rgb(235, 92, 95),              // #eb5c5f
                err_soft: Color32::from_rgba_unmultiplied(235, 92, 95, 28),
                info: Color32::from_rgb(82, 168, 255),            // #52a8ff
                info_soft: Color32::from_rgba_unmultiplied(82, 168, 255, 26),
            }
        } else {
            // Layered Cool Mist & Crisp Paper Light: unmistakable 3-tier depth (Slate rail -> Mist canvas -> White cards)
            Self {
                dark: false,
                bg: Color32::from_rgb(237, 241, 247),             // #edf1f7 Cool Mist canvas
                sidebar: Color32::from_rgb(226, 231, 240),        // #e2e7f0 Slate rail
                surface: Color32::from_rgb(255, 255, 255),        // #ffffff Crisp elevated card
                surface_hover: Color32::from_rgb(245, 247, 251),  // #f5f7fb
                surface_elevated: Color32::from_rgb(255, 255, 255),
                input_bg: Color32::from_rgb(247, 249, 252),       // #f7f9fc
                inset: Color32::from_rgb(223, 229, 240),          // #dfe5f0
                border: Color32::from_rgb(204, 213, 227),         // #ccd5e3 Crisp slate hairline
                border_hover: Color32::from_rgb(164, 178, 201),   // #a4b2c9
                text: Color32::from_rgb(15, 23, 42),              // #0f172a Slate 900
                text_secondary: Color32::from_rgb(62, 76, 99),    // #3e4c63
                muted: Color32::from_rgb(100, 116, 139),          // #64748b
                accent: Color32::from_rgb(79, 91, 213),           // #4f5bd5 Linear Indigo Light
                accent_hover: Color32::from_rgb(63, 75, 196),     // #3f4bc4
                accent_soft: Color32::from_rgba_unmultiplied(79, 91, 213, 24),
                accent_border: Color32::from_rgba_unmultiplied(79, 91, 213, 96),
                ok: Color32::from_rgb(21, 128, 61),               // #15803d
                ok_soft: Color32::from_rgba_unmultiplied(21, 128, 61, 22),
                warn: Color32::from_rgb(180, 83, 9),              // #b45309
                warn_soft: Color32::from_rgba_unmultiplied(180, 83, 9, 22),
                err: Color32::from_rgb(220, 38, 38),              // #dc2626
                err_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 22),
                info: Color32::from_rgb(3, 105, 161),             // #0369a1
                info_soft: Color32::from_rgba_unmultiplied(3, 105, 161, 22),
            }
        }
    }

    pub fn source_color(&self, src: &str) -> Color32 {
        match src {
            "tiktok" => if self.dark { Color32::from_rgb(45, 212, 191) } else { Color32::from_rgb(13, 148, 136) },
            "instagram" => if self.dark { Color32::from_rgb(232, 121, 162) } else { Color32::from_rgb(190, 24, 93) },
            "x" => if self.dark { Color32::from_rgb(180, 180, 186) } else { Color32::from_rgb(38, 38, 42) },
            "whatsapp" => if self.dark { Color32::from_rgb(76, 195, 138) } else { Color32::from_rgb(22, 163, 74) },
            _ => self.muted,
        }
    }

    pub fn status_colors(&self, status: &str) -> (Color32, Color32) {
        match status {
            "done" => (self.ok, self.ok_soft),
            "failed" => (self.err, self.err_soft),
            "fetching" | "classifying" => (self.info, self.info_soft),
            "pending" | "ready" => (self.warn, self.warn_soft),
            "skipped" => (self.muted, self.inset),
            _ => (self.muted, self.inset),
        }
    }

    /// Single-accent chart hierarchy: leading bar gets the accent, remaining rows step through
    /// quiet neutral tones (no rainbow bar soup).
    pub fn chart_color(&self, idx: usize) -> Color32 {
        if idx == 0 {
            return self.accent;
        }
        if self.dark {
            match idx % 5 {
                1 => Color32::from_rgb(92, 92, 100),
                2 => Color32::from_rgb(76, 76, 84),
                3 => Color32::from_rgb(64, 64, 72),
                4 => Color32::from_rgb(56, 56, 62),
                _ => Color32::from_rgb(84, 84, 92),
            }
        } else {
            match idx % 5 {
                1 => Color32::from_rgb(115, 115, 122),
                2 => Color32::from_rgb(142, 142, 150),
                3 => Color32::from_rgb(168, 168, 175),
                4 => Color32::from_rgb(188, 188, 194),
                _ => Color32::from_rgb(128, 128, 136),
            }
        }
    }
}

pub fn apply_theme(ctx: &egui::Context, p: &Palette) {
    let mut visuals = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface_elevated;
    visuals.extreme_bg_color = p.input_bg;
    visuals.faint_bg_color = p.inset;
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.window_stroke = Stroke::new(1.0, p.border_hover);
    visuals.window_shadow = Shadow {
        offset: [0, 14],
        blur: 32,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if p.dark { 150 } else { 38 }),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 20,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if p.dark { 120 } else { 30 }),
    };
    visuals.menu_corner_radius = CornerRadius::same(10);

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_secondary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.input_bg;
    visuals.widgets.inactive.weak_bg_fill = p.inset;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_hover);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = p.surface_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent_border);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.combo_width = 152.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;
    style.animation_time = 0.16;
    ctx.set_style(style);

    sync_window_chrome(p);
}

// ============================================================================
// Color & Ambient Helpers
// ============================================================================

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

/// Intentionally a no-op: per heydamir/unslop, desktop surfaces stay clean neutral graphite
/// without radial color washes or purple blobs behind content.
pub fn draw_ambient_glow(_painter: &Painter, _rect: Rect, _p: &Palette) {}

// ============================================================================
// Crisp Pure-Vector Icon Set (Zero Missing-Glyph Boxes)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Icon {
    Dashboard,
    Bookmark,
    Sparkles,
    Upload,
    Activity,
    Settings,
    Play,
    Pause,
    Refresh,
    Folder,
    Search,
    Download,
    ExternalLink,
    Trash,
    Sun,
    Moon,
    Check,
    Alert,
    Key,
    SidebarToggle,
    Link,
    Globe,
    Archive,
}

pub fn draw_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.44;
    let sw = (rect.width() * 0.12).clamp(1.3, 2.0);
    let st = Stroke::new(sw, color);

    match icon {
        Icon::Dashboard => {
            let g = r * 0.18;
            let s = r - g;
            for (dx, dy) in [(-r, -r), (g, -r), (-r, g), (g, g)] {
                let b = Rect::from_min_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(s));
                painter.rect_stroke(b, CornerRadius::same(2), st, StrokeKind::Middle);
            }
        }
        Icon::Bookmark => {
            let pts = vec![
                Pos2::new(c.x - r * 0.65, c.y - r * 0.9),
                Pos2::new(c.x + r * 0.65, c.y - r * 0.9),
                Pos2::new(c.x + r * 0.65, c.y + r * 0.9),
                Pos2::new(c.x, c.y + r * 0.35),
                Pos2::new(c.x - r * 0.65, c.y + r * 0.9),
                Pos2::new(c.x - r * 0.65, c.y - r * 0.9),
            ];
            painter.add(Shape::line(pts, st));
        }
        Icon::Sparkles => {
            // 4-point star
            let pts = vec![
                Pos2::new(c.x, c.y - r),
                Pos2::new(c.x + r * 0.28, c.y - r * 0.28),
                Pos2::new(c.x + r, c.y),
                Pos2::new(c.x + r * 0.28, c.y + r * 0.28),
                Pos2::new(c.x, c.y + r),
                Pos2::new(c.x - r * 0.28, c.y + r * 0.28),
                Pos2::new(c.x - r, c.y),
                Pos2::new(c.x - r * 0.28, c.y - r * 0.28),
                Pos2::new(c.x, c.y - r),
            ];
            painter.add(Shape::line(pts, st));
        }
        Icon::Upload => {
            painter.line_segment([Pos2::new(c.x, c.y + r * 0.35), Pos2::new(c.x, c.y - r * 0.8)], st);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.55, c.y - r * 0.25),
                    Pos2::new(c.x, c.y - r * 0.8),
                    Pos2::new(c.x + r * 0.55, c.y - r * 0.25),
                ],
                st,
            ));
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.85, c.y + r * 0.35),
                    Pos2::new(c.x - r * 0.85, c.y + r * 0.85),
                    Pos2::new(c.x + r * 0.85, c.y + r * 0.85),
                    Pos2::new(c.x + r * 0.85, c.y + r * 0.35),
                ],
                st,
            ));
        }
        Icon::Activity => {
            let pts = vec![
                Pos2::new(c.x - r, c.y),
                Pos2::new(c.x - r * 0.45, c.y),
                Pos2::new(c.x - r * 0.15, c.y - r * 0.8),
                Pos2::new(c.x + r * 0.2, c.y + r * 0.75),
                Pos2::new(c.x + r * 0.5, c.y),
                Pos2::new(c.x + r, c.y),
            ];
            painter.add(Shape::line(pts, st));
        }
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.42, st);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * r * 0.65, c.y + a.sin() * r * 0.65),
                        Pos2::new(c.x + a.cos() * r * 0.98, c.y + a.sin() * r * 0.98),
                    ],
                    st,
                );
            }
        }
        Icon::Play => {
            let pts = vec![
                Pos2::new(c.x - r * 0.5, c.y - r * 0.75),
                Pos2::new(c.x + r * 0.8, c.y),
                Pos2::new(c.x - r * 0.5, c.y + r * 0.75),
            ];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Pause => {
            let w = r * 0.36;
            let h = r * 1.4;
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(c.x - r * 0.38, c.y), Vec2::new(w, h)),
                CornerRadius::same(1),
                color,
            );
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(c.x + r * 0.38, c.y), Vec2::new(w, h)),
                CornerRadius::same(1),
                color,
            );
        }
        Icon::Refresh => {
            let mut pts = Vec::with_capacity(14);
            for i in 0..=12 {
                let a = -0.5 + (i as f32 / 12.0) * std::f32::consts::PI * 1.55;
                pts.push(Pos2::new(c.x + a.cos() * r * 0.78, c.y + a.sin() * r * 0.78));
            }
            painter.add(Shape::line(pts, st));
            let tip = Pos2::new(c.x + r * 0.72, c.y - r * 0.42);
            painter.add(Shape::line(
                vec![
                    Pos2::new(tip.x - r * 0.45, tip.y + r * 0.05),
                    tip,
                    Pos2::new(tip.x + r * 0.05, tip.y - r * 0.45),
                ],
                st,
            ));
        }
        Icon::Folder => {
            let pts = vec![
                Pos2::new(c.x - r * 0.9, c.y - r * 0.65),
                Pos2::new(c.x - r * 0.2, c.y - r * 0.65),
                Pos2::new(c.x, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.9, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.9, c.y + r * 0.72),
                Pos2::new(c.x - r * 0.9, c.y + r * 0.72),
                Pos2::new(c.x - r * 0.9, c.y - r * 0.65),
            ];
            painter.add(Shape::line(pts, st));
        }
        Icon::Search => {
            let oc = Pos2::new(c.x - r * 0.18, c.y - r * 0.18);
            painter.circle_stroke(oc, r * 0.58, st);
            painter.line_segment(
                [
                    Pos2::new(oc.x + r * 0.42, oc.y + r * 0.42),
                    Pos2::new(c.x + r * 0.85, c.y + r * 0.85),
                ],
                st,
            );
        }
        Icon::Download => {
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.8), Pos2::new(c.x, c.y + r * 0.35)], st);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.5, c.y - r * 0.1),
                    Pos2::new(c.x, c.y + r * 0.4),
                    Pos2::new(c.x + r * 0.5, c.y - r * 0.1),
                ],
                st,
            ));
            painter.line_segment([Pos2::new(c.x - r * 0.8, c.y + r * 0.8), Pos2::new(c.x + r * 0.8, c.y + r * 0.8)], st);
        }
        Icon::ExternalLink => {
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x + r * 0.15, c.y - r * 0.75),
                    Pos2::new(c.x + r * 0.78, c.y - r * 0.75),
                    Pos2::new(c.x + r * 0.78, c.y - r * 0.15),
                ],
                st,
            ));
            painter.line_segment([Pos2::new(c.x - r * 0.1, c.y + r * 0.1), Pos2::new(c.x + r * 0.75, c.y - r * 0.75)], st);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.1, c.y - r * 0.65),
                    Pos2::new(c.x - r * 0.75, c.y - r * 0.65),
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.75),
                    Pos2::new(c.x + r * 0.65, c.y + r * 0.75),
                    Pos2::new(c.x + r * 0.65, c.y + r * 0.1),
                ],
                st,
            ));
        }
        Icon::Trash => {
            painter.line_segment([Pos2::new(c.x - r * 0.8, c.y - r * 0.55), Pos2::new(c.x + r * 0.8, c.y - r * 0.55)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.3, c.y - r * 0.85), Pos2::new(c.x + r * 0.3, c.y - r * 0.85)], st);
            let box_r = Rect::from_min_max(
                Pos2::new(c.x - r * 0.6, c.y - r * 0.55),
                Pos2::new(c.x + r * 0.6, c.y + r * 0.82),
            );
            painter.rect_stroke(box_r, CornerRadius::same(2), st, StrokeKind::Middle);
        }
        Icon::Sun => {
            painter.circle_stroke(c, r * 0.44, st);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * r * 0.72, c.y + a.sin() * r * 0.72),
                        Pos2::new(c.x + a.cos() * r * 0.98, c.y + a.sin() * r * 0.98),
                    ],
                    st,
                );
            }
        }
        Icon::Moon => {
            let mut pts = Vec::with_capacity(14);
            for i in 0..=12 {
                let a = 0.6 + (i as f32 / 12.0) * std::f32::consts::PI * 1.45;
                pts.push(Pos2::new(c.x + a.cos() * r * 0.8, c.y + a.sin() * r * 0.8));
            }
            painter.add(Shape::line(pts, st));
        }
        Icon::Check => {
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.05),
                    Pos2::new(c.x - r * 0.15, c.y + r * 0.65),
                    Pos2::new(c.x + r * 0.8, c.y - r * 0.55),
                ],
                st,
            ));
        }
        Icon::Alert => {
            let pts = vec![
                Pos2::new(c.x, c.y - r * 0.88),
                Pos2::new(c.x + r * 0.88, c.y + r * 0.75),
                Pos2::new(c.x - r * 0.88, c.y + r * 0.75),
                Pos2::new(c.x, c.y - r * 0.88),
            ];
            painter.add(Shape::line(pts, st));
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.25), Pos2::new(c.x, c.y + r * 0.25)], st);
            painter.circle_filled(Pos2::new(c.x, c.y + r * 0.52), sw * 0.65, color);
        }
        Icon::Key => {
            painter.circle_stroke(Pos2::new(c.x - r * 0.4, c.y), r * 0.42, st);
            painter.line_segment([Pos2::new(c.x + r * 0.02, c.y), Pos2::new(c.x + r * 0.9, c.y)], st);
            painter.line_segment([Pos2::new(c.x + r * 0.6, c.y), Pos2::new(c.x + r * 0.6, c.y + r * 0.4)], st);
            painter.line_segment([Pos2::new(c.x + r * 0.88, c.y), Pos2::new(c.x + r * 0.88, c.y + r * 0.35)], st);
        }
        Icon::SidebarToggle => {
            let b = Rect::from_center_size(c, Vec2::splat(r * 1.75));
            painter.rect_stroke(b, CornerRadius::same(2), st, StrokeKind::Middle);
            painter.line_segment([Pos2::new(b.left() + b.width() * 0.35, b.top()), Pos2::new(b.left() + b.width() * 0.35, b.bottom())], st);
        }
        Icon::Link => {
            let b1 = Rect::from_center_size(Pos2::new(c.x - r * 0.32, c.y), Vec2::new(r * 0.95, r * 0.62));
            let b2 = Rect::from_center_size(Pos2::new(c.x + r * 0.32, c.y), Vec2::new(r * 0.95, r * 0.62));
            painter.rect_stroke(b1, CornerRadius::same(4), st, StrokeKind::Middle);
            painter.rect_stroke(b2, CornerRadius::same(4), st, StrokeKind::Middle);
        }
        Icon::Globe => {
            painter.circle_stroke(c, r * 0.85, st);
            painter.line_segment([Pos2::new(c.x - r * 0.85, c.y), Pos2::new(c.x + r * 0.85, c.y)], st);
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.85), Pos2::new(c.x, c.y + r * 0.85)], st);
            let inner = Rect::from_center_size(c, Vec2::new(r * 0.92, r * 1.65));
            painter.rect_stroke(inner, CornerRadius::same((r * 0.45) as u8), st, StrokeKind::Middle);
        }
        Icon::Archive => {
            let lid = Rect::from_min_max(
                Pos2::new(c.x - r * 0.9, c.y - r * 0.78),
                Pos2::new(c.x + r * 0.9, c.y - r * 0.35),
            );
            let box_r = Rect::from_min_max(
                Pos2::new(c.x - r * 0.75, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.75, c.y + r * 0.78),
            );
            painter.rect_stroke(lid, CornerRadius::same(2), st, StrokeKind::Middle);
            painter.rect_stroke(box_r, CornerRadius::same(2), st, StrokeKind::Middle);
            painter.line_segment([Pos2::new(c.x - r * 0.32, c.y + r * 0.12), Pos2::new(c.x + r * 0.32, c.y + r * 0.12)], st);
        }
    }
}

/// Flat archival brand mark matching `assets/icon.ico` (no glow, no gradient tile).
pub fn draw_brand_mark(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
    let painter = ui.painter();
    let tile_bg = if p.dark { Color32::from_rgb(28, 28, 31) } else { Color32::from_rgb(23, 23, 23) };
    painter.rect_filled(rect, CornerRadius::same(7), tile_bg);
    painter.rect_stroke(rect, CornerRadius::same(7), Stroke::new(1.0, p.border_hover), StrokeKind::Inside);

    // Steel-blue index tab behind top-right shoulder
    let c = rect.center();
    let tab = Rect::from_center_size(Pos2::new(c.x + 4.5, c.y - 6.0), Vec2::new(7.5, 4.5));
    painter.rect_filled(tab, CornerRadius::same(2), p.accent);

    // Crisp off-white archival bookmark ribbon
    let rib_col = Color32::from_rgb(237, 237, 237);
    let pts = [
        Pos2::new(c.x - 5.5, c.y - 7.0),
        Pos2::new(c.x + 4.0, c.y - 7.0),
        Pos2::new(c.x + 4.0, c.y + 7.5),
        Pos2::new(c.x - 0.75, c.y + 3.2),
        Pos2::new(c.x - 5.5, c.y + 7.5),
    ];
    painter.add(Shape::convex_polygon(
        vec![pts[0], pts[1], pts[2], pts[3]],
        rib_col,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![pts[0], pts[3], pts[4]],
        rib_col,
        Stroke::NONE,
    ));
    // Signature 1.5px cobalt index rule inside ribbon
    painter.line_segment(
        [Pos2::new(c.x - 3.2, c.y - 2.4), Pos2::new(c.x + 1.8, c.y - 2.4)],
        Stroke::new(1.6, p.accent),
    );
}

// ============================================================================
// Animated Components
// ============================================================================

pub fn draw_spinner(painter: &Painter, center: Pos2, radius: f32, color: Color32, time: f64) {
    let base = (time as f32 * 5.2) % std::f32::consts::TAU;
    let segs = 16;
    let arc = std::f32::consts::PI * 1.35;
    let mut pts = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let a = base + (i as f32 / segs as f32) * arc;
        pts.push(Pos2::new(center.x + a.cos() * radius, center.y + a.sin() * radius));
    }
    painter.circle_stroke(center, radius, Stroke::new(2.0, with_alpha(color, 45)));
    painter.add(Shape::line(pts, Stroke::new(2.2, color)));
}

pub fn draw_pulsing_dot(painter: &Painter, center: Pos2, color: Color32, time: f64) {
    let pulse = ((time * 2.8).sin() * 0.5 + 0.5) as f32;
    let halo_r = 3.2 + pulse * 3.8;
    let halo_a = ((1.0 - pulse) * 95.0) as u8;
    painter.circle_filled(center, halo_r, with_alpha(color, halo_a));
    painter.circle_filled(center, 3.2, color);
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum BtnVariant {
    Primary,
    Secondary,
    Ghost,
    AccentGhost,
    GoodSolid,
    WarnSolid,
    DangerGhost,
}

#[allow(clippy::too_many_arguments)]
pub fn anim_button(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    icon: Option<Icon>,
    variant: BtnVariant,
    height: f32,
    enabled: bool,
    loading: bool,
    p: &Palette,
) -> Response {
    let font = font_semibold(12.5);
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    let icon_w = if icon.is_some() || loading { 14.0 } else { 0.0 };
    let gap = if text_w > 0.0 && icon_w > 0.0 { 7.0 } else { 0.0 };
    let pad_x = if label.is_empty() { 9.0 } else { 13.0 };
    let width = pad_x * 2.0 + icon_w + gap + text_w;

    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let anim_id = ui.make_persistent_id(id_salt);
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(anim_id.with("h"), enabled && resp.hovered(), 0.14);
    let press_t = ui
        .ctx()
        .animate_bool_with_time(anim_id.with("p"), enabled && resp.is_pointer_button_down_on(), 0.08);

    let (bg_base, bg_hov, fg_base, fg_hov, brd_base, brd_hov) = match variant {
        // Linear Signature Primary: Indigo solid with crisp white ink + top specular rim
        BtnVariant::Primary => (
            p.accent,
            p.accent_hover,
            Color32::WHITE,
            Color32::WHITE,
            with_alpha(Color32::WHITE, if p.dark { 28 } else { 20 }),
            with_alpha(Color32::WHITE, if p.dark { 46 } else { 32 }),
        ),
        BtnVariant::GoodSolid => (
            Color32::from_rgb(22, 163, 74),
            Color32::from_rgb(21, 128, 61),
            Color32::WHITE,
            Color32::WHITE,
            with_alpha(Color32::WHITE, 24),
            with_alpha(Color32::WHITE, 36),
        ),
        BtnVariant::WarnSolid => (
            Color32::from_rgb(202, 138, 4),
            Color32::from_rgb(161, 98, 7),
            Color32::WHITE,
            Color32::WHITE,
            with_alpha(Color32::WHITE, 24),
            with_alpha(Color32::WHITE, 36),
        ),
        BtnVariant::Secondary => (
            if p.dark { p.inset } else { p.surface },
            if p.dark { p.surface_hover } else { p.surface_hover },
            p.text_secondary,
            p.text,
            p.border,
            p.border_hover,
        ),
        BtnVariant::Ghost => (
            Color32::TRANSPARENT,
            if p.dark { p.inset } else { with_alpha(p.inset, 190) },
            p.muted,
            p.text,
            Color32::TRANSPARENT,
            p.border,
        ),
        BtnVariant::AccentGhost => (
            p.accent_soft,
            with_alpha(p.accent, if p.dark { 52 } else { 34 }),
            if p.dark { Color32::from_rgb(174, 184, 255) } else { p.accent },
            if p.dark { Color32::WHITE } else { p.accent_hover },
            p.accent_border,
            p.accent,
        ),
        BtnVariant::DangerGhost => (
            Color32::TRANSPARENT,
            p.err_soft,
            p.muted,
            p.err,
            Color32::TRANSPARENT,
            with_alpha(p.err, 90),
        ),
    };

    let mut bg = lerp_color(bg_base, bg_hov, hover_t);
    let mut fg = lerp_color(fg_base, fg_hov, hover_t);
    let brd = lerp_color(brd_base, brd_hov, hover_t);
    if !enabled {
        bg = with_alpha(bg, (bg.a() as f32 * 0.45) as u8);
        fg = with_alpha(fg, (fg.a() as f32 * 0.45) as u8);
    }

    let draw_rect = rect.shrink(press_t * 0.5);
    let painter = ui.painter();
    painter.rect_filled(draw_rect, CornerRadius::same(8), bg);
    if brd.a() > 0 {
        painter.rect_stroke(draw_rect, CornerRadius::same(8), Stroke::new(1.0, brd), StrokeKind::Inside);
    }
    // Subtle 1px top inset highlight for Linear-style tactile depth
    if enabled && matches!(variant, BtnVariant::Primary | BtnVariant::Secondary | BtnVariant::GoodSolid | BtnVariant::WarnSolid) {
        let rim_alpha = match variant {
            BtnVariant::Primary | BtnVariant::GoodSolid | BtnVariant::WarnSolid => 42,
            BtnVariant::Secondary if p.dark => 22,
            _ => 0,
        };
        if rim_alpha > 0 {
            painter.line_segment(
                [
                    Pos2::new(draw_rect.left() + 6.0, draw_rect.top() + 0.9),
                    Pos2::new(draw_rect.right() - 6.0, draw_rect.top() + 0.9),
                ],
                Stroke::new(1.0, with_alpha(Color32::WHITE, rim_alpha)),
            );
        }
    }

    let content_w = icon_w + gap + text_w;
    let mut x = draw_rect.center().x - content_w * 0.5;
    if loading {
        let t = ui.input(|i| i.time);
        draw_spinner(painter, Pos2::new(x + 7.0, draw_rect.center().y), 5.5, fg, t);
        ui.ctx().request_repaint();
        x += icon_w + gap;
    } else if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(x + 7.0, draw_rect.center().y), Vec2::splat(13.5));
        draw_icon(painter, ir, ic, fg);
        x += icon_w + gap;
    }
    if !label.is_empty() {
        painter.text(Pos2::new(x, draw_rect.center().y), Align2::LEFT_CENTER, label, font, fg);
    }
    resp
}

/// Sleek sidebar nav item supporting both expanded label mode and compact icon-rail mode.
#[allow(clippy::too_many_arguments)]
pub fn sidebar_nav_item(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    icon: Icon,
    label: &str,
    badge: Option<(String, Color32)>,
    active: bool,
    compact: bool,
    p: &Palette,
) -> Response {
    let w = ui.available_width();
    let h = 36.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let aid = ui.make_persistent_id(id_salt);
    let hov = ui.ctx().animate_bool_with_time(aid.with("h"), !active && resp.hovered(), 0.13);
    let act = ui.ctx().animate_bool_with_time(aid.with("a"), active, 0.15);

    // Linear-style active state: elevated surface pill + crisp hairline + 2.5px left accent rail
    let active_bg = if p.dark { p.inset } else { p.surface };
    let hover_bg = if p.dark { with_alpha(p.inset, 145) } else { with_alpha(p.surface, 175) };
    let bg = if act > 0.01 {
        lerp_color(Color32::TRANSPARENT, active_bg, act)
    } else {
        lerp_color(Color32::TRANSPARENT, hover_bg, hov)
    };
    let fg = if active {
        p.text
    } else {
        lerp_color(p.text_secondary, p.text, hov)
    };
    let ic_col = if active {
        p.accent
    } else {
        lerp_color(p.muted, p.text_secondary, hov)
    };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), bg);
    if act > 0.05 {
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, with_alpha(p.border_hover, (act * if p.dark { 200.0 } else { 220.0 }) as u8)),
            StrokeKind::Inside,
        );
        // Signature 2.5px left Linear accent indicator
        let bar_h = 16.0 * act;
        let bar_r = Rect::from_min_size(
            Pos2::new(rect.left() + 2.0, rect.center().y - bar_h * 0.5),
            Vec2::new(2.5, bar_h),
        );
        painter.rect_filled(bar_r, CornerRadius::same(2), p.accent);
        if p.dark {
            painter.line_segment(
                [
                    Pos2::new(rect.left() + 8.0, rect.top() + 0.8),
                    Pos2::new(rect.right() - 8.0, rect.top() + 0.8),
                ],
                Stroke::new(1.0, with_alpha(Color32::WHITE, (act * 22.0) as u8)),
            );
        }
    }

    if compact {
        let ir = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
        draw_icon(painter, ir, icon, ic_col);
        if let Some((_, bcol)) = &badge {
            painter.circle_filled(Pos2::new(rect.right() - 8.0, rect.top() + 8.0), 3.0, *bcol);
        }
        resp.on_hover_text(label)
    } else {
        let ir = Rect::from_center_size(Pos2::new(rect.left() + 20.0, rect.center().y), Vec2::splat(15.5));
        draw_icon(painter, ir, icon, ic_col);
        painter.text(
            Pos2::new(rect.left() + 36.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if active { font_semibold(13.0) } else { font_regular(13.0) },
            fg,
        );
        if let Some((btxt, bcol)) = badge {
            let font = font_mono(10.5);
            let gw = painter.layout_no_wrap(btxt.clone(), font.clone(), bcol).size().x;
            let bw = (gw + 10.0).max(20.0);
            let br = Rect::from_min_size(
                Pos2::new(rect.right() - bw - 8.0, rect.center().y - 9.0),
                Vec2::new(bw, 18.0),
            );
            painter.rect_filled(br, CornerRadius::same(5), with_alpha(bcol, 24));
            painter.text(br.center(), Align2::CENTER_CENTER, btxt, font, bcol);
        }
        resp
    }
}

pub fn section_card(p: &Palette) -> Frame {
    let shadow = if p.dark {
        Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 52),
        }
    } else {
        Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(15, 23, 42, 18),
        }
    };
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .shadow(shadow)
}

/// Renders a [`section_card`] that stretches edge-to-edge across the full available width.
pub fn full_width_card<R>(
    ui: &mut Ui,
    p: &Palette,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    section_card(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add_contents(ui)
    })
}

/// Renders a [`section_card`] with custom inner margin, stretched edge-to-edge across available width.
pub fn full_width_card_margin<R>(
    ui: &mut Ui,
    p: &Palette,
    margin: Margin,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    section_card(p).inner_margin(margin).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add_contents(ui)
    })
}

/// Recessed segmented-control container (Linear / Raycast style) for sub-tabs and quick-view filters.
pub fn segmented_strip(p: &Palette) -> Frame {
    Frame::new()
        .fill(if p.dark { p.input_bg } else { p.inset })
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
}

/// Interactive tab button inside a [`segmented_strip`].
#[allow(clippy::too_many_arguments)]
pub fn segmented_tab(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    count: Option<(i64, Color32)>,
    active: bool,
    p: &Palette,
) -> Response {
    let font = if active { font_semibold(12.5) } else { font_regular(12.5) };
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), p.text)
        .size()
        .x;
    let badge_text = count.map(|(n, _)| n.to_string());
    let badge_w = badge_text.as_ref().map_or(0.0, |bt| {
        let gw = ui
            .painter()
            .layout_no_wrap(bt.clone(), font_mono(10.5), p.muted)
            .size()
            .x;
        (gw + 10.0).max(18.0) + 6.0
    });
    let width = 22.0 + text_w + badge_w;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let aid = ui.make_persistent_id(id_salt);
    let act = ui.ctx().animate_bool_with_time(aid.with("a"), active, 0.14);
    let hov = ui.ctx().animate_bool_with_time(aid.with("h"), !active && resp.hovered(), 0.12);

    let painter = ui.painter();
    let act_bg = if p.dark { p.surface_elevated } else { p.surface };
    if act > 0.01 {
        let bg = lerp_color(Color32::TRANSPARENT, act_bg, act);
        painter.rect_filled(rect, CornerRadius::same(7), bg);
        painter.rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.0, with_alpha(p.border_hover, (act * 220.0) as u8)),
            StrokeKind::Inside,
        );
        if p.dark {
            painter.line_segment(
                [
                    Pos2::new(rect.left() + 6.0, rect.top() + 0.8),
                    Pos2::new(rect.right() - 6.0, rect.top() + 0.8),
                ],
                Stroke::new(1.0, with_alpha(Color32::WHITE, (act * 24.0) as u8)),
            );
        }
    } else if hov > 0.01 {
        painter.rect_filled(
            rect,
            CornerRadius::same(7),
            with_alpha(act_bg, (hov * if p.dark { 110.0 } else { 140.0 }) as u8),
        );
    }

    let fg = if active {
        p.text
    } else {
        lerp_color(p.text_secondary, p.text, hov)
    };
    let mut x = rect.left() + 11.0;
    painter.text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, label, font, fg);
    x += text_w;
    if let (Some(bt), Some((_, bcol))) = (badge_text, count) {
        x += 6.0;
        let bf = font_mono(10.5);
        let gw = painter.layout_no_wrap(bt.clone(), bf.clone(), bcol).size().x;
        let bw = (gw + 10.0).max(18.0);
        let br = Rect::from_min_size(Pos2::new(x, rect.center().y - 8.5), Vec2::new(bw, 17.0));
        let pill_bg = if active {
            with_alpha(bcol, if p.dark { 38 } else { 26 })
        } else {
            with_alpha(bcol, if p.dark { 22 } else { 18 })
        };
        painter.rect_filled(br, CornerRadius::same(5), pill_bg);
        painter.text(br.center(), Align2::CENTER_CENTER, bt, bf, bcol);
    }
    resp
}

pub fn status_pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, pulsing: bool) {
    let font = font_mono(11.0);
    let gw = ui.painter().layout_no_wrap(text.to_string(), font.clone(), fg).size().x;
    let lead = if pulsing { 12.0 } else { 0.0 };
    let w = 14.0 + lead + gw;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, with_alpha(fg, 44)),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 7.0;
    if pulsing {
        let t = ui.input(|i| i.time);
        draw_pulsing_dot(painter, Pos2::new(x + 3.5, rect.center().y), fg, t);
        ui.ctx().request_repaint_after(Duration::from_millis(60));
        x += lead;
    }
    painter.text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, font, fg);
}

pub fn source_chip(ui: &mut Ui, label: &str, source_key: &str, p: &Palette) {
    let dot = p.source_color(source_key);
    let font = font_regular(11.5);
    let gw = ui.painter().layout_no_wrap(label.to_string(), font.clone(), p.text_secondary).size().x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(22.0 + gw, 22.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), p.inset);
    painter.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, p.border), StrokeKind::Inside);
    painter.circle_filled(Pos2::new(rect.left() + 9.0, rect.center().y), 3.0, dot);
    painter.text(
        Pos2::new(rect.left() + 16.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        p.text_secondary,
    );
}

pub fn animated_progress_bar(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    target_frac: f32,
    _active_shimmer: bool,
    p: &Palette,
) {
    let w = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 6.0), Sense::hover());
    let smooth = ui
        .ctx()
        .animate_value_with_time(Id::new(id_salt), target_frac.clamp(0.0, 1.0), 0.22);
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(3), p.inset);
    if smooth > 0.005 {
        let fw = (rect.width() * smooth).max(6.0);
        let fill = Rect::from_min_size(rect.min, Vec2::new(fw, rect.height()));
        painter.rect_filled(fill, CornerRadius::same(3), p.accent);
    }
}

/// Unslop stat card: label, big tabular figure, and muted comparison subtitle (no decorative icon boxes).
#[allow(clippy::too_many_arguments)]
pub fn kpi_tile(
    ui: &mut Ui,
    p: &Palette,
    _icon: Icon,
    label: &str,
    value: &str,
    sub: &str,
    accent: Color32,
) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 88.0), Sense::hover());
    let hov = ui
        .ctx()
        .animate_bool_with_time(ui.make_persistent_id(("kpi", label)), resp.hovered(), 0.14);
    let painter = ui.painter();
    let brd = lerp_color(p.border, p.border_hover, hov);
    let bg = lerp_color(p.surface, p.surface_hover, hov * 0.35);
    if !p.dark {
        let shadow_r = rect.translate(Vec2::new(0.0, 2.0));
        painter.rect_filled(shadow_r, CornerRadius::same(12), Color32::from_rgba_unmultiplied(15, 23, 42, 14));
    }
    painter.rect_filled(rect, CornerRadius::same(12), bg);
    painter.rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0, brd), StrokeKind::Inside);
    if p.dark {
        painter.line_segment(
            [
                Pos2::new(rect.left() + 10.0, rect.top() + 0.9),
                Pos2::new(rect.right() - 10.0, rect.top() + 0.9),
            ],
            Stroke::new(1.0, with_alpha(Color32::WHITE, 18)),
        );
    }

    // Quiet 6px status dot next to label when accent carries semantic meaning
    painter.circle_filled(Pos2::new(rect.left() + 18.0, rect.top() + 21.0), 3.0, accent);
    painter.text(
        Pos2::new(rect.left() + 27.0, rect.top() + 14.0),
        Align2::LEFT_TOP,
        label,
        font_regular(12.0),
        p.text_secondary,
    );
    painter.text(
        Pos2::new(rect.left() + 16.0, rect.top() + 34.0),
        Align2::LEFT_TOP,
        value,
        font_mono(24.0),
        p.text,
    );
    painter.text(
        Pos2::new(rect.left() + 16.0, rect.bottom() - 12.0),
        Align2::LEFT_BOTTOM,
        sub,
        font_regular(11.5),
        p.muted,
    );
}

// ============================================================================
// Interactive Charts (Click-to-Filter Bars, Hover-Tooltip Columns & Area Sparkline)
// ============================================================================

/// Interactive horizontal bar chart; returns the clicked label if the user clicks a bar.
pub fn interactive_bar_chart(
    ui: &mut Ui,
    id_salt: &str,
    p: &Palette,
    data: &[(String, i64)],
    max_rows: usize,
    use_source_colors: bool,
    empty_label: &str,
    click_hint: &str,
) -> Option<String> {
    if data.is_empty() {
        ui.label(egui::RichText::new(empty_label).font(font_regular(12.5)).color(p.muted));
        return None;
    }
    let max_val = data.iter().map(|(_, v)| *v).max().unwrap_or(1).max(1) as f32;
    let total: i64 = data.iter().map(|(_, v)| *v).sum::<i64>().max(1);
    let mut clicked = None;

    for (idx, (label, val)) in data.iter().take(max_rows).enumerate() {
        let col = if use_source_colors {
            p.source_color(label)
        } else {
            p.chart_color(idx)
        };
        let frac = (*val as f32 / max_val).clamp(0.03, 1.0);
        let pct = (*val as f64 / total as f64) * 100.0;

        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let hov = ui
            .ctx()
            .animate_bool_with_time(Id::new((id_salt, idx)), resp.hovered(), 0.12);
        let painter = ui.painter();
        if hov > 0.01 {
            painter.rect_filled(rect, CornerRadius::same(6), with_alpha(p.inset, (hov * 180.0) as u8));
        }

        let label_w = (w * 0.30).clamp(88.0, 148.0);
        let count_w = 80.0;
        let bar_x = rect.left() + label_w + 8.0;
        let bar_w = (w - label_w - count_w - 16.0).max(40.0);

        let short: String = if label.chars().count() > 18 {
            format!("{}…", label.chars().take(17).collect::<String>())
        } else {
            label.clone()
        };
        painter.text(
            Pos2::new(rect.left() + 6.0, rect.center().y),
            Align2::LEFT_CENTER,
            short,
            if idx == 0 { font_semibold(12.0) } else { font_regular(12.0) },
            lerp_color(p.text_secondary, p.text, hov),
        );

        let track = Rect::from_min_size(Pos2::new(bar_x, rect.center().y - 3.5), Vec2::new(bar_w, 7.0));
        painter.rect_filled(track, CornerRadius::same(3), p.input_bg);
        let fill = Rect::from_min_size(track.min, Vec2::new(track.width() * frac, track.height()));
        painter.rect_filled(fill, CornerRadius::same(3), col);

        painter.text(
            Pos2::new(rect.right() - 6.0, rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{val} ({pct:.0}%)"),
            font_mono(11.0),
            p.muted,
        );

        if resp.clicked() {
            clicked = Some(label.clone());
        }
        resp.on_hover_text(format!("{label}: {val} ({pct:.1}%) — {click_hint}"));
    }
    clicked
}

/// Interactive column chart with muted gridlines, tabular mono labels, and single-accent emphasis
/// on the latest/hovered bar (per heydamir/unslop).
pub fn interactive_column_chart(
    ui: &mut Ui,
    p: &Palette,
    data: &[(String, i64)],
    height: f32,
    empty_label: &str,
) {
    if data.is_empty() {
        ui.label(egui::RichText::new(empty_label).font(font_regular(12.5)).color(p.muted));
        return;
    }
    let w = ui.available_width().max(180.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), p.input_bg);
    painter.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, p.border), StrokeKind::Inside);

    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 12.0, rect.top() + 20.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 24.0),
    );
    for frac in [0.25, 0.5, 0.75, 1.0] {
        let y = inner.bottom() - inner.height() * frac;
        painter.line_segment(
            [Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)],
            Stroke::new(1.0, with_alpha(p.border, 16)),
        );
    }

    let n = data.len().max(1);
    let max_v = data.iter().map(|(_, v)| *v).max().unwrap_or(1).max(1) as f32;
    let step = inner.width() / n as f32;
    let bar_w = (step * 0.58).clamp(6.0, 28.0);
    let pointer = resp.hover_pos();
    let neutral_bar = if p.dark {
        Color32::from_rgb(72, 72, 78)
    } else {
        Color32::from_rgb(180, 180, 188)
    };

    for (i, (label, val)) in data.iter().enumerate() {
        let h = ((*val as f32 / max_v) * inner.height()).max(3.0);
        let cx = inner.left() + step * (i as f32 + 0.5);
        let r = Rect::from_min_max(
            Pos2::new(cx - bar_w * 0.5, inner.bottom() - h),
            Pos2::new(cx + bar_w * 0.5, inner.bottom()),
        );
        let hovered = pointer.is_some_and(|pt| pt.x >= cx - step * 0.5 && pt.x <= cx + step * 0.5);
        let is_latest = i + 1 == n;
        let col = if hovered {
            p.accent_hover
        } else if is_latest {
            p.accent
        } else {
            neutral_bar
        };
        painter.rect_filled(r, CornerRadius::same(3), col);
        if hovered || is_latest || (n <= 12 && *val > 0) {
            painter.text(
                Pos2::new(cx, r.top() - 4.0),
                Align2::CENTER_BOTTOM,
                val.to_string(),
                font_mono(10.5),
                if hovered || is_latest { p.text } else { p.muted },
            );
        }
        if n <= 10 || i % ((n / 6).max(1)) == 0 || i == n - 1 {
            let short = label.strip_prefix("20").unwrap_or(label);
            painter.text(
                Pos2::new(cx, rect.bottom() - 6.0),
                Align2::CENTER_BOTTOM,
                short,
                font_mono(10.0),
                if hovered || is_latest { p.text } else { p.muted },
            );
        }
    }
}

/// Smooth area-fill throughput sparkline.
pub fn area_sparkline(
    ui: &mut Ui,
    p: &Palette,
    samples: &[(f64, f64)],
    height: f32,
    empty_label: &str,
) {
    let w = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), p.input_bg);
    painter.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, p.border), StrokeKind::Inside);

    if samples.len() < 2 {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            empty_label,
            font_regular(11.5),
            p.muted,
        );
        return;
    }
    let min_x = samples.first().unwrap().0;
    let max_x = samples.last().unwrap().0.max(min_x + 1.0);
    let max_y = samples.iter().map(|(_, y)| *y).fold(1.0f64, f64::max);
    let pad = 10.0;
    let iw = (rect.width() - pad * 2.0).max(1.0);
    let ih = (rect.height() - pad * 2.0).max(1.0);
    let pts: Vec<Pos2> = samples
        .iter()
        .map(|(x, y)| {
            let nx = ((x - min_x) / (max_x - min_x)) as f32;
            let ny = (y / max_y) as f32;
            Pos2::new(rect.left() + pad + nx * iw, rect.bottom() - pad - ny * ih)
        })
        .collect();

    // Subtle soft area fill underneath the curve (segment quads)
    for win in pts.windows(2) {
        let a = win[0];
        let b = win[1];
        let poly = vec![
            a,
            b,
            Pos2::new(b.x, rect.bottom() - pad),
            Pos2::new(a.x, rect.bottom() - pad),
        ];
        painter.add(Shape::convex_polygon(poly, with_alpha(p.ok, 28), Stroke::NONE));
    }
    painter.add(Shape::line(pts.clone(), Stroke::new(2.2, p.ok)));
    if let Some(&last) = pts.last() {
        painter.circle_filled(last, 4.0, p.ok);
    }
}
