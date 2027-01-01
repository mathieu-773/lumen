//! Core domain types shared between `viewer-core` and `viewer-ui`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Content-addressed media identity: `"<file_size_bytes>_<blake3_hex>"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MediaKey(pub String);

impl MediaKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MediaKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for MediaKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    Image,
    Video,
}

impl MediaType {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "video" => Self::Video,
            _ => Self::Image,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimestampSource {
    #[default]
    Exif,
    Filename,
    Mtime,
}

impl TimestampSource {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Exif => "exif",
            Self::Filename => "filename",
            Self::Mtime => "mtime",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "filename" => Self::Filename,
            "mtime" => Self::Mtime,
            _ => Self::Exif,
        }
    }

    pub fn indicator(self) -> Option<&'static str> {
        match self {
            Self::Exif => None,
            Self::Filename => Some("(from filename)"),
            Self::Mtime => Some("(from file mtime)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HdrTransfer {
    #[default]
    Sdr,
    Hdr10,
    Hlg,
    DolbyVision,
}

impl HdrTransfer {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sdr => "SDR",
            Self::Hdr10 => "HDR10",
            Self::Hlg => "HLG",
            Self::DolbyVision => "Dolby Vision",
        }
    }

    pub fn badge(self) -> Option<&'static str> {
        match self {
            Self::Sdr => None,
            Self::Hdr10 => Some("HDR10"),
            Self::Hlg => Some("HLG"),
            Self::DolbyVision => Some("DV"),
        }
    }
}

/// Actual underlying EOTF transfer curve of a video base layer (independent of UI badge).
/// For example, Dolby Vision Profile 8.4 uses an HLG base layer (`dv_bl_signal_compatibility_id=4`),
/// whereas Profile 8.1 and HDR10 use PQ (SMPTE ST 2084).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BaseTransfer {
    #[default]
    Sdr,
    Pq,
    Hlg,
}

/// Cached camera / video technical summary serialized as `exif_json` in SQLite.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExifSummary {
    pub format_badge: Option<String>,
    pub focal_length_mm: Option<f32>,
    pub aperture_f: Option<f32>,
    pub shutter_speed: Option<String>,
    pub iso: Option<u32>,
    pub exif_orientation: Option<u16>,
    pub duration_ms: Option<u64>,
    pub fps: Option<f32>,
    pub video_codec: Option<String>,
    pub hdr_transfer: Option<HdrTransfer>,
    #[serde(default)]
    pub base_transfer: Option<BaseTransfer>,
    #[serde(default)]
    pub video_rotation_deg: Option<u16>,
    #[serde(default)]
    pub heic_dims_verified: bool,
    pub color_space: Option<String>,
}

/// Full persisted metadata + culling state for a single photo or video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaItem {
    pub media_key: MediaKey,
    pub last_known_path: PathBuf,
    pub file_size: u64,
    pub media_type: MediaType,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub captured_utc_ms: Option<i64>,
    pub timestamp_source: TimestampSource,
    pub tz_offset_min: Option<i32>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub exif_summary: ExifSummary,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub location_label: Option<String>,
    pub rating: u8,
    pub is_favorite: bool,
    pub is_rejected: bool,
    #[serde(default)]
    pub needs_refocus: bool,
    pub rotation_deg: u16,
    pub updated_at_ms: i64,
}

impl MediaItem {
    pub fn file_name(&self) -> &str {
        self.last_known_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
    }

    pub fn extension_upper(&self) -> String {
        self.last_known_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_default()
    }

    /// True for legacy pre-0.5.0 HEIC/HEIF/AVIF rows whose SQLite dimensions stayed raw landscape
    /// despite EXIF orientation 5..=8, triggering a one-shot `libheif` header re-probe on scan.
    pub fn needs_heic_dim_reprobe(&self) -> bool {
        self.media_type == MediaType::Image
            && !self.exif_summary.heic_dims_verified
            && matches!(self.extension_upper().as_str(), "HEIC" | "HEIF" | "AVIF")
            && self
                .exif_summary
                .exif_orientation
                .is_some_and(|o| (5..=8).contains(&o))
            && self.width.zip(self.height).is_some_and(|(w, h)| w > h)
    }

    /// Effective display dimensions after applying EXIF orientation (swapping non-HEIF/AVIF raw
    /// dims, or defensively swapping stale pre-0.5.0 portrait HEIF/AVIF rows with `w > h`) and
    /// user `rotation_deg`.
    pub fn effective_dimensions(&self) -> Option<(u32, u32)> {
        let (mut w, mut h) = (self.width?, self.height?);
        let is_heif = matches!(self.extension_upper().as_str(), "HEIC" | "HEIF" | "AVIF");
        let has_rot_90_270 = self
            .exif_summary
            .exif_orientation
            .is_some_and(|o| (5..=8).contains(&o));
        if self.media_type == MediaType::Image && has_rot_90_270 && (!is_heif || w > h) {
            std::mem::swap(&mut w, &mut h);
        }
        if self.rotation_deg % 180 == 90 {
            Some((h, w))
        } else {
            Some((w, h))
        }
    }

    pub fn aspect_ratio(&self) -> f32 {
        match self.effective_dimensions() {
            Some((w, h)) if h > 0 => w as f32 / h as f32,
            _ => 4.0 / 3.0,
        }
    }

    pub fn format_badge(&self) -> String {
        if let Some(ref badge) = self.exif_summary.format_badge {
            return badge.clone();
        }
        let ext = self.extension_upper();
        match self.media_type {
            MediaType::Image => ext,
            MediaType::Video => {
                let codec = self
                    .exif_summary
                    .hdr_transfer
                    .and_then(|h| h.badge())
                    .or(self.exif_summary.video_codec.as_deref());
                match codec {
                    Some(c) if !c.is_empty() => format!("{ext} · {c}"),
                    _ => ext,
                }
            }
        }
    }

    pub fn format_duration(&self) -> Option<String> {
        let ms = self.exif_summary.duration_ms?;
        let total_secs = ms / 1000;
        let hours = total_secs / 3600;
        let mins = (total_secs % 3600) / 60;
        let secs = total_secs % 60;
        if hours > 0 {
            Some(format!("{hours}:{mins:02}:{secs:02}"))
        } else {
            Some(format!("{mins}:{secs:02}"))
        }
    }

    pub fn camera_display_name(&self) -> Option<String> {
        format_camera_name(self.camera_make.as_deref(), self.camera_model.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderRecord {
    pub path: PathBuf,
    pub include_subfolders: bool,
    pub last_opened_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RejectFilter {
    #[default]
    ShowAll,
    HideRejected,
    RejectedOnly,
}

impl RejectFilter {
    pub fn cycle(self) -> Self {
        match self {
            Self::ShowAll => Self::HideRejected,
            Self::HideRejected => Self::RejectedOnly,
            Self::RejectedOnly => Self::ShowAll,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Ascending,
    Descending,
}

impl SortOrder {
    pub fn toggle(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ascending => "↑ Oldest",
            Self::Descending => "↓ Newest",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DateFilter {
    /// Inclusive start timestamp (UTC ms).
    pub start_utc_ms: Option<i64>,
    /// Inclusive end timestamp (UTC ms).
    pub end_utc_ms: Option<i64>,
}

impl DateFilter {
    pub fn is_active(&self) -> bool {
        self.start_utc_ms.is_some() || self.end_utc_ms.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FilterState {
    pub reject: RejectFilter,
    pub favorites_only: bool,
    #[serde(default)]
    pub refocus_only: bool,
    /// `Some(n)` for `rating >= n` (`1..=5`).
    pub min_rating: Option<u8>,
    pub unrated_only: bool,
    pub date: DateFilter,
}

impl FilterState {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn is_all(&self) -> bool {
        self.reject == RejectFilter::ShowAll
            && !self.favorites_only
            && !self.refocus_only
            && self.min_rating.is_none()
            && !self.unrated_only
            && !self.date.is_active()
    }

    pub fn summary_label(&self) -> String {
        if self.is_all() {
            return "All".to_string();
        }
        let mut parts = Vec::new();
        match self.reject {
            RejectFilter::ShowAll => {}
            RejectFilter::HideRejected => parts.push("Hide Rejected".to_string()),
            RejectFilter::RejectedOnly => parts.push("Rejected Only".to_string()),
        }
        if self.favorites_only {
            parts.push("Favorites".to_string());
        }
        if self.refocus_only {
            parts.push("Out of Focus".to_string());
        }
        if let Some(n) = self.min_rating {
            parts.push(format!("Rated >= {n}"));
        }
        if self.unrated_only {
            parts.push("Unrated".to_string());
        }
        if self.date.is_active() {
            parts.push("Date Filtered".to_string());
        }
        parts.join(" · ")
    }

    pub fn matches(&self, item: &MediaItem) -> bool {
        match self.reject {
            RejectFilter::ShowAll => {}
            RejectFilter::HideRejected => {
                if item.is_rejected {
                    return false;
                }
            }
            RejectFilter::RejectedOnly => {
                if !item.is_rejected {
                    return false;
                }
            }
        }
        if self.favorites_only && !item.is_favorite {
            return false;
        }
        if self.refocus_only && !item.needs_refocus {
            return false;
        }
        if let Some(min_r) = self.min_rating {
            if item.rating < min_r {
                return false;
            }
        }
        if self.unrated_only && item.rating != 0 {
            return false;
        }
        if let Some(start) = self.date.start_utc_ms {
            match item.captured_utc_ms {
                Some(ts) if ts >= start => {}
                _ => return false,
            }
        }
        if let Some(end) = self.date.end_utc_ms {
            match item.captured_utc_ms {
                Some(ts) if ts <= end => {}
                _ => return false,
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimelineGrouping {
    None,
    #[default]
    Day,
    Week,
    Month,
    Year,
}

impl TimelineGrouping {
    pub const ALL: [Self; 5] = [Self::None, Self::Day, Self::Week, Self::Month, Self::Year];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Grid",
            Self::Day => "Day",
            Self::Week => "Week",
            Self::Month => "Month",
            Self::Year => "Year",
        }
    }
}

/// Gallery thumbnail layout mode: uniform fixed cells vs aspect-ratio-preserving justified rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GridLayoutMode {
    #[default]
    Uniform,
    Justified,
}

impl GridLayoutMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Uniform => Self::Justified,
            Self::Justified => Self::Uniform,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Uniform => "Uniform",
            Self::Justified => "Aspect",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CullingField {
    Rating,
    Favorite,
    Rejected,
    NeedsRefocus,
    Rotation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CullingMutation {
    pub media_key: MediaKey,
    pub field: CullingField,
    pub old_value: i64,
    pub new_value: i64,
}

/// Rebindable keyboard actions exposed in the Keyboard Shortcuts modal and persisted in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    ToggleFullscreen,
    ToggleSidebars,
    Compare,
    Export,
    ToggleReject,
    ToggleFavorite,
    ToggleRefocus,
    RotateCw,
    RotateCcw,
    ToggleMute,
    TogglePureGrid,
    ToggleGridLayout,
    ToggleSortOrder,
    CycleRejectFilter,
    ToggleFavoriteFilter,
    OpenDateFilter,
}

impl KeyAction {
    pub const ALL: [Self; 16] = [
        Self::ToggleFullscreen,
        Self::ToggleSidebars,
        Self::Compare,
        Self::Export,
        Self::ToggleReject,
        Self::ToggleFavorite,
        Self::ToggleRefocus,
        Self::RotateCw,
        Self::RotateCcw,
        Self::ToggleMute,
        Self::TogglePureGrid,
        Self::ToggleGridLayout,
        Self::ToggleSortOrder,
        Self::CycleRejectFilter,
        Self::ToggleFavoriteFilter,
        Self::OpenDateFilter,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleFullscreen => "Toggle fullscreen",
            Self::ToggleSidebars => "Toggle filmstrip & inspector",
            Self::Compare => "Compare mode",
            Self::Export => "Smart export",
            Self::ToggleReject => "Toggle reject flag",
            Self::ToggleFavorite => "Toggle favorite flag",
            Self::ToggleRefocus => "Mark out of focus (refocus)",
            Self::RotateCw => "Rotate 90° CW",
            Self::RotateCcw => "Rotate 90° CCW",
            Self::ToggleMute => "Mute / unmute video",
            Self::TogglePureGrid => "Toggle pure grid / timeline",
            Self::ToggleGridLayout => "Toggle uniform / aspect grid",
            Self::ToggleSortOrder => "Toggle oldest / newest sort",
            Self::CycleRejectFilter => "Cycle reject filter",
            Self::ToggleFavoriteFilter => "Filter favorites only",
            Self::OpenDateFilter => "Date range filter",
        }
    }

    pub fn default_binding(self) -> KeyBinding {
        match self {
            Self::ToggleFullscreen => KeyBinding::plain("f"),
            Self::ToggleSidebars => KeyBinding::plain("i"),
            Self::Compare => KeyBinding::plain("c"),
            Self::Export => KeyBinding::plain("e"),
            Self::ToggleReject => KeyBinding::plain("x"),
            Self::ToggleFavorite => KeyBinding::shift("f"),
            Self::ToggleRefocus => KeyBinding::plain("u"),
            Self::RotateCw => KeyBinding::plain("r"),
            Self::RotateCcw => KeyBinding::shift("r"),
            Self::ToggleMute => KeyBinding::plain("m"),
            Self::TogglePureGrid => KeyBinding::alt("g"),
            Self::ToggleGridLayout => KeyBinding::alt("l"),
            Self::ToggleSortOrder => KeyBinding::alt("s"),
            Self::CycleRejectFilter => KeyBinding::alt("x"),
            Self::ToggleFavoriteFilter => KeyBinding::alt("f"),
            Self::OpenDateFilter => KeyBinding::alt("d"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyBinding {
    pub key: String,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
}

impl KeyBinding {
    pub fn plain(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    pub fn shift(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ctrl: false,
            alt: false,
            shift: true,
        }
    }

    pub fn alt(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ctrl: false,
            alt: true,
            shift: false,
        }
    }

    pub fn matches(&self, key_lower: &str, ctrl: bool, alt: bool, shift: bool) -> bool {
        self.key.eq_ignore_ascii_case(key_lower)
            && self.ctrl == ctrl
            && self.alt == alt
            && self.shift == shift
    }

    /// Return individual uppercase keycap labels (e.g., `["ALT", "G"]`, `["SHIFT", "F"]`, `["X"]`).
    pub fn keycap_parts(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("CTRL".to_string());
        }
        if self.alt {
            parts.push("ALT".to_string());
        }
        if self.shift {
            parts.push("SHIFT".to_string());
        }
        parts.push(match self.key.as_str() {
            " " => "SPACE".to_string(),
            k => k.to_ascii_uppercase(),
        });
        parts
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub default_include_subfolders: bool,
    pub default_grouping: TimelineGrouping,
    #[serde(default)]
    pub default_grid_layout: GridLayoutMode,
    #[serde(default)]
    pub default_sort_order: SortOrder,
    pub remember_maximized: bool,
    pub ram_cache_budget_mb: u64,
    pub disk_thumb_cap_mb: u64,
    pub worker_threads: usize,
    /// `None` = system timezone; `Some("Europe/Zurich")` = manual override.
    pub home_timezone: Option<String>,
    pub auto_collapse_aspect_ratio: f32,
    pub fullscreen_hud_pill: bool,
    pub log_level: String,
    pub muted: bool,
    #[serde(default = "default_true")]
    pub autoplay_videos: bool,
    #[serde(default)]
    pub labs_split_days_by_location: bool,
    #[serde(default)]
    pub labs_rgb_histogram: bool,
    #[serde(default)]
    pub keybindings: BTreeMap<KeyAction, KeyBinding>,
}

fn default_true() -> bool {
    true
}

impl AppSettings {
    pub fn binding_for(&self, action: KeyAction) -> KeyBinding {
        self.keybindings
            .get(&action)
            .cloned()
            .unwrap_or_else(|| action.default_binding())
    }

    pub fn set_binding(&mut self, action: KeyAction, binding: KeyBinding) {
        self.keybindings.insert(action, binding);
    }

    pub fn reset_keybindings(&mut self) {
        self.keybindings.clear();
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let default_workers = (cores / 2).clamp(2, 6);
        Self {
            default_include_subfolders: true,
            default_grouping: TimelineGrouping::Day,
            default_grid_layout: GridLayoutMode::Uniform,
            default_sort_order: SortOrder::Ascending,
            remember_maximized: true,
            // Display-res viewer frames (~19 MB each) fit ~26 full-screen images in 512 MB.
            ram_cache_budget_mb: 512,
            disk_thumb_cap_mb: 2048, // 2.0 GB
            worker_threads: default_workers,
            home_timezone: None,
            auto_collapse_aspect_ratio: 1.65,
            fullscreen_hud_pill: true,
            log_level: "info".to_string(),
            muted: false,
            autoplay_videos: true,
            labs_split_days_by_location: false,
            labs_rgb_histogram: false,
            keybindings: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
    pub last_folder: Option<PathBuf>,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: 1440.0,
            height: 900.0,
            maximized: false,
            last_folder: None,
        }
    }
}

/// Composable export filter per specification §8.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExportFilter {
    pub rejected_only: bool,
    pub keepers_only: bool,
    pub min_rating: Option<u8>,
    pub favorites_only: bool,
    #[serde(default)]
    pub refocus_only: bool,
    pub rotated_only: bool,
    pub respect_date_filter: bool,
    pub date: DateFilter,
}

impl ExportFilter {
    pub fn matches(&self, item: &MediaItem) -> bool {
        if self.rejected_only && !item.is_rejected {
            return false;
        }
        if self.keepers_only && item.is_rejected {
            return false;
        }
        if let Some(n) = self.min_rating {
            if item.rating < n {
                return false;
            }
        }
        if self.favorites_only && !item.is_favorite {
            return false;
        }
        if self.refocus_only && !item.needs_refocus {
            return false;
        }
        if self.rotated_only && item.rotation_deg % 360 == 0 {
            return false;
        }
        if self.respect_date_filter {
            if let Some(start) = self.date.start_utc_ms {
                match item.captured_utc_ms {
                    Some(ts) if ts >= start => {}
                    _ => return false,
                }
            }
            if let Some(end) = self.date.end_utc_ms {
                match item.captured_utc_ms {
                    Some(ts) if ts <= end => {}
                    _ => return false,
                }
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Txt,
    Csv,
    Xmp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportRequest {
    pub format: ExportFormat,
    pub filter: ExportFilter,
    pub output_path: PathBuf,
    pub base_folder: Option<PathBuf>,
    pub relative_paths: bool,
    /// For `.xmp` only: write sidecars alongside original media files instead of `output_path`.
    pub xmp_alongside_originals: bool,
    pub xmp_alongside_confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSummary {
    pub format: ExportFormat,
    pub item_count: usize,
    pub written_files: Vec<PathBuf>,
}

/// Decoded RGBA8 image buffer ready for zero-copy GPU upload (`rune::Pixels::from_shared`).
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    pub color_space: String,
    pub from_embedded_thumb: bool,
}

impl DecodedImage {
    pub fn from_rgba_vec(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        color_space: impl Into<String>,
        from_embedded_thumb: bool,
    ) -> Self {
        Self {
            width,
            height,
            rgba: Arc::from(rgba.into_boxed_slice()),
            color_space: color_space.into(),
            from_embedded_thumb,
        }
    }

    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

pub fn normalize_rotation(deg: i32) -> u16 {
    let m = deg.rem_euclid(360);
    match m {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Normalize camera EXIF make/model into a concise, human-friendly display string.
/// Example: `("NIKON CORPORATION", "NIKON D5300")` -> `"Nikon D5300"`.
pub fn format_camera_name(make: Option<&str>, model: Option<&str>) -> Option<String> {
    fn clean_opt(s: Option<&str>) -> Option<String> {
        let trimmed = s.map(str::trim).filter(|t| !t.is_empty())?;
        Some(trimmed.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    fn normalize_brand_word(word: &str) -> String {
        let upper = word.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "DJI" | "LG" | "OM" | "HP" | "HTC" | "JVC" | "OPPO" | "VIVO" | "EOS"
        ) {
            return upper;
        }
        if word.len() > 2 && word.chars().all(|c| !c.is_ascii_lowercase()) && word.chars().any(|c| c.is_ascii_uppercase()) {
            let mut chars = word.chars();
            let first = chars.next().map(|c| c.to_ascii_uppercase()).unwrap_or_default();
            let rest: String = chars.map(|c| c.to_ascii_lowercase()).collect();
            format!("{first}{rest}")
        } else {
            word.to_string()
        }
    }

    fn strip_corporate_suffixes(make: &str) -> String {
        let mut tokens: Vec<&str> = make.split_whitespace().collect();
        while let Some(&last) = tokens.last() {
            let norm = last
                .trim_matches(|c: char| matches!(c, ',' | '.' | ';'))
                .to_ascii_uppercase();
            if matches!(
                norm.as_str(),
                "CORPORATION"
                    | "CORP"
                    | "INC"
                    | "CO"
                    | "LTD"
                    | "LIMITED"
                    | "LLC"
                    | "GMBH"
                    | "AG"
                    | "IMAGING"
                    | "CAMERA"
                    | "CAMERAS"
                    | "OPTICAL"
                    | "INDUSTRIES"
                    | "ELECTRONICS"
                    | "COMMUNICATIONS"
                    | "TECHNOLOGY"
                    | "TECHNOLOGIES"
                    | "DIGITAL"
                    | "SYSTEMS"
            ) {
                tokens.pop();
            } else {
                break;
            }
        }
        tokens
            .into_iter()
            .map(normalize_brand_word)
            .collect::<Vec<_>>()
            .join(" ")
    }

    let make_clean = clean_opt(make).map(|m| strip_corporate_suffixes(&m)).filter(|s| !s.is_empty());
    let model_raw = clean_opt(model);

    match (make_clean, model_raw) {
        (Some(mk), Some(md)) => {
            let mk_low = mk.to_ascii_lowercase();
            let md_low = md.to_ascii_lowercase();
            if md_low.starts_with(&mk_low) {
                // Replace ALL-CAPS repeated leading brand (e.g., "NIKON D5300" -> "Nikon D5300").
                let rest = md[mk.len()..].trim_start();
                if rest.is_empty() {
                    Some(mk)
                } else {
                    Some(format!("{mk} {rest}"))
                }
            } else {
                // Avoid redundant "Apple iPhone" -> fine; handle "Xiaomi Xiaomi 15" via starts_with above.
                let first_md_word = md.split_whitespace().next().unwrap_or("");
                if first_md_word.eq_ignore_ascii_case(&mk) {
                    let rest = md[first_md_word.len()..].trim_start();
                    if rest.is_empty() {
                        Some(mk)
                    } else {
                        Some(format!("{mk} {rest}"))
                    }
                } else {
                    Some(format!("{mk} {md}"))
                }
            }
        }
        (None, Some(md)) => {
            let mut parts = md.split_whitespace();
            let first = parts.next().unwrap_or("");
            let first_upper = first.to_ascii_uppercase();
            if matches!(
                first_upper.as_str(),
                "NIKON"
                    | "CANON"
                    | "SONY"
                    | "FUJIFILM"
                    | "PANASONIC"
                    | "OLYMPUS"
                    | "PENTAX"
                    | "LEICA"
                    | "HASSELBLAD"
                    | "SIGMA"
                    | "RICOH"
                    | "XIAOMI"
                    | "SAMSUNG"
                    | "APPLE"
                    | "GOOGLE"
            ) {
                let norm = normalize_brand_word(first);
                let rest: Vec<&str> = parts.collect();
                if rest.is_empty() {
                    Some(norm)
                } else {
                    Some(format!("{norm} {}", rest.join(" ")))
                }
            } else {
                Some(md)
            }
        }
        (Some(mk), None) => Some(mk),
        (None, None) => None,
    }
}

#[cfg(test)]
mod heic_dim_tests {
    use super::*;

    fn mk_heic(w: u32, h: u32, orient: Option<u16>, verified: bool, rot_deg: u16) -> MediaItem {
        MediaItem {
            media_key: MediaKey("test_heic".into()),
            last_known_path: PathBuf::from("/tmp/IMG_0671.HEIC"),
            file_size: 100,
            media_type: MediaType::Image,
            width: Some(w),
            height: Some(h),
            captured_utc_ms: None,
            timestamp_source: TimestampSource::Mtime,
            tz_offset_min: None,
            camera_make: None,
            camera_model: None,
            exif_summary: ExifSummary {
                exif_orientation: orient,
                heic_dims_verified: verified,
                ..ExifSummary::default()
            },
            gps_lat: None,
            gps_lon: None,
            location_label: None,
            rating: 0,
            is_favorite: false,
            is_rejected: false,
            needs_refocus: false,
            rotation_deg: rot_deg,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn stale_portrait_heic_swaps_and_flags_reprobe_without_double_swap() {
        let stale = mk_heic(4032, 3024, Some(6), false, 0);
        assert!(stale.needs_heic_dim_reprobe());
        assert_eq!(stale.effective_dimensions(), Some((3024, 4032)));

        let stale_rot90 = mk_heic(4032, 3024, Some(6), false, 90);
        assert_eq!(stale_rot90.effective_dimensions(), Some((4032, 3024)));

        // Already-upright 0.5.0+/0.6.0 row must NOT double-swap or trigger re-probe.
        let fresh = mk_heic(3024, 4032, Some(6), false, 0);
        assert!(!fresh.needs_heic_dim_reprobe());
        assert_eq!(fresh.effective_dimensions(), Some((3024, 4032)));

        // Verified row must never loop in re-probe even if genuinely landscape.
        let verified_landscape = mk_heic(4032, 3024, Some(6), true, 0);
        assert!(!verified_landscape.needs_heic_dim_reprobe());
    }
}
