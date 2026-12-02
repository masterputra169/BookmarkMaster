//! Bilingual UI localization for BookmarkMaster (Bahasa Indonesia & English).
//!
//! Switching language updates every label, tooltip, badge, and status message immediately
//! without restarting the application.

use bm_core::model::FailureKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Id,
    En,
}

#[allow(dead_code)]
impl Lang {
    pub fn from_code(code: &str) -> Self {
        if code.trim().eq_ignore_ascii_case("en") {
            Lang::En
        } else {
            Lang::Id
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Id => "id",
            Lang::En => "en",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Lang::Id => "ID",
            Lang::En => "EN",
        }
    }

    pub fn full_label(self) -> &'static str {
        match self {
            Lang::Id => "Bahasa Indonesia",
            Lang::En => "English",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Lang::Id => Lang::En,
            Lang::En => Lang::Id,
        }
    }

    /// Selects the Bahasa Indonesia or English string for the active UI language.
    #[inline]
    pub fn t<'a>(self, id: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Id => id,
            Lang::En => en,
        }
    }

    pub fn status_label(self, status: &str) -> &'static str {
        match (self, status) {
            (Lang::Id, "pending") => "Menunggu unduh",
            (Lang::En, "pending") => "Pending fetch",
            (Lang::Id, "fetching") => "Mengunduh",
            (Lang::En, "fetching") => "Fetching",
            (Lang::Id, "ready") => "Menunggu AI",
            (Lang::En, "ready") => "Queued for AI",
            (Lang::Id, "classifying") => "Mengklasifikasi",
            (Lang::En, "classifying") => "Classifying",
            (Lang::Id, "done") => "Selesai",
            (Lang::En, "done") => "Done",
            (Lang::Id, "failed") => "Gagal",
            (Lang::En, "failed") => "Failed",
            (Lang::Id, "skipped") => "Diarsipkan",
            (Lang::En, "skipped") => "Archived",
            (Lang::Id, _) => "Lainnya",
            (Lang::En, _) => "Other",
        }
    }

    pub fn media_kind_label(self, kind: &str) -> &'static str {
        match (self, kind) {
            (_, "video") => "Video",
            (Lang::Id, "image") => "Gambar",
            (Lang::En, "image") => "Image",
            (_, "audio") => "Audio",
            (Lang::Id, "document") => "Dokumen",
            (Lang::En, "document") => "Document",
            (Lang::Id, "text") => "Teks",
            (Lang::En, "text") => "Text",
            (Lang::Id, _) => "Tautan",
            (Lang::En, _) => "Link",
        }
    }

    pub fn source_label(self, src: &str) -> &'static str {
        match (self, src) {
            (_, "tiktok") => "TikTok",
            (_, "instagram") => "Instagram",
            (_, "x") => "X",
            (_, "whatsapp") => "WhatsApp",
            (Lang::Id, _) => "Lainnya",
            (Lang::En, _) => "Other",
        }
    }

    pub fn credibility_label(self, v: &str) -> &'static str {
        match (self, v) {
            (Lang::Id, "wajar") => "Klaim wajar",
            (Lang::En, "wajar") => "Plausible claim",
            (Lang::Id, "belum_terverifikasi") => "Belum terverifikasi",
            (Lang::En, "belum_terverifikasi") => "Unverified",
            (Lang::Id, "curiga_hoaks") => "Curiga hoaks",
            (Lang::En, "curiga_hoaks") => "Suspected hoax",
            (Lang::Id, _) => "Bukan klaim faktual",
            (Lang::En, _) => "Non-factual",
        }
    }

    pub fn fact_verdict_label(self, v: &str) -> &'static str {
        match (self, v) {
            (Lang::Id, "valid") => "Fakta valid",
            (Lang::En, "valid") => "Verified",
            (Lang::Id, "menyesatkan") => "Menyesatkan",
            (Lang::En, "menyesatkan") => "Misleading",
            (Lang::Id, "hoaks") => "Hoaks",
            (Lang::En, "hoaks") => "Hoax",
            (Lang::Id, _) => "Tak dapat diverifikasi",
            (Lang::En, _) => "Unverifiable",
        }
    }

    pub fn failure_kind_label(self, kind: FailureKind) -> &'static str {
        match (self, kind) {
            (Lang::Id, FailureKind::GeoRestricted) => "Dibatasi wilayah (Geo)",
            (Lang::En, FailureKind::GeoRestricted) => "Geo-restricted",
            (Lang::Id, FailureKind::Unavailable) => "Dihapus / Tidak tersedia",
            (Lang::En, FailureKind::Unavailable) => "Unavailable / Deleted",
            (Lang::Id, FailureKind::LoginRequired) => "Private / Butuh login",
            (Lang::En, FailureKind::LoginRequired) => "Private / Login required",
            (Lang::Id, FailureKind::Network) => "Jaringan / Timeout",
            (Lang::En, FailureKind::Network) => "Network / Timeout",
            (Lang::Id, FailureKind::RateLimit) => "Rate limit / WAF",
            (Lang::En, FailureKind::RateLimit) => "Rate limit / WAF",
            (Lang::Id, FailureKind::AiError) => "Error AI / Provider",
            (Lang::En, FailureKind::AiError) => "AI / Provider error",
            (Lang::Id, FailureKind::Other) => "Error lainnya",
            (Lang::En, FailureKind::Other) => "Other error",
        }
    }

    pub fn failure_kind_hint(self, kind: FailureKind) -> &'static str {
        match (self, kind) {
            (Lang::Id, FailureKind::GeoRestricted) => {
                "Dilewati saat retry biasa. Hanya coba ulang setelah ganti jaringan/VPN, atau arsipkan."
            }
            (Lang::En, FailureKind::GeoRestricted) => {
                "Skipped on smart retry. Retry only after switching region/VPN, or archive."
            }
            (Lang::Id, FailureKind::Unavailable) => {
                "Permanen (video dihapus/tidak publik). Dilewati otomatis saat retry; arsipkan saja."
            }
            (Lang::En, FailureKind::Unavailable) => {
                "Permanent (deleted or non-public post). Auto-skipped on retry; safe to archive."
            }
            (Lang::Id, FailureKind::LoginRequired) => {
                "Akun private atau batas usia. Dilewati saat retry biasa; arsipkan atau buka manual."
            }
            (Lang::En, FailureKind::LoginRequired) => {
                "Private account or age-gated. Skipped on smart retry; archive or inspect manually."
            }
            (Lang::Id, FailureKind::Network) => {
                "Gagal koneksi sementara. Aman diulang lewat Coba Ulang Pintar."
            }
            (Lang::En, FailureKind::Network) => {
                "Transient network failure. Safe to retry via Smart Retry."
            }
            (Lang::Id, FailureKind::RateLimit) => {
                "Kena batas permintaan sementara. Tunggu sebentar lalu jalankan Coba Ulang Pintar."
            }
            (Lang::En, FailureKind::RateLimit) => {
                "Temporary rate limit or WAF check. Wait briefly then run Smart Retry."
            }
            (Lang::Id, FailureKind::AiError) => {
                "Error klasifikasi AI. Media lokal tetap tersimpan; aman diulang langsung."
            }
            (Lang::En, FailureKind::AiError) => {
                "AI classification error. Local media is preserved; safe to retry."
            }
            (Lang::Id, FailureKind::Other) => "Error umum. Dapat dicoba ulang.",
            (Lang::En, FailureKind::Other) => "General error. Eligible for retry.",
        }
    }

    pub fn failure_policy_tag(self, kind: FailureKind) -> &'static str {
        if kind.is_permanent() {
            self.t("Skip retry", "Skip retry")
        } else {
            self.t("Bisa diulang", "Retryable")
        }
    }
}
