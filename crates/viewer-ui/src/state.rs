//! Application state, view state machine, selection/filter/zoom helpers, and CoreEngine sync.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use rune::{Pixels, Tx, Waker};
use viewer_core::cache::ram::NavDirection;
use viewer_core::decode::orient::rotate_cw;
use viewer_core::engine::{CoreCommand, CoreEngine, CoreEvent};
use viewer_core::logging::global_log_handle;
use viewer_core::metadata::timestamp::timeline_bucket;
use viewer_core::model::{
    AppSettings, CullingField, CullingMutation, DecodedImage, ExportFilter, ExportFormat,
    ExportRequest, FilterState, MediaItem, MediaKey, MediaType, RejectFilter, TimelineGrouping,
    WindowState, normalize_rotation,
};
use viewer_core::paths::LumenPaths;
use viewer_core::store::settings::load_settings;
use viewer_core::store::undo::UndoStack;

use crate::scenes::build_demo_dataset;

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

    pub fn zoom_by(&mut self, delta_y: f32) {
        let factor = if delta_y < 0.0 { 1.15 } else { 1.0 / 1.15 };
        let next = (self.scale * factor).clamp(1.0, 8.0);
        self.scale = next;
        if (self.scale - 1.0).abs() < 0.01 {
            self.reset();
        }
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
    pub scanning: bool,
    pub all_items: Vec<MediaItem>,
    pub visible_indices: Vec<usize>,
    pub sections: Vec<TimelineSectionData>,
    pub filter: FilterState,
    pub grouping: TimelineGrouping,
    pub last_dated_grouping: TimelineGrouping,
    pub date_filter_ui: DateFilterUi,

    // View & navigation
    pub view_mode: ViewMode,
    pub modal: Modal,
    pub active_index: usize,
    pub nav_direction: NavDirection,
    pub gallery_cols: usize,
    pub gallery_focus: GalleryFocusRegion,
    pub pillarbox_focus: PillarboxFocusRegion,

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

    // Texture caches (evicted on CoreEvent::FrameEvicted)
    pub raw_thumbs: HashMap<MediaKey, Arc<DecodedImage>>,
    pub raw_fulls: HashMap<MediaKey, Arc<DecodedImage>>,
    pub thumb_pixels: HashMap<(MediaKey, u16), Pixels>,
    pub full_pixels: HashMap<(MediaKey, u16), Pixels>,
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
        let last_dated_grouping = if grouping == TimelineGrouping::None {
            TimelineGrouping::Day
        } else {
            grouping
        };
        let include_subfolders = settings.default_include_subfolders;
        let current_folder = initial_folder.or_else(|| window_state.last_folder.clone());

        Self {
            paths,
            settings,
            window_state,
            engine: None,
            clock_secs: 0.0,
            current_folder,
            include_subfolders,
            scanning: false,
            all_items: Vec::new(),
            visible_indices: Vec::new(),
            sections: Vec::new(),
            filter: FilterState::default(),
            grouping,
            last_dated_grouping,
            date_filter_ui: DateFilterUi::default(),
            view_mode: ViewMode::Gallery,
            modal: Modal::None,
            active_index: 0,
            nav_direction: NavDirection::Forward,
            gallery_cols: 4,
            gallery_focus: GalleryFocusRegion::Grid,
            pillarbox_focus: PillarboxFocusRegion::Canvas,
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
            raw_thumbs: HashMap::new(),
            raw_fulls: HashMap::new(),
            thumb_pixels: HashMap::new(),
            full_pixels: HashMap::new(),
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
        self.full_pixels.clear();
        for (k, px) in demo.thumbs {
            self.thumb_pixels.insert((k, 0), px);
        }
        for (k, px) in demo.fulls {
            self.full_pixels.insert((k, 0), px);
        }
        self.is_demo_mode = true;
        self.scanning = false;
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

        let events = match self.engine {
            Some(ref eng) => eng.drain_events(),
            None => return changed,
        };

        let mut need_rebuild = false;
        for ev in events {
            changed = true;
            match ev {
                CoreEvent::FolderScanStarted { path } => {
                    self.current_folder = Some(path);
                    self.all_items.clear();
                    self.visible_indices.clear();
                    self.sections.clear();
                    self.active_index = 0;
                    self.scanning = true;
                }
                CoreEvent::FolderItemsBatch { items, .. } => {
                    for it in items {
                        if let Some(slot) = self
                            .all_items
                            .iter_mut()
                            .find(|x| x.media_key == it.media_key)
                        {
                            *slot = it;
                        } else {
                            self.all_items.push(it);
                        }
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
                    self.request_visible_thumbnails();
                    tracing::info!(total_items, duration_ms, "folder scan complete");
                }
                CoreEvent::ThumbnailReady { key, image } => {
                    let rot = self
                        .item_by_key(&key)
                        .map(|i| i.rotation_deg)
                        .unwrap_or(0);
                    self.insert_thumb_pixels(key.clone(), rot, &image);
                    self.raw_thumbs.insert(key, image);
                }
                CoreEvent::FullFrameReady { key, image } => {
                    let rot = self
                        .item_by_key(&key)
                        .map(|i| i.rotation_deg)
                        .unwrap_or(0);
                    self.insert_full_pixels(key.clone(), rot, &image);
                    self.raw_fulls.insert(key, image);
                }
                CoreEvent::VideoFrame {
                    key,
                    image,
                    pts_ms,
                    duration_ms,
                    playing,
                } => {
                    let px = Pixels::from_rgba(image.width, image.height, image.rgba.clone());
                    self.video_pixels = Some((key.clone(), px));
                    self.video.active_key = Some(key);
                    self.video.pts_ms = pts_ms;
                    self.video.duration_ms = duration_ms;
                    self.video.playing = playing;
                }
                CoreEvent::FrameEvicted(key) => {
                    self.raw_fulls.remove(&key);
                    self.full_pixels.retain(|(k, _), _| k != &key);
                }
                CoreEvent::ItemUpdated(updated) => {
                    if let Some(slot) = self
                        .all_items
                        .iter_mut()
                        .find(|x| x.media_key == updated.media_key)
                    {
                        *slot = updated;
                    }
                    need_rebuild = true;
                }
                CoreEvent::UndoRedoState { can_undo, can_redo } => {
                    self.can_undo = can_undo;
                    self.can_redo = can_redo;
                }
                CoreEvent::CacheCleared { freed_bytes } => {
                    self.disk_cache_bytes = 0;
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
        changed
    }

    pub fn sort_all_items(&mut self) {
        self.all_items.sort_by(|a, b| {
            match (a.captured_utc_ms, b.captured_utc_ms) {
                (Some(ta), Some(tb)) => ta.cmp(&tb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.file_name().cmp(b.file_name()))
        });
    }

    pub fn set_grouping(&mut self, g: TimelineGrouping) {
        if g != TimelineGrouping::None {
            self.last_dated_grouping = g;
        }
        self.grouping = g;
        self.rebuild_visible_and_sections();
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

    pub fn rebuild_visible_and_sections(&mut self) {
        self.visible_indices = self
            .all_items
            .iter()
            .enumerate()
            .filter(|(_, it)| self.filter.matches(it))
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
    }

    pub fn item_at_visible(&self, vis_idx: usize) -> Option<&MediaItem> {
        let &all_idx = self.visible_indices.get(vis_idx)?;
        self.all_items.get(all_idx)
    }

    pub fn current_item(&self) -> Option<&MediaItem> {
        self.item_at_visible(self.active_index)
    }

    pub fn item_by_key(&self, key: &MediaKey) -> Option<&MediaItem> {
        self.all_items.iter().find(|it| &it.media_key == key)
    }

    pub fn thumb_for(&self, item: &MediaItem) -> Option<&Pixels> {
        self.thumb_pixels
            .get(&(item.media_key.clone(), item.rotation_deg))
            .or_else(|| self.thumb_pixels.get(&(item.media_key.clone(), 0)))
    }

    pub fn full_for(&self, item: &MediaItem) -> Option<&Pixels> {
        if item.media_type == MediaType::Video {
            if let Some((ref vk, ref px)) = self.video_pixels {
                if vk == &item.media_key {
                    return Some(px);
                }
            }
        }
        self.full_pixels
            .get(&(item.media_key.clone(), item.rotation_deg))
            .or_else(|| self.full_pixels.get(&(item.media_key.clone(), 0)))
            .or_else(|| self.thumb_for(item))
    }

    fn insert_thumb_pixels(&mut self, key: MediaKey, rot: u16, img: &DecodedImage) {
        let rotated = rotate_cw(img, rot);
        let px = Pixels::from_rgba(rotated.width, rotated.height, rotated.rgba);
        self.thumb_pixels.insert((key, rot), px);
    }

    fn insert_full_pixels(&mut self, key: MediaKey, rot: u16, img: &DecodedImage) {
        let rotated = rotate_cw(img, rot);
        let px = Pixels::from_rgba(rotated.width, rotated.height, rotated.rgba);
        self.full_pixels.insert((key, rot), px);
    }

    pub fn ensure_rotated_pixels(&mut self, key: &MediaKey, rot: u16) {
        if let Some(raw) = self.raw_thumbs.get(key).cloned() {
            if !self.thumb_pixels.contains_key(&(key.clone(), rot)) {
                self.insert_thumb_pixels(key.clone(), rot, &raw);
            }
        }
        if let Some(raw) = self.raw_fulls.get(key).cloned() {
            if !self.full_pixels.contains_key(&(key.clone(), rot)) {
                self.insert_full_pixels(key.clone(), rot, &raw);
            }
        }
    }

    pub fn request_visible_thumbnails(&self) {
        let Some(ref eng) = self.engine else { return };
        let items: Vec<(MediaKey, PathBuf, MediaType)> = self
            .visible_indices
            .iter()
            .take(80)
            .filter_map(|&idx| {
                let it = self.all_items.get(idx)?;
                Some((it.media_key.clone(), it.last_known_path.clone(), it.media_type))
            })
            .collect();
        if !items.is_empty() {
            eng.send(CoreCommand::RequestThumbnails { items });
        }
    }

    pub fn request_active_media(&mut self) {
        self.zoom.reset();
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        if let Some(ref eng) = self.engine {
            if item.media_type == MediaType::Video {
                eng.send(CoreCommand::VideoOpen {
                    key: item.media_key.clone(),
                    path: item.last_known_path.clone(),
                    autoplay: false,
                });
            } else {
                eng.send(CoreCommand::VideoClose);
            }
            let win = self
                .nav_direction
                .prefetch_window(self.active_index, self.visible_indices.len());
            let prefetch: Vec<(MediaKey, PathBuf, MediaType)> = win
                .into_iter()
                .filter_map(|vi| {
                    let it = self.item_at_visible(vi)?;
                    Some((it.media_key.clone(), it.last_known_path.clone(), it.media_type))
                })
                .collect();
            eng.send(CoreCommand::RequestFullFrame {
                key: item.media_key,
                path: item.last_known_path,
                media_type: item.media_type,
                prefetch,
                direction: self.nav_direction,
            });
        } else if item.media_type == MediaType::Video {
            self.video.active_key = Some(item.media_key);
            self.video.duration_ms = item.exif_summary.duration_ms.unwrap_or(14_000);
            self.video.pts_ms = 0;
            self.video.playing = false;
        }
    }

    /// True when the active item in Pillarbox should auto-collapse both sidebars (aspect > 1.65 or video).
    pub fn should_auto_collapse(&self, item: &MediaItem) -> bool {
        item.media_type == MediaType::Video
            || item.aspect_ratio() > self.settings.auto_collapse_aspect_ratio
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
        // Temporary `i` overlay reverts automatically when stepping to another item.
        if let Some(it) = self.current_item() {
            if self.temp_overlay_sidebars_for.as_ref() != Some(&it.media_key) {
                self.temp_overlay_sidebars_for = None;
            }
        }
        self.request_active_media();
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
        let Some(pos) = self.all_items.iter().position(|it| &it.media_key == key) else {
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

        // Update local state immediately for snappy UI response.
        match field {
            CullingField::Rating => self.all_items[pos].rating = norm_new as u8,
            CullingField::Favorite => self.all_items[pos].is_favorite = norm_new != 0,
            CullingField::Rejected => self.all_items[pos].is_rejected = norm_new != 0,
            CullingField::Rotation => {
                self.all_items[pos].rotation_deg = norm_new as u16;
                self.ensure_rotated_pixels(key, norm_new as u16);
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
                self.view_mode = match return_to {
                    ReturnView::Gallery => ViewMode::Gallery,
                    ReturnView::Pillarbox => ViewMode::Pillarbox,
                };
            }
            ViewMode::Compare { return_to, .. } => {
                self.view_mode = match return_to {
                    ReturnView::Gallery => ViewMode::Gallery,
                    ReturnView::Pillarbox => ViewMode::Pillarbox,
                };
            }
        }
    }

    pub fn step_back(&mut self, tx: &mut Tx) {
        match self.view_mode.clone() {
            ViewMode::Gallery => {
                // Explicit spec §7.1: `q` is a no-op in Gallery View; Esc clears selection/compare.
            }
            ViewMode::Pillarbox => {
                if let Some(ref eng) = self.engine {
                    eng.send(CoreCommand::VideoClose);
                }
                self.video.playing = false;
                self.zoom.reset();
                self.view_mode = ViewMode::Gallery;
            }
            ViewMode::Fullscreen { return_to } => {
                tx.set_full_screen(false);
                self.zoom.reset();
                self.view_mode = match return_to {
                    ReturnView::Gallery => ViewMode::Gallery,
                    ReturnView::Pillarbox => ViewMode::Pillarbox,
                };
            }
            ViewMode::Compare { return_to, .. } => {
                self.zoom.reset();
                self.view_mode = match return_to {
                    ReturnView::Gallery => ViewMode::Gallery,
                    ReturnView::Pillarbox => ViewMode::Pillarbox,
                };
            }
        }
    }

    pub fn open_folder(&mut self, path: PathBuf) {
        self.current_folder = Some(path.clone());
        self.selected_keys.clear();
        self.compare_select_mode = false;
        self.selection_mode = false;
        self.active_index = 0;
        self.scanning = true;
        if let Some(ref eng) = self.engine {
            eng.send(CoreCommand::OpenFolder {
                path,
                include_subfolders: self.include_subfolders,
            });
        }
    }

    pub fn toggle_subfolders(&mut self) {
        self.include_subfolders = !self.include_subfolders;
        if let Some(folder) = self.current_folder.clone() {
            self.open_folder(folder);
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
