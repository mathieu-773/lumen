//! Application state, view state machine, selection/filter/zoom helpers, and CoreEngine sync.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use rune::{Pixels, TextEdit, Tx, Waker};
use viewer_core::cache::ram::NavDirection;
use viewer_core::engine::{CoreCommand, CoreEngine, CoreEvent};
use viewer_core::logging::global_log_handle;
use viewer_core::metadata::timestamp::timeline_bucket;
use viewer_core::model::{
    AppSettings, CullingField, CullingMutation, ExportFilter, ExportFormat, ExportRequest,
    FilterState, GridLayoutMode, KeyAction, MediaItem, MediaKey, MediaType, RejectFilter,
    SortOrder, TimelineGrouping, WindowState, normalize_rotation,
};
use viewer_core::paths::LumenPaths;
use viewer_core::store::settings::load_settings;
use viewer_core::store::undo::UndoStack;

use crate::scenes::build_demo_dataset;

const THUMB_LRU_CAP: usize = 320;
const FULL_PIXELS_LRU_CAP: usize = 6;
pub const JUSTIFIED_TARGET_H: f32 = 210.0;
pub const JUSTIFIED_GAP: f32 = 4.0;
pub const SECTION_HDR_H: f32 = 36.0;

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
    pub is_major: bool,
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
    pub indices: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct ZoomPanState {
    pub scale: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub loupe_active: bool,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub canvas_w: f32,
    pub canvas_h: f32,
}

impl Default for ZoomPanState {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            loupe_active: false,
            cursor_x: 0.5,
            cursor_y: 0.5,
            canvas_w: 960.0,
            canvas_h: 720.0,
        }
    }
}

impl ZoomPanState {
    pub fn reset(&mut self) {
        self.scale = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.loupe_active = false;
    }

    pub fn effective_scale(&self) -> f32 {
        if self.loupe_active {
            // 1:1 focus loupe zoom multiplier (capped visually to keep pixels crisp and pan-able)
            2.5
        } else {
            self.scale.clamp(1.0, 8.0)
        }
    }

    pub fn effective_pan(&self) -> (f32, f32) {
        if self.loupe_active {
            let s = self.effective_scale();
            let ox = (0.5 - self.cursor_x.clamp(0.0, 1.0)) * self.canvas_w * (s - 1.0);
            let oy = (0.5 - self.cursor_y.clamp(0.0, 1.0)) * self.canvas_h * (s - 1.0);
            (ox, oy)
        } else {
            (self.pan_x, self.pan_y)
        }
    }

    pub fn clamp_pan(&mut self) {
        if self.scale <= 1.01 {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            return;
        }
        let max_x = ((self.canvas_w * (self.scale - 1.0)) * 0.55).max(80.0);
        let max_y = ((self.canvas_h * (self.scale - 1.0)) * 0.55).max(80.0);
        self.pan_x = self.pan_x.clamp(-max_x, max_x);
        self.pan_y = self.pan_y.clamp(-max_y, max_y);
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        if self.scale <= 1.01 {
            return;
        }
        self.pan_x += dx;
        self.pan_y += dy;
        self.clamp_pan();
    }

    /// Zoom multiplicatively around a local viewport point `(local_x, local_y)`.
    pub fn zoom_at(&mut self, factor: f32, local_x: f32, local_y: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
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

    pub fn zoom_by_wheel(&mut self, dy: f32, precise: bool, local_x: f32, local_y: f32) {
        if dy.abs() < 1e-4 {
            return;
        }
        let factor = if precise {
            (-dy * 0.008).clamp(-0.35, 0.35).exp()
        } else if dy < 0.0 {
            1.15
        } else {
            1.0 / 1.15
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
    pub view_mode: ViewMode,
    pub modal: Modal,
    pub recording_shortcut: Option<KeyAction>,
    pub shortcuts_search: TextEdit,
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
    pub last_thumb_scroll_y: f32,
    pub scrubber_hover_frac: Option<f32>,
    pub scrubber_dragging: bool,
    pub scrubber_rail_h: f32,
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
    pub thumb_pixels: HashMap<MediaKey, (u16, Pixels)>,
    pub thumb_lru: VecDeque<MediaKey>,
    pub full_pixels: HashMap<MediaKey, (u16, bool, Pixels)>,
    pub full_lru: VecDeque<MediaKey>,
    pub native_1to1_key: Option<MediaKey>,
    pub loading_full_key: Option<MediaKey>,
    pub loading_1to1: bool,
    pub video_pixels: Option<(MediaKey, Pixels)>,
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
        let initial_cols = ((window_state.width - 92.0) / 224.0).floor().max(1.0) as usize;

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
            view_mode: ViewMode::Gallery,
            modal: Modal::None,
            recording_shortcut: None,
            shortcuts_search: TextEdit::new(""),
            active_index: 0,
            nav_direction: NavDirection::Forward,
            gallery_cols: initial_cols,
            gallery_scroll_y: 0.0,
            gallery_viewport_h: 760.0,
            gallery_grid_w: (1440.0 - 92.0),
            pending_gallery_scroll: None,
            pending_filmstrip_center: false,
            pending_filmstrip_instant: false,
            last_thumb_req_sig: None,
            last_thumb_scroll_y: 0.0,
            scrubber_hover_frac: None,
            scrubber_dragging: false,
            scrubber_rail_h: 640.0,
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
            local_undo: UndoStack::default(),
            can_undo: false,
            can_redo: false,
            export_dialog: ExportDialogState::default(),
            toast: None,
            hud_pill: None,
            copied_path_until: None,
            copied_log_until: None,
            thumb_pixels: HashMap::new(),
            thumb_lru: VecDeque::new(),
            full_pixels: HashMap::new(),
            full_lru: VecDeque::new(),
            native_1to1_key: None,
            loading_full_key: None,
            loading_1to1: false,
            video_pixels: None,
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
        self.thumb_lru.clear();
        self.full_pixels.clear();
        self.full_lru.clear();
        self.last_thumb_req_sig = None;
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
                    self.current_folder = Some(path);
                    self.all_items.clear();
                    self.key_to_all_idx.clear();
                    self.visible_indices.clear();
                    self.sections.clear();
                    self.active_index = 0;
                    self.gallery_scroll_y = 0.0;
                    self.last_thumb_req_sig = None;
                    self.last_thumb_scroll_y = 0.0;
                    self.scanning = true;
                }
                CoreEvent::FolderItemsCached { items, .. } => {
                    self.all_items = items;
                    self.sort_all_items();
                    self.rebuild_visible_and_sections();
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
                CoreEvent::FolderScanComplete {
                    total_items,
                    duration_ms,
                    ..
                } => {
                    self.scanning = false;
                    self.sort_all_items();
                    need_rebuild = true;
                    need_thumbs = true;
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
                CoreEvent::FrameEvicted(key) => {
                    self.remove_full_pixels(&key);
                    if self.native_1to1_key.as_ref() == Some(&key) {
                        self.native_1to1_key = None;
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
                    self.thumb_lru.clear();
                    self.last_thumb_req_sig = None;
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
            if let Some(ref eng) = self.engine {
                eng.send(CoreCommand::VideoClose);
                eng.send(CoreCommand::TrimMemory);
            }
            self.video.playing = false;
            self.video_pixels = None;
        } else if !self.visible_indices.is_empty() && matches!(self.view_mode, ViewMode::Gallery) {
            self.modal = Modal::QuickPreview;
            self.request_active_media();
        }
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

        let mut sections: Vec<TimelineSectionData> = Vec::new();
        let mut section_map: HashMap<String, usize> = HashMap::new();

        for (vis_pos, &all_idx) in self.visible_indices.iter().enumerate() {
            let item = &self.all_items[all_idx];
            let (bucket_key, bucket_date) = timeline_bucket(item, section_grouping);
            if let Some(&sec_idx) = section_map.get(&bucket_key) {
                sections[sec_idx].indices.push(vis_pos);
            } else {
                let loc = item.location_label.as_deref();
                let label = match (section_grouping, loc) {
                    (TimelineGrouping::Day, Some(city)) => format!("{bucket_date} — {city}"),
                    _ => bucket_date,
                };
                section_map.insert(bucket_key.clone(), sections.len());
                sections.push(TimelineSectionData {
                    key: bucket_key,
                    label,
                    indices: vec![vis_pos],
                });
            }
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
            .map(|(rot, px)| (px, *rot))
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
        if let Some(pos) = self.thumb_lru.iter().position(|k| k == &key) {
            self.thumb_lru.remove(pos);
        }
        self.thumb_lru.push_back(key.clone());
        self.thumb_pixels.insert(key, (rot, px));
        while self.thumb_lru.len() > THUMB_LRU_CAP {
            if let Some(oldest) = self.thumb_lru.pop_front() {
                self.thumb_pixels.remove(&oldest);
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

    /// Compute exact scroll Y offset of section `sec_idx` matching gallery grid layout.
    pub fn section_scroll_y(&self, sec_idx: usize) -> f32 {
        if self.grid_layout == GridLayoutMode::Justified {
            if self.grouping == TimelineGrouping::None {
                let first = self
                    .sections
                    .get(sec_idx)
                    .and_then(|s| s.indices.first())
                    .copied()
                    .unwrap_or(0);
                for row in &self.justified_rows {
                    if let JustifiedRow::Media { items, y, .. } = row {
                        if items.iter().any(|(vi, _)| *vi == first) {
                            return *y;
                        }
                    }
                }
                return 8.0;
            }
            for row in &self.justified_rows {
                if let JustifiedRow::Header { sec_idx: si, y, .. } = row {
                    if *si == sec_idx {
                        return *y;
                    }
                }
            }
            return 8.0;
        }

        let cols = self.gallery_cols.max(1);
        let cell_h = 178.0f32;
        let hdr_h = SECTION_HDR_H;
        let mut y = 8.0f32;
        if self.grouping == TimelineGrouping::None {
            let first = self
                .sections
                .get(sec_idx)
                .and_then(|s| s.indices.first())
                .copied()
                .unwrap_or(0);
            return y + (first / cols) as f32 * cell_h;
        }
        for (i, sec) in self.sections.iter().enumerate() {
            if i == sec_idx {
                return y;
            }
            let rows = sec.indices.len().div_ceil(cols);
            y += hdr_h + rows as f32 * cell_h;
        }
        y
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
        let total = self.gallery_total_height();
        let target_y = frac.clamp(0.0, 1.0) * (total - self.gallery_viewport_h).max(0.0);
        if self.grid_layout == GridLayoutMode::Justified {
            for row in &self.justified_rows {
                if let JustifiedRow::Media { items, y, height } = row {
                    if *y + *height >= target_y {
                        return items.first().and_then(|(vi, _)| self.item_at_visible(*vi));
                    }
                }
            }
            return self.visible_indices.last().and_then(|&i| self.all_items.get(i));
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
        if self.sections.is_empty() {
            return 0;
        }
        let mut best = 0usize;
        for i in 0..self.sections.len() {
            if self.section_scroll_y(i) <= target_y + 24.0 {
                best = i;
            } else {
                break;
            }
        }
        best
    }

    /// Adaptive Immich / Google-Photos-style timeline ticks positioned proportionally along the rail.
    pub fn build_smart_scrubber_ticks(&self) -> Vec<ScrubberTick> {
        use chrono::{DateTime, Datelike};
        let n = self.sections.len();
        if n == 0 {
            return Vec::new();
        }
        let total_h = self.gallery_total_height().max(1.0);
        let rail_h = self.scrubber_rail_h.max(200.0);
        let span_days = self.visible_span_days();

        let mut ticks = Vec::new();
        let mut last_major_key: Option<String> = None;
        let mut last_major_px = -1000.0f32;
        let mut last_minor_px = -1000.0f32;

        for (sec_idx, sec) in self.sections.iter().enumerate() {
            let y = self.section_scroll_y(sec_idx);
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
                            dt.format("%b %d").to_string(),
                        )
                    } else {
                        (
                            dt.format("%Y-%m-%d").to_string(),
                            dt.format("%b %d").to_string(),
                        )
                    }
                } else {
                    (sec.key.clone(), sec.key.clone())
                }
            } else {
                (sec.key.clone(), sec.key.clone())
            };

            let is_new_major = last_major_key.as_deref() != Some(major_key.as_str());
            if is_new_major && (px - last_major_px >= 26.0 || sec_idx == 0) {
                last_major_key = Some(major_key);
                last_major_px = px;
                last_minor_px = px;
                ticks.push(ScrubberTick {
                    frac,
                    label: Some(major_label),
                    is_major: true,
                });
            } else if px - last_minor_px >= 12.0 && px - last_major_px >= 10.0 {
                last_minor_px = px;
                ticks.push(ScrubberTick {
                    frac,
                    label: None,
                    is_major: false,
                });
            }
        }
        ticks
    }

    /// Adaptive hover/drag tooltip label (more granular than rail labels).
    pub fn scrubber_label_at_frac(&self, frac: f32) -> Option<String> {
        use chrono::DateTime;
        let item = self.item_at_scroll_frac(frac)?;
        let ms = item.captured_utc_ms?;
        let dt = DateTime::from_timestamp_millis(ms)?;
        let span_days = self.visible_span_days();
        let lbl = if span_days > 540 {
            dt.format("%b %Y").to_string()
        } else if span_days >= 14 {
            dt.format("%b %d, %Y").to_string()
        } else {
            dt.format("%b %d · %H:%M").to_string()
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

    /// Build the prioritized missing-thumbnail list for the current viewport (+2 ahead, +1 behind).
    pub fn build_viewport_thumb_requests(&self) -> Vec<(MediaKey, PathBuf, MediaType)> {
        if self.visible_indices.is_empty() {
            return Vec::new();
        }
        let view_top = self.gallery_scroll_y.max(0.0);
        let view_h = self.gallery_viewport_h.max(400.0);
        let view_bot = view_top + view_h;
        let ahead_bot = view_bot + view_h * 2.0;
        let behind_top = (view_top - view_h).max(0.0);

        let mut visible_req = Vec::new();
        let mut ahead_req = Vec::new();
        let mut behind_req = Vec::new();

        let push_if_missing = |vis_idx: usize, bucket: &mut Vec<(MediaKey, PathBuf, MediaType)>| {
            if let Some(it) = self.item_at_visible(vis_idx) {
                if !self.thumb_pixels.contains_key(&it.media_key) {
                    bucket.push((
                        it.media_key.clone(),
                        it.last_known_path.clone(),
                        it.media_type,
                    ));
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
                        if y1 >= view_top && y0 <= view_bot {
                            push_if_missing(vis_idx, &mut visible_req);
                        } else if y0 > view_bot {
                            push_if_missing(vis_idx, &mut ahead_req);
                        } else {
                            push_if_missing(vis_idx, &mut behind_req);
                        }
                    }
                }
            }
            visible_req.extend(ahead_req);
            visible_req.extend(behind_req);
            visible_req.truncate(160);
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
                    if y1 >= view_top && y0 <= view_bot {
                        push_if_missing(vis_idx, &mut visible_req);
                    } else if y0 > view_bot {
                        push_if_missing(vis_idx, &mut ahead_req);
                    } else {
                        push_if_missing(vis_idx, &mut behind_req);
                    }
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
                            if ry1 >= view_top && ry0 <= view_bot {
                                push_if_missing(vis_idx, &mut visible_req);
                            } else if ry0 > view_bot {
                                push_if_missing(vis_idx, &mut ahead_req);
                            } else {
                                push_if_missing(vis_idx, &mut behind_req);
                            }
                        }
                    }
                }
                y = sec_y1;
            }
        }

        visible_req.extend(ahead_req);
        visible_req.extend(behind_req);
        visible_req.truncate(160);
        visible_req
    }

    pub fn thumb_req_signature(items: &[(MediaKey, PathBuf, MediaType)]) -> (u64, usize) {
        let mut h = DefaultHasher::new();
        for (k, _, _) in items {
            k.hash(&mut h);
        }
        (h.finish(), items.len())
    }

    /// Request thumbnails for the currently scrolled viewport first, then 2 screens ahead, 1 behind,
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

    pub fn request_filmstrip_thumbnails(&self) {
        let Some(ref eng) = self.engine else { return };
        if self.visible_indices.is_empty() {
            return;
        }
        let lo = self.active_index.saturating_sub(12);
        let hi = (self.active_index + 16).min(self.visible_indices.len());
        let mut items = Vec::new();
        for vis_idx in lo..hi {
            if let Some(it) = self.item_at_visible(vis_idx) {
                if !self.thumb_pixels.contains_key(&it.media_key) {
                    items.push((
                        it.media_key.clone(),
                        it.last_known_path.clone(),
                        it.media_type,
                    ));
                }
            }
        }
        if !items.is_empty() {
            eng.send(CoreCommand::RequestThumbnails { items });
        }
    }

    pub fn request_active_media(&mut self) {
        self.zoom.reset();
        self.loading_1to1 = false;
        let Some(item) = self.current_item().cloned() else {
            self.loading_full_key = None;
            return;
        };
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

            if item.media_type == MediaType::Video {
                eng.send(CoreCommand::VideoOpen {
                    key: item.media_key.clone(),
                    path: item.last_known_path.clone(),
                    autoplay: self.settings.autoplay_videos,
                });
            } else {
                self.video_pixels = None;
                self.video.playing = false;
                eng.send(CoreCommand::VideoClose);
            }
            let win = self
                .nav_direction
                .prefetch_window(self.active_index, self.visible_indices.len());
            let prefetch: Vec<(MediaKey, PathBuf, MediaType, u16, Option<u16>)> = win
                .into_iter()
                .filter_map(|vi| {
                    let it = self.item_at_visible(vi)?;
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
        } else if item.media_type == MediaType::Video {
            self.video.active_key = Some(item.media_key);
            self.video.duration_ms = item.exif_summary.duration_ms.unwrap_or(14_000);
            self.video.pts_ms = 0;
            self.video.playing = self.settings.autoplay_videos;
        } else {
            self.video_pixels = None;
            self.video.playing = false;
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
            CullingField::Rotation => self.all_items[pos].rotation_deg as i64,
        };
        let norm_new = match field {
            CullingField::Rating => new_value.clamp(0, 5),
            CullingField::Favorite | CullingField::Rejected => if new_value != 0 { 1 } else { 0 },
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
            CullingField::Rotation => {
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

    pub fn rotate_active(&mut self, delta_deg: i32) {
        if let Some(key) = self.active_culling_key() {
            let cur = self.item_by_key(&key).map(|i| i.rotation_deg as i32).unwrap_or(0);
            let next = normalize_rotation(cur + delta_deg) as i64;
            self.apply_culling(&key, CullingField::Rotation, next);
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
        self.view_mode = ViewMode::Compare {
            keys,
            focused_pane: 0,
            return_to: ReturnView::Gallery,
            show_inspector: false,
        };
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
        self.view_mode = ViewMode::Compare {
            keys: vec![cur.media_key, second],
            focused_pane: 0,
            return_to: ReturnView::Pillarbox,
            show_inspector: false,
        };
    }

    pub(crate) fn return_to_view(&mut self, return_to: ReturnView, tx: &mut Tx) {
        match return_to {
            ReturnView::Gallery => {
                if let Some(ref eng) = self.engine {
                    eng.send(CoreCommand::VideoClose);
                    eng.send(CoreCommand::TrimMemory);
                }
                self.video.playing = false;
                self.video_pixels = None;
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
        self.current_folder = Some(path.clone());
        self.selected_keys.clear();
        self.compare_select_mode = false;
        self.selection_mode = false;
        self.active_index = 0;
        self.gallery_scroll_y = 0.0;
        self.pending_gallery_scroll = None;
        self.last_thumb_req_sig = None;
        self.last_thumb_scroll_y = 0.0;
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
        self.rebuild_visible_and_sections();
        self.request_thumbnails_for_viewport();
        if let (Some(eng), Some(folder)) = (&self.engine, self.current_folder.clone()) {
            eng.send(CoreCommand::SetIncludeSubfolders {
                path: folder,
                include_subfolders: self.include_subfolders,
            });
        }
    }

    pub fn toggle_video_play(&mut self) {
        self.video.playing = !self.video.playing;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::VideoSetPlaying(self.video.playing));
        }
    }

    pub fn toggle_video_mute(&mut self) {
        self.settings.muted = !self.settings.muted;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::VideoSetMuted(self.settings.muted));
            eng.send(CoreCommand::UpdateSettings(self.settings.clone()));
        }
        self.show_toast(
            if self.settings.muted { "Audio muted" } else { "Audio unmuted" },
            1.6,
        );
    }

    pub fn seek_video_relative(&mut self, delta_ms: i64) {
        let dur = self.video.duration_ms.max(1);
        let next = (self.video.pts_ms as i64 + delta_ms).clamp(0, dur as i64) as u64;
        self.video.pts_ms = next;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::VideoSeek {
                target_ms: next,
                throttle: false,
            });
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
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::SaveWindowState(self.window_state.clone()));
        } else {
            let _ = viewer_core::store::settings::save_window_state(
                &self.paths.window_state_path(),
                &self.window_state,
            );
        }
    }
}
