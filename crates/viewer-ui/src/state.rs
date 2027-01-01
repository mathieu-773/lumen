//! Application state, view state machine, selection/filter/zoom helpers, and CoreEngine sync.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use rune::{Live, Pixels, Player, PlayerState, TextEdit, Tx, Waker};
use viewer_core::cache::ram::NavDirection;
use viewer_core::engine::{CoreCommand, CoreEngine, CoreEvent};
use viewer_core::logging::global_log_handle;
use viewer_core::metadata::geocode::ReverseGeocoder;
use viewer_core::metadata::timestamp::timeline_bucket;
use viewer_core::model::{
    AppSettings, CullingField, CullingMutation, DecodedImage, ExportFilter, ExportFormat,
    ExportRequest, FilterState, GridLayoutMode, KeyAction, MediaItem, MediaKey, MediaType,
    RejectFilter, SortOrder, TimelineGrouping, WindowState, normalize_rotation,
};
use viewer_core::paths::LumenPaths;
use viewer_core::store::settings::load_settings;
use viewer_core::store::undo::UndoStack;

use crate::scenes::build_demo_dataset;

const THUMB_LRU_MAX_BYTES: usize = 384 * 1024 * 1024;
const THUMB_LRU_MAX_ITEMS: usize = 420;
const FULL_PIXELS_LRU_CAP: usize = 6;
pub const JUSTIFIED_TARGET_H: f32 = 210.0;
pub const JUSTIFIED_GAP: f32 = 4.0;
pub const SECTION_HDR_H: f32 = 36.0;
pub const SCRUBBER_BINS: usize = 72;

#[derive(Debug, Clone)]
pub enum JustifiedRow {
    Header {
        sec_idx: usize,
        y: f32,
        height: f32,
    },
    Media {
        /// `(visible_index, tile_width_px)` pairs packed to fill the row width.
        items: Vec<(usize, f32)>,
        y: f32,
        height: f32,
    },
}

impl JustifiedRow {
    pub fn height(&self) -> f32 {
        match self {
            Self::Header { height, .. } | Self::Media { height, .. } => *height,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScrubberTick {
    pub frac: f32,
    pub label: Option<String>,
}

/// Precomputed O(1)/O(log S) scrollbar geometry and density histogram so hover/drag never stalls.
#[derive(Debug, Clone, Default)]
pub struct ScrubberCache {
    pub bins: Vec<f32>,
    pub major_ticks: Vec<ScrubberTick>,
    pub section_ys: Vec<f32>,
    pub span_days: i64,
    pub total_h: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnView {
    Gallery,
    Pillarbox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewMode {
    Gallery,
    Pillarbox,
    Fullscreen {
        return_to: ReturnView,
    },
    Compare {
        keys: Vec<MediaKey>,
        focused_pane: usize,
        return_to: ReturnView,
        show_inspector: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modal {
    None,
    Settings,
    Shortcuts,
    Export,
    DateFilter,
    QuickPreview,
    CommandPalette,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GalleryFocusRegion {
    Toolbar,
    Filters,
    #[default]
    Grid,
}

impl GalleryFocusRegion {
    pub fn next(self) -> Self {
        match self {
            Self::Toolbar => Self::Filters,
            Self::Filters => Self::Grid,
            Self::Grid => Self::Toolbar,
        }
    }
    pub fn prev(self) -> Self {
        match self {
            Self::Toolbar => Self::Grid,
            Self::Filters => Self::Toolbar,
            Self::Grid => Self::Filters,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PillarboxFocusRegion {
    Filmstrip,
    #[default]
    Canvas,
    Inspector,
}

impl PillarboxFocusRegion {
    pub fn next(self) -> Self {
        match self {
            Self::Filmstrip => Self::Canvas,
            Self::Canvas => Self::Inspector,
            Self::Inspector => Self::Filmstrip,
        }
    }
    pub fn prev(self) -> Self {
        match self {
            Self::Filmstrip => Self::Inspector,
            Self::Canvas => Self::Filmstrip,
            Self::Inspector => Self::Canvas,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TimelineSectionData {
    pub key: String,
    pub label: String,
    /// Distinct metro-clustered place pills for Day headers (max 3 shown).
    pub location_pills: Vec<String>,
    /// Count of additional distinct location clusters beyond the 3 shown pills.
    pub extra_locations_count: usize,
    /// Total distinct location clusters across the day when Labs split is active on the day header.
    pub split_locations_count: Option<usize>,
    /// `true` for experimental Labs city-change sub-dividers within a day.
    pub is_location_subdivider: bool,
    pub indices: Vec<usize>,
}

/// Compute the `[x, y, w, h]` rectangle of a `SurfaceFit::Fit` media item inside `(canvas_w, canvas_h)`.
pub fn fitted_image_rect(canvas_w: f32, canvas_h: f32, aspect_ratio: f32) -> [f32; 4] {
    if !canvas_w.is_finite() || !canvas_h.is_finite() || canvas_w <= 0.0 || canvas_h <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let ar = if aspect_ratio.is_finite() && aspect_ratio > 0.05 {
        aspect_ratio
    } else {
        4.0 / 3.0
    };
    let canvas_ar = canvas_w / canvas_h;
    let (img_w, img_h) = if ar >= canvas_ar {
        (canvas_w, canvas_w / ar)
    } else {
        (canvas_h * ar, canvas_h)
    };
    let x = (canvas_w - img_w) * 0.5;
    let y = (canvas_h - img_h) * 0.5;
    [x, y, img_w, img_h]
}

fn city_part(label: &str) -> &str {
    label.split_once(", ").map(|(c, _)| c).unwrap_or(label)
}

/// Returns `true` when two location observations belong to the same metro cluster
/// (matching city name or within the larger population-scaled metro radius).
pub fn same_location_cluster(
    a_label: &str,
    a_gps: Option<(f64, f64)>,
    b_label: &str,
    b_gps: Option<(f64, f64)>,
) -> bool {
    if city_part(a_label.trim()).eq_ignore_ascii_case(city_part(b_label.trim())) {
        return true;
    }
    if let (Some((la1, lo1)), Some((la2, lo2))) = (a_gps, b_gps) {
        let geo = ReverseGeocoder::global();
        let radius = geo.cluster_radius_km(la1, lo1).max(geo.cluster_radius_km(la2, lo2));
        return haversine_km(la1, lo1, la2, lo2) <= radius;
    }
    false
}

/// Cluster day location observations into distinct pills (up to 3 shown, plus overflow count)
/// without collapsing shared country suffixes or implying chronological arrows.
pub fn cluster_day_locations(entries: &[(String, Option<(f64, f64)>)]) -> (Vec<String>, usize) {
    let mut clusters: Vec<(String, Option<(f64, f64)>)> = Vec::new();
    for (raw_label, gps) in entries {
        let trimmed = raw_label.trim();
        if trimmed.is_empty() {
            continue;
        }
        let exists = clusters
            .iter()
            .any(|(lbl, cg)| same_location_cluster(lbl, *cg, trimmed, *gps));
        if !exists {
            clusters.push((trimmed.to_string(), *gps));
        }
    }
    let total = clusters.len();
    let extra = total.saturating_sub(3);
    let pills = clusters.into_iter().take(3).map(|(l, _)| l).collect();
    (pills, extra)
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const EARTH_R_KM: f64 = 6371.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat * 0.5).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon * 0.5).sin().powi(2);
    2.0 * EARTH_R_KM * a.clamp(0.0, 1.0).sqrt().asin()
}

fn is_city_level_change(
    prev_label: &str,
    prev_gps: Option<(f64, f64)>,
    next_label: &str,
    next_gps: Option<(f64, f64)>,
) -> bool {
    !same_location_cluster(prev_label, prev_gps, next_label, next_gps)
}

#[derive(Debug, Clone)]
pub struct ZoomPanState {
    pub scale: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub loupe_active: bool,
    pub loupe_started_at: f64,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub pointer_x: f32,
    pub pointer_y: f32,
    pub pointer_in_canvas: bool,
    pub device_scale: f32,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub content_aspect: f32,
    pub dragging: bool,
    pub coast_vel: [f32; 2],
    pub coast_last_t: Option<f64>,
}

impl Default for ZoomPanState {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            loupe_active: false,
            loupe_started_at: 0.0,
            cursor_x: 0.5,
            cursor_y: 0.5,
            pointer_x: 0.0,
            pointer_y: 0.0,
            pointer_in_canvas: false,
            device_scale: 1.0,
            canvas_w: 960.0,
            canvas_h: 720.0,
            content_aspect: 4.0 / 3.0,
            dragging: false,
            coast_vel: [0.0, 0.0],
            coast_last_t: None,
        }
    }
}

impl ZoomPanState {
    pub fn reset(&mut self) {
        self.scale = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.loupe_active = false;
        self.dragging = false;
        self.stop_coast();
    }

    pub fn stop_coast(&mut self) {
        self.coast_vel = [0.0, 0.0];
        self.coast_last_t = None;
    }

    pub fn is_coasting(&self) -> bool {
        self.scale > 1.01 && self.coast_vel[0].hypot(self.coast_vel[1]) >= 18.0
    }

    /// Begin smooth exponential inertial coasting using Rune's drag velocity without jumping on release.
    pub fn start_coast(&mut self, raw_vel: [f32; 2], now_secs: f64) -> bool {
        self.dragging = false;
        if self.scale <= 1.01 || !raw_vel[0].is_finite() || !raw_vel[1].is_finite() {
            self.stop_coast();
            return false;
        }
        let speed = raw_vel[0].hypot(raw_vel[1]);
        if speed < 120.0 {
            self.stop_coast();
            return false;
        }
        const MAX_COAST_SPEED: f32 = 1400.0;
        let s = (MAX_COAST_SPEED / speed).min(1.0);
        self.coast_vel = [raw_vel[0] * s, raw_vel[1] * s];
        self.coast_last_t = Some(now_secs);
        true
    }

    /// Advance inertial coasting to `now_secs`, returning `true` when pan moved visibly.
    pub fn step_coast(&mut self, now_secs: f64) -> bool {
        if !self.is_coasting() {
            self.stop_coast();
            return false;
        }
        const TAU: f32 = 0.11;
        let prev = self.coast_last_t.unwrap_or(now_secs);
        let dt = ((now_secs - prev) as f32).clamp(0.0, 0.05);
        self.coast_last_t = Some(now_secs);
        if dt <= 1e-5 {
            return false;
        }
        let decay = (-dt / TAU).exp();
        let travel = TAU * (1.0 - decay);
        let prev_x = self.pan_x;
        let prev_y = self.pan_y;
        let next_x = prev_x + self.coast_vel[0] * travel;
        let next_y = prev_y + self.coast_vel[1] * travel;
        let (max_x, max_y) = self.max_pan_for(self.content_aspect);
        self.pan_x = next_x.clamp(-max_x, max_x);
        self.pan_y = next_y.clamp(-max_y, max_y);
        self.coast_vel[0] = if (self.pan_x - next_x).abs() > 0.01 {
            0.0
        } else {
            self.coast_vel[0] * decay
        };
        self.coast_vel[1] = if (self.pan_y - next_y).abs() > 0.01 {
            0.0
        } else {
            self.coast_vel[1] * decay
        };
        if !self.is_coasting() {
            self.stop_coast();
        }
        (self.pan_x - prev_x).abs() > 0.05 || (self.pan_y - prev_y).abs() > 0.05
    }

    pub fn loupe_scale_for(&self, item: Option<&MediaItem>) -> f32 {
        if let Some(it) = item {
            if let Some((nat_w, _)) = it.effective_dimensions() {
                let [_, _, fit_w, _] =
                    fitted_image_rect(self.canvas_w, self.canvas_h, it.aspect_ratio());
                if fit_w > 1.0 {
                    let phys_fit_w = fit_w * self.device_scale.max(1.0);
                    return (nat_w as f32 / phys_fit_w).clamp(2.0, 4.0);
                }
            }
        }
        2.5
    }

    pub fn effective_scale_for(&self, item: Option<&MediaItem>) -> f32 {
        if self.loupe_active {
            self.loupe_scale_for(item)
        } else {
            self.scale.clamp(1.0, 8.0)
        }
    }

    #[allow(dead_code)]
    pub fn effective_scale(&self) -> f32 {
        self.effective_scale_for(None)
    }

    pub fn effective_loupe_target(&self, aspect_ratio: f32) -> (f32, f32) {
        let cx = self.canvas_w * 0.5;
        let cy = self.canvas_h * 0.5;
        if !self.pointer_in_canvas || self.canvas_w <= 1.0 || self.canvas_h <= 1.0 {
            return (cx, cy);
        }
        let [ix, iy, iw, ih] = fitted_image_rect(self.canvas_w, self.canvas_h, aspect_ratio);
        if self.pointer_x >= ix
            && self.pointer_x <= ix + iw
            && self.pointer_y >= iy
            && self.pointer_y <= iy + ih
        {
            (self.pointer_x, self.pointer_y)
        } else {
            (cx, cy)
        }
    }

    pub fn effective_pan_for(&self, aspect_ratio: f32, scale: f32) -> (f32, f32) {
        if self.loupe_active {
            let (tx, ty) = self.effective_loupe_target(aspect_ratio);
            let ox = (self.canvas_w * 0.5 - tx) * (scale - 1.0);
            let oy = (self.canvas_h * 0.5 - ty) * (scale - 1.0);
            let [_, _, fit_w, fit_h] =
                fitted_image_rect(self.canvas_w, self.canvas_h, aspect_ratio);
            let max_x = ((fit_w * scale - self.canvas_w) * 0.5).max(0.0);
            let max_y = ((fit_h * scale - self.canvas_h) * 0.5).max(0.0);
            (ox.clamp(-max_x, max_x), oy.clamp(-max_y, max_y))
        } else {
            (self.pan_x, self.pan_y)
        }
    }

    #[allow(dead_code)]
    pub fn effective_pan(&self) -> (f32, f32) {
        self.effective_pan_for(self.content_aspect, self.effective_scale())
    }

    pub fn max_pan_for(&self, aspect_ratio: f32) -> (f32, f32) {
        if self.scale <= 1.01 {
            return (0.0, 0.0);
        }
        let [_, _, fit_w, fit_h] = fitted_image_rect(self.canvas_w, self.canvas_h, aspect_ratio);
        let max_x = ((fit_w * self.scale - self.canvas_w) * 0.5).max(0.0);
        let max_y = ((fit_h * self.scale - self.canvas_h) * 0.5).max(0.0);
        (max_x, max_y)
    }

    pub fn clamp_pan(&mut self) {
        if self.scale <= 1.01 {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            return;
        }
        let (max_x, max_y) = self.max_pan_for(self.content_aspect);
        self.pan_x = self.pan_x.clamp(-max_x, max_x);
        self.pan_y = self.pan_y.clamp(-max_y, max_y);
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        if self.scale <= 1.01 {
            return;
        }
        self.stop_coast();
        self.pan_x += dx;
        self.pan_y += dy;
        self.clamp_pan();
    }

    /// Zoom multiplicatively around a local viewport point `(local_x, local_y)`.
    pub fn zoom_at(&mut self, factor: f32, local_x: f32, local_y: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        self.stop_coast();
        let old_scale = self.scale.clamp(1.0, 8.0);
        let new_scale = (old_scale * factor).clamp(1.0, 8.0);
        if (new_scale - 1.0).abs() < 0.015 {
            self.reset();
            return;
        }
        let cx = self.canvas_w * 0.5;
        let cy = self.canvas_h * 0.5;
        let ratio = new_scale / old_scale;
        // Keep the point under the cursor fixed while zooming.
        let fx = local_x - cx;
        let fy = local_y - cy;
        self.pan_x = (self.pan_x - fx) * ratio + fx;
        self.pan_y = (self.pan_y - fy) * ratio + fy;
        self.scale = new_scale;
        self.clamp_pan();
    }

    /// GNOME Loupe-matching scroll zoom direction: `dy > 0.0` zooms IN, `dy < 0.0` zooms OUT.
    pub fn zoom_by_wheel(&mut self, dy: f32, precise: bool, local_x: f32, local_y: f32) {
        if dy.abs() < 1e-4 {
            return;
        }
        let factor = if precise {
            (dy * 0.008).clamp(-0.35, 0.35).exp()
        } else if dy > 0.0 {
            1.18
        } else {
            1.0 / 1.18
        };
        self.zoom_at(factor, local_x, local_y);
    }
}

#[derive(Debug, Clone, Default)]
pub struct VideoUiState {
    pub playing: bool,
    pub pts_ms: u64,
    pub duration_ms: u64,
    pub active_key: Option<MediaKey>,
}

#[derive(Debug, Clone)]
pub struct ExportDialogState {
    pub format: ExportFormat,
    pub filter: ExportFilter,
    pub relative_paths: bool,
    pub output_path: String,
    pub xmp_alongside_originals: bool,
    pub xmp_alongside_confirmed: bool,
    pub running: bool,
    pub last_status: Option<String>,
}

impl Default for ExportDialogState {
    fn default() -> Self {
        Self {
            format: ExportFormat::Txt,
            filter: ExportFilter::default(),
            relative_paths: false,
            output_path: "/tmp/lumen_export.txt".to_string(),
            xmp_alongside_originals: false,
            xmp_alongside_confirmed: false,
            running: false,
            last_status: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub text: String,
    pub expires_at: f64,
}

#[derive(Debug, Clone)]
pub struct HudPill {
    pub text: String,
    pub expires_at: f64,
}

#[derive(Debug, Clone)]
pub struct DateFilterUi {
    /// Normalized range slider endpoints `[0.0..=1.0]`.
    pub start_norm: f32,
    pub end_norm: f32,
    pub single_day_mode: bool,
}

impl Default for DateFilterUi {
    fn default() -> Self {
        Self {
            start_norm: 0.0,
            end_norm: 1.0,
            single_day_mode: false,
        }
    }
}

pub struct AppState {
    pub paths: LumenPaths,
    pub settings: AppSettings,
    pub window_state: WindowState,
    pub engine: Option<CoreEngine>,
    pub clock_secs: f64,

    // Folder & library
    pub current_folder: Option<PathBuf>,
    pub include_subfolders: bool,
    pub sort_order: SortOrder,
    pub scanning: bool,
    pub rescanning_in_place: bool,
    pub all_items: Vec<MediaItem>,
    pub key_to_all_idx: HashMap<MediaKey, usize>,
    pub visible_indices: Vec<usize>,
    pub sections: Vec<TimelineSectionData>,
    pub filter: FilterState,
    pub grouping: TimelineGrouping,
    pub grid_layout: GridLayoutMode,
    pub justified_rows: Vec<JustifiedRow>,
    pub justified_total_h: f32,
    pub justified_version: u64,
    pub last_dated_grouping: TimelineGrouping,
    pub date_filter_ui: DateFilterUi,

    // View & navigation
    pub waker: Option<Waker>,
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub view_mode: ViewMode,
    pub modal: Modal,
    pub recording_shortcut: Option<KeyAction>,
    pub shortcuts_search: TextEdit,
    pub palette_search: TextEdit,
    pub palette_selected: usize,
    pub active_index: usize,
    pub nav_direction: NavDirection,
    pub gallery_cols: usize,
    pub gallery_scroll_y: f32,
    pub gallery_viewport_h: f32,
    pub gallery_grid_w: f32,
    pub pending_gallery_scroll: Option<f32>,
    pub pending_filmstrip_center: bool,
    pub pending_filmstrip_instant: bool,
    pub last_thumb_req_sig: Option<(u64, usize)>,
    pub last_filmstrip_thumb_sig: Option<(u64, usize)>,
    pub last_thumb_scroll_y: f32,
    pub scrubber_hover_frac: Option<f32>,
    pub scrubber_dragging: bool,
    pub scrubber_rail_h: f32,
    pub scrubber_thumb_offset: Live<[f32; 2]>,
    pub scrubber_cache: ScrubberCache,
    pub gallery_focus: GalleryFocusRegion,
    pub pillarbox_focus: PillarboxFocusRegion,
    pub keyboard_focus_until: Option<f64>,

    // Selection & Compare selection
    pub selection_mode: bool,
    pub compare_select_mode: bool,
    pub selected_keys: HashSet<MediaKey>,
    pub selection_anchor: Option<usize>,

    // Sidebar auto-collapse & temporary `i` override
    pub user_hide_sidebars: bool,
    pub temp_overlay_sidebars_for: Option<MediaKey>,

    // Zoom/pan/loupe & Video UI
    pub zoom: ZoomPanState,
    pub video: VideoUiState,
    pub video_player: Option<(MediaKey, Player)>,
    pub video_scrub_target: Option<f64>,
    pub video_scrub_track_w: f32,
    pub video_last_time: f64,
    pub video_last_playing: bool,
    pub video_last_seeking: bool,
    pub video_last_failed: Option<String>,

    // Undo / redo (mirrored locally when running without engine in tests/scenes)
    pub local_undo: UndoStack,
    pub can_undo: bool,
    pub can_redo: bool,

    // Dialogs & transient feedback
    pub export_dialog: ExportDialogState,
    pub toast: Option<ToastMessage>,
    pub hud_pill: Option<HudPill>,
    pub copied_path_until: Option<f64>,
    pub copied_log_until: Option<f64>,

    // Bounded GPU texture caches (zero duplicate raw RGBA copies via Pixels::from_shared!)
    pub thumb_pixels: HashMap<MediaKey, (u16, usize, Pixels)>,
    pub thumb_pixels_bytes: usize,
    pub visible_thumb_keys: HashSet<MediaKey>,
    pub thumb_lru: VecDeque<MediaKey>,
    pub full_pixels: HashMap<MediaKey, (u16, bool, Pixels)>,
    pub full_lru: VecDeque<MediaKey>,
    pub native_1to1_key: Option<MediaKey>,
    pub loading_full_key: Option<MediaKey>,
    pub loading_1to1: bool,
    pub video_pixels: Option<(MediaKey, Pixels)>,
    pub visual_rot_key: Option<MediaKey>,
    pub visual_rot_deg: f32,
    pub rgb_hist_cache: HashMap<MediaKey, Pixels>,
    pub rgb_hist_lru: VecDeque<MediaKey>,
    /// Debounced histogram work: `(key, decoded_image, ready_at_secs)`.
    pub pending_hist: Option<(MediaKey, Arc<DecodedImage>, f64)>,
    pub disk_cache_bytes: u64,
    pub ram_cache_bytes: usize,
    pub is_demo_mode: bool,
}

impl AppState {
    pub fn new(
        paths: LumenPaths,
        window_state: WindowState,
        initial_folder: Option<PathBuf>,
    ) -> Self {
        let settings = load_settings(&paths.settings_path());
        let grouping = settings.default_grouping;
        let grid_layout = settings.default_grid_layout;
        let sort_order = settings.default_sort_order;
        let last_dated_grouping = if grouping == TimelineGrouping::None {
            TimelineGrouping::Day
        } else {
            grouping
        };
        let include_subfolders = settings.default_include_subfolders;
        let current_folder = initial_folder.or_else(|| window_state.last_folder.clone());
        let viewport_w = window_state.width.max(800.0);
        let viewport_h = window_state.height.max(600.0);
        let initial_cols = ((viewport_w - 92.0) / 224.0).floor().max(1.0) as usize;

        Self {
            paths,
            settings,
            window_state,
            engine: None,
            clock_secs: 0.0,
            current_folder,
            include_subfolders,
            sort_order,
            scanning: false,
            rescanning_in_place: false,
            all_items: Vec::new(),
            key_to_all_idx: HashMap::new(),
            visible_indices: Vec::new(),
            sections: Vec::new(),
            filter: FilterState::default(),
            grouping,
            grid_layout,
            justified_rows: Vec::new(),
            justified_total_h: 0.0,
            justified_version: 0,
            last_dated_grouping,
            date_filter_ui: DateFilterUi::default(),
            waker: None,
            viewport_w,
            viewport_h,
            view_mode: ViewMode::Gallery,
            modal: Modal::None,
            recording_shortcut: None,
            shortcuts_search: TextEdit::new(""),
            palette_search: TextEdit::new(""),
            palette_selected: 0,
            active_index: 0,
            nav_direction: NavDirection::Forward,
            gallery_cols: initial_cols,
            gallery_scroll_y: 0.0,
            gallery_viewport_h: (viewport_h - 140.0).max(400.0),
            gallery_grid_w: (viewport_w - 92.0).max(320.0),
            pending_gallery_scroll: None,
            pending_filmstrip_center: false,
            pending_filmstrip_instant: false,
            last_thumb_req_sig: None,
            last_filmstrip_thumb_sig: None,
            last_thumb_scroll_y: 0.0,
            scrubber_hover_frac: None,
            scrubber_dragging: false,
            scrubber_rail_h: (viewport_h - 260.0).max(200.0),
            scrubber_thumb_offset: Live::new([0.0, 0.0]),
            scrubber_cache: ScrubberCache::default(),
            gallery_focus: GalleryFocusRegion::Grid,
            pillarbox_focus: PillarboxFocusRegion::Canvas,
            keyboard_focus_until: None,
            selection_mode: false,
            compare_select_mode: false,
            selected_keys: HashSet::new(),
            selection_anchor: None,
            user_hide_sidebars: false,
            temp_overlay_sidebars_for: None,
            zoom: ZoomPanState::default(),
            video: VideoUiState::default(),
            video_player: None,
            video_scrub_target: None,
            video_scrub_track_w: 360.0,
            video_last_time: 0.0,
            video_last_playing: false,
            video_last_seeking: false,
            video_last_failed: None,
            local_undo: UndoStack::default(),
            can_undo: false,
            can_redo: false,
            export_dialog: ExportDialogState::default(),
            toast: None,
            hud_pill: None,
            copied_path_until: None,
            copied_log_until: None,
            thumb_pixels: HashMap::new(),
            thumb_pixels_bytes: 0,
            visible_thumb_keys: HashSet::new(),
            thumb_lru: VecDeque::new(),
            full_pixels: HashMap::new(),
            full_lru: VecDeque::new(),
            native_1to1_key: None,
            loading_full_key: None,
            loading_1to1: false,
            video_pixels: None,
            visual_rot_key: None,
            visual_rot_deg: 0.0,
            rgb_hist_cache: HashMap::new(),
            rgb_hist_lru: VecDeque::new(),
            pending_hist: None,
            disk_cache_bytes: 0,
            ram_cache_bytes: 0,
            is_demo_mode: false,
        }
    }

    /// Populate synthetic sample data for headless `--scene` verification and automated tests.
    pub fn load_demo_dataset(&mut self) {
        let demo = build_demo_dataset();
        self.all_items = demo.items;
        self.current_folder = Some(PathBuf::from("/home/user/Trips/2026-10"));
        self.thumb_pixels.clear();
        self.thumb_pixels_bytes = 0;
        self.visible_thumb_keys.clear();
        self.thumb_lru.clear();
        self.full_pixels.clear();
        self.full_lru.clear();
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.native_1to1_key = None;
        self.loading_full_key = None;
        self.loading_1to1 = false;
        for (k, px) in demo.thumbs {
            self.insert_thumb_pixels(k, 0, px);
        }
        for (k, px) in demo.fulls {
            self.full_lru.push_back(k.clone());
            self.full_pixels.insert(k, (0, true, px));
        }
        self.is_demo_mode = true;
        self.scanning = false;
        self.sort_all_items();
        self.rebuild_visible_and_sections();
    }

    /// Start the real background `CoreEngine` on app launch (skipped for demo scenes).
    pub fn start_engine(&mut self, waker: Waker) {
        self.waker = Some(waker.clone());
        if self.is_demo_mode || self.engine.is_some() {
            return;
        }
        let engine = CoreEngine::start(self.paths.clone(), waker);
        if let Some(folder) = self.current_folder.clone() {
            if folder.is_dir() {
                self.scanning = true;
                engine.send(CoreCommand::OpenFolder {
                    path: folder,
                    include_subfolders: self.include_subfolders,
                });
            }
        }
        self.engine = Some(engine);
    }

    /// Drain all pending `CoreEvent`s from the background engine. Returns `true` if UI state changed.
    pub fn poll_events(&mut self, now: f64) -> bool {
        self.clock_secs = now;
        let mut changed = false;

        if let Some(ref t) = self.toast {
            if now >= t.expires_at {
                self.toast = None;
                changed = true;
            }
        }
        if let Some(ref h) = self.hud_pill {
            if now >= h.expires_at {
                self.hud_pill = None;
                changed = true;
            }
        }
        if let Some(until) = self.copied_path_until {
            if now >= until {
                self.copied_path_until = None;
                changed = true;
            }
        }
        if let Some(until) = self.copied_log_until {
            if now >= until {
                self.copied_log_until = None;
                changed = true;
            }
        }
        if let Some(until) = self.keyboard_focus_until {
            if now >= until {
                self.keyboard_focus_until = None;
                changed = true;
            } else if until - now <= 0.28 {
                // Smooth linear fade tail over final 250 ms.
                changed = true;
            }
        }

        let events = match self.engine {
            Some(ref eng) => eng.drain_events(),
            None => return changed,
        };

        let mut need_rebuild = false;
        let mut need_thumbs = false;
        for ev in events {
            changed = true;
            match ev {
                CoreEvent::FolderScanStarted { path } => {
                    let same_folder_rescan =
                        self.rescanning_in_place && self.current_folder.as_ref() == Some(&path);
                    self.current_folder = Some(path);
                    if !same_folder_rescan {
                        self.all_items.clear();
                        self.key_to_all_idx.clear();
                        self.visible_indices.clear();
                        self.sections.clear();
                        self.active_index = 0;
                        self.gallery_scroll_y = 0.0;
                        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
                        self.last_thumb_scroll_y = 0.0;
                    }
                    self.scanning = true;
                }
                CoreEvent::FolderItemsCached { path, items } => {
                    let same_folder_rescan =
                        self.rescanning_in_place && self.current_folder.as_ref() == Some(&path);
                    let prev_key = same_folder_rescan
                        .then(|| self.current_item().map(|i| i.media_key.clone()))
                        .flatten();
                    self.all_items = items;
                    self.sort_all_items();
                    self.rebuild_visible_and_sections();
                    if let Some(k) = prev_key {
                        if let Some(pos) = self.visible_indices.iter().position(|&idx| {
                            self.all_items
                                .get(idx)
                                .map(|it| it.media_key == k)
                                .unwrap_or(false)
                        }) {
                            self.active_index = pos;
                        }
                    }
                    need_thumbs = true;
                }
                CoreEvent::FolderItemsBatch { items, .. } => {
                    for it in items {
                        if let Some(&idx) = self.key_to_all_idx.get(&it.media_key) {
                            if let Some(slot) = self.all_items.get_mut(idx) {
                                *slot = it;
                                continue;
                            }
                        }
                        let new_idx = self.all_items.len();
                        self.key_to_all_idx.insert(it.media_key.clone(), new_idx);
                        self.all_items.push(it);
                    }
                    need_rebuild = true;
                }
                CoreEvent::FolderItemsRemoved { keys, .. } => {
                    self.evict_missing_keys(&keys);
                    need_rebuild = true;
                    need_thumbs = true;
                }
                CoreEvent::FolderScanComplete {
                    total_items,
                    duration_ms,
                    ..
                } => {
                    let was_rescan = self.rescanning_in_place;
                    self.scanning = false;
                    self.rescanning_in_place = false;
                    self.sort_all_items();
                    need_rebuild = true;
                    need_thumbs = true;
                    if was_rescan {
                        self.show_toast(format!("Rescanned folder ({total_items} items)"), 2.0);
                    }
                    tracing::info!(total_items, duration_ms, "folder scan complete");
                }
                CoreEvent::ThumbnailReady { key, image } => {
                    let px =
                        Pixels::from_shared(image.width, image.height, Arc::clone(&image.rgba));
                    self.insert_thumb_pixels(key, 0, px);
                }
                CoreEvent::FullFrameReady {
                    key,
                    rotation_deg,
                    is_native_1to1,
                    image,
                } => {
                    let px =
                        Pixels::from_shared(image.width, image.height, Arc::clone(&image.rgba));
                    self.insert_full_pixels(key.clone(), rotation_deg, is_native_1to1, px);
                    if self.settings.labs_rgb_histogram
                        && self.current_item().is_some_and(|i| i.media_key == key)
                    {
                        self.pending_hist =
                            Some((key.clone(), Arc::clone(&image), self.clock_secs + 0.035));
                    }
                    if is_native_1to1 {
                        self.native_1to1_key = Some(key.clone());
                        if self.loading_1to1 {
                            self.loading_1to1 = false;
                        }
                    }
                    if self.loading_full_key.as_ref() == Some(&key) {
                        self.loading_full_key = None;
                    }
                }
                CoreEvent::VideoFrame {
                    key,
                    image,
                    pts_ms,
                    duration_ms,
                    playing,
                } => {
                    // Reuse existing GPU Pixels slot when streaming sequential frames of the same video.
                    if let Some((ref cur_key, ref px)) = self.video_pixels {
                        if cur_key == &key {
                            px.set_shared(image.width, image.height, Arc::clone(&image.rgba));
                        } else {
                            let px = Pixels::from_shared(
                                image.width,
                                image.height,
                                Arc::clone(&image.rgba),
                            );
                            self.video_pixels = Some((key.clone(), px));
                        }
                    } else {
                        let px = Pixels::from_shared(
                            image.width,
                            image.height,
                            Arc::clone(&image.rgba),
                        );
                        self.video_pixels = Some((key.clone(), px));
                    }
                    self.video.active_key = Some(key.clone());
                    self.video.pts_ms = pts_ms;
                    self.video.duration_ms = duration_ms;
                    self.video.playing = playing;
                    if self.loading_full_key.as_ref() == Some(&key) {
                        self.loading_full_key = None;
                    }
                }
                CoreEvent::ItemMissing { key, path } => {
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file")
                        .to_string();
                    let existed = self.key_to_all_idx.contains_key(&key);
                    self.evict_missing_keys(std::slice::from_ref(&key));
                    if let Some(ref eng) = self.engine {
                        eng.send(CoreCommand::RemoveMissingItem { key });
                    }
                    if existed {
                        self.show_toast(format!("Removed missing file {name}"), 2.5);
                        need_rebuild = true;
                        need_thumbs = true;
                    }
                }
                CoreEvent::FrameEvicted(key) => {
                    let in_compare = matches!(
                        &self.view_mode,
                        ViewMode::Compare { keys, .. } if keys.contains(&key)
                    );
                    if !in_compare {
                        self.remove_full_pixels(&key);
                        if self.native_1to1_key.as_ref() == Some(&key) {
                            self.native_1to1_key = None;
                        }
                    }
                }
                CoreEvent::ItemUpdated(updated) => {
                    if let Some(&idx) = self.key_to_all_idx.get(&updated.media_key) {
                        if let Some(slot) = self.all_items.get_mut(idx) {
                            *slot = updated;
                        }
                    }
                    need_rebuild = true;
                }
                CoreEvent::UndoRedoState { can_undo, can_redo } => {
                    self.can_undo = can_undo;
                    self.can_redo = can_redo;
                }
                CoreEvent::CacheCleared { freed_bytes } => {
                    self.disk_cache_bytes = 0;
                    self.thumb_pixels.clear();
                    self.thumb_pixels_bytes = 0;
                    self.visible_thumb_keys.clear();
                    self.thumb_lru.clear();
                    self.last_thumb_req_sig = None;
                    self.last_filmstrip_thumb_sig = None;
                    need_thumbs = true;
                    self.show_toast(
                        format!(
                            "Cleared {} from thumbnail cache",
                            viewer_core::model::format_file_size(freed_bytes)
                        ),
                        2.5,
                    );
                }
                CoreEvent::CacheStats {
                    disk_bytes,
                    ram_bytes,
                } => {
                    self.disk_cache_bytes = disk_bytes;
                    self.ram_cache_bytes = ram_bytes;
                }
                CoreEvent::ExportComplete(res) => {
                    self.export_dialog.running = false;
                    match res {
                        Ok(summary) => {
                            let msg = format!(
                                "Exported {} items ({:?})",
                                summary.item_count, summary.format
                            );
                            self.export_dialog.last_status = Some(msg.clone());
                            self.show_toast(msg, 3.0);
                        }
                        Err(err) => {
                            self.export_dialog.last_status = Some(format!("Error: {err}"));
                            self.show_toast(format!("Export failed: {err}"), 3.5);
                        }
                    }
                }
                CoreEvent::Toast(msg) => self.show_toast(msg, 2.5),
                CoreEvent::Error(err) => {
                    tracing::warn!(error = %err, "core error");
                    self.show_toast(err, 3.5);
                }
            }
        }

        if need_rebuild {
            self.rebuild_visible_and_sections();
        }
        if need_thumbs {
            self.request_thumbnails_for_viewport();
        }
        changed
    }

    fn evict_missing_keys(&mut self, keys: &[MediaKey]) {
        if keys.is_empty() {
            return;
        }
        let drop_set: HashSet<&MediaKey> = keys.iter().collect();
        self.all_items.retain(|it| !drop_set.contains(&it.media_key));
        self.rebuild_key_index();
        for k in keys {
            if let Some((_, bytes, _)) = self.thumb_pixels.remove(k) {
                self.thumb_pixels_bytes = self.thumb_pixels_bytes.saturating_sub(bytes);
            }
            self.visible_thumb_keys.remove(k);
            self.thumb_lru.retain(|x| x != k);
            self.remove_full_pixels(k);
            self.selected_keys.remove(k);
            if self.native_1to1_key.as_ref() == Some(k) {
                self.native_1to1_key = None;
            }
            if self.loading_full_key.as_ref() == Some(k) {
                self.loading_full_key = None;
            }
            if self.video_player.as_ref().map(|(vk, _)| vk) == Some(k) {
                self.stop_video_player();
            }
        }
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
    }

    pub fn rebuild_key_index(&mut self) {
        self.key_to_all_idx.clear();
        self.key_to_all_idx.reserve(self.all_items.len());
        for (i, it) in self.all_items.iter().enumerate() {
            self.key_to_all_idx.insert(it.media_key.clone(), i);
        }
    }

    pub fn sort_all_items(&mut self) {
        let dir = self.sort_order;
        self.all_items.sort_by(|a, b| {
            let ord = match (a.captured_utc_ms, b.captured_utc_ms) {
                (Some(ta), Some(tb)) => ta.cmp(&tb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.file_name().cmp(b.file_name()));
            match dir {
                SortOrder::Ascending => ord,
                SortOrder::Descending => ord.reverse(),
            }
        });
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.rebuild_key_index();
    }

    pub fn toggle_sort_order(&mut self) {
        let active_key = self.current_item().map(|i| i.media_key.clone());
        self.sort_order = self.sort_order.toggle();
        self.sort_all_items();
        self.rebuild_visible_and_sections();
        if let Some(k) = active_key {
            if let Some(pos) = self.visible_indices.iter().position(|&idx| {
                self.all_items
                    .get(idx)
                    .map(|it| it.media_key == k)
                    .unwrap_or(false)
            }) {
                self.active_index = pos;
            }
        }
        self.request_thumbnails_for_viewport();
    }

    pub fn set_grouping(&mut self, g: TimelineGrouping) {
        if g != TimelineGrouping::None {
            self.last_dated_grouping = g;
        }
        self.grouping = g;
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.rebuild_visible_and_sections();
        self.request_thumbnails_for_viewport();
    }

    pub fn toggle_pure_grid(&mut self) {
        if self.grouping == TimelineGrouping::None {
            let restore = if self.last_dated_grouping == TimelineGrouping::None {
                TimelineGrouping::Day
            } else {
                self.last_dated_grouping
            };
            self.set_grouping(restore);
        } else {
            self.set_grouping(TimelineGrouping::None);
        }
    }

    pub fn set_grid_layout(&mut self, mode: GridLayoutMode) {
        if self.grid_layout == mode {
            return;
        }
        self.grid_layout = mode;
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.rebuild_justified_rows();
        self.request_thumbnails_for_viewport();
    }

    pub fn toggle_grid_layout(&mut self) {
        let next = self.grid_layout.toggle();
        self.set_grid_layout(next);
    }

    pub fn mark_keyboard_focus(&mut self) {
        self.keyboard_focus_until = Some(self.clock_secs + 0.75);
    }

    pub fn clear_keyboard_focus(&mut self) {
        self.keyboard_focus_until = None;
    }

    /// Returns opacity `[0.0..=1.0]` for the transient keyboard-only focus hairline:
    /// full for 500 ms after pressing `Tab`, smooth linear fade over the final 250 ms.
    pub fn keyboard_focus_alpha(&self) -> f32 {
        let Some(until) = self.keyboard_focus_until else {
            return 0.0;
        };
        let rem = until - self.clock_secs;
        if rem <= 0.0 {
            0.0
        } else if rem >= 0.25 {
            1.0
        } else {
            (rem / 0.25) as f32
        }
    }

    pub fn is_path_copied(&self) -> bool {
        self.copied_path_until
            .is_some_and(|until| self.clock_secs < until)
    }

    pub fn is_log_copied(&self) -> bool {
        self.copied_log_until
            .is_some_and(|until| self.clock_secs < until)
    }

    pub fn toggle_quick_preview(&mut self) {
        if self.modal == Modal::QuickPreview {
            self.modal = Modal::None;
            self.stop_video_player();
            if let Some(ref eng) = self.engine {
                eng.send(CoreCommand::VideoClose);
                eng.send(CoreCommand::TrimMemory);
            }
        } else if !self.visible_indices.is_empty() && matches!(self.view_mode, ViewMode::Gallery) {
            self.modal = Modal::QuickPreview;
            self.request_active_media();
        }
    }

    /// Compute Quick Preview card `(width, height)` fitted to the active media's true aspect ratio
    /// inside the viewport so neither landscape nor portrait previews display empty bars.
    pub fn quick_preview_card_size(&self, item: &MediaItem) -> (f32, f32) {
        let max_w = (self.viewport_w - 64.0).max(360.0);
        let max_h = (self.viewport_h - 56.0).max(280.0);
        // Header (42) + 2x 1px hairlines + Footer (36) = 80 px fixed chrome.
        let chrome_h = 80.0f32;
        let media_max_h = (max_h - chrome_h).max(160.0);

        let mut ar = item.aspect_ratio();
        if item.media_type == MediaType::Video {
            let mut got_player_ar = false;
            if let Some((ref vk, ref player)) = self.video_player {
                if vk == &item.media_key {
                    if let Some((nw, nh)) = player.natural_size() {
                        if nw > 0 && nh > 0 {
                            let meta_rot = item.exif_summary.video_rotation_deg.unwrap_or(0);
                            let mut rot = (meta_rot + item.rotation_deg) % 360;
                            if let Some((iw, ih)) = item.effective_dimensions() {
                                if meta_rot % 180 == 90 && (nw >= nh) == (iw >= ih) {
                                    rot = item.rotation_deg % 360;
                                }
                            }
                            let (dw, dh) = if rot % 180 == 90 { (nh, nw) } else { (nw, nh) };
                            ar = dw as f32 / dh as f32;
                            got_player_ar = true;
                        }
                    }
                }
            }
            if !got_player_ar {
                if let Some((px, baked_rot)) = self.full_for(item) {
                    let (pw, ph) = px.size();
                    if pw > 0 && ph > 0 {
                        let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
                        let (dw, dh) = if rot_delta % 180 == 90 { (ph, pw) } else { (pw, ph) };
                        ar = dw as f32 / dh as f32;
                    }
                }
            }
        } else if let Some((px, baked_rot)) = self.full_for(item) {
            let (pw, ph) = px.size();
            if pw > 0 && ph > 0 {
                let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
                let (dw, dh) = if rot_delta % 180 == 90 { (ph, pw) } else { (pw, ph) };
                ar = dw as f32 / dh as f32;
            }
        }
        let ar = if ar.is_finite() && ar > 0.1 {
            ar.clamp(0.25, 4.0)
        } else {
            4.0 / 3.0
        };

        let mut media_w = max_w;
        let mut media_h = media_w / ar;
        if media_h > media_max_h {
            media_h = media_max_h;
            media_w = media_h * ar;
        }
        let card_w = media_w.max(320.0_f32.min(max_w));
        let card_h = media_h + chrome_h;
        (card_w.round(), card_h.round())
    }

    /// Pack visible items (respecting current grouping) into Google-Photos/Immich-style
    /// aspect-ratio-preserving justified rows filling `gallery_grid_w`.
    pub fn rebuild_justified_rows(&mut self) {
        let usable_w = (self.gallery_grid_w - 4.0).max(320.0);
        let mut rows: Vec<JustifiedRow> = Vec::new();
        let mut y = 8.0f32;

        let pack_indices = |indices: &[usize], rows: &mut Vec<JustifiedRow>, y: &mut f32| {
            let mut cur_items: Vec<(usize, f32)> = Vec::new(); // (vis_idx, clamped_ar)
            let mut ar_sum = 0.0f32;
            let flush = |items: &mut Vec<(usize, f32)>,
                         ar_sum: &mut f32,
                         fill_width: bool,
                         rows: &mut Vec<JustifiedRow>,
                         y: &mut f32| {
                if items.is_empty() {
                    return;
                }
                let gaps = JUSTIFIED_GAP * (items.len().saturating_sub(1) as f32);
                let avail_w = (usable_w - gaps).max(120.0);
                let row_h = if fill_width && *ar_sum > 0.0 {
                    (avail_w / *ar_sum).clamp(130.0, 320.0)
                } else {
                    JUSTIFIED_TARGET_H
                };
                let mut packed: Vec<(usize, f32)> = Vec::with_capacity(items.len());
                let mut used_w = 0.0f32;
                let last_idx = items.len() - 1;
                for (i, (vis_idx, ar)) in items.iter().enumerate() {
                    let w = if fill_width && i == last_idx {
                        (avail_w - used_w).max(40.0)
                    } else {
                        (row_h * ar).max(40.0)
                    };
                    used_w += w;
                    packed.push((*vis_idx, w));
                }
                let total_row_h = row_h + JUSTIFIED_GAP;
                rows.push(JustifiedRow::Media {
                    items: packed,
                    y: *y,
                    height: total_row_h,
                });
                *y += total_row_h;
                items.clear();
                *ar_sum = 0.0;
            };

            for &vis_idx in indices {
                let ar = self
                    .item_at_visible(vis_idx)
                    .map(|it| it.aspect_ratio().clamp(0.45, 2.5))
                    .unwrap_or(4.0 / 3.0);
                cur_items.push((vis_idx, ar));
                ar_sum += ar;
                let est_gaps = JUSTIFIED_GAP * (cur_items.len().saturating_sub(1) as f32);
                if ar_sum * JUSTIFIED_TARGET_H + est_gaps >= usable_w {
                    flush(&mut cur_items, &mut ar_sum, true, rows, y);
                }
            }
            if !cur_items.is_empty() {
                // Only stretch trailing row if it already fills >= 65% of row width.
                let est_gaps = JUSTIFIED_GAP * (cur_items.len().saturating_sub(1) as f32);
                let fill = (ar_sum * JUSTIFIED_TARGET_H + est_gaps) >= usable_w * 0.65;
                flush(&mut cur_items, &mut ar_sum, fill, rows, y);
            }
        };

        if self.grouping == TimelineGrouping::None {
            let all_vis: Vec<usize> = (0..self.visible_indices.len()).collect();
            pack_indices(&all_vis, &mut rows, &mut y);
        } else {
            for (sec_idx, sec) in self.sections.iter().enumerate() {
                rows.push(JustifiedRow::Header {
                    sec_idx,
                    y,
                    height: SECTION_HDR_H,
                });
                y += SECTION_HDR_H;
                pack_indices(&sec.indices, &mut rows, &mut y);
            }
        }

        self.justified_rows = rows;
        self.justified_total_h = y;
        self.justified_version = self.justified_version.wrapping_add(1);
        self.rebuild_scrubber_cache();
    }

    pub fn rebuild_visible_and_sections(&mut self) {
        let folder_filter = if !self.include_subfolders && !self.is_demo_mode {
            self.current_folder.as_deref()
        } else {
            None
        };

        self.visible_indices = self
            .all_items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                if let Some(root) = folder_filter {
                    if it.last_known_path.parent() != Some(root) {
                        return false;
                    }
                }
                self.filter.matches(it)
            })
            .map(|(i, _)| i)
            .collect();

        if self.visible_indices.is_empty() {
            self.active_index = 0;
        } else if self.active_index >= self.visible_indices.len() {
            self.active_index = self.visible_indices.len() - 1;
        }

        // Keep day buckets populated even in pure Grid mode so the right-edge date scrubber still works.
        let section_grouping = if self.grouping == TimelineGrouping::None {
            TimelineGrouping::Day
        } else {
            self.grouping
        };

        let mut raw_buckets: Vec<(String, String, Vec<usize>)> = Vec::new();
        let mut bucket_map: HashMap<String, usize> = HashMap::new();

        for (vis_pos, &all_idx) in self.visible_indices.iter().enumerate() {
            let item = &self.all_items[all_idx];
            let (bucket_key, bucket_date) = timeline_bucket(item, section_grouping);
            if let Some(&b_idx) = bucket_map.get(&bucket_key) {
                raw_buckets[b_idx].2.push(vis_pos);
            } else {
                bucket_map.insert(bucket_key.clone(), raw_buckets.len());
                raw_buckets.push((bucket_key, bucket_date, vec![vis_pos]));
            }
        }

        let mut sections: Vec<TimelineSectionData> = Vec::with_capacity(raw_buckets.len());
        let split_days = self.settings.labs_split_days_by_location;

        for (bucket_key, bucket_date, indices) in raw_buckets {
            if section_grouping != TimelineGrouping::Day {
                sections.push(TimelineSectionData {
                    key: bucket_key,
                    label: bucket_date,
                    location_pills: Vec::new(),
                    extra_locations_count: 0,
                    split_locations_count: None,
                    is_location_subdivider: false,
                    indices,
                });
                continue;
            }

            // Collect location observations across every item in the day and cluster by metro radius.
            let mut loc_entries: Vec<(String, Option<(f64, f64)>)> = Vec::new();
            let mut distinct_clusters: Vec<(String, Option<(f64, f64)>)> = Vec::new();
            for &vis_pos in &indices {
                let it = &self.all_items[self.visible_indices[vis_pos]];
                if let Some(loc) = it.location_label.as_deref().map(str::trim) {
                    if !loc.is_empty() {
                        let gps = match (it.gps_lat, it.gps_lon) {
                            (Some(lat), Some(lon)) => Some((lat, lon)),
                            _ => None,
                        };
                        loc_entries.push((loc.to_string(), gps));
                        if !distinct_clusters
                            .iter()
                            .any(|(lbl, cg)| same_location_cluster(lbl, *cg, loc, gps))
                        {
                            distinct_clusters.push((loc.to_string(), gps));
                        }
                    }
                }
            }
            let (day_pills, day_extra) = cluster_day_locations(&loc_entries);
            let total_clusters = distinct_clusters.len();

            if split_days && total_clusters >= 2 {
                let mut runs: Vec<(Option<String>, Vec<usize>)> = Vec::new();
                let mut active_loc: Option<String> = None;
                let mut active_gps: Option<(f64, f64)> = None;

                for &vis_pos in &indices {
                    let it = &self.all_items[self.visible_indices[vis_pos]];
                    let item_loc = it
                        .location_label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let item_gps = match (it.gps_lat, it.gps_lon) {
                        (Some(lat), Some(lon)) => Some((lat, lon)),
                        _ => None,
                    };

                    if let Some(loc) = item_loc {
                        if let Some(ref prev) = active_loc {
                            if is_city_level_change(prev, active_gps, loc, item_gps) {
                                runs.push((Some(loc.to_string()), vec![vis_pos]));
                                active_loc = Some(loc.to_string());
                                active_gps = item_gps;
                                continue;
                            }
                        } else {
                            // First located item adopts any leading GPS-less items in the first run.
                            active_loc = Some(loc.to_string());
                            active_gps = item_gps;
                            if let Some(first_run) = runs.first_mut() {
                                if first_run.0.is_none() {
                                    first_run.0 = Some(loc.to_string());
                                }
                                first_run.1.push(vis_pos);
                                continue;
                            }
                        }
                        if item_gps.is_some() {
                            active_gps = item_gps;
                        }
                    }

                    if let Some(last_run) = runs.last_mut() {
                        last_run.1.push(vis_pos);
                    } else {
                        runs.push((active_loc.clone(), vec![vis_pos]));
                    }
                }

                if runs.len() >= 2 {
                    for (ri, (run_loc, run_indices)) in runs.into_iter().enumerate() {
                        if ri == 0 {
                            sections.push(TimelineSectionData {
                                key: format!("{bucket_key}#0"),
                                label: bucket_date.clone(),
                                location_pills: run_loc.into_iter().collect(),
                                extra_locations_count: 0,
                                split_locations_count: Some(total_clusters),
                                is_location_subdivider: false,
                                indices: run_indices,
                            });
                        } else {
                            sections.push(TimelineSectionData {
                                key: format!("{bucket_key}#{ri}"),
                                label: run_loc.unwrap_or_else(|| "Other location".to_string()),
                                location_pills: Vec::new(),
                                extra_locations_count: 0,
                                split_locations_count: None,
                                is_location_subdivider: true,
                                indices: run_indices,
                            });
                        }
                    }
                    continue;
                }
            }

            sections.push(TimelineSectionData {
                key: bucket_key,
                label: bucket_date,
                location_pills: day_pills,
                extra_locations_count: day_extra,
                split_locations_count: None,
                is_location_subdivider: false,
                indices,
            });
        }

        self.sections = sections;
        self.rebuild_justified_rows();
    }

    pub fn item_at_visible(&self, vis_idx: usize) -> Option<&MediaItem> {
        let &all_idx = self.visible_indices.get(vis_idx)?;
        self.all_items.get(all_idx)
    }

    pub fn current_item(&self) -> Option<&MediaItem> {
        self.item_at_visible(self.active_index)
    }

    pub fn item_by_key(&self, key: &MediaKey) -> Option<&MediaItem> {
        if let Some(&idx) = self.key_to_all_idx.get(key) {
            if let Some(it) = self.all_items.get(idx) {
                if &it.media_key == key {
                    return Some(it);
                }
            }
        }
        self.all_items.iter().find(|it| &it.media_key == key)
    }

    /// Returns `(pixels, baked_rotation_deg)` for a thumbnail.
    pub fn thumb_for(&self, item: &MediaItem) -> Option<(&Pixels, u16)> {
        self.thumb_pixels
            .get(&item.media_key)
            .map(|(rot, _, px)| (px, *rot))
    }

    /// Returns `(pixels, baked_rotation_deg)` for full-res frame, falling back immediately to thumb.
    pub fn full_for(&self, item: &MediaItem) -> Option<(&Pixels, u16)> {
        if item.media_type == MediaType::Video {
            if let Some((ref vk, ref px)) = self.video_pixels {
                if vk == &item.media_key {
                    return Some((px, 0));
                }
            }
        }
        if let Some((rot, _, px)) = self.full_pixels.get(&item.media_key) {
            return Some((px, *rot));
        }
        self.thumb_for(item)
    }

    fn insert_thumb_pixels(&mut self, key: MediaKey, rot: u16, px: Pixels) {
        let (w, h) = px.size();
        let bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if let Some(pos) = self.thumb_lru.iter().position(|k| k == &key) {
            self.thumb_lru.remove(pos);
        }
        if let Some((_, old_bytes, _)) = self.thumb_pixels.insert(key.clone(), (rot, bytes, px)) {
            self.thumb_pixels_bytes = self.thumb_pixels_bytes.saturating_sub(old_bytes);
        }
        self.thumb_pixels_bytes = self.thumb_pixels_bytes.saturating_add(bytes);
        self.thumb_lru.push_back(key);

        let mut attempts = 0;
        while (self.thumb_pixels_bytes > THUMB_LRU_MAX_BYTES
            || self.thumb_lru.len() > THUMB_LRU_MAX_ITEMS)
            && attempts < self.thumb_lru.len()
        {
            let Some(oldest) = self.thumb_lru.pop_front() else {
                break;
            };
            if self.visible_thumb_keys.contains(&oldest) {
                self.thumb_lru.push_back(oldest);
                attempts += 1;
                continue;
            }
            if let Some((_, old_bytes, _)) = self.thumb_pixels.remove(&oldest) {
                self.thumb_pixels_bytes = self.thumb_pixels_bytes.saturating_sub(old_bytes);
            }
        }
    }

    pub(crate) fn insert_full_pixels(
        &mut self,
        key: MediaKey,
        rot: u16,
        is_native_1to1: bool,
        px: Pixels,
    ) {
        if let Some(pos) = self.full_lru.iter().position(|k| k == &key) {
            self.full_lru.remove(pos);
        }
        self.full_lru.push_back(key.clone());
        self.full_pixels.insert(key, (rot, is_native_1to1, px));
        let active_key = self.current_item().map(|i| i.media_key.clone());
        let compare_keys: Vec<MediaKey> = match &self.view_mode {
            ViewMode::Compare { keys, .. } => keys.clone(),
            _ => Vec::new(),
        };
        let cap = FULL_PIXELS_LRU_CAP.max(compare_keys.len());
        let mut attempts = 0;
        while self.full_lru.len() > cap && attempts < self.full_lru.len() {
            let Some(oldest) = self.full_lru.pop_front() else {
                break;
            };
            let pinned = active_key.as_ref() == Some(&oldest) || compare_keys.contains(&oldest);
            if pinned {
                self.full_lru.push_back(oldest);
                attempts += 1;
                continue;
            }
            self.full_pixels.remove(&oldest);
            if self.native_1to1_key.as_ref() == Some(&oldest) {
                self.native_1to1_key = None;
            }
        }
    }

    fn remove_full_pixels(&mut self, key: &MediaKey) {
        self.full_pixels.remove(key);
        if let Some(pos) = self.full_lru.iter().position(|k| k == key) {
            self.full_lru.remove(pos);
        }
    }

    /// Compute total scrollable content height for the active gallery layout mode.
    pub fn gallery_total_height(&self) -> f32 {
        if self.grid_layout == GridLayoutMode::Justified {
            return (self.justified_total_h + 16.0).max(0.0);
        }
        let cols = self.gallery_cols.max(1);
        let cell_h = 178.0f32;
        if self.grouping == TimelineGrouping::None {
            let rows = self.visible_indices.len().div_ceil(cols);
            return 16.0 + rows as f32 * cell_h;
        }
        let mut y = 16.0f32;
        for sec in &self.sections {
            y += SECTION_HDR_H + sec.indices.len().div_ceil(cols) as f32 * cell_h;
        }
        y
    }

    pub fn gallery_max_scroll_y(&self) -> f32 {
        (self.gallery_total_height() - self.gallery_viewport_h).max(0.0)
    }

    fn visible_span_days(&self) -> i64 {
        let mut min_ts = i64::MAX;
        let mut max_ts = i64::MIN;
        for &idx in &self.visible_indices {
            if let Some(ts) = self.all_items.get(idx).and_then(|i| i.captured_utc_ms) {
                min_ts = min_ts.min(ts);
                max_ts = max_ts.max(ts);
            }
        }
        if min_ts == i64::MAX || max_ts <= min_ts {
            0
        } else {
            (max_ts - min_ts) / 86_400_000
        }
    }

    fn item_at_scroll_frac(&self, frac: f32) -> Option<&MediaItem> {
        let total = if self.scrubber_cache.total_h > 0.0 {
            self.scrubber_cache.total_h
        } else {
            self.gallery_total_height()
        };
        let target_y = frac.clamp(0.0, 1.0) * (total - self.gallery_viewport_h).max(0.0);
        if self.grid_layout == GridLayoutMode::Justified && !self.justified_rows.is_empty() {
            let idx = self
                .justified_rows
                .partition_point(|row| match row {
                    JustifiedRow::Header { y, height, .. }
                    | JustifiedRow::Media { y, height, .. } => *y + *height < target_y,
                });
            for row in &self.justified_rows[idx.min(self.justified_rows.len())..] {
                if let JustifiedRow::Media { items, .. } = row {
                    if let Some((vi, _)) = items.first() {
                        return self.item_at_visible(*vi);
                    }
                }
            }
            return self
                .visible_indices
                .last()
                .and_then(|&i| self.all_items.get(i));
        }
        let sec_idx = self.section_index_at_y(target_y);
        let vis_idx = self
            .sections
            .get(sec_idx)
            .and_then(|s| s.indices.first())
            .copied()
            .unwrap_or(0);
        self.item_at_visible(vis_idx)
    }

    fn section_index_at_y(&self, target_y: f32) -> usize {
        let ys = &self.scrubber_cache.section_ys;
        if ys.is_empty() {
            return 0;
        }
        let pos = ys.partition_point(|&y| y <= target_y + 24.0);
        pos.saturating_sub(1).min(ys.len() - 1)
    }

    /// Update the live scrubber-thumb offset directly without triggering a full view rebuild.
    pub fn sync_scrubber_thumb_live(&self) {
        let rail_h = self.scrubber_rail_h.max(200.0);
        let total_h = self
            .scrubber_cache
            .total_h
            .max(self.gallery_total_height())
            .max(1.0);
        let max_scroll = (total_h - self.gallery_viewport_h).max(0.0);
        let scroll_frac = if max_scroll > 0.5 {
            (self.gallery_scroll_y / max_scroll).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let thumb_y = (scroll_frac * (rail_h - 4.0).max(0.0)).clamp(0.0, (rail_h - 4.0).max(0.0));
        self.scrubber_thumb_offset.set([0.0, thumb_y]);
    }

    /// Recompute `section_ys`, 72-bin activity histogram, and adaptive date tick labels once per
    /// layout/filter/resize change so pointer hover and drag stay instantaneous.
    pub fn rebuild_scrubber_cache(&mut self) {
        use chrono::{DateTime, Datelike};
        let n = self.sections.len();
        if n == 0 {
            self.scrubber_cache = ScrubberCache {
                bins: vec![0.0; SCRUBBER_BINS],
                major_ticks: Vec::new(),
                section_ys: Vec::new(),
                span_days: 0,
                total_h: 0.0,
            };
            self.sync_scrubber_thumb_live();
            return;
        }

        let total_h = self.gallery_total_height().max(1.0);
        let rail_h = self.scrubber_rail_h.max(200.0);
        let span_days = self.visible_span_days();

        // Compute every section Y offset in a single O(N) pass.
        let mut section_ys = Vec::with_capacity(n);
        if self.grid_layout == GridLayoutMode::Justified {
            if self.grouping == TimelineGrouping::None {
                let mut first_to_y: HashMap<usize, f32> = HashMap::new();
                for row in &self.justified_rows {
                    if let JustifiedRow::Media { items, y, .. } = row {
                        for &(vi, _) in items {
                            first_to_y.entry(vi).or_insert(*y);
                        }
                    }
                }
                for sec in &self.sections {
                    let y = sec
                        .indices
                        .first()
                        .and_then(|vi| first_to_y.get(vi).copied())
                        .unwrap_or(8.0);
                    section_ys.push(y);
                }
            } else {
                section_ys.resize(n, 8.0);
                for row in &self.justified_rows {
                    if let JustifiedRow::Header { sec_idx, y, .. } = row {
                        if let Some(slot) = section_ys.get_mut(*sec_idx) {
                            *slot = *y;
                        }
                    }
                }
            }
        } else {
            let cols = self.gallery_cols.max(1);
            let cell_h = 178.0f32;
            if self.grouping == TimelineGrouping::None {
                for sec in &self.sections {
                    let first = sec.indices.first().copied().unwrap_or(0);
                    section_ys.push(8.0 + (first / cols) as f32 * cell_h);
                }
            } else {
                let mut y = 8.0f32;
                for sec in &self.sections {
                    section_ys.push(y);
                    let rows = sec.indices.len().div_ceil(cols);
                    y += SECTION_HDR_H + rows as f32 * cell_h;
                }
            }
        }

        // Build 72-bin content-density waveform matching true scroll positions.
        let mut bins = vec![0.0f32; SCRUBBER_BINS];
        for (sec_idx, sec) in self.sections.iter().enumerate() {
            let y0 = section_ys[sec_idx].clamp(0.0, total_h);
            let y1 = section_ys
                .get(sec_idx + 1)
                .copied()
                .unwrap_or(total_h)
                .clamp(y0, total_h);
            let weight = (sec.indices.len() as f32).sqrt().max(0.5);
            let b0 = ((y0 / total_h) * (SCRUBBER_BINS as f32))
                .floor()
                .clamp(0.0, (SCRUBBER_BINS - 1) as f32) as usize;
            let b1 = ((y1 / total_h) * (SCRUBBER_BINS as f32))
                .floor()
                .clamp(b0 as f32, (SCRUBBER_BINS - 1) as f32) as usize;
            for (bi, slot) in bins.iter_mut().enumerate().take(b1 + 1).skip(b0) {
                let bump = if bi == b0 { weight * 1.15 } else { weight * 0.7 };
                *slot += bump;
            }
        }
        let max_bin = bins.iter().copied().fold(0.0f32, f32::max);
        if max_bin > 0.0 {
            for b in &mut bins {
                *b = (*b / max_bin).clamp(0.0, 1.0);
            }
        }

        // Build adaptive non-overlapping major date labels along the rail.
        let mut major_ticks = Vec::new();
        let mut last_major_key: Option<String> = None;
        let mut last_major_px = -1000.0f32;

        for (sec_idx, sec) in self.sections.iter().enumerate() {
            let y = section_ys[sec_idx];
            let frac = (y / total_h).clamp(0.0, 1.0);
            let px = frac * rail_h;
            let first_ts = sec
                .indices
                .first()
                .and_then(|&vi| self.item_at_visible(vi))
                .and_then(|it| it.captured_utc_ms);

            let (major_key, major_label) = if let Some(ms) = first_ts {
                if let Some(dt) = DateTime::from_timestamp_millis(ms) {
                    if span_days > 540 {
                        let k = format!("{}", dt.year());
                        (k.clone(), k)
                    } else if span_days >= 90 {
                        (dt.format("%Y-%m").to_string(), dt.format("%b %Y").to_string())
                    } else if span_days >= 14 {
                        (
                            dt.format("%G-W%V").to_string(),
                            dt.format("%b %-d").to_string(),
                        )
                    } else {
                        (
                            dt.format("%Y-%m-%d").to_string(),
                            dt.format("%b %-d").to_string(),
                        )
                    }
                } else {
                    (sec.key.clone(), sec.key.clone())
                }
            } else {
                (sec.key.clone(), sec.key.clone())
            };

            let is_new_major = last_major_key.as_deref() != Some(major_key.as_str());
            if is_new_major && (px - last_major_px >= 28.0 || sec_idx == 0) {
                last_major_key = Some(major_key);
                last_major_px = px;
                major_ticks.push(ScrubberTick {
                    frac,
                    label: Some(major_label),
                });
            }
        }

        self.scrubber_cache = ScrubberCache {
            bins,
            major_ticks,
            section_ys,
            span_days,
            total_h,
        };
        self.sync_scrubber_thumb_live();
    }

    /// Adaptive Immich / Google-Photos-style timeline ticks positioned proportionally along the rail.
    #[cfg(test)]
    pub fn build_smart_scrubber_ticks(&self) -> Vec<ScrubberTick> {
        self.scrubber_cache.major_ticks.clone()
    }

    /// Adaptive hover/drag tooltip label (more granular than rail labels, e.g. `"Sat, 26 Sep 2026"`).
    pub fn scrubber_label_at_frac(&self, frac: f32) -> Option<String> {
        use chrono::DateTime;
        let item = self.item_at_scroll_frac(frac)?;
        let ms = item.captured_utc_ms?;
        let dt = DateTime::from_timestamp_millis(ms)?;
        let span_days = self.scrubber_cache.span_days;
        let lbl = if span_days > 540 {
            dt.format("%b %Y").to_string()
        } else if span_days >= 14 {
            dt.format("%a, %-d %b %Y").to_string()
        } else {
            dt.format("%b %-d · %H:%M").to_string()
        };
        Some(lbl)
    }

    pub fn scroll_y_for_scrubber_frac(&self, frac: f32) -> f32 {
        frac.clamp(0.0, 1.0) * self.gallery_max_scroll_y()
    }

    /// Backwards-compatible helper delegating to viewport-aware thumbnail prefetching.
    pub fn request_visible_thumbnails(&mut self) {
        self.request_thumbnails_for_viewport();
    }

    /// Build the prioritized missing-thumbnail list for the current viewport (+1.0 ahead, +0.5 behind)
    /// while pinning on-screen keys in `visible_thumb_keys` so LRU eviction never drops visible tiles.
    pub fn build_viewport_thumb_requests(&mut self) -> Vec<(MediaKey, PathBuf, MediaType)> {
        self.visible_thumb_keys.clear();
        if self.visible_indices.is_empty() {
            return Vec::new();
        }
        let view_top = self.gallery_scroll_y.max(0.0);
        let view_h = self.gallery_viewport_h.max(400.0);
        let view_bot = view_top + view_h;
        let pin_top = (view_top - view_h * 0.5).max(0.0);
        let pin_bot = view_bot + view_h * 0.5;
        let ahead_bot = view_bot + view_h;
        let behind_top = pin_top;

        let mut visible_req = Vec::new();
        let mut ahead_req = Vec::new();
        let mut behind_req = Vec::new();

        let visit = |vis_idx: usize,
                     y0: f32,
                     y1: f32,
                     all_items: &[MediaItem],
                     visible_indices: &[usize],
                     thumb_pixels: &HashMap<MediaKey, (u16, usize, Pixels)>,
                     visible_thumb_keys: &mut HashSet<MediaKey>,
                     visible_req: &mut Vec<(MediaKey, PathBuf, MediaType)>,
                     ahead_req: &mut Vec<(MediaKey, PathBuf, MediaType)>,
                     behind_req: &mut Vec<(MediaKey, PathBuf, MediaType)>| {
            let Some(&all_idx) = visible_indices.get(vis_idx) else {
                return;
            };
            let Some(it) = all_items.get(all_idx) else {
                return;
            };
            if y1 >= pin_top && y0 <= pin_bot {
                visible_thumb_keys.insert(it.media_key.clone());
            }
            if !thumb_pixels.contains_key(&it.media_key) {
                let entry = (
                    it.media_key.clone(),
                    it.last_known_path.clone(),
                    it.media_type,
                );
                if y1 >= view_top && y0 <= view_bot {
                    visible_req.push(entry);
                } else if y0 > view_bot {
                    ahead_req.push(entry);
                } else {
                    behind_req.push(entry);
                }
            }
        };

        if self.grid_layout == GridLayoutMode::Justified {
            for row in &self.justified_rows {
                if let JustifiedRow::Media { items, y, height } = row {
                    let y0 = *y;
                    let y1 = y0 + *height;
                    if y1 < behind_top || y0 > ahead_bot {
                        continue;
                    }
                    for &(vis_idx, _) in items {
                        visit(
                            vis_idx,
                            y0,
                            y1,
                            &self.all_items,
                            &self.visible_indices,
                            &self.thumb_pixels,
                            &mut self.visible_thumb_keys,
                            &mut visible_req,
                            &mut ahead_req,
                            &mut behind_req,
                        );
                    }
                }
            }
            visible_req.extend(ahead_req);
            visible_req.extend(behind_req);
            visible_req.truncate(96);
            return visible_req;
        }

        let cols = self.gallery_cols.max(1);
        let cell_h = 178.0f32;
        let hdr_h = SECTION_HDR_H;

        if self.grouping == TimelineGrouping::None {
            let total = self.visible_indices.len();
            let total_rows = total.div_ceil(cols);
            for r in 0..total_rows {
                let y0 = 8.0 + r as f32 * cell_h;
                let y1 = y0 + cell_h;
                if y1 < behind_top || y0 > ahead_bot {
                    continue;
                }
                let start = r * cols;
                let end = (start + cols).min(total);
                for vis_idx in start..end {
                    visit(
                        vis_idx,
                        y0,
                        y1,
                        &self.all_items,
                        &self.visible_indices,
                        &self.thumb_pixels,
                        &mut self.visible_thumb_keys,
                        &mut visible_req,
                        &mut ahead_req,
                        &mut behind_req,
                    );
                }
            }
        } else {
            let mut y = 8.0f32;
            for sec in &self.sections {
                let rows = sec.indices.len().div_ceil(cols);
                let sec_y0 = y;
                let sec_y1 = y + hdr_h + rows as f32 * cell_h;
                if sec_y1 >= behind_top && sec_y0 <= ahead_bot {
                    for r in 0..rows {
                        let ry0 = y + hdr_h + r as f32 * cell_h;
                        let ry1 = ry0 + cell_h;
                        if ry1 < behind_top || ry0 > ahead_bot {
                            continue;
                        }
                        let start = r * cols;
                        let end = (start + cols).min(sec.indices.len());
                        for &vis_idx in &sec.indices[start..end] {
                            visit(
                                vis_idx,
                                ry0,
                                ry1,
                                &self.all_items,
                                &self.visible_indices,
                                &self.thumb_pixels,
                                &mut self.visible_thumb_keys,
                                &mut visible_req,
                                &mut ahead_req,
                                &mut behind_req,
                            );
                        }
                    }
                }
                y = sec_y1;
            }
        }

        visible_req.extend(ahead_req);
        visible_req.extend(behind_req);
        visible_req.truncate(96);
        visible_req
    }

    pub fn thumb_req_signature(items: &[(MediaKey, PathBuf, MediaType)]) -> (u64, usize) {
        let mut h = DefaultHasher::new();
        for (k, _, _) in items {
            k.hash(&mut h);
        }
        (h.finish(), items.len())
    }

    /// Request thumbnails for the currently scrolled viewport first, then 1 screen ahead, 0.5 behind,
    /// deduplicating identical consecutive requests.
    pub fn request_thumbnails_for_viewport(&mut self) {
        let items = self.build_viewport_thumb_requests();
        if items.is_empty() {
            return;
        }
        let sig = Self::thumb_req_signature(&items);
        if self.last_thumb_req_sig == Some(sig) {
            return;
        }
        self.last_thumb_req_sig = Some(sig);
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::RequestThumbnails { items });
        }
    }

    pub fn request_filmstrip_thumbnails_range(&mut self, lo: usize, hi: usize) {
        if self.visible_indices.is_empty() {
            return;
        }
        let hi = hi.min(self.visible_indices.len());
        let lo = lo.min(hi);
        let mut items = Vec::new();
        let mut pinned = HashSet::new();
        for vis_idx in lo..hi {
            if let Some(it) = self.item_at_visible(vis_idx) {
                pinned.insert(it.media_key.clone());
                if !self.thumb_pixels.contains_key(&it.media_key) {
                    items.push((
                        it.media_key.clone(),
                        it.last_known_path.clone(),
                        it.media_type,
                    ));
                }
            }
        }
        self.visible_thumb_keys = pinned;
        if items.is_empty() {
            return;
        }
        let sig = Self::thumb_req_signature(&items);
        if self.last_filmstrip_thumb_sig == Some(sig) {
            return;
        }
        self.last_filmstrip_thumb_sig = Some(sig);
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::RequestThumbnails { items });
        }
    }

    pub fn request_filmstrip_thumbnails(&mut self) {
        if self.visible_indices.is_empty() {
            return;
        }
        let lo = self.active_index.saturating_sub(14);
        let hi = (self.active_index + 18).min(self.visible_indices.len());
        self.request_filmstrip_thumbnails_range(lo, hi);
    }

    pub fn stop_video_player(&mut self) {
        if let Some((_, player)) = self.video_player.take() {
            player.pause();
        }
        self.video_scrub_target = None;
        self.video_last_time = 0.0;
        self.video_last_playing = false;
        self.video_last_seeking = false;
        self.video_last_failed = None;
        self.video.playing = false;
        self.video.pts_ms = 0;
        self.video.active_key = None;
        self.video_pixels = None;
    }

    pub fn request_active_media(&mut self) {
        self.zoom.reset();
        self.loading_1to1 = false;
        let Some(item) = self.current_item().cloned() else {
            self.loading_full_key = None;
            self.stop_video_player();
            return;
        };
        self.zoom.content_aspect = item.aspect_ratio();

        if item.media_type == MediaType::Video {
            self.loading_full_key = None;
            if self.is_demo_mode {
                self.stop_video_player();
                self.video.active_key = Some(item.media_key);
                self.video.duration_ms = item.exif_summary.duration_ms.unwrap_or(14_000);
                self.video.pts_ms = 0;
                self.video.playing = self.settings.autoplay_videos;
                return;
            }
            if !item.last_known_path.exists() {
                let name = item.file_name().to_string();
                let key = item.media_key.clone();
                self.stop_video_player();
                self.evict_missing_keys(std::slice::from_ref(&key));
                if let Some(ref eng) = self.engine {
                    eng.send(CoreCommand::RemoveMissingItem { key });
                }
                self.show_toast(format!("Removed missing file {name}"), 2.5);
                self.rebuild_visible_and_sections();
                return;
            }
            if let Some(ref eng) = self.engine {
                eng.send(CoreCommand::VideoClose);
            }
            let same_clip = self
                .video_player
                .as_ref()
                .is_some_and(|(k, _)| k == &item.media_key);
            if !same_clip {
                self.stop_video_player();
                let player = Player::file(&item.last_known_path);
                if let Some(ref w) = self.waker {
                    player.set_waker(w.clone());
                }
                player.set_muted(self.settings.muted);
                player.set_looping(false);
                if self.settings.autoplay_videos {
                    player.play();
                } else {
                    player.preload();
                }
                self.video.active_key = Some(item.media_key.clone());
                self.video.duration_ms = item.exif_summary.duration_ms.unwrap_or(0);
                self.video.playing = self.settings.autoplay_videos;
                self.video_last_playing = self.settings.autoplay_videos;
                self.video_player = Some((item.media_key.clone(), player));
            }
            if self.engine.is_some() {
                self.request_filmstrip_thumbnails();
            }
            return;
        }

        // Switching to a still image: tear down any live video player cleanly.
        self.stop_video_player();
        if let Some(ref eng) = self.engine {
            let have_matching = self
                .full_pixels
                .get(&item.media_key)
                .map(|(rot, _, _)| *rot == item.rotation_deg)
                .unwrap_or(false);
            self.loading_full_key = if have_matching {
                None
            } else {
                Some(item.media_key.clone())
            };

            eng.send(CoreCommand::VideoClose);
            let win = self
                .nav_direction
                .prefetch_window(self.active_index, self.visible_indices.len());
            let prefetch: Vec<(MediaKey, PathBuf, MediaType, u16, Option<u16>)> = win
                .into_iter()
                .filter_map(|vi| {
                    let it = self.item_at_visible(vi)?;
                    if it.media_type != MediaType::Image {
                        return None;
                    }
                    Some((
                        it.media_key.clone(),
                        it.last_known_path.clone(),
                        it.media_type,
                        it.rotation_deg,
                        it.exif_summary.exif_orientation,
                    ))
                })
                .collect();
            eng.send(CoreCommand::RequestFullFrame {
                key: item.media_key,
                path: item.last_known_path,
                media_type: item.media_type,
                rotation_deg: item.rotation_deg,
                exif_orientation: item.exif_summary.exif_orientation,
                prefetch,
                direction: self.nav_direction,
            });
            self.request_filmstrip_thumbnails();
        }
    }

    /// Lazily trigger native 1:1 full-resolution decode when zooming > 1.15x or holding `z` loupe.
    pub fn request_full_res_1to1_if_zoomed(&mut self) {
        if !(self.zoom.loupe_active || self.zoom.scale > 1.15) {
            return;
        }
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        if item.media_type != MediaType::Image {
            return;
        }
        if self.native_1to1_key.as_ref() == Some(&item.media_key) {
            return;
        }
        if let Some((rot, true, _)) = self.full_pixels.get(&item.media_key) {
            if *rot == item.rotation_deg {
                self.native_1to1_key = Some(item.media_key);
                return;
            }
        }
        if let Some(ref eng) = self.engine {
            if !self.loading_1to1 {
                self.loading_1to1 = true;
                eng.send(CoreCommand::RequestFullRes1to1 {
                    key: item.media_key,
                    path: item.last_known_path,
                    media_type: item.media_type,
                    rotation_deg: item.rotation_deg,
                    exif_orientation: item.exif_summary.exif_orientation,
                });
            }
        }
    }

    /// True when the active item in Pillarbox should auto-collapse both sidebars (aspect > 1.65).
    /// Portrait and 4:3/3:2 videos keep both sidebars visible since vertical/horizontal space exists.
    pub fn should_auto_collapse(&self, item: &MediaItem) -> bool {
        item.aspect_ratio() > self.settings.auto_collapse_aspect_ratio
    }

    /// Effective sidebar visibility for Pillarbox Viewer, respecting smart auto-collapse + `i` override.
    pub fn pillarbox_sidebars_visible(&self) -> (bool, bool) {
        let Some(item) = self.current_item() else {
            return (true, true);
        };
        let auto = self.should_auto_collapse(item);
        if auto {
            // Temporary overlay ONLY for the active item toggled with `i`.
            let overlay = self.temp_overlay_sidebars_for.as_ref() == Some(&item.media_key);
            (overlay, overlay)
        } else {
            let show = !self.user_hide_sidebars;
            (show, show)
        }
    }

    pub fn toggle_sidebars(&mut self) {
        match &mut self.view_mode {
            ViewMode::Pillarbox => {
                let was_left = self.pillarbox_sidebars_visible().0;
                if let Some(item) = self.current_item().cloned() {
                    if self.should_auto_collapse(&item) {
                        if self.temp_overlay_sidebars_for.as_ref() == Some(&item.media_key) {
                            self.temp_overlay_sidebars_for = None;
                        } else {
                            self.temp_overlay_sidebars_for = Some(item.media_key);
                        }
                    } else {
                        self.user_hide_sidebars = !self.user_hide_sidebars;
                    }
                }
                if !was_left && self.pillarbox_sidebars_visible().0 {
                    self.pending_filmstrip_center = true;
                    self.pending_filmstrip_instant = true;
                    self.last_filmstrip_thumb_sig = None;
                    self.request_filmstrip_thumbnails();
                }
            }
            ViewMode::Compare { show_inspector, .. } => {
                *show_inspector = !*show_inspector;
            }
            _ => {}
        }
    }

    pub fn step_to(&mut self, next_vis_idx: usize) {
        if self.visible_indices.is_empty() {
            return;
        }
        let clamped = next_vis_idx.min(self.visible_indices.len() - 1);
        if clamped > self.active_index {
            self.nav_direction = NavDirection::Forward;
        } else if clamped < self.active_index {
            self.nav_direction = NavDirection::Backward;
        }
        self.active_index = clamped;
        // Release native 1:1 frame immediately when stepping away from it so RAM/VRAM stay bounded.
        if let Some(old_1to1) = self.native_1to1_key.clone() {
            let active_key = self.current_item().map(|i| &i.media_key);
            if active_key != Some(&old_1to1) {
                self.remove_full_pixels(&old_1to1);
                self.native_1to1_key = None;
                if let Some(ref eng) = self.engine {
                    eng.send(CoreCommand::TrimMemory);
                }
            }
        }
        // Temporary `i` overlay reverts automatically when stepping to another item.
        if let Some(it) = self.current_item() {
            if self.temp_overlay_sidebars_for.as_ref() != Some(&it.media_key) {
                self.temp_overlay_sidebars_for = None;
            }
        }
        if !matches!(self.view_mode, ViewMode::Gallery) || self.modal == Modal::QuickPreview {
            self.request_active_media();
        }
        if matches!(self.view_mode, ViewMode::Fullscreen { .. }) && self.settings.fullscreen_hud_pill {
            if let Some(it) = self.current_item() {
                let text = format!(
                    "{} / {} · {}",
                    self.active_index + 1,
                    self.visible_indices.len(),
                    it.file_name()
                );
                self.hud_pill = Some(HudPill {
                    text,
                    expires_at: self.clock_secs + 1.8,
                });
            }
        }
    }

    pub fn step_delta(&mut self, delta: isize) {
        if self.visible_indices.is_empty() {
            return;
        }
        let target = (self.active_index as isize + delta)
            .clamp(0, (self.visible_indices.len() as isize) - 1) as usize;
        self.step_to(target);
    }

    /// Column-aligned 2D vertical navigation across Uniform Grid, Justified Rows, and variable-length sections.
    pub fn step_grid_vertical(&mut self, delta_rows: isize) {
        if self.visible_indices.is_empty() || delta_rows == 0 {
            return;
        }

        if self.grid_layout == GridLayoutMode::Justified {
            let media_rows: Vec<&[(usize, f32)]> = self
                .justified_rows
                .iter()
                .filter_map(|r| match r {
                    JustifiedRow::Media { items, .. } => Some(items.as_slice()),
                    JustifiedRow::Header { .. } => None,
                })
                .collect();
            if media_rows.is_empty() {
                return;
            }
            let mut cur_row = 0usize;
            let mut cur_cx = 0.0f32;
            'find: for (ri, row) in media_rows.iter().enumerate() {
                let mut x = 0.0f32;
                for &(vi, w) in *row {
                    if vi == self.active_index {
                        cur_row = ri;
                        cur_cx = x + w * 0.5;
                        break 'find;
                    }
                    x += w + JUSTIFIED_GAP;
                }
            }
            let next_ri = (cur_row as isize + delta_rows)
                .clamp(0, (media_rows.len() as isize) - 1) as usize;
            let target_row = media_rows[next_ri];
            let mut best_vi = target_row[0].0;
            let mut best_dist = f32::MAX;
            let mut x = 0.0f32;
            for &(vi, w) in target_row {
                let cx = x + w * 0.5;
                let d = (cx - cur_cx).abs();
                if d < best_dist {
                    best_dist = d;
                    best_vi = vi;
                }
                x += w + JUSTIFIED_GAP;
            }
            self.step_to(best_vi);
            return;
        }

        let cols = self.gallery_cols.max(1);

        if self.grouping == TimelineGrouping::None {
            let total = self.visible_indices.len();
            let total_rows = total.div_ceil(cols);
            let cur_row = self.active_index / cols;
            let cur_col = self.active_index % cols;
            let next_row = (cur_row as isize + delta_rows)
                .clamp(0, (total_rows as isize) - 1) as usize;
            let row_start = next_row * cols;
            let row_end = (row_start + cols).min(total);
            let target = (row_start + cur_col).min(row_end - 1);
            self.step_to(target);
            return;
        }

        // Compact flat row list storing exact `vis_pos` values for current target row.
        let mut rows: Vec<&[usize]> = Vec::new();
        let mut found: Option<(usize, usize)> = None;
        for sec in &self.sections {
            for chunk in sec.indices.chunks(cols) {
                let r_idx = rows.len();
                if let Some(c) = chunk.iter().position(|&v| v == self.active_index) {
                    found = Some((r_idx, c));
                }
                rows.push(chunk);
            }
        }
        if rows.is_empty() {
            return;
        }
        let (cur_r, cur_c) = found.unwrap_or((0, 0));
        let next_r = (cur_r as isize + delta_rows)
            .clamp(0, (rows.len() as isize) - 1) as usize;
        let target_row = rows[next_r];
        let target = target_row[cur_c.min(target_row.len() - 1)];
        self.step_to(target);
    }

    /// Return the target `MediaKey` for culling actions (focused Compare pane or active item).
    pub fn active_culling_key(&self) -> Option<MediaKey> {
        match &self.view_mode {
            ViewMode::Compare {
                keys, focused_pane, ..
            } => keys.get(*focused_pane).cloned(),
            _ => self.current_item().map(|i| i.media_key.clone()),
        }
    }

    pub fn apply_culling(&mut self, key: &MediaKey, field: CullingField, new_value: i64) {
        let pos = self
            .key_to_all_idx
            .get(key)
            .copied()
            .filter(|&i| self.all_items.get(i).map(|it| &it.media_key == key).unwrap_or(false))
            .or_else(|| self.all_items.iter().position(|it| &it.media_key == key));
        let Some(pos) = pos else {
            return;
        };
        let old_value = match field {
            CullingField::Rating => self.all_items[pos].rating as i64,
            CullingField::Favorite => self.all_items[pos].is_favorite as i64,
            CullingField::Rejected => self.all_items[pos].is_rejected as i64,
            CullingField::NeedsRefocus => self.all_items[pos].needs_refocus as i64,
            CullingField::Rotation => self.all_items[pos].rotation_deg as i64,
        };
        let norm_new = match field {
            CullingField::Rating => new_value.clamp(0, 5),
            CullingField::Favorite | CullingField::Rejected | CullingField::NeedsRefocus => {
                if new_value != 0 { 1 } else { 0 }
            }
            CullingField::Rotation => normalize_rotation(new_value as i32) as i64,
        };
        if old_value == norm_new {
            return;
        }

        // Update local state immediately for snappy UI response (rotation applied via GPU delta).
        match field {
            CullingField::Rating => self.all_items[pos].rating = norm_new as u8,
            CullingField::Favorite => self.all_items[pos].is_favorite = norm_new != 0,
            CullingField::Rejected => self.all_items[pos].is_rejected = norm_new != 0,
            CullingField::NeedsRefocus => self.all_items[pos].needs_refocus = norm_new != 0,
            CullingField::Rotation => {
                if self.visual_rot_key.as_ref() != Some(key) {
                    self.visual_rot_key = Some(key.clone());
                    self.visual_rot_deg = old_value as f32;
                }
                let mut delta = (norm_new - old_value) as i32;
                if delta <= -180 {
                    delta += 360;
                } else if delta > 180 {
                    delta -= 360;
                }
                self.visual_rot_deg += delta as f32;
                self.all_items[pos].rotation_deg = norm_new as u16;
            }
        }

        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::SetCulling {
                key: key.clone(),
                field,
                new_value: norm_new,
            });
        } else {
            self.local_undo.push(CullingMutation {
                media_key: key.clone(),
                field,
                old_value,
                new_value: norm_new,
            });
            self.can_undo = self.local_undo.can_undo();
            self.can_redo = self.local_undo.can_redo();
        }

        let prev_active = self.active_index;
        self.rebuild_visible_and_sections();

        // Auto-advance on Reject when `Hide Rejected` is active in Pillarbox/Fullscreen.
        if field == CullingField::Rejected
            && norm_new == 1
            && self.filter.reject == RejectFilter::HideRejected
            && matches!(self.view_mode, ViewMode::Pillarbox | ViewMode::Fullscreen { .. })
        {
            if !self.visible_indices.is_empty() {
                self.active_index = prev_active.min(self.visible_indices.len() - 1);
                self.request_active_media();
            }
        }
    }

    pub fn toggle_reject_active(&mut self) {
        if let Some(key) = self.active_culling_key() {
            let is_rej = self.item_by_key(&key).map(|i| i.is_rejected).unwrap_or(false);
            self.apply_culling(&key, CullingField::Rejected, (!is_rej) as i64);
        }
    }

    pub fn toggle_favorite_active(&mut self) {
        if let Some(key) = self.active_culling_key() {
            let is_fav = self.item_by_key(&key).map(|i| i.is_favorite).unwrap_or(false);
            self.apply_culling(&key, CullingField::Favorite, (!is_fav) as i64);
        }
    }

    pub fn toggle_refocus_active(&mut self) {
        if let Some(key) = self.active_culling_key() {
            let cur = self
                .item_by_key(&key)
                .map(|i| i.needs_refocus)
                .unwrap_or(false);
            self.apply_culling(&key, CullingField::NeedsRefocus, (!cur) as i64);
        }
    }

    /// Compute any due debounced RGB histogram overlay (called from `poll`).
    pub fn flush_pending_hist(&mut self, now: f64) -> bool {
        if !self.settings.labs_rgb_histogram {
            self.pending_hist = None;
            return false;
        }
        let due = self
            .pending_hist
            .as_ref()
            .is_some_and(|(_, _, ready_at)| now >= *ready_at);
        if !due {
            return false;
        }
        let Some((key, image, _)) = self.pending_hist.take() else {
            return false;
        };
        let px = render_rgb_histogram_pixels(&image);
        if let Some(pos) = self.rgb_hist_lru.iter().position(|k| k == &key) {
            self.rgb_hist_lru.remove(pos);
        }
        self.rgb_hist_lru.push_back(key.clone());
        self.rgb_hist_cache.insert(key, px);
        while self.rgb_hist_lru.len() > 32 {
            if let Some(old) = self.rgb_hist_lru.pop_front() {
                self.rgb_hist_cache.remove(&old);
            }
        }
        true
    }

    pub fn rotate_active(&mut self, delta_deg: i32) {
        if let Some(key) = self.active_culling_key() {
            let cur = self.item_by_key(&key).map(|i| i.rotation_deg as i32).unwrap_or(0);
            let next = normalize_rotation(cur + delta_deg) as i64;
            self.apply_culling(&key, CullingField::Rotation, next);
        }
    }

    pub fn visual_rotation_for(&self, item: &MediaItem) -> f32 {
        if self.visual_rot_key.as_ref() == Some(&item.media_key) {
            self.visual_rot_deg
        } else {
            item.rotation_deg as f32
        }
    }

    pub fn reset_rotation_active(&mut self) {
        if let Some(key) = self.active_culling_key() {
            self.apply_culling(&key, CullingField::Rotation, 0);
        }
    }

    pub fn undo(&mut self) {
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::Undo);
        } else if let Some(m) = self.local_undo.pop_undo() {
            if let Some(it) = self.all_items.iter_mut().find(|i| i.media_key == m.media_key) {
                match m.field {
                    CullingField::Rating => it.rating = m.old_value.clamp(0, 5) as u8,
                    CullingField::Favorite => it.is_favorite = m.old_value != 0,
                    CullingField::Rejected => it.is_rejected = m.old_value != 0,
                    CullingField::NeedsRefocus => it.needs_refocus = m.old_value != 0,
                    CullingField::Rotation => it.rotation_deg = normalize_rotation(m.old_value as i32),
                }
            }
            self.can_undo = self.local_undo.can_undo();
            self.can_redo = self.local_undo.can_redo();
            self.rebuild_visible_and_sections();
        }
    }

    pub fn redo(&mut self) {
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::Redo);
        } else if let Some(m) = self.local_undo.pop_redo() {
            if let Some(it) = self.all_items.iter_mut().find(|i| i.media_key == m.media_key) {
                match m.field {
                    CullingField::Rating => it.rating = m.new_value.clamp(0, 5) as u8,
                    CullingField::Favorite => it.is_favorite = m.new_value != 0,
                    CullingField::Rejected => it.is_rejected = m.new_value != 0,
                    CullingField::NeedsRefocus => it.needs_refocus = m.new_value != 0,
                    CullingField::Rotation => it.rotation_deg = normalize_rotation(m.new_value as i32),
                }
            }
            self.can_undo = self.local_undo.can_undo();
            self.can_redo = self.local_undo.can_redo();
            self.rebuild_visible_and_sections();
        }
    }

    pub fn toggle_selection_at(&mut self, vis_idx: usize) {
        let Some(item) = self.item_at_visible(vis_idx).cloned() else {
            return;
        };
        if self.compare_select_mode {
            if item.media_type == MediaType::Video {
                self.show_toast("Compare Mode supports images only", 2.2);
                return;
            }
            if !self.selected_keys.remove(&item.media_key) {
                if self.selected_keys.len() >= 4 {
                    self.show_toast("Select at most 4 images to compare", 2.2);
                    return;
                }
                self.selected_keys.insert(item.media_key);
            }
            self.selection_anchor = Some(vis_idx);
            return;
        }
        if !self.selected_keys.remove(&item.media_key) {
            self.selected_keys.insert(item.media_key);
        }
        self.selection_anchor = Some(vis_idx);
    }

    pub fn select_range_to(&mut self, vis_idx: usize) {
        let anchor = self.selection_anchor.unwrap_or(self.active_index);
        let lo = anchor.min(vis_idx);
        let hi = anchor.max(vis_idx);
        for i in lo..=hi {
            if let Some(it) = self.item_at_visible(i) {
                if self.compare_select_mode && it.media_type == MediaType::Video {
                    continue;
                }
                if self.compare_select_mode && self.selected_keys.len() >= 4 {
                    break;
                }
                self.selected_keys.insert(it.media_key.clone());
            }
        }
    }

    pub fn enter_compare_from_gallery(&mut self) {
        self.compare_select_mode = true;
        self.selection_mode = false;
        // Drop any pre-selected videos or overflow past 4.
        let kept: Vec<MediaKey> = self
            .visible_indices
            .iter()
            .filter_map(|&idx| self.all_items.get(idx))
            .filter(|it| it.media_type == MediaType::Image && self.selected_keys.contains(&it.media_key))
            .take(4)
            .map(|it| it.media_key.clone())
            .collect();
        self.selected_keys = kept.into_iter().collect();
    }

    pub fn confirm_compare_selection(&mut self) {
        let keys: Vec<MediaKey> = self
            .visible_indices
            .iter()
            .filter_map(|&idx| self.all_items.get(idx))
            .filter(|it| it.media_type == MediaType::Image && self.selected_keys.contains(&it.media_key))
            .take(4)
            .map(|it| it.media_key.clone())
            .collect();
        if keys.len() < 2 {
            self.show_toast("Select 2 to 4 images to compare", 2.5);
            return;
        }
        self.compare_select_mode = false;
        self.zoom.reset();
        if let Some(it) = self.item_by_key(&keys[0]) {
            self.zoom.content_aspect = it.aspect_ratio();
        }
        self.request_compare_frames(&keys);
        self.view_mode = ViewMode::Compare {
            keys,
            focused_pane: 0,
            return_to: ReturnView::Gallery,
            show_inspector: false,
        };
    }

    fn request_compare_frames(&mut self, keys: &[MediaKey]) {
        let Some(ref eng) = self.engine else {
            return;
        };
        let items: Vec<(MediaKey, PathBuf, MediaType, u16, Option<u16>)> = keys
            .iter()
            .filter_map(|k| {
                let it = self.item_by_key(k)?;
                if it.media_type != MediaType::Image {
                    return None;
                }
                let already_decoded = self
                    .full_pixels
                    .get(&it.media_key)
                    .is_some_and(|(rot, _, _)| *rot == it.rotation_deg);
                if already_decoded {
                    return None;
                }
                Some((
                    it.media_key.clone(),
                    it.last_known_path.clone(),
                    it.media_type,
                    it.rotation_deg,
                    it.exif_summary.exif_orientation,
                ))
            })
            .collect();
        if !items.is_empty() {
            eng.send(CoreCommand::RequestCompareFrames { items });
        }
    }

    pub fn fast_compare_from_pillarbox(&mut self) {
        let Some(cur) = self.current_item().cloned() else {
            return;
        };
        if cur.media_type == MediaType::Video {
            self.show_toast("Compare Mode supports images only", 2.5);
            return;
        }
        let next_still = ((self.active_index + 1)..self.visible_indices.len())
            .find_map(|vi| {
                let it = self.item_at_visible(vi)?;
                (it.media_type == MediaType::Image).then(|| it.media_key.clone())
            })
            .or_else(|| {
                (0..self.active_index).rev().find_map(|vi| {
                    let it = self.item_at_visible(vi)?;
                    (it.media_type == MediaType::Image).then(|| it.media_key.clone())
                })
            });
        let Some(second) = next_still else {
            self.show_toast("Select 2 to 4 images to compare", 2.5);
            return;
        };
        self.zoom.reset();
        self.zoom.content_aspect = cur.aspect_ratio();
        let keys = vec![cur.media_key, second];
        self.request_compare_frames(&keys);
        self.view_mode = ViewMode::Compare {
            keys,
            focused_pane: 0,
            return_to: ReturnView::Pillarbox,
            show_inspector: false,
        };
    }

    pub(crate) fn return_to_view(&mut self, return_to: ReturnView, tx: &mut Tx) {
        match return_to {
            ReturnView::Gallery => {
                self.stop_video_player();
                if let Some(ref eng) = self.engine {
                    eng.send(CoreCommand::VideoClose);
                    eng.send(CoreCommand::TrimMemory);
                }
                self.full_pixels.clear();
                self.full_lru.clear();
                self.native_1to1_key = None;
                self.loading_full_key = None;
                self.loading_1to1 = false;
                self.view_mode = ViewMode::Gallery;
                self.pending_gallery_scroll = Some(self.gallery_scroll_y);
                tx.scroll_to_instant("gallery-scroll", 0.0, self.gallery_scroll_y);
            }
            ReturnView::Pillarbox => {
                self.view_mode = ViewMode::Pillarbox;
                self.pending_filmstrip_center = true;
                self.pending_filmstrip_instant = true;
                if let Some(it) = self.current_item() {
                    tx.scroll_center_in_instant(
                        "filmstrip-panel",
                        format!("fs-{}", it.media_key.as_str()),
                    );
                }
            }
        }
    }

    pub fn toggle_fullscreen(&mut self, tx: &mut Tx) {
        match self.view_mode.clone() {
            ViewMode::Gallery => {
                self.view_mode = ViewMode::Fullscreen {
                    return_to: ReturnView::Gallery,
                };
                tx.set_full_screen(true);
                self.request_active_media();
            }
            ViewMode::Pillarbox => {
                self.view_mode = ViewMode::Fullscreen {
                    return_to: ReturnView::Pillarbox,
                };
                tx.set_full_screen(true);
            }
            ViewMode::Fullscreen { return_to } => {
                tx.set_full_screen(false);
                self.return_to_view(return_to, tx);
            }
            ViewMode::Compare { return_to, .. } => {
                self.return_to_view(return_to, tx);
            }
        }
    }

    pub fn step_back(&mut self, tx: &mut Tx) {
        match self.view_mode.clone() {
            ViewMode::Gallery => {
                // Explicit spec §7.1: `q` is a no-op in Gallery View; Esc clears selection/compare.
            }
            ViewMode::Pillarbox => {
                self.zoom.reset();
                self.return_to_view(ReturnView::Gallery, tx);
            }
            ViewMode::Fullscreen { return_to } => {
                tx.set_full_screen(false);
                self.zoom.reset();
                self.return_to_view(return_to, tx);
            }
            ViewMode::Compare { return_to, .. } => {
                self.zoom.reset();
                self.return_to_view(return_to, tx);
            }
        }
    }

    pub fn open_folder(&mut self, path: PathBuf) {
        self.stop_video_player();
        self.current_folder = Some(path.clone());
        self.window_state.last_folder = Some(path.clone());
        self.rescanning_in_place = false;
        self.selected_keys.clear();
        self.compare_select_mode = false;
        self.selection_mode = false;
        self.active_index = 0;
        self.gallery_scroll_y = 0.0;
        self.pending_gallery_scroll = None;
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.last_thumb_scroll_y = 0.0;
        self.scanning = true;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::OpenFolder {
                path,
                include_subfolders: self.include_subfolders,
            });
        }
    }

    /// Re-run folder reconciliation in place without resetting gallery scroll or active item.
    pub fn rescan_current_folder(&mut self) {
        let Some(path) = self.current_folder.clone() else {
            return;
        };
        if !path.is_dir() {
            self.show_toast("Current folder is unavailable", 2.5);
            return;
        }
        self.rescanning_in_place = true;
        self.pending_gallery_scroll = Some(self.gallery_scroll_y);
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.scanning = true;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::OpenFolder {
                path,
                include_subfolders: self.include_subfolders,
            });
        }
    }

    /// Zero-walk subfolder toggle: filters already-loaded recursive index in-memory and persists flag.
    pub fn toggle_subfolders(&mut self) {
        self.include_subfolders = !self.include_subfolders;
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.rebuild_visible_and_sections();
        self.request_thumbnails_for_viewport();
        if let (Some(eng), Some(folder)) = (&self.engine, self.current_folder.clone()) {
            eng.send(CoreCommand::SetIncludeSubfolders {
                path: folder,
                include_subfolders: self.include_subfolders,
            });
        }
    }

    pub fn video_duration_secs(&self) -> f64 {
        if let Some((_, ref player)) = self.video_player {
            if let Some(d) = player.duration().filter(|d| *d > 0.0 && d.is_finite()) {
                return d;
            }
        }
        (self.video.duration_ms as f64 / 1000.0).max(0.0)
    }

    pub fn video_current_secs(&self) -> f64 {
        if let Some(target) = self.video_scrub_target {
            return target;
        }
        if let Some((_, ref player)) = self.video_player {
            let t = player.time();
            if t.is_finite() && t >= 0.0 {
                return t;
            }
        }
        (self.video.pts_ms as f64) / 1000.0
    }

    pub fn video_is_playing(&self) -> bool {
        if let Some((_, ref player)) = self.video_player {
            player.is_playing()
        } else {
            self.video.playing
        }
    }

    pub fn toggle_video_play(&mut self) {
        if let Some((_, ref player)) = self.video_player {
            if player.is_playing() {
                player.pause();
                self.video.playing = false;
                self.video_last_playing = false;
            } else {
                let dur = player.duration().unwrap_or(0.0);
                if matches!(player.state(), PlayerState::Ended)
                    || (dur > 0.2 && player.time() >= dur - 0.15)
                {
                    player.seek(0.0);
                }
                player.play();
                self.video.playing = true;
                self.video_last_playing = true;
            }
            return;
        }
        self.video.playing = !self.video.playing;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::VideoSetPlaying(self.video.playing));
        }
    }

    pub fn toggle_video_mute(&mut self) {
        self.settings.muted = !self.settings.muted;
        if let Some((_, ref player)) = self.video_player {
            player.set_muted(self.settings.muted);
        }
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::VideoSetMuted(self.settings.muted));
            eng.send(CoreCommand::UpdateSettings(self.settings.clone()));
        }
        self.show_toast(
            if self.settings.muted { "Audio muted" } else { "Audio unmuted" },
            1.6,
        );
    }

    pub fn seek_video_to(&mut self, secs: f64, fast: bool) {
        let dur = self.video_duration_secs();
        let clamped = if dur > 0.0 {
            secs.clamp(0.0, dur)
        } else {
            secs.max(0.0)
        };
        if let Some((_, ref player)) = self.video_player {
            if fast {
                player.seek_fast(clamped);
            } else {
                player.seek(clamped);
            }
            self.video.pts_ms = (clamped * 1000.0).round() as u64;
            self.video_last_time = clamped;
            return;
        }
        self.video.pts_ms = (clamped * 1000.0).round() as u64;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::VideoSeek {
                target_ms: self.video.pts_ms,
                throttle: fast,
            });
        }
    }

    pub fn seek_video_relative(&mut self, delta_ms: i64) {
        let cur = self.video_current_secs();
        let next = cur + (delta_ms as f64) / 1000.0;
        self.seek_video_to(next, false);
    }

    pub fn step_video_frame(&mut self, delta: i32) {
        if let Some((_, ref player)) = self.video_player {
            if player.is_playing() {
                player.pause();
                self.video.playing = false;
                self.video_last_playing = false;
            }
            player.step(delta);
        }
    }

    pub fn trigger_export(&mut self) {
        let mut filter = self.export_dialog.filter.clone();
        if filter.respect_date_filter {
            filter.date = self.filter.date.clone();
        }
        let req = ExportRequest {
            format: self.export_dialog.format,
            filter,
            output_path: PathBuf::from(&self.export_dialog.output_path),
            base_folder: self.current_folder.clone(),
            relative_paths: self.export_dialog.relative_paths,
            xmp_alongside_originals: self.export_dialog.xmp_alongside_originals,
            xmp_alongside_confirmed: self.export_dialog.xmp_alongside_confirmed,
        };
        if let Some(ref eng) = self.engine {
            self.export_dialog.running = true;
            eng.send(CoreCommand::RunExport(req));
        } else {
            match viewer_core::store::export::run_export(&self.all_items, &req) {
                Ok(s) => {
                    let msg = format!("Exported {} items ({:?})", s.item_count, s.format);
                    self.export_dialog.last_status = Some(msg.clone());
                    self.show_toast(msg, 3.0);
                }
                Err(e) => {
                    self.export_dialog.last_status = Some(format!("Error: {e}"));
                    self.show_toast(format!("Export failed: {e}"), 3.0);
                }
            }
        }
    }

    pub fn apply_settings(&mut self) {
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::UpdateSettings(self.settings.clone()));
        } else if let Some(lh) = global_log_handle() {
            let _ = lh.set_level(&self.settings.log_level);
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, secs: f64) {
        self.toast = Some(ToastMessage {
            text: msg.into(),
            expires_at: self.clock_secs + secs,
        });
    }

    pub fn clear_filters(&mut self) {
        self.filter.clear();
        self.date_filter_ui = DateFilterUi::default();
        self.last_thumb_req_sig = None;
        self.last_filmstrip_thumb_sig = None;
        self.rebuild_visible_and_sections();
        self.request_visible_thumbnails();
    }

    pub fn apply_date_range_slider(&mut self) {
        let times: Vec<i64> = self
            .all_items
            .iter()
            .filter_map(|i| i.captured_utc_ms)
            .collect();
        let (Some(&min_ts), Some(&max_ts)) = (times.iter().min(), times.iter().max()) else {
            return;
        };
        let span = (max_ts - min_ts).max(1) as f64;
        let lo = self.date_filter_ui.start_norm.clamp(0.0, 1.0);
        let hi = self.date_filter_ui.end_norm.clamp(lo, 1.0);
        if lo <= 0.001 && hi >= 0.999 {
            self.filter.date.start_utc_ms = None;
            self.filter.date.end_utc_ms = None;
        } else {
            let start = min_ts + (span * lo as f64) as i64;
            let end = if self.date_filter_ui.single_day_mode {
                start + 86_400_000
            } else {
                min_ts + (span * hi as f64) as i64
            };
            self.filter.date.start_utc_ms = Some(start);
            self.filter.date.end_utc_ms = Some(end);
        }
        self.rebuild_visible_and_sections();
    }

    pub fn date_bounds(&self) -> Option<(i64, i64)> {
        let mut min_ts = i64::MAX;
        let mut max_ts = i64::MIN;
        let mut found = false;
        for it in &self.all_items {
            if let Some(ts) = it.captured_utc_ms {
                min_ts = min_ts.min(ts);
                max_ts = max_ts.max(ts);
                found = true;
            }
        }
        found.then_some((min_ts, max_ts))
    }

    pub fn persist_window_state(&self) {
        let mut ws = self.window_state.clone();
        if self.current_folder.is_some() {
            ws.last_folder = self.current_folder.clone();
        }
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::SaveWindowState(ws));
        } else {
            let _ = viewer_core::store::settings::save_window_state(
                &self.paths.window_state_path(),
                &ws,
            );
        }
    }
}

/// Computes a strided 256-bin RGB overlay histogram (~512 px max width -> <1 ms CPU) and renders
/// a crisp `256x68` RGBA bitmap with additive R/G/B overlapping curves and quarter guide lines.
fn render_rgb_histogram_pixels(img: &DecodedImage) -> Pixels {
    const W: usize = 256;
    const H: usize = 68;
    let mut bins = [[0u32; 256]; 3];
    let iw = img.width as usize;
    let ih = img.height as usize;
    if iw > 0 && ih > 0 && img.rgba.len() >= iw * ih * 4 {
        let step = (iw / 512).max(1);
        let mut y = 0usize;
        while y < ih {
            let row_off = y * iw * 4;
            let mut x = 0usize;
            while x < iw {
                let i = row_off + x * 4;
                bins[0][img.rgba[i] as usize] += 1;
                bins[1][img.rgba[i + 1] as usize] += 1;
                bins[2][img.rgba[i + 2] as usize] += 1;
                x += step;
            }
            y += step;
        }
    }

    // Use 99th-percentile bin ceiling so pure black/white clipping spikes don't crush midtones.
    let mut all_counts: Vec<u32> = Vec::with_capacity(256 * 3);
    for ch in &bins {
        all_counts.extend_from_slice(&ch[1..255]);
    }
    all_counts.sort_unstable();
    let max_bin = all_counts
        .get((all_counts.len() * 99) / 100)
        .copied()
        .unwrap_or(1)
        .max(1) as f32;

    let mut rgba = vec![0u8; W * H * 4];
    for x in 0..W {
        let hr = ((bins[0][x] as f32 / max_bin).clamp(0.0, 1.0) * (H - 4) as f32).round() as usize;
        let hg = ((bins[1][x] as f32 / max_bin).clamp(0.0, 1.0) * (H - 4) as f32).round() as usize;
        let hb = ((bins[2][x] as f32 / max_bin).clamp(0.0, 1.0) * (H - 4) as f32).round() as usize;
        let is_guide = x == 64 || x == 128 || x == 192;
        for y in 0..H {
            let from_bottom = H - 1 - y;
            let mut r: u16 = 16;
            let mut g: u16 = 18;
            let mut b: u16 = 24;
            if is_guide {
                r += 16;
                g += 18;
                b += 22;
            }
            if from_bottom < hr {
                r = r.saturating_add(150);
                g = g.saturating_add(24);
                b = b.saturating_add(24);
            }
            if from_bottom < hg {
                r = r.saturating_add(24);
                g = g.saturating_add(155);
                b = b.saturating_add(48);
            }
            if from_bottom < hb {
                r = r.saturating_add(36);
                g = g.saturating_add(85);
                b = b.saturating_add(175);
            }
            if from_bottom == hr && hr > 0 {
                r = 250;
            }
            if from_bottom == hg && hg > 0 {
                g = 240;
            }
            if from_bottom == hb && hb > 0 {
                b = 255;
            }
            let idx = (y * W + x) * 4;
            rgba[idx] = r.min(255) as u8;
            rgba[idx + 1] = g.min(255) as u8;
            rgba[idx + 2] = b.min(255) as u8;
            rgba[idx + 3] = 255;
        }
    }
    Pixels::from_rgba(W as u32, H as u32, rgba)
}
